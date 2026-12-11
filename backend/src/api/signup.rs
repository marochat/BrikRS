//! サインアップ（承認制、ROADMAP 段階7-3）。
//!
//! - サイト設定の `signup` が on のときだけ受け付ける（既定は off）
//! - 申し込んだアカウントは承認待ち（users.is_pending）で入り、管理者が承認するまでログインできない。
//!   却下はアカウントの削除
//! - 送信は、ゲストコメントと同じ部品で守る：フォーム用トークン（使い捨て。画像の CAPTCHA は設定 signup_captcha、既定で付ける）・
//!   ハニーポット・IP ごとの回数制限・承認待ちの総数の上限・他のサイトからの送信を断る
//! - 表示名は、ゲストの名前と同じ検査（見えない文字・向きを変える文字を除く。ほかのユーザーと見分けの
//!   つかない名前は断る）
//! - users にメールアドレスの列は無いので、パスワードを忘れたら管理者が再設定する
//! - 受け付けたら、設定があれば管理者へメールで知らせる（mail.rs。数分ごとにまとめて1通）

use std::{net::SocketAddr, sync::OnceLock, time::Duration};

use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
};
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState, auth, captcha,
    entity::user,
    error::{AppError, AppResult},
    guest::{self, WindowLimiter, clean_name, name_is_reserved},
};

/// CAPTCHA のトークンの対象（ゲストコメントはページの id。ページの id は 1 から振るので、0 はぶつからない）
const SIGNUP_TARGET: i32 = 0;
/// 表示名の長さ（ゲストコメントの名前と同じ。あとから「アカウント」で変えるときは 128 文字まで）
const NAME_MAX_CHARS: usize = 30;
/// ひとことの長さ
pub const NOTE_MAX_CHARS: usize = 500;
const NOTE_MAX_LINES: usize = 20;
/// 承認待ちがこれだけ溜まったら、新しい申し込みを受け付けない（スパムで管理画面が埋まらないように）
const MAX_PENDING: u64 = 50;

/// フォームの読み込み（CAPTCHA の画像を作る）：IP ごとに10分で30回
fn token_limiter() -> &'static WindowLimiter {
    static L: OnceLock<WindowLimiter> = OnceLock::new();
    L.get_or_init(|| WindowLimiter::new(30, Duration::from_secs(10 * 60)))
}
/// 送信の試行（間違えたものも数える）：IP ごとに10分で10回
fn attempt_limiter() -> &'static WindowLimiter {
    static L: OnceLock<WindowLimiter> = OnceLock::new();
    L.get_or_init(|| WindowLimiter::new(10, Duration::from_secs(10 * 60)))
}
/// 受け付けた申し込み：IP ごとに1日で3件
fn daily_limiter() -> &'static WindowLimiter {
    static L: OnceLock<WindowLimiter> = OnceLock::new();
    L.get_or_init(|| WindowLimiter::new(3, Duration::from_secs(24 * 60 * 60)))
}

/// 受け付けているなら、CAPTCHA を付けるか
fn ensure_open(st: &AppState) -> AppResult<bool> {
    let s = super::site::current(st);
    if s.signup_on() {
        Ok(s.signup_captcha_on())
    } else {
        Err(AppError::BadRequest("このサイトはアカウントの申し込みを受け付けていません".into()))
    }
}

/// フォーム用トークンと CAPTCHA の画像を発行する
pub async fn form_token(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let with_captcha = ensure_open(&st)?;
    let ip = auth::client_ip(addr, &headers, st.trust_proxy);
    if !token_limiter().allow(&ip) {
        return Err(AppError::TooManyRequests);
    }
    let issued = captcha::issue(SIGNUP_TARGET, with_captcha).await?;
    Ok(Json(json!({
        "token": issued.token,
        "image": issued.image_base64.map(|b| format!("data:image/png;base64,{b}")),
        "expires_at": issued.expires_at,
    })))
}

#[derive(Deserialize)]
pub struct SignupReq {
    username: String,
    display_name: String,
    password: String,
    #[serde(default)]
    note: String,
    token: String,
    #[serde(default)]
    captcha: String,
    /// ハニーポット（画面には出さない入力欄。何か入っていれば機械による送信）
    #[serde(default)]
    website: String,
}

fn validate_note(note: &str) -> AppResult<()> {
    if note.chars().count() > NOTE_MAX_CHARS {
        return Err(AppError::BadRequest(format!("ひとことは {NOTE_MAX_CHARS} 文字までです")));
    }
    if note.lines().count() > NOTE_MAX_LINES {
        return Err(AppError::BadRequest(format!("ひとことは {NOTE_MAX_LINES} 行までです")));
    }
    Ok(())
}

/// アカウントの申し込み（承認待ちで作る）
pub async fn create(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<SignupReq>,
) -> AppResult<(StatusCode, Json<Value>)> {
    guest::check_same_origin(&headers)?;
    let with_captcha = ensure_open(&st)?;
    let ip = auth::client_ip(addr, &headers, st.trust_proxy);
    if !attempt_limiter().allow(&ip) {
        return Err(AppError::TooManyRequests);
    }
    let accepted = || (StatusCode::ACCEPTED, Json(json!({ "status": "pending" })));
    if !req.website.is_empty() {
        tracing::info!("signup from {ip}: honeypot");
        // 機械には、受け付けたように見せる
        return Ok(accepted());
    }

    // 入力の誤りではトークンを使用済みにしない（直して送り直せるように）
    let username = req.username.trim();
    super::users::validate_username(username)?;
    let display_name = clean_name(&req.display_name);
    if display_name.is_empty() {
        return Err(AppError::BadRequest("表示名を入力してください".into()));
    }
    if display_name.chars().count() > NAME_MAX_CHARS {
        return Err(AppError::BadRequest(format!("表示名は {NAME_MAX_CHARS} 文字までです")));
    }
    auth::validate_password_strength(&req.password)?;
    let note = super::comments::clean_body(&req.note);
    validate_note(&note)?;

    // ユーザー名が使われているかは、CAPTCHA を通ってから調べる（ユーザー名の有無を機械的に調べさせない）
    captcha::verify(&req.token, SIGNUP_TARGET, &req.captcha, with_captcha)
        .map_err(|r| AppError::BadRequest(r.message().into()))?;

    if !daily_limiter().check(&ip) {
        return Err(AppError::TooManyRequests);
    }
    // ユーザー名・表示名のどちらも、ほかのユーザー（承認待ちを含む）のユーザー名・表示名と見分けがつかないものは断る
    if name_is_reserved(&st, username, None).await? || name_is_reserved(&st, &display_name, None).await? {
        return Err(AppError::BadRequest(
            "そのユーザー名か表示名は使えません。別の名前にしてください（画像の文字も新しく入力してください）".into(),
        ));
    }
    let pending = user::Entity::find()
        .filter(user::Column::IsPending.eq(true))
        .count(&st.db)
        .await?;
    if pending >= MAX_PENDING {
        tracing::warn!("signup rejected: {pending} accounts are waiting for approval");
        return Err(AppError::BadRequest(
            "ただいまアカウントの申し込みを受け付けられません。時間をおいてお試しください".into(),
        ));
    }

    let note = Some(note).filter(|n| !n.is_empty());
    let u = super::users::create_pending_user(&st.db, username, &display_name, req.password, note).await?;
    daily_limiter().hit(&ip);
    tracing::info!(username = %u.username, %ip, "signup received (pending approval)");
    crate::mail::signup_received(&st);
    Ok(accepted())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_limits() {
        assert!(validate_note("").is_ok());
        assert!(validate_note(&"あ".repeat(NOTE_MAX_CHARS)).is_ok());
        assert!(validate_note(&"あ".repeat(NOTE_MAX_CHARS + 1)).is_err());
        assert!(validate_note(&"a\n".repeat(NOTE_MAX_LINES + 1)).is_err());
    }
}
