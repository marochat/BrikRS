//! 子の BrikRS：「親の管理者でログイン」（ROADMAP 段階7-2）。
//!
//! 親の BrikRS（OAuth の認可サーバー、7-1）のクライアントになり、親の管理者を子の管理者としてログインさせる。
//! 共有するのは管理者だけで、親の普通のユーザーはここからは入れない。
//!
//! - 設定：PARENT_URL（親の PUBLIC_URL）・PARENT_CLIENT_ID・PARENT_CLIENT_SECRET と、子の PUBLIC_URL（戻り先を作る）。
//!   どれかが無ければこの機能は出ない。親は https（http は localhost・127.0.0.1 だけ。開発・テスト用）
//! - 流れ：/auth/parent/login → 親の /oauth/authorize（認可コード＋PKCE、scope identity）→ /auth/parent/callback →
//!   コードをトークンに替え、親の /api/v1/me で管理者か確かめる → 子の users に作る・結びつける → 子のセッション
//! - state はブラウザの Cookie（このパスだけ、10分）とサーバーのメモリの両方に持ち、一致したときだけ続ける（ログインの CSRF 対策）
//! - 結びつけは親のユーザー id（users.parent_id）。ユーザー名では結びつけない（子に同じ名前のユーザーがいたら、名前を変えて作る）。
//!   親から来たユーザーはパスワードを持たない（NO_PASSWORD）。表示名・アイコンは親から写し、子では変えられない
//! - 確かめ直し：親のリフレッシュトークン（identity だけ）を保存し、PARENT_CHECK_SECS（既定 900 秒）ごとに親で確かめる。
//!   管理者でなくなった・トークンが使えない（失効・親でユーザーを削除）なら、子のセッションを消して管理者の権限を外す。
//!   親につながらないときは今の状態のまま。ただし最後に確かめてから 24 時間を超えたら、セッションを消す（もう一度ログインが要る）

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, OnceLock},
    time::{Duration as StdDuration, Instant},
};

use axum::{
    Router,
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use base64::Engine;
use chrono::{Duration, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    AppState,
    api::{avatar, monitor::record_login, session::new_session, users::validate_username},
    auth::{self, constant_time_eq, random_token, sha256_hex},
    entity::{session, user},
};

const STATE_COOKIE: &str = "brikrs_parent_state";
const CALLBACK_PATH: &str = "/auth/parent/callback";
/// ログインを始めてから戻ってくるまでの時間の上限
const STATE_TTL: StdDuration = StdDuration::from_secs(10 * 60);
/// メモリに持つ、ログインの途中の数の上限
const MAX_PENDING: usize = 1000;
/// 親につながらないまま、この時間を超えたら子のセッションを消す
const GRACE: Duration = Duration::hours(24);
const TIMEOUT: StdDuration = StdDuration::from_secs(10);
/// 写すアイコンの大きさの上限（親は 128px の JPEG を返す）
const MAX_AVATAR_BYTES: usize = 256 * 1024;

// ---------- 設定 ----------

pub struct Config {
    /// 親の issuer（PARENT_URL の末尾の / を除いたもの）
    issuer: String,
    host: String,
    client_id: String,
    client_secret: String,
    /// 子の戻り先（PUBLIC_URL + /auth/parent/callback）
    redirect_uri: String,
    /// 確かめ直しの間隔
    check_every: Duration,
}

fn load_config() -> Result<Option<Config>, String> {
    let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let (Some(url), Some(client_id), Some(client_secret)) =
        (var("PARENT_URL"), var("PARENT_CLIENT_ID"), var("PARENT_CLIENT_SECRET"))
    else {
        return Ok(None);
    };
    let parent = url::Url::parse(&url).map_err(|_| "PARENT_URL を URL として読めません".to_string())?;
    let host = parent.host_str().ok_or("PARENT_URL にホスト名がありません")?.to_string();
    let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]");
    match parent.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err("PARENT_URL は https にしてください（http は localhost だけ）".into()),
    }
    let public = var("PUBLIC_URL").ok_or("子の PUBLIC_URL が無いので、親の戻り先を作れません")?;
    let check_secs: i64 = var("PARENT_CHECK_SECS").and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(900);
    Ok(Some(Config {
        issuer: parent.as_str().trim_end_matches('/').to_string(),
        host,
        client_id,
        client_secret,
        redirect_uri: format!("{}{CALLBACK_PATH}", public.trim_end_matches('/')),
        check_every: Duration::seconds(check_secs),
    }))
}

pub fn config() -> Option<&'static Config> {
    static C: OnceLock<Option<Config>> = OnceLock::new();
    C.get_or_init(|| load_config().unwrap_or_else(|e| {
        tracing::warn!("親の管理者でのログイン：{e}（この機能は使いません）");
        None
    }))
    .as_ref()
}

pub fn log_config() {
    if let Some(c) = config() {
        tracing::info!("親の管理者でのログイン：有効（親 {}、戻り先 {}）", c.issuer, c.redirect_uri);
    }
}

/// サイト設定（/api/site）に足す、ログイン画面のボタンの内容。使えなければ None
pub fn public_info() -> Option<Value> {
    config().map(|c| json!({ "host": c.host, "url": c.issuer }))
}

// ---------- 親との通信 ----------

fn http() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .tls_backend_preconfigured((*crate::ogp::tls_config()).clone())
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(TIMEOUT)
                .user_agent(concat!("BrikRS/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("reqwest クライアントの構築")
        })
        .clone()
}

/// 親とのやり取りの失敗
#[derive(Debug)]
enum ParentError {
    /// 親が断った（コード・トークンが使えない、失効、ユーザーがいない）。今の状態を信じない
    Rejected(String),
    /// 親につながらない・親のエラー（5xx）。今の状態のまま待つ
    Unavailable(String),
}

struct Tokens {
    access: String,
    refresh: String,
}

/// 親が返す本人の情報（/api/v1/me）
#[derive(Deserialize)]
struct ParentMe {
    id: i32,
    username: String,
    display_name: String,
    is_admin: bool,
    avatar_url: Option<String>,
}

async fn read_json(res: reqwest::Response) -> Result<Value, ParentError> {
    let status = res.status();
    let body = res.bytes().await.map_err(|e| ParentError::Unavailable(e.to_string()))?;
    if status.is_server_error() {
        return Err(ParentError::Unavailable(format!("親が {status} を返しました")));
    }
    let v: Value = serde_json::from_slice(&body).map_err(|_| ParentError::Unavailable("親の応答を読めません".into()))?;
    if !status.is_success() {
        let why = v["error"].as_str().or(v["message"].as_str()).unwrap_or("").to_string();
        return Err(ParentError::Rejected(format!("{status} {why}")));
    }
    Ok(v)
}

/// /oauth/token（client_secret_basic）
async fn token(c: &Config, form: &[(&str, &str)]) -> Result<Tokens, ParentError> {
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
    let res = http()
        .post(format!("{}/oauth/token", c.issuer))
        .basic_auth(&c.client_id, Some(&c.client_secret))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| ParentError::Unavailable(e.to_string()))?;
    let v = read_json(res).await?;
    match (v["access_token"].as_str(), v["refresh_token"].as_str()) {
        (Some(a), Some(r)) => Ok(Tokens { access: a.to_string(), refresh: r.to_string() }),
        _ => Err(ParentError::Unavailable("親の応答にトークンがありません".into())),
    }
}

async fn fetch_me(c: &Config, access: &str) -> Result<ParentMe, ParentError> {
    let res = http()
        .get(format!("{}/api/v1/me", c.issuer))
        .bearer_auth(access)
        .send()
        .await
        .map_err(|e| ParentError::Unavailable(e.to_string()))?;
    serde_json::from_value(read_json(res).await?).map_err(|_| ParentError::Unavailable("親の /api/v1/me を読めません".into()))
}

/// 親のアイコンを取ってきて data URL にする。親の /avatars/ の画像だけを取る（ほかの URL は取らない）
async fn fetch_avatar(c: &Config, url: &str) -> Option<String> {
    if !url.starts_with(&format!("{}/avatars/", c.issuer)) {
        return None;
    }
    let res = http().get(url).send().await.ok()?.error_for_status().ok()?;
    let bytes = res.bytes().await.ok()?;
    if bytes.len() > MAX_AVATAR_BYTES {
        return None;
    }
    let data = format!(
        "{}{}",
        brikrs_core::avatar::DATA_URL_PREFIX,
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    );
    // 中身の検査は保存のとき（avatar::save）
    Some(data)
}

// ---------- 子のユーザー ----------

/// 親の情報を写す（表示名・管理者・リフレッシュトークン・確かめた日時、アイコンは変わったときだけ）
async fn sync_user(db: &DatabaseConnection, c: &Config, u: user::Model, me: &ParentMe, refresh: &str) -> anyhow::Result<user::Model> {
    let avatar_changed = u.parent_avatar != me.avatar_url;
    let mut am: user::ActiveModel = u.into();
    am.display_name = Set(display_name_of(me));
    am.is_admin = Set(true);
    am.parent_refresh = Set(Some(refresh.to_string()));
    am.parent_checked_at = Set(Some(Utc::now()));
    let mut u = am.update(db).await?;
    if avatar_changed {
        let data = match &me.avatar_url {
            Some(url) => fetch_avatar(c, url).await,
            None => None,
        };
        // 取れなかったときは前のアイコンのまま（次の確かめ直しでもう一度取る）
        if data.is_some() || me.avatar_url.is_none() {
            match avatar::save(db, u.clone(), data).await {
                Ok(saved) => {
                    let mut am: user::ActiveModel = saved.into();
                    am.parent_avatar = Set(me.avatar_url.clone());
                    u = am.update(db).await?;
                }
                Err(e) => tracing::warn!(username = %u.username, "parent: avatar not copied: {e:?}"),
            }
        }
    }
    Ok(u)
}

fn display_name_of(me: &ParentMe) -> String {
    let n = me.display_name.trim();
    if n.is_empty() { me.username.clone() } else { n.chars().take(128).collect() }
}

/// 子で使えるユーザー名：親の名前がそのまま使えなければ、-parent、-parent2… を付ける
async fn free_username(db: &DatabaseConnection, base: &str) -> anyhow::Result<String> {
    let base: String = base.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')).take(50).collect();
    let base = if base.is_empty() { "parent".to_string() } else { base };
    for i in 0..100 {
        let name = match i {
            0 => base.clone(),
            1 => format!("{base}-parent"),
            n => format!("{base}-parent{n}"),
        };
        if validate_username(&name).is_err() {
            continue;
        }
        let taken = user::Entity::find().filter(user::Column::Username.eq(&name)).one(db).await?.is_some();
        if !taken {
            return Ok(name);
        }
    }
    anyhow::bail!("使えるユーザー名が見つかりません")
}

/// 親の管理者を、子のユーザーとして作る・結びつける
async fn upsert(db: &DatabaseConnection, c: &Config, me: &ParentMe, refresh: &str) -> anyhow::Result<user::Model> {
    let found = user::Entity::find().filter(user::Column::ParentId.eq(me.id)).one(db).await?;
    let u = match found {
        Some(u) => u,
        None => {
            let username = free_username(db, &me.username).await?;
            let u = user::ActiveModel {
                username: Set(username),
                display_name: Set(display_name_of(me)),
                password_hash: Set(auth::NO_PASSWORD.to_string()),
                is_admin: Set(true),
                created_at: Set(Utc::now()),
                parent_id: Set(Some(me.id)),
                ..Default::default()
            }
            .insert(db)
            .await?;
            tracing::info!(username = %u.username, parent_user = me.id, "parent: user created");
            u
        }
    };
    sync_user(db, c, u, me, refresh).await
}

/// 親で管理者でなくなった・トークンが使えない：子のセッションを消し、管理者の権限とトークンを外す
async fn revoke(db: &DatabaseConnection, u: user::Model, why: &str) -> anyhow::Result<()> {
    session::Entity::delete_many().filter(session::Column::UserId.eq(u.id)).exec(db).await?;
    tracing::warn!(username = %u.username, "parent: admin revoked ({why})");
    let mut am: user::ActiveModel = u.into();
    am.is_admin = Set(false);
    am.parent_refresh = Set(None);
    am.update(db).await?;
    Ok(())
}

// ---------- ログインの流れ ----------

struct Pending {
    verifier: String,
    next: String,
    expires: Instant,
}

fn pending() -> &'static Mutex<HashMap<String, Pending>> {
    static P: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    P.get_or_init(Mutex::default)
}

fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// 戻った後の移り先：このサイトの中のパスだけ（//evil.example や、タブ・改行を混ぜたものは / にする）
fn safe_next(next: Option<&str>) -> String {
    let base = url::Url::parse("http://x.invalid/").expect("固定の URL");
    next.and_then(|n| n.starts_with('/').then(|| base.join(n).ok()).flatten())
        .filter(|u| u.host_str() == Some("x.invalid"))
        .map(|u| {
            let mut s = u.path().to_string();
            if let Some(q) = u.query() {
                s.push('?');
                s.push_str(q);
            }
            if let Some(f) = u.fragment() {
                s.push('#');
                s.push_str(f);
            }
            s
        })
        .unwrap_or_else(|| "/".into())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/parent/login", get(login))
        .route(CALLBACK_PATH, get(callback))
}

#[derive(Deserialize)]
struct LoginQuery {
    next: Option<String>,
}

fn state_cookie(st: &AppState, value: String, max_age: StdDuration) -> Cookie<'static> {
    Cookie::build((STATE_COOKIE, value))
        .http_only(true)
        // 親から戻ってくるのはトップレベルの GET なので Lax で届く
        .same_site(SameSite::Lax)
        .secure(st.cookie_secure)
        .path("/auth/parent")
        .max_age(cookie::time::Duration::seconds(max_age.as_secs() as i64))
        .build()
}

/// 親の /oauth/authorize へ移る
async fn login(State(st): State<AppState>, jar: CookieJar, Query(q): Query<LoginQuery>) -> Response {
    let Some(c) = config() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let state = random_token();
    let verifier = random_token();
    {
        let mut map = pending().lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        map.retain(|_, p| p.expires > now);
        if map.len() >= MAX_PENDING {
            return Redirect::to("/login?parent_error=busy").into_response();
        }
        map.insert(sha256_hex(&state), Pending { verifier: verifier.clone(), next: safe_next(q.next.as_deref()), expires: now + STATE_TTL });
    }
    let mut url = url::Url::parse(&format!("{}/oauth/authorize", c.issuer)).expect("issuer は検査済み");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &c.client_id)
        .append_pair("redirect_uri", &c.redirect_uri)
        .append_pair("scope", "identity")
        .append_pair("state", &state)
        .append_pair("code_challenge", &s256(&verifier))
        .append_pair("code_challenge_method", "S256");
    (jar.add(state_cookie(&st, state, STATE_TTL)), Redirect::to(url.as_str())).into_response()
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    iss: Option<String>,
}

/// 親から戻ってきた：確かめてログインさせる。失敗はログイン画面に理由の短い印を付けて戻す
async fn callback(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let Some(c) = config() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let ip = auth::client_ip(addr, &headers, st.trust_proxy);
    let sent = jar.get(STATE_COOKIE).map(|k| k.value().to_string());
    let jar = jar.remove(Cookie::build(STATE_COOKIE).path("/auth/parent"));
    let fail = |jar: CookieJar, why: &'static str| (jar, Redirect::to(&format!("/login?parent_error={why}"))).into_response();

    // state：Cookie とクエリが同じで、このサーバーが出したもの（1回だけ）
    let state = q.state.unwrap_or_default();
    let ok_cookie = sent.is_some_and(|s| constant_time_eq(s.as_bytes(), state.as_bytes()));
    let p = pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&sha256_hex(&state));
    let Some(p) = p.filter(|p| ok_cookie && p.expires > Instant::now()) else {
        return fail(jar, "state");
    };
    if q.error.is_some() {
        return fail(jar, "denied");
    }
    // iss（RFC 9207）：付いていれば、設定した親と同じ
    if q.iss.as_deref().is_some_and(|i| i.trim_end_matches('/') != c.issuer) {
        tracing::warn!("parent: iss mismatch");
        return fail(jar, "failed");
    }
    let Some(code) = q.code else {
        return fail(jar, "failed");
    };
    let tokens = match token(
        c,
        &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &c.redirect_uri), ("code_verifier", &p.verifier)],
    )
    .await
    {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("parent: code exchange failed: {e:?}");
            return fail(jar, "failed");
        }
    };
    let me = match fetch_me(c, &tokens.access).await {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!("parent: /api/v1/me failed: {e:?}");
            return fail(jar, "failed");
        }
    };
    if !me.is_admin {
        record_login(&st.db, &me.username, &ip, &headers, "parent", false).await;
        // 前に管理者として来ていた人なら、子でも管理者でなくする
        if let Ok(Some(u)) = user::Entity::find().filter(user::Column::ParentId.eq(me.id)).one(&st.db).await
            && u.is_admin
        {
            let _ = revoke(&st.db, u, "not admin at login").await;
        }
        return fail(jar, "not_admin");
    }
    let u = match upsert(&st.db, c, &me, &tokens.refresh).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!("parent: user sync failed: {e:?}");
            return fail(jar, "failed");
        }
    };
    let cookie = match new_session(&st, &u).await {
        Ok((cookie, _)) => cookie,
        Err(e) => {
            tracing::error!("parent: session failed: {e:?}");
            return fail(jar, "failed");
        }
    };
    record_login(&st.db, &u.username, &ip, &headers, "parent", true).await;
    tracing::info!(%ip, username = %u.username, "login (parent)");
    (jar.add(cookie), Redirect::to(&p.next)).into_response()
}

// ---------- 確かめ直し ----------

/// 親から来たユーザーを、PARENT_CHECK_SECS ごとに親で確かめ直す（設定が無ければ何もしない）
pub fn spawn(db: DatabaseConnection) {
    let Some(c) = config() else { return };
    let tick = StdDuration::from_secs((c.check_every.num_seconds() as u64 / 3).clamp(1, 60));
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(tick).await;
            if let Err(e) = check_all(&db, c).await {
                tracing::warn!("parent: check failed: {e:?}");
            }
        }
    });
}

async fn check_all(db: &DatabaseConnection, c: &Config) -> anyhow::Result<()> {
    let due = Utc::now() - c.check_every;
    let users = user::Entity::find()
        .filter(user::Column::ParentId.is_not_null())
        .filter(user::Column::ParentRefresh.is_not_null())
        .all(db)
        .await?;
    for u in users.into_iter().filter(|u| u.parent_checked_at.is_none_or(|t| t < due)) {
        check_one(db, c, u).await?;
    }
    Ok(())
}

async fn check_one(db: &DatabaseConnection, c: &Config, u: user::Model) -> anyhow::Result<()> {
    let Some(rt) = u.parent_refresh.clone() else { return Ok(()) };
    let result = match token(c, &[("grant_type", "refresh_token"), ("refresh_token", &rt)]).await {
        Ok(t) => {
            // リフレッシュトークンは使うたびに作り直されるので、すぐに保存する（/me が失敗しても次に使えるように）
            let mut am: user::ActiveModel = u.clone().into();
            am.parent_refresh = Set(Some(t.refresh.clone()));
            let u2 = am.update(db).await?;
            fetch_me(c, &t.access).await.map(|me| (u2, me, t.refresh))
        }
        Err(e) => Err(e),
    };
    match result {
        Ok((u, me, refresh)) if me.is_admin && Some(me.id) == u.parent_id => {
            sync_user(db, c, u, &me, &refresh).await?;
        }
        Ok((u, _, _)) => revoke(db, u, "not admin").await?,
        Err(ParentError::Rejected(why)) => revoke(db, u, &why).await?,
        Err(ParentError::Unavailable(why)) => {
            tracing::warn!(username = %u.username, "parent: unreachable ({why})");
            if u.parent_checked_at.is_none_or(|t| t < Utc::now() - GRACE) {
                let n = session::Entity::delete_many().filter(session::Column::UserId.eq(u.id)).exec(db).await?;
                if n.rows_affected > 0 {
                    tracing::warn!(username = %u.username, "parent: sessions removed (not confirmed for 24h)");
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_stays_on_this_site() {
        assert_eq!(safe_next(Some("/p/12?x=1#h")), "/p/12?x=1#h");
        assert_eq!(safe_next(Some("/admin")), "/admin");
        assert_eq!(safe_next(None), "/");
        assert_eq!(safe_next(Some("//evil.example/x")), "/");
        assert_eq!(safe_next(Some("/\t/evil.example")), "/");
        assert_eq!(safe_next(Some("/\\evil.example")), "/");
        assert_eq!(safe_next(Some("https://evil.example/")), "/");
        assert_eq!(safe_next(Some("p/12")), "/");
    }
}
