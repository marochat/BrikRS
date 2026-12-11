use axum::{
    Json,
    extract::{Path, State},
};
use chrono::Utc;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::Deserialize;
use serde_json::{Value, json};

use super::PublicUser;
use crate::{
    AppState,
    auth::{self, AdminUser},
    entity::{session, user},
    error::{AppError, AppResult},
};

pub async fn list(
    State(st): State<AppState>,
    AdminUser(_): AdminUser,
) -> AppResult<Json<Vec<PublicUser>>> {
    let users = user::Entity::find()
        .order_by_asc(user::Column::Id)
        .all(&st.db)
        .await?;
    Ok(Json(users.into_iter().map(PublicUser::from).collect()))
}

pub fn validate_username(name: &str) -> AppResult<()> {
    let ok = (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if ok {
        Ok(())
    } else {
        Err(AppError::BadRequest(
            "ユーザー名は英数字と _ - . の64文字以内にしてください".into(),
        ))
    }
}

/// 親の BrikRS から来たユーザーの表示名・アイコン・パスワード・2段階認証・管理者かどうかは、親が正本（子では変えない）
pub(crate) fn refuse_parent(u: &user::Model) -> AppResult<()> {
    if u.is_from_parent() {
        return Err(AppError::BadRequest(
            "親のサイトから来たユーザーです。表示名・アイコン・パスワード・2段階認証・管理者の権限は、親のサイトで変えてください".into(),
        ));
    }
    Ok(())
}

/// 親のサイトから来たユーザーはこのサイトのパスワードを持たないので、パスワードの要る操作（トークンの作成・接続の許可）はできない
pub(crate) fn refuse_parent_password(u: &user::Model) -> AppResult<()> {
    if u.is_from_parent() {
        return Err(AppError::BadRequest(
            "親のサイトから来たユーザーは、このサイトのパスワードを持たないため、この操作はできません".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_display_name(name: &str) -> AppResult<()> {
    if name.trim().is_empty() || name.chars().count() > 128 {
        return Err(AppError::BadRequest(
            "表示名は1〜128文字にしてください".into(),
        ));
    }
    Ok(())
}

pub async fn find_user(
    db: &sea_orm::DatabaseConnection,
    username: &str,
) -> AppResult<Option<user::Model>> {
    Ok(user::Entity::find()
        .filter(user::Column::Username.eq(username))
        .one(db)
        .await?)
}

/// ユーザー作成。CLI からも使う。password が None なら API 専用ユーザー（パスワードでログインできない）
pub async fn create_user(
    db: &sea_orm::DatabaseConnection,
    username: &str,
    display_name: &str,
    password: Option<String>,
    is_admin: bool,
) -> AppResult<user::Model> {
    insert_user(db, username, display_name, password, is_admin, None).await
}

/// サインアップの申し込み：承認待ちのユーザーを作る（承認待ちでない時間を作らないよう、1回の INSERT で）
pub(crate) async fn create_pending_user(
    db: &sea_orm::DatabaseConnection,
    username: &str,
    display_name: &str,
    password: String,
    note: Option<String>,
) -> AppResult<user::Model> {
    insert_user(db, username, display_name, Some(password), false, Some(note)).await
}

/// pending が Some なら承認待ち（中身は申し込みのひとこと）
async fn insert_user(
    db: &sea_orm::DatabaseConnection,
    username: &str,
    display_name: &str,
    password: Option<String>,
    is_admin: bool,
    pending: Option<Option<String>>,
) -> AppResult<user::Model> {
    validate_username(username)?;
    validate_display_name(display_name)?;
    if password.is_none() && is_admin {
        return Err(AppError::BadRequest(ADMIN_NEEDS_PASSWORD.into()));
    }
    if let Some(pw) = &password {
        auth::validate_password_strength(pw)?;
    }
    let exists = user::Entity::find()
        .filter(user::Column::Username.eq(username))
        .one(db)
        .await?
        .is_some();
    if exists {
        return Err(AppError::BadRequest(
            "そのユーザー名は既に使われています".into(),
        ));
    }
    let hash = match password {
        Some(pw) => auth::hash_password(pw).await?,
        None => auth::NO_PASSWORD.to_string(),
    };
    Ok(user::ActiveModel {
        username: Set(username.to_string()),
        display_name: Set(display_name.trim().to_string()),
        password_hash: Set(hash),
        is_admin: Set(is_admin),
        created_at: Set(Utc::now()),
        is_pending: Set(pending.is_some()),
        signup_note: Set(pending.flatten()),
        ..Default::default()
    }
    .insert(db)
    .await?)
}

#[derive(Deserialize)]
pub struct CreateReq {
    username: String,
    display_name: String,
    /// 初期パスワード。api_only なら要らない
    #[serde(default)]
    password: String,
    #[serde(default)]
    is_admin: bool,
    /// パスワードでログインできない、API トークンだけで使うユーザーにする（トークンは管理画面で作る）
    #[serde(default)]
    api_only: bool,
}

/// API 専用ユーザーを管理者にしない（トークンが漏れたときに、他の人の下書き・非公開のページまで読まれないように）
const ADMIN_NEEDS_PASSWORD: &str = "API 専用ユーザーは管理者にできません";

pub async fn create(
    State(st): State<AppState>,
    AdminUser(_): AdminUser,
    Json(req): Json<CreateReq>,
) -> AppResult<Json<PublicUser>> {
    let u = create_user(
        &st.db,
        &req.username,
        &req.display_name,
        (!req.api_only).then_some(req.password),
        req.is_admin,
    )
    .await?;
    Ok(Json(u.into()))
}

#[derive(Deserialize)]
pub struct UpdateReq {
    display_name: Option<String>,
    is_admin: Option<bool>,
    /// 管理者によるパスワード再設定
    password: Option<String>,
    /// 認証アプリを失くした人の2段階認証を解除する
    #[serde(default)]
    reset_totp: bool,
    /// パスワードでのログインを無効にし、API 専用ユーザーにする（ログイン中の端末はログアウト、2段階認証も解除）。
    /// 戻すときは password で新しいパスワードを設定する
    #[serde(default)]
    disable_password: bool,
    /// サインアップの申し込みを承認する（承認待ちのユーザーにできるのは、承認と削除＝却下だけ）
    #[serde(default)]
    approve: bool,
}

pub async fn update(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    Path(id): Path<i32>,
    Json(req): Json<UpdateReq>,
) -> AppResult<Json<PublicUser>> {
    let u = user::Entity::find_by_id(id)
        .one(&st.db)
        .await?
        .ok_or(AppError::NotFound)?;
    // 親から来たユーザーは、ここでは削除だけ（変えるのは親で）
    refuse_parent(&u)?;
    if u.is_pending {
        if !req.approve {
            return Err(AppError::BadRequest(
                "承認待ちのユーザーです。先に承認するか、削除（却下）してください".into(),
            ));
        }
        let mut am: user::ActiveModel = u.into();
        am.is_pending = Set(false);
        am.signup_note = Set(None);
        let u = am.update(&st.db).await?;
        tracing::info!(username = %u.username, by = %me.user.username, "signup approved");
        return Ok(Json(u.into()));
    }
    if req.approve {
        return Err(AppError::BadRequest("承認待ちのユーザーではありません".into()));
    }
    if req.disable_password && req.password.is_some() {
        return Err(AppError::BadRequest("パスワードの設定と無効化は一緒にできません".into()));
    }
    // 変更後に管理者で、かつパスワードが無い組み合わせは断る
    let will_be_admin = req.is_admin.unwrap_or(u.is_admin);
    let will_be_api_only = req.disable_password || (u.api_only() && req.password.is_none());
    if will_be_admin && will_be_api_only {
        return Err(AppError::BadRequest(if req.disable_password {
            "管理者のパスワードは無効にできません（先に管理者の権限を外してください）".into()
        } else {
            ADMIN_NEEDS_PASSWORD.into()
        }));
    }
    let mut am: user::ActiveModel = u.into();
    if let Some(name) = req.display_name {
        let name = crate::guest::clean_name(&name);
        validate_display_name(&name)?;
        am.display_name = Set(name);
    }
    if let Some(admin) = req.is_admin {
        if id == me.user.id && !admin {
            return Err(AppError::BadRequest(
                "自分自身の管理者権限は外せません".into(),
            ));
        }
        am.is_admin = Set(admin);
    }
    if req.reset_totp && id == me.user.id {
        return Err(AppError::BadRequest(
            "自分の2段階認証は「アカウント」から解除してください".into(),
        ));
    }
    let reset_password = req.password.is_some() || req.disable_password;
    if let Some(pw) = req.password {
        auth::validate_password_strength(&pw)?;
        am.password_hash = Set(auth::hash_password(pw).await?);
    }
    if req.disable_password {
        am.password_hash = Set(auth::NO_PASSWORD.to_string());
    }
    let u = am.update(&st.db).await?;
    if req.disable_password {
        // ログインしないので2段階認証も要らない（残すと、パスワードを戻したときに古い認証アプリが要る）
        super::totp::clear_totp(&st.db, id).await?;
        tracing::info!(username = %u.username, by = %me.user.username, "password disabled (api only)");
    }
    if req.reset_totp {
        super::totp::clear_totp(&st.db, id).await?;
        tracing::info!(username = %u.username, by = %me.user.username, "totp reset by admin");
    }
    let u = user::Entity::find_by_id(id)
        .one(&st.db)
        .await?
        .ok_or(AppError::NotFound)?;
    if reset_password || req.reset_totp {
        session::Entity::delete_many()
            .filter(session::Column::UserId.eq(id))
            .exec(&st.db)
            .await?;
    }
    Ok(Json(u.into()))
}

pub async fn delete(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    Path(id): Path<i32>,
) -> AppResult<Json<Value>> {
    if id == me.user.id {
        return Err(AppError::BadRequest("自分自身は削除できません".into()));
    }
    let res = user::Entity::delete_by_id(id).exec(&st.db).await?;
    if res.rows_affected == 0 {
        return Err(AppError::NotFound);
    }
    Ok(Json(json!({ "ok": true })))
}
