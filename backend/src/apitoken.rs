//! API トークンでの認証（/api/v1/ だけで使う）。
//!
//! - トークンは `brk_` ＋ 256bit のランダム値。作ったときに一度だけ見せ、DB には SHA-256 だけを保存する
//! - `Authorization: Bearer <トークン>` で送る。Cookie は見ない（CSRF の心配が無いので、CSRF のヘッダーも求めない）。
//!   Cookie のセッションとトークンを両方付けた要求は断る（どちらの権限で動いたかを曖昧にしない）
//! - 権限は「そのユーザーの権限」と「トークンの権限（read / write）」の両方を満たす範囲。
//!   read のトークンは GET だけ。/api/v1/ には管理画面の API が無いので、管理者のトークンでも管理の操作はできない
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
};

pub const PREFIX: &str = "brk_";
pub const READ: &str = "read";
pub const WRITE: &str = "write";
pub const SCOPES: &[&str] = &[READ, WRITE];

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

/// 認証に失敗した回数の制限（IP ごとに API_AUTH_FAIL_LIMIT 回／15分。既定 20）。
/// 超えたら、正しいトークンでもその IP からはしばらく 429 にする（総当たりを遅くする）
fn failures() -> &'static WindowLimiter {
    static L: OnceLock<WindowLimiter> = OnceLock::new();
    L.get_or_init(|| WindowLimiter::new(env_u32("API_AUTH_FAIL_LIMIT", 20), Duration::from_secs(15 * 60)))
}

/// トークンで認証した要求
pub struct TokenUser {
    pub user: user::Model,
    pub token: api_token::Model,
}

impl FromRequestParts<AppState> for TokenUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> AppResult<Self> {
        let ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| client_ip(*addr, &parts.headers, state.trust_proxy))
            .unwrap_or_default();
        let fail_key = format!("ip:{ip}");
        if !failures().check(&fail_key) {
            return Err(AppError::TooManyRequests);
        }
        if CookieJar::from_headers(&parts.headers).get(SESSION_COOKIE).is_some() {
            return Err(AppError::BadRequest(
                "/api/v1/ はトークンで使います。ログインの Cookie を一緒に送らないでください".into(),
            ));
        }
        let Some(auth) = parts.headers.get(header::AUTHORIZATION) else {
            return Err(AppError::InvalidToken);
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
        let now = Utc::now();
        // 無い・失効した・期限切れは、どれも同じ 401（どれだったかを知らせない）
        let Some(tok) = found.filter(|t| t.revoked_at.is_none() && t.expires_at.is_none_or(|e| e > now)) else {
            failures().hit(&fail_key);
            return Err(AppError::InvalidToken);
        };
        let Some(u) = user::Entity::find_by_id(tok.user_id).one(&state.db).await? else {
            failures().hit(&fail_key);
            return Err(AppError::InvalidToken);
        };
        if !per_token().allow(&tok.id.to_string()) {
            return Err(AppError::TooManyRequests);
        }
        if !matches!(parts.method, Method::GET | Method::HEAD) && tok.scope != WRITE {
            return Err(AppError::Forbidden);
        }
        if tok.last_used_at.is_none_or(|t| now - t >= TOUCH_INTERVAL) {
            let mut am: api_token::ActiveModel = tok.clone().into();
            am.last_used_at = Set(Some(now));
            am.update(&state.db).await?;
        }
        Ok(TokenUser { user: u, token: tok })
    }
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
