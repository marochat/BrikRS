//! API トークンで使う API（/api/v1/）。サーバー上の CLI（`brikrs page ...`）と同じことを、本文を Markdown にして行う。
//!
//! - 認証は `Authorization: Bearer <トークン>` だけ（apitoken.rs）。Cookie では使えない
//! - 見える・書き換えられる範囲は、画面の API と同じ判定（Access）。管理画面の API は無い
//! - 本文の変換は CLI と同じ（pagemd.rs・brikrs-core の markdown）
//! - 上書き（PUT）は base_version が必須で、画面の編集と同じ衝突検知（違えば 409）と編集履歴を通る。
//!   Markdown で表せないもの（文字の色・データベースの列など）は、上書きすると失われる

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    pages::{self, PagePatch, PageSummary},
    search,
};
use crate::{
    AppState,
    access::{self, Access, Scope},
    apitoken::{IdentityUser, TokenUser},
    entity::page,
    error::{AppError, AppResult},
    markdown, pagemd,
};

async fn access_of(st: &AppState, tu: &TokenUser) -> AppResult<Access> {
    Access::for_user(&st.db, &tu.user, Scope::Live).await
}

/// 見えるページのタイトル（ページリンクの表示名。見えないページは「削除されたページ」と同じ扱い）
fn visible_titles(acc: &Access) -> HashMap<i32, String> {
    acc.visible().into_iter().map(|s| (s.id, s.title)).collect()
}

/// ページの URL（PUBLIC_URL があればそれを付ける。Host ヘッダーからは作らない）
fn page_url(id: i32) -> String {
    let base = std::env::var("PUBLIC_URL").unwrap_or_default();
    format!("{}/p/{id}", base.trim_end_matches('/'))
}

#[derive(Deserialize)]
pub struct FormatQuery {
    /// markdown なら、JSON ではなく Markdown の文字列だけを返す（text/markdown）
    format: Option<String>,
}

impl FormatQuery {
    fn markdown(&self) -> bool {
        self.format.as_deref() == Some("markdown")
    }
}

fn markdown_response(md: String) -> Response {
    ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response()
}

/// トークンの持ち主と権限（トークンが使えるかの確かめ用）
/// トークンの持ち主。identity のトークン（子の BrikRS の「親の管理者でログイン」）でも読める。
/// avatar_url は、PUBLIC_URL があれば絶対 URL（子の画面から読むため）
pub async fn me(IdentityUser(tu): IdentityUser) -> AppResult<Json<Value>> {
    let base = std::env::var("PUBLIC_URL").map(|u| u.trim().trim_end_matches('/').to_string()).unwrap_or_default();
    Ok(Json(json!({
        "id": tu.user.id,
        "username": tu.user.username,
        "display_name": tu.user.display_name,
        "is_admin": tu.user.is_admin,
        "avatar_url": tu.user.avatar_url().map(|u| format!("{base}{u}")),
        "token": { "name": tu.token.name, "scope": tu.token.scope, "expires_at": tu.token.expires_at },
    })))
}

/// 見えるページの一覧（ツリー順。ゴミ箱は除く）
pub async fn list(State(st): State<AppState>, tu: TokenUser) -> AppResult<Json<Vec<PageSummary>>> {
    Ok(Json(access_of(&st, &tu).await?.visible()))
}

/// 1ページ。本文は Markdown（`?format=markdown` なら front matter 付きの Markdown だけ）
pub async fn get_page(
    State(st): State<AppState>,
    tu: TokenUser,
    Path(id): Path<i32>,
    Query(f): Query<FormatQuery>,
) -> AppResult<Response> {
    let acc = access_of(&st, &tu).await?;
    let p = pages::find_visible_page(&st.db, id, &acc).await?;
    let names = pages::user_names(&st.db, [p.created_by, p.updated_by]).await?;
    let thread = pagemd::thread_info(acc.all(), id);
    let md = markdown::from_blocks(&pagemd::content_of(&p), &visible_titles(&acc));
    if f.markdown() {
        return Ok(markdown_response(pagemd::front_matter(&p, &names, thread.as_ref()) + &md));
    }
    let name = |i: Option<i32>| i.and_then(|i| names.get(&i).cloned());
    Ok(Json(json!({
        "id": p.id,
        "parent_id": p.parent_id,
        "title": p.title,
        "icon": p.icon,
        "layout": p.layout,
        "version": p.version,
        "is_draft": p.is_draft,
        "publish_at": p.publish_at,
        "visibility": p.visibility,
        "is_locked": p.is_locked,
        "timeline": thread.as_ref().map(|t| t.timeline),
        "thread_root": thread.as_ref().map(|t| t.root),
        "created_at": p.created_at,
        "created_by": name(p.created_by),
        "updated_at": p.updated_at,
        "updated_by": name(p.updated_by),
        "url": page_url(p.id),
        "markdown": md,
    }))
    .into_response())
}

/// タイムラインの投稿・返信を含むスレッド全体（見える投稿・返信だけ）
pub async fn thread(
    State(st): State<AppState>,
    tu: TokenUser,
    Path(id): Path<i32>,
    Query(f): Query<FormatQuery>,
) -> AppResult<Response> {
    let acc = access_of(&st, &tu).await?;
    acc.ensure_visible(id)?;
    let t = pagemd::thread_info(acc.all(), id).ok_or_else(|| {
        AppError::BadRequest(format!("ページ {id} はタイムラインの投稿・返信ではありません"))
    })?;
    let pairs: Vec<(i32, Option<i32>)> = acc.all().iter().map(|p| (p.id, p.parent_id)).collect();
    let ids: Vec<i32> = pages::subtree_levels(&pairs, t.root)
        .into_iter()
        .flatten()
        .filter(|i| !acc.hidden().contains(i))
        .collect();
    let rows = page::Entity::find()
        .filter(page::Column::Id.is_in(ids))
        .filter(page::Column::DeletedAt.is_null())
        .order_by_asc(page::Column::Id)
        .all(&st.db)
        .await?;
    let names = pages::user_names(&st.db, rows.iter().map(|p| p.created_by)).await?;
    let md = pagemd::thread_markdown(&rows, &names, &visible_titles(&acc), &t, id, "返信するには reply_to に id")
        .ok_or(AppError::NotFound)?;
    if f.markdown() {
        return Ok(markdown_response(md));
    }
    Ok(Json(json!({ "timeline": t.timeline, "root": t.root, "markdown": md })).into_response())
}

/// 最近更新されたページ（画面の「最近の更新」と同じ。タイムラインの投稿・返信は除く）
pub async fn recent(State(st): State<AppState>, tu: TokenUser) -> AppResult<Json<Vec<Value>>> {
    let acc = access_of(&st, &tu).await?;
    Ok(Json(pages::recent_items(&st.db, &acc).await?))
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
}

pub async fn search(
    State(st): State<AppState>,
    tu: TokenUser,
    Query(q): Query<SearchQuery>,
) -> AppResult<Json<Vec<search::Hit>>> {
    let acc = access_of(&st, &tu).await?;
    Ok(Json(search::hits(&st.db, &acc, &q.q).await?))
}

#[derive(Deserialize)]
pub struct CreateReq {
    /// 本文（Markdown）。title が無く、先頭が「# 見出し」ならそれをタイトルにする
    #[serde(default)]
    markdown: String,
    title: Option<String>,
    /// 親ページ（省略すると最上位）
    parent_id: Option<i32>,
    /// タイムラインの投稿・返信への返信（その子ページとして作る。parent_id とは一緒に使わない）
    reply_to: Option<i32>,
    icon: Option<String>,
    #[serde(default)]
    draft: bool,
    /// public（既定）/ members / groups
    visibility: Option<String>,
    /// visibility が groups のときのグループ名
    #[serde(default)]
    groups: Vec<String>,
    /// 予約投稿：この日時（RFC 3339）に公開する。タイムラインへの投稿だけ
    publish_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub async fn create(
    State(st): State<AppState>,
    tu: TokenUser,
    Json(req): Json<CreateReq>,
) -> AppResult<(StatusCode, Json<Value>)> {
    let acc = access_of(&st, &tu).await?;
    let parent_id = match (req.parent_id, req.reply_to) {
        (Some(_), Some(_)) => {
            return Err(AppError::BadRequest("parent_id と reply_to は一緒に指定できません".into()));
        }
        (None, Some(pid)) => {
            acc.ensure_visible(pid)?;
            pagemd::check_reply_target(acc.all(), pid).map_err(AppError::BadRequest)?;
            Some(pid)
        }
        (pid, None) => pid,
    };
    let (title, content) = pagemd::post_content(&req.markdown, req.title).map_err(AppError::BadRequest)?;
    let visibility = req.visibility.unwrap_or_else(|| access::PUBLIC.into());
    if visibility != access::GROUPS && !req.groups.is_empty() {
        return Err(AppError::BadRequest("groups は visibility が groups のときだけ指定します".into()));
    }
    let group_ids = pagemd::group_ids(&st.db, &req.groups).await.map_err(AppError::BadRequest)?;
    let p = pages::create_page(
        &st.db,
        &acc,
        pages::CreateReq {
            parent_id,
            title,
            content: Some(content),
            is_draft: req.draft,
            icon: req.icon,
            layout: None,
            db_schema: None,
            from_template: false,
            visibility: Some(visibility),
            group_ids,
            publish_at: req.publish_at,
        },
    )
    .await?;
    tracing::info!(user = %tu.user.username, token_id = tu.token.id, page = p.id, "api: page created");
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": p.id,
            "title": p.title,
            "version": p.version,
            "url": page_url(p.id),
            "publish_at": p.publish_at,
        })),
    ))
}

#[derive(Deserialize)]
pub struct UpdateReq {
    /// 読んだときの版（GET の version）。今の版と違えば 409（他の人が先に更新した）
    base_version: Option<i32>,
    /// 新しい本文（Markdown）。省略すると本文は変えない
    markdown: Option<String>,
    title: Option<String>,
    icon: Option<String>,
}

pub async fn update(
    State(st): State<AppState>,
    tu: TokenUser,
    Path(id): Path<i32>,
    Json(req): Json<UpdateReq>,
) -> AppResult<Json<Value>> {
    tu.require_write()?;
    let base = req.base_version.ok_or_else(|| {
        AppError::BadRequest("base_version（読んだときの version）を指定してください".into())
    })?;
    if req.markdown.is_none() && req.title.is_none() && req.icon.is_none() {
        return Err(AppError::BadRequest("markdown・title・icon のどれかを指定してください".into()));
    }
    let patch = PagePatch {
        title: req.title,
        icon: req.icon,
        content: req.markdown.as_deref().map(pagemd::to_blocks),
    };
    let p = match pages::update_page(&st.db, &tu.user, id, Some(base), patch).await {
        Ok(p) => p,
        // 画面の API と違い、最新の本文（BlockNote のデータ）は返さず、版と更新した人・日時だけを返す
        Err(AppError::Conflict(latest)) => {
            return Err(AppError::Conflict(json!({
                "id": id,
                "version": latest["version"],
                "updated_at": latest["updated_at"],
                "updated_by": latest["updated_by"],
            })));
        }
        Err(e) => return Err(e),
    };
    tracing::info!(user = %tu.user.username, token_id = tu.token.id, page = p.id, "api: page updated");
    Ok(Json(json!({ "id": p.id, "title": p.title, "version": p.version, "url": page_url(p.id) })))
}

#[derive(Deserialize)]
pub struct MoveReq {
    /// 新しい親（null で最上位）
    parent_id: Option<i32>,
    /// 新しい親の子の中での位置（0始まり）。省略すると末尾
    index: Option<usize>,
}

pub async fn move_page(
    State(st): State<AppState>,
    tu: TokenUser,
    Path(id): Path<i32>,
    Json(req): Json<MoveReq>,
) -> AppResult<Json<Value>> {
    tu.require_write()?;
    let acc = access_of(&st, &tu).await?;
    pages::move_checked(&st.db, &acc, id, req.parent_id, req.index).await?;
    tracing::info!(user = %tu.user.username, token_id = tu.token.id, page = id, "api: page moved");
    Ok(Json(json!({ "id": id, "parent_id": req.parent_id })))
}

/// ゴミ箱へ移す（子ページ・返信ごと。画面のゴミ箱から戻せる）
pub async fn trash(
    State(st): State<AppState>,
    tu: TokenUser,
    Path(id): Path<i32>,
) -> AppResult<Json<Value>> {
    tu.require_write()?;
    let acc = access_of(&st, &tu).await?;
    let count = pages::trash_checked(&st.db, &acc, id).await?;
    tracing::info!(user = %tu.user.username, token_id = tu.token.id, page = id, count, "api: page trashed");
    Ok(Json(json!({ "trashed": count })))
}
