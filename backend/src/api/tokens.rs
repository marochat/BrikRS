//! 自分の API トークンの作成・一覧・失効（「アカウント」の画面から。ログインの Cookie で使う）。
//! トークンで使う API は v1.rs

use axum::{
    Json,
    extract::{Path, State},
};
use chrono::{DateTime, Duration, Utc};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::{Deserialize, Serialize};

use crate::{
    AppState, apitoken,
    auth::{self, AuthUser},
    entity::api_token,
    error::{AppError, AppResult},
};

const MAX_NAME_CHARS: usize = 100;
/// 1人が同時に持てる有効なトークンの数
const MAX_ACTIVE: u64 = 20;
const MAX_EXPIRES_DAYS: i64 = 3650;

#[derive(Serialize)]
pub struct TokenItem {
    id: i32,
    name: String,
    scope: String,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

impl From<api_token::Model> for TokenItem {
    fn from(t: api_token::Model) -> Self {
        Self {
            id: t.id,
            name: t.name,
            scope: t.scope,
            created_at: t.created_at,
            last_used_at: t.last_used_at,
            expires_at: t.expires_at,
            revoked_at: t.revoked_at,
        }
    }
}

pub async fn list(State(st): State<AppState>, AuthUser(cu): AuthUser) -> AppResult<Json<Vec<TokenItem>>> {
    let rows = api_token::Entity::find()
        .filter(api_token::Column::UserId.eq(cu.user.id))
        .order_by_desc(api_token::Column::Id)
        .all(&st.db)
        .await?;
    Ok(Json(rows.into_iter().map(TokenItem::from).collect()))
}

#[derive(Deserialize)]
pub struct CreateReq {
    name: String,
    scope: String,
    /// 期限（日数）。省略すると期限なし
    expires_days: Option<i64>,
    /// 現在のパスワード（ログインの Cookie を盗まれても、長く使えるトークンを作られないように）
    password: String,
}

#[derive(Serialize)]
pub struct Created {
    /// トークンそのもの。見せるのはこの1回だけ（DB には SHA-256 しか無い）
    token: String,
    #[serde(flatten)]
    item: TokenItem,
}

pub async fn create(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Json(req): Json<CreateReq>,
) -> AppResult<Json<Created>> {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(AppError::BadRequest(format!("名前は1〜{MAX_NAME_CHARS}文字にしてください")));
    }
    if !apitoken::SCOPES.contains(&req.scope.as_str()) {
        return Err(AppError::BadRequest("権限は read か write です".into()));
    }
    if req.expires_days.is_some_and(|d| !(1..=MAX_EXPIRES_DAYS).contains(&d)) {
        return Err(AppError::BadRequest(format!("期限は1〜{MAX_EXPIRES_DAYS}日にしてください")));
    }
    // パスワードの当て推量も、ログインと同じ回数制限に数える
    let keys = [format!("token-password:{}", cu.user.id)];
    if st.limiter.is_blocked(&keys) {
        return Err(AppError::TooManyRequests);
    }
    if !auth::verify_password(req.password, cu.user.password_hash.clone()).await {
        st.limiter.record_failure(&keys);
        return Err(AppError::BadRequest("現在のパスワードが違います".into()));
    }
    st.limiter.reset(&keys);
    let now = Utc::now();
    let active = api_token::Entity::find()
        .filter(api_token::Column::UserId.eq(cu.user.id))
        .filter(api_token::Column::RevokedAt.is_null())
        .all(&st.db)
        .await?
        .into_iter()
        .filter(|t| t.expires_at.is_none_or(|e| e > now))
        .count() as u64;
    if active >= MAX_ACTIVE {
        return Err(AppError::BadRequest(format!(
            "有効なトークンは{MAX_ACTIVE}個までです。使っていないものを失効させてください"
        )));
    }
    let token = apitoken::new_token();
    let t = api_token::ActiveModel {
        user_id: Set(cu.user.id),
        name: Set(name),
        token_hash: Set(auth::sha256_hex(&token)),
        scope: Set(req.scope),
        created_at: Set(now),
        last_used_at: Set(None),
        expires_at: Set(req.expires_days.map(|d| now + Duration::days(d))),
        revoked_at: Set(None),
        ..Default::default()
    }
    .insert(&st.db)
    .await?;
    tracing::info!(user = %cu.user.username, token_id = t.id, scope = %t.scope, "api token created");
    Ok(Json(Created { token, item: t.into() }))
}

/// 失効させる（行は残し、一覧に「失効」と出す。元に戻すことはできない）
pub async fn revoke(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Path(id): Path<i32>,
) -> AppResult<Json<TokenItem>> {
    let t = api_token::Entity::find_by_id(id)
        .filter(api_token::Column::UserId.eq(cu.user.id))
        .one(&st.db)
        .await?
        .ok_or(AppError::NotFound)?;
    if t.revoked_at.is_some() {
        return Ok(Json(t.into()));
    }
    let mut am: api_token::ActiveModel = t.into();
    am.revoked_at = Set(Some(Utc::now()));
    let t = am.update(&st.db).await?;
    tracing::info!(user = %cu.user.username, token_id = t.id, "api token revoked");
    Ok(Json(t.into()))
}
