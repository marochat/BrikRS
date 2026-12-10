//! API トークンの作成・一覧・失効（ログインの Cookie で使う）。トークンで使う API は v1.rs
//! - 自分のもの：「アカウント」の画面から
//! - 管理画面：全ユーザーのものの一覧・失効と、API 専用ユーザーのものの作成

use axum::{
    Json,
    extract::{Path, State},
};
use chrono::{DateTime, Duration, Utc};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::{Deserialize, Serialize};

use crate::{
    AppState, apitoken,
    auth::{self, AdminUser, AuthUser},
    entity::{api_token, user},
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
            // OAuth のトークンは、アクセストークン（1時間）ではなくリフレッシュトークンの期限を見せる（使い続ける限り延びる）
            expires_at: if t.oauth_client_id.is_some() { t.refresh_expires_at } else { t.expires_at },
            revoked_at: t.revoked_at,
        }
    }
}

async fn tokens_of(st: &AppState, user_id: i32) -> AppResult<Vec<TokenItem>> {
    let rows = api_token::Entity::find()
        .filter(api_token::Column::UserId.eq(user_id))
        .order_by_desc(api_token::Column::Id)
        .all(&st.db)
        .await?;
    Ok(rows.into_iter().map(TokenItem::from).collect())
}

pub async fn list(State(st): State<AppState>, AuthUser(cu): AuthUser) -> AppResult<Json<Vec<TokenItem>>> {
    Ok(Json(tokens_of(&st, cu.user.id).await?))
}

#[derive(Deserialize)]
pub struct CreateReq {
    name: String,
    scope: String,
    /// 期限（日数）。省略すると期限なし
    expires_days: Option<i64>,
    /// 操作する人（自分、管理画面なら管理者）の現在のパスワード。ログインの Cookie を盗まれても、長く使えるトークンを作られないように
    password: String,
}

#[derive(Serialize)]
pub struct Created {
    /// トークンそのもの。見せるのはこの1回だけ（DB には SHA-256 しか無い）
    token: String,
    #[serde(flatten)]
    item: TokenItem,
}

/// トークンを作る。actor は操作する人（パスワードを確かめる）、owner はトークンの持ち主
async fn create_for(st: &AppState, actor: &user::Model, owner: &user::Model, req: CreateReq) -> AppResult<Created> {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(AppError::BadRequest(format!("名前は1〜{MAX_NAME_CHARS}文字にしてください")));
    }
    if !apitoken::SCOPES.contains(&req.scope.as_str()) {
        return Err(AppError::BadRequest("権限は read・post・write のどれかです".into()));
    }
    if req.expires_days.is_some_and(|d| !(1..=MAX_EXPIRES_DAYS).contains(&d)) {
        return Err(AppError::BadRequest(format!("期限は1〜{MAX_EXPIRES_DAYS}日にしてください")));
    }
    super::users::refuse_parent_password(actor)?;
    // パスワードの当て推量も、ログインと同じ回数制限に数える
    let keys = [format!("token-password:{}", actor.id)];
    if st.limiter.is_blocked(&keys) {
        return Err(AppError::TooManyRequests);
    }
    if !auth::verify_password(req.password, actor.password_hash.clone()).await {
        st.limiter.record_failure(&keys);
        return Err(AppError::BadRequest("現在のパスワードが違います".into()));
    }
    st.limiter.reset(&keys);
    let now = Utc::now();
    let active = api_token::Entity::find()
        .filter(api_token::Column::UserId.eq(owner.id))
        .filter(api_token::Column::RevokedAt.is_null())
        // OAuth で発行したものは数えない（クライアントの側で管理される）
        .filter(api_token::Column::OauthClientId.is_null())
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
        user_id: Set(owner.id),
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
    tracing::info!(user = %owner.username, by = %actor.username, token_id = t.id, scope = %t.scope, "api token created");
    Ok(Created { token, item: t.into() })
}

/// 失効させる（行は残し、一覧に「失効」と出す。元に戻すことはできない）。持ち主の違うトークンは 404
async fn revoke_of(st: &AppState, actor: &user::Model, owner_id: i32, id: i32) -> AppResult<TokenItem> {
    let t = api_token::Entity::find_by_id(id)
        .filter(api_token::Column::UserId.eq(owner_id))
        .one(&st.db)
        .await?
        .ok_or(AppError::NotFound)?;
    if t.revoked_at.is_some() {
        return Ok(t.into());
    }
    let mut am: api_token::ActiveModel = t.into();
    am.revoked_at = Set(Some(Utc::now()));
    let t = am.update(&st.db).await?;
    tracing::info!(user_id = owner_id, by = %actor.username, token_id = t.id, "api token revoked");
    Ok(t.into())
}

pub async fn create(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Json(req): Json<CreateReq>,
) -> AppResult<Json<Created>> {
    Ok(Json(create_for(&st, &cu.user, &cu.user, req).await?))
}

pub async fn revoke(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Path(id): Path<i32>,
) -> AppResult<Json<TokenItem>> {
    Ok(Json(revoke_of(&st, &cu.user, cu.user.id, id).await?))
}

async fn find_user(st: &AppState, id: i32) -> AppResult<user::Model> {
    user::Entity::find_by_id(id).one(&st.db).await?.ok_or(AppError::NotFound)
}

/// 管理画面：そのユーザーのトークンの一覧（全ユーザー）
pub async fn admin_list(
    State(st): State<AppState>,
    AdminUser(_): AdminUser,
    Path(user_id): Path<i32>,
) -> AppResult<Json<Vec<TokenItem>>> {
    let u = find_user(&st, user_id).await?;
    Ok(Json(tokens_of(&st, u.id).await?))
}

/// 管理画面：API 専用ユーザーのトークンを作る。パスワードでログインする人のトークンは本人が作る
/// （管理者が、他の人の名前で書き込めるトークンを作れないように）。password は管理者自身のもの
pub async fn admin_create(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    Path(user_id): Path<i32>,
    Json(req): Json<CreateReq>,
) -> AppResult<Json<Created>> {
    let u = find_user(&st, user_id).await?;
    if !u.api_only() {
        return Err(AppError::BadRequest(
            "パスワードでログインするユーザーのトークンは、本人が「アカウント」の画面で作ります（管理画面で作れるのは API 専用ユーザーのものだけ）".into(),
        ));
    }
    Ok(Json(create_for(&st, &me.user, &u, req).await?))
}

/// 管理画面：そのユーザーのトークンを失効させる（全ユーザー）
pub async fn admin_revoke(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    Path((user_id, id)): Path<(i32, i32)>,
) -> AppResult<Json<TokenItem>> {
    Ok(Json(revoke_of(&st, &me.user, user_id, id).await?))
}
