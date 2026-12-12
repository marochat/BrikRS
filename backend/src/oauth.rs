//! OAuth 2.1 の認可サーバー。claude.ai・Gemini のコネクタから /mcp を使うため（ROADMAP 4-3）。
//!
//! - 使えるのは、/mcp が有効（MCP_ENABLED）か OAUTH_ENABLED で、PUBLIC_URL があるときだけ（issuer・戻り先の URL を組み立てるため）。
//!   OAUTH_ENABLED は、/mcp を使わずに子の BrikRS の「親の管理者でログイン」だけに使うとき（ROADMAP 段階7）
//! - 権限は identity（/api/v1/me だけ。子の BrikRS 用）・read・post・write。信頼済みのクライアント（identity だけ）は同意画面を省く
//! - クライアントは管理画面で事前に登録する（動的登録・CIMD は無い）。戻り先の URI は完全一致で比べる
//! - 認可コード＋PKCE（S256 だけ）。コードはメモリに持ち、5分・1回だけ。2回目に使われたら、1回目で出したトークンを失効させる
//! - 発行するのは今の API トークンと同じ形（brk_…、api_tokens の1行）。アクセストークンは1時間、
//!   リフレッシュトークン（brr_…）は90日で、使うたびに両方を作り直し、期限も延ばす（使い続ける限り切れない）
//! - 同意（誰として・どの権限で）は画面（/oauth/authorize、api/oauth.rs）。ここはメタデータとトークンの発行

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, OnceLock},
    time::{Duration as StdDuration, Instant},
};

use axum::{
    Form, Json, Router,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::Engine;
use chrono::{Duration, Utc};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set, sea_query::Expr};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    AppState,
    apitoken::{self, IDENTITY, OAUTH_SCOPES, POST, READ, WRITE},
    auth::{client_ip, constant_time_eq, random_token, sha256_hex},
    entity::{api_token, oauth_client, user},
    error::{AppError, AppResult},
};

pub const ACCESS_TTL: Duration = Duration::hours(1);
pub const REFRESH_TTL: Duration = Duration::days(90);
const CODE_TTL: StdDuration = StdDuration::from_secs(5 * 60);
/// メモリに持つ認可コードの上限（超えたら新しいコードを断る）
const MAX_CODES: usize = 1000;

pub const CLIENT_PREFIX: &str = "brc_";
pub const SECRET_PREFIX: &str = "brs_";
pub const REFRESH_PREFIX: &str = "brr_";

// ---------- 使えるか・URL ----------

/// OAuth を使う設定か（/mcp が有効か、OAUTH_ENABLED）
fn enabled() -> bool {
    crate::mcp::enabled() || crate::env_flag("OAUTH_ENABLED")
}

/// issuer（PUBLIC_URL の末尾の / を除いたもの）。OAuth を使わない設定か、PUBLIC_URL が無ければ None（OAuth は使えない）
pub fn issuer() -> Option<String> {
    if !enabled() {
        return None;
    }
    let u = url::Url::parse(std::env::var("PUBLIC_URL").ok()?.trim()).ok()?;
    if !matches!(u.scheme(), "https" | "http") || u.host_str().is_none() {
        return None;
    }
    Some(u.as_str().trim_end_matches('/').to_string())
}

/// /mcp の 401 で WWW-Authenticate に入れる、資源のメタデータの URL（RFC 9728）。/mcp が無効なら None
pub fn resource_metadata_url() -> Option<String> {
    issuer().filter(|_| crate::mcp::enabled()).map(|i| format!("{i}/.well-known/oauth-protected-resource/mcp"))
}

pub fn log_config() {
    match (enabled(), issuer()) {
        (true, Some(i)) => tracing::info!("OAuth：有効（issuer {i}）。クライアントは管理画面で登録します"),
        (true, None) if crate::mcp::enabled() => {
            tracing::warn!("OAuth：PUBLIC_URL が無いので使えません（/mcp は API トークンだけで使えます）")
        }
        (true, None) => tracing::warn!("OAuth：PUBLIC_URL が無いので使えません（OAUTH_ENABLED は無視します）"),
        _ => {}
    }
}

// ---------- 権限 ----------

fn rank(scope: &str) -> Option<u8> {
    match scope {
        IDENTITY => Some(0),
        READ => Some(1),
        POST => Some(2),
        WRITE => Some(3),
        _ => None,
    }
}

/// 2つの権限の狭い方
pub fn narrower<'a>(a: &'a str, b: &'a str) -> &'a str {
    if rank(a).unwrap_or(0) <= rank(b).unwrap_or(0) { a } else { b }
}

/// max 以下の権限（狭い順）
pub fn scopes_up_to(max: &str) -> Vec<&'static str> {
    OAUTH_SCOPES.iter().copied().filter(|s| rank(s) <= rank(max)).collect()
}

/// 要求の scope（空白区切り）から、知っている権限のうち最も広いもの。知っているものが無ければ None
fn requested_scope(s: Option<&str>) -> Option<&'static str> {
    s.unwrap_or("")
        .split_whitespace()
        .filter_map(|t| OAUTH_SCOPES.iter().copied().find(|k| *k == t))
        .max_by_key(|k| rank(k))
}

// ---------- 認可の要求の検査（画面の API から使う） ----------

/// /oauth/authorize のクエリ（画面がそのまま API に渡す）
#[derive(Deserialize, Clone, Default)]
pub struct AuthorizeParams {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub state: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub scope: Option<String>,
    pub resource: Option<String>,
}

/// 検査を通った要求
pub struct Authorize {
    pub client: oauth_client::Model,
    pub redirect_uri: String,
    pub state: Option<String>,
    pub code_challenge: String,
    /// 同意画面で最初に選んでおく権限（要求された権限か post を、クライアントの最大で頭打ち）
    pub default_scope: &'static str,
}

/// 検査で断るとき
pub enum AuthorizeError {
    /// クライアント・戻り先が確かめられないので、戻り先へは送らずに画面に出す（オープンリダイレクトにしない）
    Show(String),
    /// 戻り先へ error を付けて返す（RFC 6749 4.1.2.1）
    Redirect(String),
}

impl AuthorizeError {
    pub fn into_app_error(self) -> AppResult<Value> {
        match self {
            AuthorizeError::Show(m) => Err(AppError::BadRequest(m)),
            AuthorizeError::Redirect(url) => Ok(json!({ "redirect": url })),
        }
    }
}

/// 戻り先の URL に、クエリを足す（iss は RFC 9207。別の認可サーバーを装う攻撃への対策）
pub fn redirect_with(redirect_uri: &str, pairs: &[(&str, &str)], state: Option<&str>) -> String {
    let mut u = match url::Url::parse(redirect_uri) {
        Ok(u) => u,
        Err(_) => return redirect_uri.to_string(),
    };
    {
        let mut q = u.query_pairs_mut();
        for (k, v) in pairs {
            q.append_pair(k, v);
        }
        if let Some(s) = state {
            q.append_pair("state", s);
        }
        if let Some(i) = issuer() {
            q.append_pair("iss", &i);
        }
    }
    u.to_string()
}

/// PKCE の code_verifier・code_challenge に使える文字（RFC 7636。43〜128文字）
fn pkce_ok(s: &str) -> bool {
    (43..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
}

fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub async fn check_authorize(st: &AppState, p: &AuthorizeParams) -> Result<Authorize, AuthorizeError> {
    let Some(issuer) = issuer() else {
        return Err(AuthorizeError::Show("このサイトでは OAuth を使えません".into()));
    };
    let client_id = p.client_id.as_deref().unwrap_or("");
    let client = oauth_client::Entity::find()
        .filter(oauth_client::Column::ClientId.eq(client_id))
        .one(&st.db)
        .await
        .map_err(|_| AuthorizeError::Show("サーバーエラー".into()))?
        .filter(|c| c.disabled_at.is_none())
        .ok_or_else(|| AuthorizeError::Show("このクライアントは登録されていないか、無効です".into()))?;
    let redirect_uri = p.redirect_uri.clone().unwrap_or_default();
    if !client.redirect_list().any(|u| u == redirect_uri) {
        return Err(AuthorizeError::Show(
            "戻り先（redirect_uri）が、このクライアントに登録されたものと一致しません。管理画面で登録してください".into(),
        ));
    }
    let state = p.state.clone();
    let back = |error: &str, desc: &str| {
        AuthorizeError::Redirect(redirect_with(&redirect_uri, &[("error", error), ("error_description", desc)], state.as_deref()))
    };
    if p.response_type.as_deref() != Some("code") {
        return Err(back("unsupported_response_type", "response_type は code だけです"));
    }
    let challenge = p.code_challenge.clone().unwrap_or_default();
    if p.code_challenge_method.as_deref() != Some("S256") || !pkce_ok(&challenge) {
        return Err(back("invalid_request", "PKCE（code_challenge_method=S256）が必要です"));
    }
    if let Some(r) = p.resource.as_deref().filter(|r| !r.is_empty()) {
        let r = r.trim_end_matches('/');
        let mcp = crate::mcp::enabled() && r == format!("{issuer}/mcp");
        if !mcp && r != issuer {
            return Err(back("invalid_target", "resource がこのサーバーの /mcp ではありません"));
        }
    }
    let default_scope = narrower(requested_scope(p.scope.as_deref()).unwrap_or(POST), &client.max_scope);
    let default_scope = OAUTH_SCOPES.iter().copied().find(|s| *s == default_scope).unwrap_or(IDENTITY);
    Ok(Authorize { client, redirect_uri, state, code_challenge: challenge, default_scope })
}

// ---------- 認可コード（メモリ） ----------

struct PendingCode {
    client_db_id: i32,
    user_id: i32,
    scope: String,
    redirect_uri: String,
    code_challenge: String,
    expires: Instant,
    /// 一度使われた（成否を問わず）。使って作ったトークンがあればその id
    consumed: bool,
    token_id: Option<i32>,
}

fn codes() -> &'static Mutex<HashMap<String, PendingCode>> {
    static C: OnceLock<Mutex<HashMap<String, PendingCode>>> = OnceLock::new();
    C.get_or_init(Mutex::default)
}

/// 同意したら、認可コードを作る（戻り先に付けるのはこの値。メモリにはハッシュだけ）
pub fn issue_code(a: &Authorize, user_id: i32, scope: &str) -> AppResult<String> {
    let mut map = codes().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    map.retain(|_, c| c.expires > now);
    if map.len() >= MAX_CODES {
        return Err(AppError::TooManyRequests);
    }
    let code = random_token();
    map.insert(
        sha256_hex(&code),
        PendingCode {
            client_db_id: a.client.id,
            user_id,
            scope: scope.to_string(),
            redirect_uri: a.redirect_uri.clone(),
            code_challenge: a.code_challenge.clone(),
            expires: now + CODE_TTL,
            consumed: false,
            token_id: None,
        },
    );
    Ok(code)
}

// ---------- メタデータ（RFC 9728・RFC 8414） ----------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource_metadata))
        .route("/.well-known/oauth-authorization-server", get(server_metadata))
        .route("/oauth/token", post(token))
}

async fn resource_metadata() -> AppResult<Json<Value>> {
    let issuer = issuer().filter(|_| crate::mcp::enabled()).ok_or(AppError::NotFound)?;
    Ok(Json(json!({
        "resource": format!("{issuer}/mcp"),
        "authorization_servers": [issuer],
        "scopes_supported": apitoken::SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": "BrikRS",
    })))
}

async fn server_metadata() -> AppResult<Json<Value>> {
    let issuer = issuer().ok_or(AppError::NotFound)?;
    Ok(Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/authorize"),
        "token_endpoint": format!("{issuer}/oauth/token"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
        "scopes_supported": OAUTH_SCOPES,
        "authorization_response_iss_parameter_supported": true,
    })))
}

// ---------- トークンの発行（/oauth/token） ----------

/// RFC 6749 5.2 の形のエラー
struct OAuthError {
    status: StatusCode,
    error: &'static str,
    desc: &'static str,
}

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        let body = Json(json!({ "error": self.error, "error_description": self.desc }));
        let mut res = (self.status, no_store(), body).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            res.headers_mut().insert(header::WWW_AUTHENTICATE, header::HeaderValue::from_static("Basic realm=\"brikrs\""));
        }
        res
    }
}

fn oauth_error(status: StatusCode, error: &'static str, desc: &'static str) -> OAuthError {
    OAuthError { status, error, desc }
}

fn no_store() -> [(header::HeaderName, &'static str); 2] {
    [(header::CACHE_CONTROL, "no-store"), (header::PRAGMA, "no-cache")]
}

fn bad(error: &'static str, desc: &'static str) -> OAuthError {
    oauth_error(StatusCode::BAD_REQUEST, error, desc)
}

/// client_secret_basic（Authorization: Basic）か client_secret_post（本文）の client_id・secret
fn client_credentials(headers: &HeaderMap, form: &HashMap<String, String>) -> Result<(String, String), OAuthError> {
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        .map(|(_, b64)| b64.trim().to_string());
    let from_form = (form.get("client_id").cloned(), form.get("client_secret").cloned());
    match basic {
        Some(b64) => {
            let raw = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or_else(|| oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "Authorization ヘッダーを読めません"))?;
            let (id, secret) = raw
                .split_once(':')
                .ok_or_else(|| oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "Authorization ヘッダーを読めません"))?;
            // RFC 6749 2.3.1：Basic の中身は form-urlencoded
            let dec = |s: &str| url::form_urlencoded::parse(format!("x={s}").as_bytes()).next().map(|(_, v)| v.into_owned());
            let (id, secret) = (dec(id).unwrap_or_default(), dec(secret).unwrap_or_default());
            if from_form.0.as_deref().is_some_and(|f| f != id) {
                return Err(bad("invalid_request", "client_id が Authorization ヘッダーと違います"));
            }
            Ok((id, secret))
        }
        None => match from_form {
            (Some(id), Some(secret)) => Ok((id, secret)),
            _ => Err(oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "クライアントの認証が必要です")),
        },
    }
}

async fn token(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if issuer().is_none() {
        return AppError::NotFound.into_response();
    }
    let result = token_inner(&st, &headers, &form).await;
    // 失敗はログに残す（コネクタの接続が切れたときに、どこで止まったかを追えるように。secret・コード・トークンは出さない）
    if let Err(TokenError::OAuth(e)) = &result {
        let grant = form.get("grant_type").map(String::as_str).unwrap_or("-");
        tracing::warn!(grant, error = e.error, "oauth: token request failed: {}", e.desc);
    }
    match result {
        Ok(v) => (StatusCode::OK, no_store(), Json(v)).into_response(),
        // クライアントの認証の失敗（secret の当て推量）だけを IP ごとに数える。API トークンの当て推量と同じ表。
        // 認証できたクライアントのコード・リフレッシュトークンの失敗は数えない（claude.ai などは少数の IP から来るので、
        // 1つの接続の失敗で他の人の接続まで止めないように）。正しいクライアントは、制限を超えていても通す
        Err(TokenError::OAuth(e)) if e.status == StatusCode::UNAUTHORIZED => {
            let fail_key = format!("ip:{}", client_ip(addr, &headers, st.trust_proxy));
            // どちらも不審なアクセスとして数える（ROADMAP 段階9-4）
            let kind = crate::security::Kind::OauthClient;
            if !apitoken::failures().check(&fail_key) {
                let res = oauth_error(StatusCode::TOO_MANY_REQUESTS, "slow_down", "失敗が多すぎます。しばらく待ってください");
                return crate::security::flag(res.into_response(), kind);
            }
            apitoken::failures().hit(&fail_key);
            crate::security::flag(e.into_response(), kind)
        }
        Err(TokenError::OAuth(e)) => e.into_response(),
        Err(TokenError::App(e)) => e.into_response(),
    }
}

enum TokenError {
    OAuth(OAuthError),
    App(AppError),
}

impl From<OAuthError> for TokenError {
    fn from(e: OAuthError) -> Self {
        TokenError::OAuth(e)
    }
}

impl From<sea_orm::DbErr> for TokenError {
    fn from(e: sea_orm::DbErr) -> Self {
        TokenError::App(e.into())
    }
}

async fn token_inner(st: &AppState, headers: &HeaderMap, form: &HashMap<String, String>) -> Result<Value, TokenError> {
    let (client_id, secret) = client_credentials(headers, form)?;
    let client = oauth_client::Entity::find()
        .filter(oauth_client::Column::ClientId.eq(&client_id))
        .one(&st.db)
        .await?;
    // 無い・secret 違い・無効は、どれも同じ invalid_client
    let client = client
        .filter(|c| constant_time_eq(c.secret_hash.as_bytes(), sha256_hex(&secret).as_bytes()))
        .filter(|c| c.disabled_at.is_none())
        .ok_or_else(|| oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "クライアントの認証に失敗しました"))?;
    let field = |k: &str| form.get(k).map(String::as_str).filter(|s| !s.is_empty());
    match field("grant_type") {
        Some("authorization_code") => {
            let (Some(code), Some(redirect_uri), Some(verifier)) = (field("code"), field("redirect_uri"), field("code_verifier")) else {
                return Err(bad("invalid_request", "code・redirect_uri・code_verifier が必要です").into());
            };
            let pending = take_code(code, &client, redirect_uri, verifier)?;
            let tok = match pending {
                Ok(p) => p,
                Err(reused_token) => {
                    // 使い回された：1回目で出したトークンを失効させる（コードが盗まれた恐れ）
                    if let Some(id) = reused_token {
                        revoke(st, id).await?;
                        tracing::warn!(client = %client.name, token_id = id, "oauth: authorization code reused, token revoked");
                    }
                    return Err(bad("invalid_grant", "認可コードは使用済みです").into());
                }
            };
            let Some(u) = user::Entity::find_by_id(tok.user_id).one(&st.db).await?.filter(|u| !u.is_pending) else {
                return Err(bad("invalid_grant", "ユーザーがいません").into());
            };
            let scope = narrower(&tok.scope, &client.max_scope).to_string();
            let (access, refresh) = (apitoken::new_token(), format!("{REFRESH_PREFIX}{}", random_token()));
            let now = Utc::now();
            let name: String = format!("OAuth：{}", client.name).chars().take(100).collect();
            let row = api_token::ActiveModel {
                user_id: Set(u.id),
                name: Set(name),
                token_hash: Set(sha256_hex(&access)),
                scope: Set(scope.clone()),
                created_at: Set(now),
                last_used_at: Set(None),
                expires_at: Set(Some(now + ACCESS_TTL)),
                revoked_at: Set(None),
                oauth_client_id: Set(Some(client.id)),
                refresh_hash: Set(Some(sha256_hex(&refresh))),
                refresh_expires_at: Set(Some(now + REFRESH_TTL)),
                ..Default::default()
            }
            .insert(&st.db)
            .await?;
            mark_code_token(code, row.id);
            // 信頼済みのクライアント（子の BrikRS）は、ログインのたびにトークンを作るので、同じ人の前のトークンは失効させる
            // （子はユーザーごとに最新の1つしか持たない。古いものを90日残さない）
            if client.trusted {
                api_token::Entity::update_many()
                    .col_expr(api_token::Column::RevokedAt, Expr::value(now))
                    .filter(api_token::Column::OauthClientId.eq(client.id))
                    .filter(api_token::Column::UserId.eq(u.id))
                    .filter(api_token::Column::Id.ne(row.id))
                    .filter(api_token::Column::RevokedAt.is_null())
                    .exec(&st.db)
                    .await?;
            }
            tracing::info!(user = %u.username, client = %client.name, token_id = row.id, scope = %scope, "oauth: token issued");
            Ok(token_json(&access, &refresh, &scope))
        }
        Some("refresh_token") => {
            let Some(rt) = field("refresh_token") else {
                return Err(bad("invalid_request", "refresh_token が必要です").into());
            };
            let now = Utc::now();
            let row = api_token::Entity::find()
                .filter(api_token::Column::RefreshHash.eq(sha256_hex(rt)))
                .one(&st.db)
                .await?
                .filter(|t| t.oauth_client_id == Some(client.id))
                .filter(|t| t.revoked_at.is_none() && t.refresh_expires_at.is_some_and(|e| e > now))
                .ok_or_else(|| bad("invalid_grant", "リフレッシュトークンが使えません（失効・期限切れを含む）"))?;
            let scope = narrower(&row.scope, &client.max_scope).to_string();
            let (access, refresh) = (apitoken::new_token(), format!("{REFRESH_PREFIX}{}", random_token()));
            let id = row.id;
            // 読んだときのリフレッシュトークンのままのときだけ書き換える（同じリフレッシュトークンで同時に来ても、通るのは1回だけ）
            let done = api_token::Entity::update_many()
                .col_expr(api_token::Column::TokenHash, Expr::value(sha256_hex(&access)))
                .col_expr(api_token::Column::ExpiresAt, Expr::value(now + ACCESS_TTL))
                .col_expr(api_token::Column::RefreshHash, Expr::value(sha256_hex(&refresh)))
                .col_expr(api_token::Column::RefreshExpiresAt, Expr::value(now + REFRESH_TTL))
                .col_expr(api_token::Column::Scope, Expr::value(scope.clone()))
                .filter(api_token::Column::Id.eq(id))
                .filter(api_token::Column::RefreshHash.eq(sha256_hex(rt)))
                .filter(api_token::Column::RevokedAt.is_null())
                .exec(&st.db)
                .await?;
            if done.rows_affected != 1 {
                return Err(bad("invalid_grant", "リフレッシュトークンが使えません（失効・期限切れを含む）").into());
            }
            tracing::info!(client = %client.name, token_id = id, "oauth: token refreshed");
            Ok(token_json(&access, &refresh, &scope))
        }
        Some(_) => Err(bad("unsupported_grant_type", "grant_type は authorization_code か refresh_token です").into()),
        None => Err(bad("invalid_request", "grant_type が必要です").into()),
    }
}

fn token_json(access: &str, refresh: &str, scope: &str) -> Value {
    json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": ACCESS_TTL.num_seconds(),
        "refresh_token": refresh,
        "scope": scope,
    })
}

/// 引き換えるコードの中身
struct CodeGrant {
    user_id: i32,
    scope: String,
}

/// コードを確かめて使用済みにする。Ok(Err(token_id)) は使い回し（1回目で出したトークンがあればその id）
fn take_code(
    code: &str,
    client: &oauth_client::Model,
    redirect_uri: &str,
    verifier: &str,
) -> Result<Result<CodeGrant, Option<i32>>, OAuthError> {
    let mut map = codes().lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = map.get_mut(&sha256_hex(code)).filter(|c| c.expires > Instant::now()) else {
        return Err(bad("invalid_grant", "認可コードが無効か、期限切れです"));
    };
    if c.consumed {
        return Ok(Err(c.token_id));
    }
    // 成否を問わず、一度で使用済みにする（code_verifier の当て推量をさせない）
    c.consumed = true;
    if c.client_db_id != client.id || c.redirect_uri != redirect_uri {
        return Err(bad("invalid_grant", "認可コードが、このクライアント・戻り先のものではありません"));
    }
    if !pkce_ok(verifier) || !constant_time_eq(s256(verifier).as_bytes(), c.code_challenge.as_bytes()) {
        return Err(bad("invalid_grant", "code_verifier が合いません"));
    }
    Ok(Ok(CodeGrant { user_id: c.user_id, scope: c.scope.clone() }))
}

fn mark_code_token(code: &str, token_id: i32) {
    let mut map = codes().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = map.get_mut(&sha256_hex(code)) {
        c.token_id = Some(token_id);
    }
}

async fn revoke(st: &AppState, token_id: i32) -> Result<(), sea_orm::DbErr> {
    if let Some(t) = api_token::Entity::find_by_id(token_id).one(&st.db).await?
        && t.revoked_at.is_none()
    {
        let mut am: api_token::ActiveModel = t.into();
        am.revoked_at = Set(Some(Utc::now()));
        am.update(&st.db).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_s256_matches_rfc7636_example() {
        // RFC 7636 付録 B
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(s256(verifier), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert!(pkce_ok(verifier));
        assert!(!pkce_ok("short"));
        assert!(!pkce_ok(&"a".repeat(129)));
        assert!(!pkce_ok(&format!("{}+", "a".repeat(43))));
    }

    #[test]
    fn scope_rules() {
        assert_eq!(requested_scope(Some("read write")), Some(WRITE));
        assert_eq!(requested_scope(Some("openid profile")), None);
        assert_eq!(requested_scope(None), None);
        assert_eq!(narrower(WRITE, POST), POST);
        assert_eq!(narrower(READ, WRITE), READ);
        assert_eq!(scopes_up_to(POST), vec![IDENTITY, READ, POST]);
        assert_eq!(scopes_up_to(IDENTITY), vec![IDENTITY]);
        assert_eq!(requested_scope(Some("identity")), Some(IDENTITY));
        assert_eq!(narrower(IDENTITY, READ), IDENTITY);
    }

    #[test]
    fn redirect_keeps_existing_query() {
        let u = redirect_with("https://claude.ai/api/mcp/auth_callback?x=1", &[("code", "abc")], Some("s t"));
        assert!(u.starts_with("https://claude.ai/api/mcp/auth_callback?x=1&code=abc&state=s+t"), "{u}");
    }
}
