//! OAuth の画面側の API（oauth.rs の続き）
//!
//! - 同意画面（/oauth/authorize の SPA）：要求の検査・同意（認可コードを作って戻り先の URL を返す）・拒否
//! - 管理画面：OAuth クライアントの登録・変更・削除
//!
//! 同意は Cookie でログインした人が行い、CSRF のヘッダーが要る（AuthUser）。
//! 長く使えるトークンになるので、トークンの作成と同じく、操作する人の現在のパスワードを求める。
//! ただし信頼済みのクライアント（権限が identity だけ。子の BrikRS の「親の管理者でログイン」）は、
//! 同意画面を出さずに、ログインしている本人として identity だけを許可する（パスワードは求めない）

use axum::{
    Json,
    extract::{Path, Query, State},
};
use chrono::{DateTime, Utc};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState,
    apitoken,
    auth::{self, AdminUser, AuthUser, random_token, sha256_hex},
    entity::{api_token, oauth_client, user},
    error::{AppError, AppResult},
    oauth::{self, AuthorizeParams, CLIENT_PREFIX, SECRET_PREFIX},
};

const MAX_NAME_CHARS: usize = 100;
const MAX_REDIRECTS: usize = 20;
const MAX_REDIRECT_LEN: usize = 500;

// ---------- 同意画面 ----------

#[derive(Serialize)]
struct Candidate {
    id: i32,
    label: String,
}

/// 同意画面に出す内容。断るときは 400（error）、戻り先へ返すときは { redirect }
pub async fn authorize_info(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Query(p): Query<AuthorizeParams>,
) -> AppResult<Json<Value>> {
    let a = match oauth::check_authorize(&st, &p).await {
        Ok(a) => a,
        Err(e) => return e.into_app_error().map(Json),
    };
    let me = &cu.user;
    let mut as_users = vec![Candidate { id: me.id, label: format!("{}（{}、自分）", me.display_name, me.username) }];
    // 管理者は、API 専用ユーザーとしても許可できる（自動投稿をその名前で行う）
    if me.is_admin {
        let rows = user::Entity::find().order_by_asc(user::Column::Username).all(&st.db).await?;
        as_users.extend(
            rows.into_iter()
                .filter(|u| u.api_only())
                .map(|u| Candidate { id: u.id, label: format!("{}（{}、API 専用）", u.display_name, u.username) }),
        );
    }
    let host = url::Url::parse(&a.redirect_uri).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    Ok(Json(json!({
        "client_name": a.client.name,
        // 信頼済み：画面は同意を出さずに、そのまま approve を送る（本人として、identity で）
        "trusted": a.client.trusted,
        "redirect_host": host,
        "scopes": oauth::scopes_up_to(&a.client.max_scope),
        "scope": a.default_scope,
        "users": as_users,
    })))
}

#[derive(Deserialize)]
pub struct ApproveReq {
    #[serde(flatten)]
    params: AuthorizeParams,
    /// 選んだ権限
    grant_scope: String,
    /// 誰として許可するか（自分か、管理者なら API 専用ユーザー）
    user_id: i32,
    /// 操作する人の現在のパスワード（信頼済みのクライアントでは要らない）
    #[serde(default)]
    password: Option<String>,
}

/// 同意：認可コードを作り、戻り先の URL を返す（画面はそこへ移る）
pub async fn approve(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Json(req): Json<ApproveReq>,
) -> AppResult<Json<Value>> {
    let a = match oauth::check_authorize(&st, &req.params).await {
        Ok(a) => a,
        Err(e) => return e.into_app_error().map(Json),
    };
    if !oauth::scopes_up_to(&a.client.max_scope).contains(&req.grant_scope.as_str()) {
        return Err(AppError::BadRequest("このクライアントには許せない権限です".into()));
    }
    let me = &cu.user;
    // 信頼済みのクライアント：本人として、identity だけ（クライアントの最大が identity なので、上の検査でそれ以外は断られている）
    if a.client.trusted {
        if req.user_id != me.id {
            return Err(AppError::Forbidden);
        }
        let code = oauth::issue_code(&a, me.id, &req.grant_scope)?;
        tracing::info!(user = %me.username, client = %a.client.name, scope = %req.grant_scope, "oauth: authorized (trusted)");
        return Ok(Json(json!({ "redirect": oauth::redirect_with(&a.redirect_uri, &[("code", &code)], a.state.as_deref()) })));
    }
    super::users::refuse_parent_password(me)?;
    let target = if req.user_id == me.id {
        me.clone()
    } else {
        let u = user::Entity::find_by_id(req.user_id).one(&st.db).await?.ok_or(AppError::NotFound)?;
        // 他の人として許可できるのは、管理者が API 専用ユーザーとして、だけ
        if !(me.is_admin && u.api_only()) {
            return Err(AppError::Forbidden);
        }
        u
    };
    // パスワードの当て推量も、トークンの作成と同じ回数制限に数える
    let keys = [format!("token-password:{}", me.id)];
    if st.limiter.is_blocked(&keys) {
        return Err(AppError::TooManyRequests);
    }
    if !auth::verify_password(req.password.unwrap_or_default(), me.password_hash.clone()).await {
        st.limiter.record_failure(&keys);
        return Err(AppError::BadRequest("現在のパスワードが違います".into()));
    }
    st.limiter.reset(&keys);
    let code = oauth::issue_code(&a, target.id, &req.grant_scope)?;
    tracing::info!(user = %target.username, by = %me.username, client = %a.client.name, scope = %req.grant_scope, "oauth: authorized");
    Ok(Json(json!({ "redirect": oauth::redirect_with(&a.redirect_uri, &[("code", &code)], a.state.as_deref()) })))
}

/// 拒否：戻り先へ access_denied を返す
pub async fn deny(
    State(st): State<AppState>,
    AuthUser(_): AuthUser,
    Json(p): Json<AuthorizeParams>,
) -> AppResult<Json<Value>> {
    let a = match oauth::check_authorize(&st, &p).await {
        Ok(a) => a,
        Err(e) => return e.into_app_error().map(Json),
    };
    let url = oauth::redirect_with(
        &a.redirect_uri,
        &[("error", "access_denied"), ("error_description", "利用者が拒否しました")],
        a.state.as_deref(),
    );
    Ok(Json(json!({ "redirect": url })))
}

// ---------- 管理画面：クライアント ----------

#[derive(Serialize)]
pub struct ClientItem {
    id: i32,
    client_id: String,
    name: String,
    redirect_uris: Vec<String>,
    max_scope: String,
    created_at: DateTime<Utc>,
    disabled_at: Option<DateTime<Utc>>,
    trusted: bool,
    /// 使える（失効していない・リフレッシュの期限内の）トークンの数
    active_tokens: usize,
}

async fn item(st: &AppState, c: oauth_client::Model) -> AppResult<ClientItem> {
    let now = Utc::now();
    let active_tokens = api_token::Entity::find()
        .filter(api_token::Column::OauthClientId.eq(c.id))
        .filter(api_token::Column::RevokedAt.is_null())
        .all(&st.db)
        .await?
        .into_iter()
        .filter(|t| t.refresh_expires_at.is_some_and(|e| e > now))
        .count();
    Ok(ClientItem {
        id: c.id,
        client_id: c.client_id.clone(),
        name: c.name.clone(),
        redirect_uris: c.redirect_list().map(str::to_string).collect(),
        max_scope: c.max_scope,
        created_at: c.created_at,
        disabled_at: c.disabled_at,
        trusted: c.trusted,
        active_tokens,
    })
}

pub async fn list_clients(State(st): State<AppState>, AdminUser(_): AdminUser) -> AppResult<Json<Vec<ClientItem>>> {
    let rows = oauth_client::Entity::find().order_by_asc(oauth_client::Column::Id).all(&st.db).await?;
    let mut out = Vec::with_capacity(rows.len());
    for c in rows {
        out.push(item(&st, c).await?);
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct ClientReq {
    name: String,
    redirect_uris: Vec<String>,
    max_scope: String,
    /// 変更のときだけ。true で無効にする（そのクライアントのトークンはすべて失効）
    #[serde(default)]
    disabled: bool,
    /// 信頼済み（同意画面を省く）。権限が identity のときだけ付けられる
    #[serde(default)]
    trusted: bool,
}

/// 名前・戻り先・権限を確かめる。戻り先は https（http は localhost だけ）、# 無し、完全一致で比べるので前後の空白だけ除く
fn checked(req: &ClientReq) -> AppResult<(String, String)> {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(AppError::BadRequest(format!("名前は1〜{MAX_NAME_CHARS}文字にしてください")));
    }
    if !apitoken::OAUTH_SCOPES.contains(&req.max_scope.as_str()) {
        return Err(AppError::BadRequest("権限は identity・read・post・write のどれかです".into()));
    }
    // 同意画面を省くので、ページを読み書きできる権限のクライアントは信頼済みにしない
    if req.trusted && req.max_scope != apitoken::IDENTITY {
        return Err(AppError::BadRequest("信頼済みにできるのは、権限が「本人の確認だけ」のクライアントだけです".into()));
    }
    let uris: Vec<&str> = req.redirect_uris.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if uris.is_empty() || uris.len() > MAX_REDIRECTS {
        return Err(AppError::BadRequest(format!("戻り先の URI は1〜{MAX_REDIRECTS}個にしてください")));
    }
    for u in &uris {
        check_redirect(u).map_err(|m| AppError::BadRequest(format!("{u}：{m}")))?;
    }
    Ok((name, uris.join("\n")))
}

fn check_redirect(s: &str) -> Result<(), &'static str> {
    if s.len() > MAX_REDIRECT_LEN {
        return Err("長すぎます");
    }
    let u = url::Url::parse(s).map_err(|_| "URL として読めません")?;
    let loopback = match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err("ホスト名がありません"),
    };
    match u.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err("https にしてください（http は localhost だけ）"),
    }
    if u.fragment().is_some() || !u.username().is_empty() || u.password().is_some() {
        return Err("# やユーザー名は付けられません");
    }
    Ok(())
}

#[derive(Serialize)]
pub struct CreatedClient {
    /// secret そのもの。見せるのはこの1回だけ（DB には SHA-256 しか無い）
    client_secret: String,
    #[serde(flatten)]
    item: ClientItem,
}

pub async fn create_client(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    Json(req): Json<ClientReq>,
) -> AppResult<Json<CreatedClient>> {
    let (name, uris) = checked(&req)?;
    let client_id = format!("{CLIENT_PREFIX}{}", &random_token()[..32]);
    let secret = format!("{SECRET_PREFIX}{}", random_token());
    let c = oauth_client::ActiveModel {
        client_id: Set(client_id),
        secret_hash: Set(sha256_hex(&secret)),
        name: Set(name),
        redirect_uris: Set(uris),
        max_scope: Set(req.max_scope),
        created_at: Set(Utc::now()),
        disabled_at: Set(None),
        trusted: Set(req.trusted),
        ..Default::default()
    }
    .insert(&st.db)
    .await?;
    tracing::info!(by = %me.user.username, client = %c.name, trusted = c.trusted, "oauth client created");
    Ok(Json(CreatedClient { client_secret: secret, item: item(&st, c).await? }))
}

/// そのクライアントの、まだ失効していないトークン
async fn live_tokens(st: &AppState, client_id: i32) -> AppResult<Vec<api_token::Model>> {
    Ok(api_token::Entity::find()
        .filter(api_token::Column::OauthClientId.eq(client_id))
        .filter(api_token::Column::RevokedAt.is_null())
        .all(&st.db)
        .await?)
}

pub async fn update_client(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    Path(id): Path<i32>,
    Json(req): Json<ClientReq>,
) -> AppResult<Json<ClientItem>> {
    let (name, uris) = checked(&req)?;
    let c = oauth_client::Entity::find_by_id(id).one(&st.db).await?.ok_or(AppError::NotFound)?;
    let now = Utc::now();
    // 無効にしたら、そのクライアントのトークンはすべて失効（もう一度有効にしても戻らない）。
    // 権限を狭めたら、発行済みのトークンも狭める
    for t in live_tokens(&st, id).await? {
        let narrowed = oauth::narrower(&t.scope, &req.max_scope).to_string();
        if req.disabled || narrowed != t.scope {
            let mut am: api_token::ActiveModel = t.into();
            if req.disabled {
                am.revoked_at = Set(Some(now));
            }
            am.scope = Set(narrowed);
            am.update(&st.db).await?;
        }
    }
    let was_disabled = c.disabled_at.is_some();
    let mut am: oauth_client::ActiveModel = c.into();
    am.name = Set(name);
    am.redirect_uris = Set(uris);
    am.max_scope = Set(req.max_scope);
    am.trusted = Set(req.trusted);
    if req.disabled != was_disabled {
        am.disabled_at = Set(req.disabled.then_some(now));
    }
    let c = am.update(&st.db).await?;
    tracing::info!(by = %me.user.username, client = %c.name, disabled = req.disabled, trusted = c.trusted, "oauth client updated");
    Ok(Json(item(&st, c).await?))
}

/// 削除（そのクライアントのトークンも消える。ON DELETE CASCADE）
pub async fn delete_client(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    Path(id): Path<i32>,
) -> AppResult<Json<Value>> {
    let c = oauth_client::Entity::find_by_id(id).one(&st.db).await?.ok_or(AppError::NotFound)?;
    let name = c.name.clone();
    oauth_client::Entity::delete_by_id(c.id).exec(&st.db).await?;
    tracing::info!(by = %me.user.username, client = %name, "oauth client deleted");
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_rules() {
        assert!(check_redirect("https://claude.ai/api/mcp/auth_callback").is_ok());
        assert!(check_redirect("https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-1-example_org").is_ok());
        assert!(check_redirect("http://localhost:3000/callback").is_ok());
        assert!(check_redirect("http://127.0.0.1/cb").is_ok());
        assert!(check_redirect("http://claude.ai/cb").is_err());
        assert!(check_redirect("https://claude.ai/cb#x").is_err());
        assert!(check_redirect("javascript:alert(1)").is_err());
        assert!(check_redirect("claude.ai/cb").is_err());
    }
}
