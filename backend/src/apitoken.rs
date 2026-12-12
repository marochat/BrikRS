//! API トークンでの認証（/api/v1/ だけで使う）。
//!
//! - トークンは `brk_` ＋ 256bit のランダム値。作ったときに一度だけ見せ、DB には SHA-256 だけを保存する
//! - `Authorization: Bearer <トークン>` で送る。Cookie は見ない（CSRF の心配が無いので、CSRF のヘッダーも求めない）。
//!   Cookie のセッションとトークンを両方付けた要求は断る（どちらの権限で動いたかを曖昧にしない）
//! - 権限は「そのユーザーの権限」と「トークンの権限（read / post / write）」の両方を満たす範囲。
//!   read のトークンは GET だけ。post は読み取りと新規作成・返信だけ（上書き・移動・ゴミ箱は 403。無人の自動投稿向け）。/api/v1/ には管理画面の API が無いので、管理者のトークンでも管理の操作はできない
//! - identity のトークン（OAuth の子の BrikRS 用）は /api/v1/me だけ（IdentityUser）。ほかの /api/v1/ と /mcp は 403
//! - 回数制限：トークンごと（既定 1分に120回）と、認証の失敗を IP ごと（既定 15分に20回）

use std::{
    net::SocketAddr,
    sync::OnceLock,
    time::Duration,
};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{Method, header, request::Parts},
};
use axum_extra::extract::cookie::CookieJar;
use chrono::{TimeDelta, Utc};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::{
    AppState,
    auth::{SESSION_COOKIE, client_ip, random_token, sha256_hex},
    entity::{api_token, user},
    error::{AppError, AppResult},
    guest::WindowLimiter,
    security::Kind,
};

pub const PREFIX: &str = "brk_";
pub const READ: &str = "read";
pub const POST: &str = "post";
pub const WRITE: &str = "write";
/// 本人の確認だけ（/api/v1/me だけを読める）。OAuth のクライアント（子の BrikRS）用で、手で作るトークンには無い
pub const IDENTITY: &str = "identity";
/// 手で作るトークンの権限
pub const SCOPES: &[&str] = &[READ, POST, WRITE];
/// OAuth で許せる権限（狭い順）
pub const OAUTH_SCOPES: &[&str] = &[IDENTITY, READ, POST, WRITE];

/// 新しいトークン（`brk_` ＋ 64桁の16進数）
pub fn new_token() -> String {
    format!("{PREFIX}{}", random_token())
}

/// 「最後に使った日時」は、この間隔より細かくは書き込まない（読み出しのたびに DB を書かない）
const TOUCH_INTERVAL: TimeDelta = TimeDelta::minutes(1);

fn env_u32(key: &str, default: u32) -> u32 {
    std::env::var(key).ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(default)
}

/// トークンごとの回数制限（API_RATE_LIMIT 回／分。既定 120）
fn per_token() -> &'static WindowLimiter {
    static L: OnceLock<WindowLimiter> = OnceLock::new();
    L.get_or_init(|| WindowLimiter::new(env_u32("API_RATE_LIMIT", 120), Duration::from_secs(60)))
}

/// 当て推量の回数の制限（IP ごとに API_AUTH_FAIL_LIMIT 回／15分。既定 20）。総当たりを遅くするためのもの。
/// 数えるのは DB に無いトークン（と /oauth/token のクライアントの認証の失敗）だけ。期限切れ・失効したトークンは本物なので数えない。
/// 超えても、正しいトークンは通す（claude.ai・Gemini などからの要求は少数の IP にまとまるので、
/// 1つの接続の失敗で、同じ IP から来る他の人の接続まで止めないように）
pub(crate) fn failures() -> &'static WindowLimiter {
    static L: OnceLock<WindowLimiter> = OnceLock::new();
    L.get_or_init(|| WindowLimiter::new(env_u32("API_AUTH_FAIL_LIMIT", 20), Duration::from_secs(15 * 60)))
}

/// トークンで認証した要求
#[derive(Clone)]
pub struct TokenUser {
    pub user: user::Model,
    pub token: api_token::Model,
}

/// /mcp（mcp.rs）で先に認証した要求を、同じプロセスの中から /api/v1/ に渡すときに付ける。
/// 要求の extensions は HTTP で外から入れられないので、これがあれば認証（DB の照会・回数の数え直し）を繰り返さない。
/// 権限（read は GET だけ）の判定は、これがあっても行う
#[derive(Clone)]
pub struct PreAuthenticated(pub TokenUser);

impl FromRequestParts<AppState> for TokenUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> AppResult<Self> {
        let IdentityUser(tu) = IdentityUser::from_request_parts(parts, state).await?;
        // identity のトークンで使えるのは /api/v1/me（IdentityUser）だけ
        if tu.token.scope == IDENTITY {
            return Err(AppError::Forbidden);
        }
        Ok(tu)
    }
}

/// どの権限のトークンでもよい要求（/api/v1/me だけで使う。identity のトークンも通す）。
/// read・identity は GET だけ
pub struct IdentityUser(pub TokenUser);

impl FromRequestParts<AppState> for IdentityUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> AppResult<Self> {
        let tu = match parts.extensions.remove::<PreAuthenticated>() {
            Some(PreAuthenticated(tu)) => tu,
            None => authenticate(parts, state).await?,
        };
        // read・identity は GET だけ。post・write は書き込みもできる（post で使えるのは新規作成だけ。各ハンドラーで require_write）
        if !matches!(parts.method, Method::GET | Method::HEAD) && !matches!(tu.token.scope.as_str(), POST | WRITE) {
            return Err(AppError::Forbidden);
        }
        Ok(IdentityUser(tu))
    }
}

impl TokenUser {
    /// 上書き・移動・ゴミ箱など、write のトークンでしかできない操作の前に呼ぶ
    pub fn require_write(&self) -> AppResult<()> {
        if self.token.scope == WRITE { Ok(()) } else { Err(AppError::Forbidden) }
    }
}

/// トークンを確かめる（Cookie との併用・回数制限を含む）。権限（read / write）と要求のメソッドは見ない。
/// /api/v1/ では上の FromRequestParts から、/mcp（どの権限でも POST で話す）では mcp.rs から呼ぶ
pub async fn authenticate(parts: &Parts, state: &AppState) -> AppResult<TokenUser> {
    let ip = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| client_ip(*addr, &parts.headers, state.trust_proxy))
        .unwrap_or_default();
    let fail_key = format!("ip:{ip}");
    if CookieJar::from_headers(&parts.headers).get(SESSION_COOKIE).is_some() {
        return Err(AppError::BadRequest(
            "/api/v1/ と /mcp はトークンで使います。ログインの Cookie を一緒に送らないでください".into(),
        ));
    }
    let Some(auth) = parts.headers.get(header::AUTHORIZATION) else {
        return Err(AppError::InvalidToken);
    };
    // DB に無いトークン（当て推量）：制限を超えていれば 429、まだなら数えて 401
    // どちらも不審なアクセスとして数える（ROADMAP 段階9-4）
    let guessed = || {
        if !failures().check(&fail_key) {
            return AppError::TooManyRequests.flag(Kind::TokenFail);
        }
        failures().hit(&fail_key);
        AppError::InvalidToken.flag(Kind::TokenFail)
    };
    let token = auth
        .to_str()
        .ok()
        // 方式名（Bearer）は大文字小文字を区別しない（RFC 9110）
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, t)| t.trim())
        .filter(|t| t.starts_with(PREFIX) && t.len() <= 200);
    let found = match token {
        Some(t) => api_token::Entity::find()
            .filter(api_token::Column::TokenHash.eq(sha256_hex(t)))
            .one(&state.db)
            .await?,
        None => None,
    };
    let Some(tok) = found else {
        return Err(guessed());
    };
    let now = Utc::now();
    // 失効した・期限切れは、無いときと同じ 401（どれだったかを知らせない）。本物のトークンなので失敗には数えない
    // （OAuth のアクセストークンは1時間で切れ、クライアントは 401 を受けてからリフレッシュする）
    if tok.revoked_at.is_some() || tok.expires_at.is_some_and(|e| e <= now) {
        return Err(AppError::InvalidToken);
    }
    // 承認待ちのユーザーはトークンを作れないが、念のため断る
    let Some(u) = user::Entity::find_by_id(tok.user_id).one(&state.db).await?.filter(|u| !u.is_pending) else {
        return Err(AppError::InvalidToken);
    };
    if !per_token().allow(&tok.id.to_string()) {
        return Err(AppError::TooManyRequests);
    }
    if tok.last_used_at.is_none_or(|t| now - t >= TOUCH_INTERVAL) {
        let mut am: api_token::ActiveModel = tok.clone().into();
        am.last_used_at = Set(Some(now));
        am.update(&state.db).await?;
    }
    Ok(TokenUser { user: u, token: tok })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_shape() {
        let t = new_token();
        assert!(t.starts_with(PREFIX));
        assert_eq!(t.len(), PREFIX.len() + 64);
        assert_ne!(t, new_token());
    }
}
