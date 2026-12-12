use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post, put},
};
use serde::Serialize;

use crate::{AppState, entity::user};

pub(crate) mod avatar;
mod bookmark;
mod comments;
mod gist;
mod groups;
pub(crate) mod interactions;
pub(crate) mod pages;
mod revisions;
pub(crate) mod search;
pub(crate) mod monitor;
pub(crate) mod session;
pub(crate) mod site;
mod signup;
mod snippets;
mod tokens;
mod tweet;
pub(crate) mod totp;
pub(crate) mod trash;
pub(crate) mod uploads;
pub(crate) mod users;
mod v1;
mod oauth;

pub use pages::backfill_index;
pub use users::{create_user, find_user};

/// 2段階認証の解除と、そのユーザーの全セッションの削除（CLI 用）
pub async fn clear_totp(db: &sea_orm::DatabaseConnection, user_id: i32) -> crate::error::AppResult<()> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    totp::clear_totp(db, user_id).await?;
    crate::entity::session::Entity::delete_many()
        .filter(crate::entity::session::Column::UserId.eq(user_id))
        .exec(db)
        .await?;
    Ok(())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/me", get(session::me))
        .route("/me/password", post(session::change_password))
        .route("/me/theme", put(session::set_theme))
        .route("/me/display-name", put(session::set_display_name))
        .route("/me/avatar", put(avatar::set_mine))
        .route("/login", post(session::login))
        .route("/login/totp", post(session::login_totp))
        .route("/signup", post(signup::create))
        .route("/signup-token", get(signup::form_token))
        .route("/me/totp", get(totp::status))
        .route("/me/totp/setup", post(totp::setup))
        .route("/me/totp/enable", post(totp::enable))
        .route("/me/totp/disable", post(totp::disable))
        .route("/me/totp/recovery-codes", post(totp::regenerate_recovery))
        .route("/logout", post(session::logout))
        .route("/me/tokens", get(tokens::list).post(tokens::create))
        .route("/me/tokens/{id}", axum::routing::delete(tokens::revoke))
        .nest("/v1", v1_router())
        .route("/pages", get(pages::list).post(pages::create))
        .route(
            "/pages/{id}",
            get(pages::get_one).put(pages::update).delete(pages::delete),
        )
        .route("/pages/{id}/move", put(pages::move_page))
        .route("/pages/{id}/backlinks", get(pages::backlinks))
        .route("/pages/{id}/settings", put(pages::update_settings))
        .route("/pages/{id}/posts", get(pages::posts))
        .route("/pages/{id}/threads", get(pages::threads))
        .route("/pages/{id}/archive", get(pages::archive))
        .route("/pages/{id}/seen", put(pages::mark_seen))
        .route("/pages/{id}/thread", get(pages::thread))
        .route("/pages/{id}/replies", get(pages::replies))
        .route("/pages/{id}/rows", get(pages::rows))
        .route("/pages/{id}/comments", get(comments::list).post(comments::create))
        .route(
            "/pages/{id}/reactions/{kind}",
            put(interactions::add).delete(interactions::remove),
        )
        .route("/comment-token", get(comments::form_token))
        .route("/comments/mine", post(comments::mine))
        .route("/comments/{id}", axum::routing::delete(comments::admin_delete))
        .route("/comments/{id}/mine", axum::routing::delete(comments::delete_mine))
        .route("/comments/{id}/approve", post(comments::approve))
        .route("/comments/{id}/reply", post(comments::reply))
        .route("/admin/comments", get(comments::admin_list))
        .route("/admin/comments/count", get(comments::admin_count))
        .route("/admin/comments/bulk", post(comments::bulk))
        .route("/recent", get(pages::recent))
        .route("/recent/timelines", get(pages::timeline_activity))
        .route("/threads", get(pages::all_threads))
        .route("/timelines/unread", get(pages::timeline_unread))
        .route("/pageview", post(monitor::pageview))
        .route("/admin/access", get(monitor::access_summary))
        .route("/admin/logins", get(monitor::login_summary))
        .route("/admin/security", get(monitor::security_summary))
        .route("/site", get(site::get).put(site::update))
        .route("/pages/{id}/revisions", get(revisions::list))
        .route("/revisions/{id}", get(revisions::get_one))
        .route("/revisions/{id}/restore", post(revisions::restore))
        .route("/search", get(search::search))
        .route("/bookmark", post(bookmark::create))
        .route("/gist", post(gist::create))
        .route("/tweet", post(tweet::create))
        .route("/snippets", get(snippets::list).post(snippets::create))
        .route("/snippets/{id}", put(snippets::update).delete(snippets::delete))
        .route("/trash", get(trash::list).delete(trash::empty))
        .route("/trash/{id}", axum::routing::delete(trash::delete))
        .route("/trash/{id}/restore", post(trash::restore))
        .route(
            "/uploads",
            // multipart の区切り分を見込んで上限より少し大きくする
            post(uploads::upload).layer(DefaultBodyLimit::max(uploads::MAX_UPLOAD_BYTES + 64 * 1024)),
        )
        .route("/users", get(users::list).post(users::create))
        .route("/users/{id}", put(users::update).delete(users::delete))
        .route("/users/{id}/avatar", put(avatar::set_for_user))
        .route("/users/{id}/tokens", get(tokens::admin_list).post(tokens::admin_create))
        .route("/users/{id}/tokens/{token_id}", axum::routing::delete(tokens::admin_revoke))
        .route("/groups", get(groups::list).post(groups::create))
        .route("/groups/{id}", put(groups::update).delete(groups::delete))
        // OAuth の同意画面（/oauth/authorize の SPA）と、管理画面のクライアント
        .route("/oauth/authorize", get(oauth::authorize_info))
        .route("/oauth/approve", post(oauth::approve))
        .route("/oauth/deny", post(oauth::deny))
        .route("/admin/oauth-clients", get(oauth::list_clients).post(oauth::create_client))
        .route("/admin/oauth-clients/{id}", put(oauth::update_client).delete(oauth::delete_client))
}

/// API トークンで使う API（v1.rs）。Cookie では使えない。/mcp（mcp.rs）も同じプロセスの中からこれを呼ぶ
pub(crate) fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/me", get(v1::me))
        .route("/pages", get(v1::list).post(v1::create))
        .route("/pages/{id}", get(v1::get_page).put(v1::update).delete(v1::trash))
        .route("/pages/{id}/thread", get(v1::thread))
        .route("/pages/{id}/move", post(v1::move_page))
        .route("/recent", get(v1::recent))
        .route("/search", get(v1::search))
}

#[derive(Serialize)]
pub struct PublicUser {
    pub id: i32,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    pub totp_enabled: bool,
    pub theme: String,
    /// パスワードでログインできない、API トークンだけで使うユーザー
    pub api_only: bool,
    /// アイコンの URL（/avatars/<id>?v=…）。無ければ null
    pub avatar: Option<String>,
    /// 親の BrikRS から来たユーザー（表示名・アイコン・パスワード・2段階認証・管理者かどうかは親で変える）
    pub from_parent: bool,
    /// サインアップの申し込みで、管理者の承認待ち（管理画面のユーザー一覧にだけ出る。本人はログインできない）
    pub is_pending: bool,
    /// 申し込みのときの、管理者あてのひとこと
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signup_note: Option<String>,
}

impl From<user::Model> for PublicUser {
    fn from(u: user::Model) -> Self {
        let api_only = u.api_only();
        let avatar = u.avatar_url();
        let from_parent = u.is_from_parent();
        Self {
            id: u.id,
            username: u.username,
            display_name: u.display_name,
            is_admin: u.is_admin,
            totp_enabled: u.totp_secret.is_some(),
            theme: u.theme.unwrap_or_else(|| "auto".into()),
            api_only,
            avatar,
            from_parent,
            is_pending: u.is_pending,
            signup_note: u.signup_note,
        }
    }
}
