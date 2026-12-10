//! サーバーの /mcp：HTTP（Streamable HTTP）の MCP。claude.ai・Gemini のコネクタ（OAuth、ROADMAP 4-3）の土台。
//!
//! - 既定は無効。MCP_ENABLED=true で有効にする（無効のときは 404）
//! - 認証は API トークン（`Authorization: Bearer brk_…`）。Cookie が付いていれば断る（/api/v1/ と同じ apitoken.rs）
//! - 道具は stdio 版（brikrs-mcp）と同じ定義を使い、中では /api/v1/ のルーターを同じプロセスの中で呼ぶ。
//!   見える・書ける範囲の判定、回数制限、ログは /api/v1/ の1か所だけ
//! - セッションを持たず（サーバーのメモリに何も残さない）、JSON で返す（SSE を使わないので、プロキシのバッファリング・時間切れの心配が無い）
//! - Host は PUBLIC_URL のホストだけ（未設定なら localhost だけ）。Origin が付いていれば、PUBLIC_URL と
//!   MCP_ALLOWED_ORIGINS に無いものは断る（ブラウザからの DNS リバインディング対策。MCP の仕様でも求められている）

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::any,
};
use brikrs_mcp::{Backend, BoxFuture, BrikrsServer, Client, Scope, instructions};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, Implementation, InitializeRequestParams, InitializeResult,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
    },
};
use serde_json::Value;
use tower::ServiceExt;

use crate::{
    AppState,
    apitoken::{self, PreAuthenticated, TokenUser},
    error::AppError,
};

/// 1回の要求の本文の上限（ページの作成は /api/v1/ と同じく大きめに）
const MAX_BODY: usize = 4 * 1024 * 1024;
/// /api/v1/ の応答を読む上限（ページの一覧・Markdown）
const MAX_RESPONSE: usize = 32 * 1024 * 1024;

pub fn enabled() -> bool {
    crate::env_flag("MCP_ENABLED")
}

/// /mcp のルート。無効なら 404 だけ（SPA の index.html を返さないように、ルート自体は置く）
pub fn routes(state: &AppState) -> Router<AppState> {
    if !enabled() {
        return Router::new().route("/mcp", any(|| async { AppError::NotFound }));
    }
    let base: Arc<str> = public_url().map(|u| u.as_str().trim_end_matches('/').to_string()).unwrap_or_default().into();
    let config = http_config();
    tracing::info!(
        "MCP（/mcp）を有効にしました。受け付ける Host：{:?}、Origin：{:?}",
        config.allowed_hosts,
        config.allowed_origins
    );
    let v1 = crate::api::v1_router().with_state(state.clone());
    let service = StreamableHttpService::new(
        move || Ok(McpHttp { v1: v1.clone(), base: base.clone() }),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn_with_state(state.clone(), authenticate))
}

fn public_url() -> Option<url::Url> {
    std::env::var("PUBLIC_URL").ok().and_then(|s| url::Url::parse(s.trim()).ok()).filter(|u| u.host_str().is_some())
}

/// 「scheme://host:port」（rmcp は、ポートを書かない Origin の指定を将来は既定のポートだけにするので、いつも書く）
fn origin_of(u: &url::Url) -> Option<String> {
    Some(format!("{}://{}:{}", u.scheme(), u.host_str()?, u.port_or_known_default()?))
}

fn http_config() -> StreamableHttpServerConfig {
    let mut c = StreamableHttpServerConfig::default();
    c.legacy_session_mode = false;
    c.json_response = true;
    c.sse_keep_alive = None;
    c.sse_retry = None;
    c.max_request_body_bytes = MAX_BODY;
    let mut origins = Vec::new();
    match public_url() {
        Some(u) => {
            let host = u.host_str().unwrap_or_default();
            c = c.with_allowed_hosts([match u.port() {
                Some(p) => format!("{host}:{p}"),
                None => host.to_string(),
            }]);
            origins.extend(origin_of(&u));
        }
        None => tracing::warn!("MCP：PUBLIC_URL が未設定なので、Host が localhost の要求だけを受け付けます"),
    }
    let extra = std::env::var("MCP_ALLOWED_ORIGINS").unwrap_or_default();
    for o in extra.split([',', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
        match url::Url::parse(o).ok().as_ref().and_then(origin_of) {
            Some(o) => origins.push(o),
            None => tracing::warn!("MCP_ALLOWED_ORIGINS の {o:?} を読めないので無視します"),
        }
    }
    // 一覧が空でも検査する（Origin を付けてくるのはブラウザなので、どれも断る）
    c.with_allowed_origins(origins).enforce_origin_validation()
}

/// /mcp の前でトークンを確かめる。通ったら、誰の要求かを extensions に入れる（rmcp が道具の呼び出しまで運ぶ）
async fn authenticate(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let (mut parts, body) = req.into_parts();
    match apitoken::authenticate(&parts, &state).await {
        // identity のトークン（子の BrikRS の本人確認用）では /mcp を使えない
        Ok(tu) if tu.token.scope == apitoken::IDENTITY => AppError::Forbidden.into_response(),
        Ok(tu) => {
            parts.extensions.insert(Caller(Arc::new(tu)));
            next.run(Request::from_parts(parts, body)).await
        }
        // OAuth が使えるなら、どこで認可を受けるかを知らせる（RFC 9728。claude.ai・Gemini はここから辿る）
        Err(AppError::InvalidToken) => match crate::oauth::resource_metadata_url() {
            Some(url) => {
                let mut res = AppError::InvalidToken.into_response();
                if let Ok(v) = header::HeaderValue::from_str(&format!("Bearer resource_metadata=\"{url}\"")) {
                    res.headers_mut().insert(header::WWW_AUTHENTICATE, v);
                }
                res
            }
            None => AppError::InvalidToken.into_response(),
        },
        Err(e) => e.into_response(),
    }
}

#[derive(Clone)]
struct Caller(Arc<TokenUser>);

/// rmcp が要求ごとに作る（セッションを持たないので、要求の間で何も共有しない）
#[derive(Clone)]
struct McpHttp {
    v1: Router,
    base: Arc<str>,
}

impl McpHttp {
    fn caller(ctx: &RequestContext<RoleServer>) -> Result<Caller, ErrorData> {
        ctx.extensions
            .get::<axum::http::request::Parts>()
            .and_then(|p| p.extensions.get::<Caller>())
            .cloned()
            // authenticate を通らずにここへ来ることは無い（来たら断る）
            .ok_or_else(|| ErrorData::internal_error("認証されていない要求です", None))
    }

    /// この要求のトークンで動く道具の表（権限で書き込みの道具を外す）
    fn server_for(&self, ctx: &RequestContext<RoleServer>) -> Result<BrikrsServer, ErrorData> {
        let caller = Self::caller(ctx)?;
        let scope = Scope::parse(&caller.0.token.scope);
        let backend = InProcess { v1: self.v1.clone(), base: self.base.clone(), caller };
        Ok(BrikrsServer::new(Client(Arc::new(backend)), String::new(), scope))
    }
}

impl ServerHandler for McpHttp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("brikrs", crate::VERSION))
            .with_instructions(instructions(&self.base, None, None))
    }

    /// 接続時の指示に、トークンの持ち主と権限を入れる（新しい版の MCP では initialize が無く、上の get_info の一般的な文になる）
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        context.peer.set_peer_info(request.clone());
        let mut info = self.negotiate_initialize(&request)?;
        let caller = Self::caller(&context)?;
        let u = &caller.0.user;
        let name = if u.display_name.is_empty() { &u.username } else { &u.display_name };
        info.instructions = Some(instructions(&self.base, Some(name), Some(Scope::parse(&caller.0.token.scope))));
        Ok(info)
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.server_for(&context)?.list_tools(request, context).await
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.server_for(&context)?.call_tool(request, context).await
    }

    /// rmcp が要求のヘッダーを道具の入力の形と照らすのに使う（形は権限によらない）
    fn get_tool(&self, name: &str) -> Option<Tool> {
        BrikrsServer::find_tool(name)
    }
}

/// /api/v1/ のルーターを、同じプロセスの中で呼ぶ。認証は /mcp の入口で済んでいるので、その結果を渡す
struct InProcess {
    v1: Router,
    base: Arc<str>,
    caller: Caller,
}

impl Backend for InProcess {
    fn base(&self) -> &str {
        &self.base
    }

    fn call<'a>(
        &'a self,
        method: Method,
        path: &'a str,
        query: &'a [(&'a str, &'a str)],
        body: Option<Value>,
    ) -> BoxFuture<'a, Result<(StatusCode, String), String>> {
        Box::pin(async move {
            let mut uri = path.to_string();
            if !query.is_empty() {
                uri.push('?');
                uri.push_str(&url::form_urlencoded::Serializer::new(String::new()).extend_pairs(query).finish());
            }
            let mut rb = axum::http::Request::builder().method(method).uri(uri);
            let body = match body {
                Some(v) => {
                    rb = rb.header(header::CONTENT_TYPE, "application/json");
                    Body::from(v.to_string())
                }
                None => Body::empty(),
            };
            let mut req = rb.body(body).map_err(|e| format!("要求を作れません：{e}"))?;
            req.extensions_mut().insert(PreAuthenticated((*self.caller.0).clone()));
            let res = match self.v1.clone().oneshot(req).await {
                Ok(r) => r,
                Err(e) => match e {},
            };
            let status = res.status();
            let bytes = axum::body::to_bytes(res.into_body(), MAX_RESPONSE)
                .await
                .map_err(|e| format!("応答を読めません：{e}"))?;
            Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_always_has_port() {
        let u = url::Url::parse("https://wiki.example.org/").unwrap();
        assert_eq!(origin_of(&u).unwrap(), "https://wiki.example.org:443");
        let u = url::Url::parse("http://localhost:8080/x").unwrap();
        assert_eq!(origin_of(&u).unwrap(), "http://localhost:8080");
    }
}
