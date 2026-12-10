//! ユーザーアイコン。画像はブラウザ（wasm）で 128px の JPEG にして、data URL（埋込テキスト）で送られてくる。
//! サーバーは brikrs_core::avatar で検査してから user_avatars に保存し、/avatars/<id> で画像として配信する。
//!
//! - 自分のアイコン：「アカウント」（PUT /api/me/avatar）
//! - API 専用ユーザーのアイコン：管理画面の「ユーザー」（PUT /api/users/<id>/avatar、管理者だけ）

use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use brikrs_core::avatar;
use chrono::Utc;
use sea_orm::{ActiveModelTrait, EntityTrait, Set, TransactionTrait, sea_query::OnConflict};
use serde::Deserialize;

use super::PublicUser;
use crate::{
    AppState,
    auth::{self, AdminUser, AuthUser},
    entity::{user, user_avatar},
    error::{AppError, AppResult},
};

/// 配信の URL の ?v= に使うハッシュ（users.avatar_hash）
fn hash_of(data: &str) -> String {
    auth::sha256_hex(data)[..12].to_string()
}

#[derive(Deserialize)]
pub struct AvatarReq {
    /// data:image/jpeg;base64,…（128px）。null で削除
    avatar: Option<String>,
}

/// アイコンを保存（None なら削除）して、書き換えたユーザーを返す（親から来たユーザーのアイコンを写すときにも使う）
pub(crate) async fn save(db: &sea_orm::DatabaseConnection, u: user::Model, data: Option<String>) -> AppResult<user::Model> {
    let hash = match &data {
        Some(d) => {
            let jpeg = avatar::parse_data_url(d).map_err(|e| AppError::BadRequest(e.into()))?;
            // 保存するのは検査した JPEG から作り直した data URL（送られてきた文字列そのものは使わない）
            let data = avatar::to_data_url(&jpeg);
            let h = hash_of(&data);
            Some((data, h))
        }
        None => None,
    };
    let id = u.id;
    let txn = db.begin().await?;
    match &hash {
        Some((data, _)) => {
            user_avatar::Entity::insert(user_avatar::ActiveModel {
                user_id: Set(id),
                data: Set(data.clone()),
                updated_at: Set(Utc::now()),
            })
            .on_conflict(
                OnConflict::column(user_avatar::Column::UserId)
                    .update_columns([user_avatar::Column::Data, user_avatar::Column::UpdatedAt])
                    .to_owned(),
            )
            .exec(&txn)
            .await?;
        }
        None => {
            user_avatar::Entity::delete_by_id(id).exec(&txn).await?;
        }
    }
    let mut am: user::ActiveModel = u.into();
    am.avatar_hash = Set(hash.map(|(_, h)| h));
    let u = am.update(&txn).await?;
    txn.commit().await?;
    Ok(u)
}

/// 自分のアイコン
pub async fn set_mine(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Json(req): Json<AvatarReq>,
) -> AppResult<Json<PublicUser>> {
    super::users::refuse_parent(&cu.user)?;
    Ok(Json(save(&st.db, cu.user, req.avatar).await?.into()))
}

/// API 専用ユーザーのアイコン（管理者）。ログインできるユーザーのアイコンは本人が「アカウント」で設定する
pub async fn set_for_user(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    Path(id): Path<i32>,
    Json(req): Json<AvatarReq>,
) -> AppResult<Json<PublicUser>> {
    let u = user::Entity::find_by_id(id)
        .one(&st.db)
        .await?
        .ok_or(AppError::NotFound)?;
    if !u.api_only() && u.id != me.user.id {
        return Err(AppError::BadRequest(
            "ログインできるユーザーのアイコンは、本人が「アカウント」で設定します".into(),
        ));
    }
    let username = u.username.clone();
    let u = save(&st.db, u, req.avatar).await?;
    tracing::info!(%username, by = %me.user.username, "avatar changed by admin");
    Ok(Json(u.into()))
}

#[derive(Deserialize)]
pub struct ServeQuery {
    v: Option<String>,
}

/// GET /avatars/<id>：アイコンを JPEG で返す（ログイン不要。投稿者の名前と同じく、閲覧者にも見せる）。
/// ?v= が今のハッシュと一致すれば長くキャッシュさせる（変えると URL が変わる）
pub async fn serve(
    State(st): State<AppState>,
    Path(id): Path<i32>,
    Query(q): Query<ServeQuery>,
) -> AppResult<Response> {
    let row = user_avatar::Entity::find_by_id(id)
        .one(&st.db)
        .await?
        .ok_or(AppError::NotFound)?;
    let Some(bytes) = row
        .data
        .strip_prefix(avatar::DATA_URL_PREFIX)
        .and_then(|b| STANDARD.decode(b).ok())
    else {
        return Err(AppError::NotFound);
    };
    let current = hash_of(&row.data);
    let cache = if q.v.as_deref() == Some(current.as_str()) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
            (header::CACHE_CONTROL, HeaderValue::from_static(cache)),
        ],
        Body::from(bytes),
    )
        .into_response())
}
