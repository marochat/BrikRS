//! ページの API
//!
//! - ここ（mod.rs）：共通の部品（ページの一覧の読み込み・取得・詳細の組み立て）と、一覧・取得・バックリンク・最近の更新
//! - edit：作成・本文の編集・編集履歴
//! - settings：ページの設定
//! - database：データベースページの行
//! - timeline：タイムライン・スレッド・月別アーカイブ
//! - tree：移動・ゴミ箱へ移す

use std::collections::{HashMap, HashSet};

use axum::{
    Json,
    extract::{Path, Query, State},
};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait,
    FromQueryResult, QueryFilter, QueryOrder, QuerySelect, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use axum_extra::extract::cookie::CookieJar;

use super::interactions;
use crate::{
    AppState,
    access::{self, Access, Scope, Viewer},
    auth::{AuthUser, MaybeUser},
    entity::{page, page_group, page_link, page_revision, user},
    error::{AppError, AppResult},
    plaintext, refs, sanitize,
};

mod database;
mod edit;
mod settings;
mod timeline;
mod tree;

pub use database::rows;
pub(crate) use edit::replace_links;
pub use edit::{CreateReq, PagePatch, apply_patch, backfill_index, create, create_page, update, update_page};
pub use settings::update_settings;
pub use timeline::{archive, posts, thread, thread_position, timeline_post_ids};
pub use tree::{delete, move_checked, move_page, move_to, trash_checked, trash_page};

/// ツリー表示用（本文なし）
#[derive(Serialize, FromQueryResult, Clone)]
pub struct PageSummary {
    pub id: i32,
    pub parent_id: Option<i32>,
    pub title: String,
    pub icon: String,
    pub sort_order: i32,
    pub is_draft: bool,
    /// 公開範囲（public / members / groups）
    pub visibility: String,
    /// 作った人（公開範囲の判定用。閲覧者には返さない）
    #[serde(skip)]
    pub created_by: Option<i32>,
    pub layout: String,
    pub is_template: bool,
    /// ロック（作った人と管理者以外は閲覧だけ。誰も移動・ゴミ箱にできない）
    pub is_locked: bool,
}

pub const LAYOUTS: &[&str] = &["page", "timeline", "database"];
const RECENT_LIMIT: u64 = 30;

const SUMMARY_COLUMNS: [page::Column; 11] = [
    page::Column::Id,
    page::Column::ParentId,
    page::Column::Title,
    page::Column::Icon,
    page::Column::SortOrder,
    page::Column::IsDraft,
    page::Column::Visibility,
    page::Column::CreatedBy,
    page::Column::Layout,
    page::Column::IsTemplate,
    page::Column::IsLocked,
];

/// ゴミ箱に入っていないページの一覧（公開範囲は見ない。サーバー内部・CLI 用）
pub async fn all_summaries(db: &impl ConnectionTrait) -> AppResult<Vec<PageSummary>> {
    Ok(page::Entity::find()
        .select_only()
        .columns(SUMMARY_COLUMNS)
        .filter(page::Column::DeletedAt.is_null())
        .order_by_asc(page::Column::SortOrder)
        .order_by_asc(page::Column::Id)
        .into_model::<PageSummary>()
        .all(db)
        .await?)
}

/// ゴミ箱のものも含めた全ページ（ゴミ箱の中のページが見えるかを、削除前の位置で判定する用）
pub async fn summaries_with_trash(db: &impl ConnectionTrait) -> AppResult<Vec<PageSummary>> {
    Ok(page::Entity::find()
        .select_only()
        .columns(SUMMARY_COLUMNS)
        .into_model::<PageSummary>()
        .all(db)
        .await?)
}

/// 最近の更新・サイトのフィードに出さないページ（閲覧者向けの非公開分と、タイムラインの投稿）
pub fn excluded_from_recent(acc: &Access) -> HashSet<i32> {
    let mut ex = timeline_post_ids(acc.all());
    ex.extend(acc.hidden());
    ex
}

/// 見てよいページを取得（ゴミ箱のもの、見えないものは 404。あることも知らせない）
pub async fn find_visible_page(
    db: &impl ConnectionTrait,
    id: i32,
    acc: &Access,
) -> AppResult<page::Model> {
    debug_assert_eq!(acc.scope(), Scope::Live);
    acc.ensure_visible(id)?;
    find_live_page(db, id).await
}

pub async fn list(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
) -> AppResult<Json<Vec<PageSummary>>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    Ok(Json(acc.visible()))
}

/// root と、parent_id を辿ってその下にある全ページの id を、浅い順の段ごとに返す
pub fn subtree_levels(pairs: &[(i32, Option<i32>)], root: i32) -> Vec<Vec<i32>> {
    let mut levels: Vec<Vec<i32>> = vec![vec![root]];
    loop {
        let prev = levels.last().unwrap();
        let next: Vec<i32> = pairs
            .iter()
            .filter(|(_, pid)| pid.is_some_and(|pid| prev.contains(&pid)))
            .map(|(id, _)| *id)
            .collect();
        if next.is_empty() {
            return levels;
        }
        levels.push(next);
    }
}

pub async fn user_names(
    db: &impl ConnectionTrait,
    ids: impl IntoIterator<Item = Option<i32>>,
) -> AppResult<HashMap<i32, String>> {
    Ok(user_cards(db, ids).await?.into_iter().map(|(id, c)| (id, c.name)).collect())
}

/// 表示名とアイコンの URL（投稿者・編集者の表示用）
#[derive(Clone)]
pub struct UserCard {
    pub name: String,
    pub avatar: Option<String>,
}

pub async fn user_cards(
    db: &impl ConnectionTrait,
    ids: impl IntoIterator<Item = Option<i32>>,
) -> AppResult<HashMap<i32, UserCard>> {
    let mut ids: Vec<i32> = ids.into_iter().flatten().collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(user::Entity::find()
        .filter(user::Column::Id.is_in(ids))
        .all(db)
        .await?
        .into_iter()
        .map(|u| {
            let avatar = u.avatar_url();
            (u.id, UserCard { name: u.display_name, avatar })
        })
        .collect())
}

#[derive(Serialize)]
pub struct PageDetail {
    id: i32,
    parent_id: Option<i32>,
    title: String,
    icon: String,
    content: Value,
    created_by: Option<String>,
    /// 作った人のアイコンの URL（/avatars/<id>?v=…）。無ければ null
    created_by_avatar: Option<String>,
    /// 作った人の id（公開範囲を変えられるかを画面で判断する用）
    created_by_id: Option<i32>,
    updated_by: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    version: i32,
    is_draft: bool,
    /// 公開範囲（public / members / groups）。このページ自身の設定（祖先の分は含まない）
    visibility: String,
    /// 公開範囲が groups のとき、見られるグループ
    group_ids: Vec<i32>,
    layout: String,
    is_pinned: bool,
    is_template: bool,
    /// データベースページ（layout = "database"）の列定義。壊れていたら null
    db_schema: Option<Value>,
    /// 行（データベースページの子ページ）の列の値。壊れていたら null
    properties: Option<Value>,
    /// タイムラインのページで、ゲストコメントを受け付けるか
    allow_guest_comments: bool,
    /// タイムラインのページで、リアクションを受け付けるか
    allow_reactions: bool,
    /// ロック（作った人と管理者以外は閲覧だけ）
    is_locked: bool,
    /// 予約投稿の公開日時（予約中だけ。is_draft も true）
    publish_at: Option<DateTime<Utc>>,
}

pub async fn detail(db: &impl ConnectionTrait, p: page::Model) -> AppResult<PageDetail> {
    Ok(details(db, vec![p]).await?.pop().expect("1件渡したので1件返る"))
}

/// 複数のページをまとめて（ユーザー名・グループの取得を1回で済ませる）
pub async fn details(db: &impl ConnectionTrait, ps: Vec<page::Model>) -> AppResult<Vec<PageDetail>> {
    let names = user_cards(db, ps.iter().flat_map(|p| [p.created_by, p.updated_by])).await?;
    let group_pages: Vec<i32> = ps.iter().filter(|p| p.visibility == access::GROUPS).map(|p| p.id).collect();
    let mut groups: HashMap<i32, Vec<i32>> = HashMap::new();
    if !group_pages.is_empty() {
        let rows: Vec<(i32, i32)> = page_group::Entity::find()
            .select_only()
            .columns([page_group::Column::PageId, page_group::Column::GroupId])
            .filter(page_group::Column::PageId.is_in(group_pages))
            .into_tuple()
            .all(db)
            .await?;
        for (p, g) in rows {
            groups.entry(p).or_default().push(g);
        }
        groups.values_mut().for_each(|v| v.sort_unstable());
    }
    Ok(ps
        .into_iter()
        .map(|p| {
            let g = groups.remove(&p.id).unwrap_or_default();
            detail_with(p, &names, g)
        })
        .collect())
}

fn detail_with(p: page::Model, names: &HashMap<i32, UserCard>, group_ids: Vec<i32>) -> PageDetail {
    let name_of = |id: Option<i32>| id.and_then(|i| names.get(&i)).map(|c| c.name.clone());
    PageDetail {
        id: p.id,
        parent_id: p.parent_id,
        title: p.title,
        icon: p.icon,
        // 壊れたJSONが入っていても閲覧画面は落とさない
        content: serde_json::from_str(&p.content).unwrap_or_else(|_| json!([])),
        created_by: name_of(p.created_by),
        created_by_avatar: p.created_by.and_then(|i| names.get(&i)).and_then(|c| c.avatar.clone()),
        created_by_id: p.created_by,
        updated_by: name_of(p.updated_by),
        created_at: p.created_at,
        updated_at: p.updated_at,
        version: p.version,
        is_draft: p.is_draft,
        visibility: p.visibility,
        group_ids,
        layout: p.layout,
        is_pinned: p.is_pinned,
        is_template: p.is_template,
        db_schema: p.db_schema.and_then(|s| serde_json::from_str(&s).ok()),
        properties: p.properties.and_then(|s| serde_json::from_str(&s).ok()),
        allow_guest_comments: p.allow_guest_comments,
        allow_reactions: p.allow_reactions,
        is_locked: p.is_locked,
        publish_at: p.publish_at,
    }
}

/// ロック中のページは、作った人と管理者しか編集できない（本文・タイトル・設定・版の復元）
pub fn ensure_editable(v: &Viewer, p: &page::Model) -> AppResult<()> {
    if p.is_locked && !v.can_manage(p.created_by) {
        return Err(AppError::BadRequest(
            "このページはロックされています。編集できるのは、ページを作った人と管理者だけです".into(),
        ));
    }
    Ok(())
}

/// ゴミ箱に入っていないページを取得（入っていれば 404）
pub async fn find_live_page(db: &impl ConnectionTrait, id: i32) -> AppResult<page::Model> {
    page::Entity::find_by_id(id)
        .filter(page::Column::DeletedAt.is_null())
        .one(db)
        .await?
        .ok_or(AppError::NotFound)
}

/// 更新用に行ロックを取って取得する（版番号の確認と加算の間に他の保存が割り込まないように）
pub async fn find_live_page_for_update(
    db: &impl ConnectionTrait,
    id: i32,
) -> AppResult<page::Model> {
    page::Entity::find_by_id(id)
        .filter(page::Column::DeletedAt.is_null())
        .lock_exclusive()
        .one(db)
        .await?
        .ok_or(AppError::NotFound)
}

pub async fn get_one(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    Path(id): Path<i32>,
) -> AppResult<Json<PageDetail>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    let p = find_visible_page(&st.db, id, &acc).await?;
    Ok(Json(detail(&st.db, p).await?))
}

/// このページへリンクしているページ（ゴミ箱のものは除く）
pub async fn backlinks(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    Path(id): Path<i32>,
) -> AppResult<Json<Vec<PageSummary>>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    find_visible_page(&st.db, id, &acc).await?;
    let from: Vec<i32> = page_link::Entity::find()
        .select_only()
        .column(page_link::Column::FromPageId)
        .filter(page_link::Column::ToPageId.eq(id))
        .into_tuple()
        .all(&st.db)
        .await?;
    if from.is_empty() {
        return Ok(Json(vec![]));
    }
    Ok(Json(acc.visible().into_iter().filter(|p| from.contains(&p.id)).collect()))
}

#[derive(Serialize, FromQueryResult)]
pub struct RecentItem {
    id: i32,
    title: String,
    icon: String,
    is_draft: bool,
    updated_at: DateTime<Utc>,
    #[serde(skip)]
    updated_by: Option<i32>,
    #[serde(skip)]
    search_text: Option<String>,
}

/// 最近更新されたページ（タイムラインの投稿は除く）
pub async fn recent(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
) -> AppResult<Json<Vec<Value>>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    Ok(Json(recent_items(&st.db, &acc).await?))
}

/// 最近更新されたページ（見えるものだけ。タイムラインの投稿・返信は除く）。画面と /api/v1/ で共用
pub async fn recent_items(db: &DatabaseConnection, acc: &Access) -> AppResult<Vec<Value>> {
    let hidden = excluded_from_recent(acc);
    let mut q = page::Entity::find()
        .select_only()
        .columns([
            page::Column::Id,
            page::Column::Title,
            page::Column::Icon,
            page::Column::IsDraft,
            page::Column::UpdatedAt,
            page::Column::UpdatedBy,
            page::Column::SearchText,
        ])
        .filter(page::Column::DeletedAt.is_null());
    if !hidden.is_empty() {
        q = q.filter(page::Column::Id.is_not_in(hidden));
    }
    let rows = q
        .order_by_desc(page::Column::UpdatedAt)
        .limit(RECENT_LIMIT)
        .into_model::<RecentItem>()
        .all(db)
        .await?;
    let names = user_names(db, rows.iter().map(|r| r.updated_by)).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mut v = serde_json::to_value(&r).unwrap_or_default();
            v["updated_by"] = json!(r.updated_by.and_then(|i| names.get(&i).cloned()));
            v["snippet"] = json!(snippet(r.search_text.as_deref().unwrap_or("")));
            v
        })
        .collect())
}

/// 最近の更新の「タイムラインの新着」で数える期間（日）
pub const TIMELINE_ACTIVITY_DAYS: i64 = 7;

#[derive(FromQueryResult)]
struct NewPage {
    id: i32,
    created_at: DateTime<Utc>,
    created_by: Option<i32>,
}

#[derive(Default)]
struct Activity {
    posts: u32,
    replies: u32,
    latest: Option<(DateTime<Utc>, Option<i32>)>,
}

pub async fn timeline_activity(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
) -> AppResult<Json<Vec<Value>>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    Ok(Json(timeline_activity_items(&st.db, &acc).await?))
}

/// タイムラインごとの、最近 TIMELINE_ACTIVITY_DAYS 日の投稿・返信の数（見えるものだけ。新しい動きの順）
///
/// 投稿日時（created_at）で数える。編集では増えない。予約投稿は公開日時が created_at になる（scheduled.rs）。
/// 下書きの投稿・返信と、下書きの投稿の下の返信は数えない（新着として知らせるものではない）
pub async fn timeline_activity_items(db: &DatabaseConnection, acc: &Access) -> AppResult<Vec<Value>> {
    let since = Utc::now() - Duration::days(TIMELINE_ACTIVITY_DAYS);
    let rows = page::Entity::find()
        .select_only()
        .columns([page::Column::Id, page::Column::CreatedAt, page::Column::CreatedBy])
        .filter(page::Column::DeletedAt.is_null())
        .filter(page::Column::IsDraft.eq(false))
        .filter(page::Column::CreatedAt.gte(since))
        .into_model::<NewPage>()
        .all(db)
        .await?;
    let mut by_tl: HashMap<i32, Activity> = HashMap::new();
    for r in rows {
        if !acc.can_see(r.id) {
            continue;
        }
        let Some((tl, chain)) = thread_position(acc.all(), r.id) else {
            continue;
        };
        if chain.iter().any(|c| acc.summary(*c).is_some_and(|p| p.is_draft)) {
            continue;
        }
        let a = by_tl.entry(tl).or_default();
        if chain.is_empty() {
            a.posts += 1;
        } else {
            a.replies += 1;
        }
        if a.latest.is_none_or(|(t, _)| r.created_at > t) {
            a.latest = Some((r.created_at, r.created_by));
        }
    }
    let names = user_names(db, by_tl.values().map(|a| a.latest.and_then(|(_, u)| u))).await?;
    let mut items: Vec<(DateTime<Utc>, Value)> = by_tl
        .into_iter()
        .filter_map(|(tl, a)| {
            let p = acc.summary(tl)?;
            let (at, by) = a.latest?;
            Some((
                at,
                json!({
                    "id": tl,
                    "title": p.title,
                    "icon": p.icon,
                    "posts": a.posts,
                    "replies": a.replies,
                    "latest_at": at,
                    "latest_by": by.and_then(|i| names.get(&i).cloned()),
                }),
            ))
        })
        .collect();
    items.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    Ok(items.into_iter().map(|(_, v)| v).collect())
}

/// 本文の冒頭（一覧・フィード・OGP の説明文用）
pub fn snippet(text: &str) -> String {
    const N: usize = 120;
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s: String = flat.chars().take(N).collect();
    if flat.chars().count() > N {
        s.push('…');
    }
    s
}

/// タイムラインの投稿（子ページ）を絞り込むクエリ。見えないもの（他の人の下書きなど）を含めない
fn visible_children(id: i32, acc: &Access) -> AppResult<sea_orm::Select<page::Entity>> {
    acc.ensure_visible(id)?;
    let q = page::Entity::find()
        .filter(page::Column::ParentId.eq(id))
        .filter(page::Column::DeletedAt.is_null());
    let hidden = acc.hidden();
    Ok(if hidden.is_empty() {
        q
    } else {
        q.filter(page::Column::Id.is_not_in(hidden.iter().copied()))
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn summary(id: i32, parent_id: Option<i32>, layout: &str) -> PageSummary {
        PageSummary {
            id,
            parent_id,
            title: String::new(),
            icon: String::new(),
            sort_order: 0,
            is_draft: false,
            visibility: "public".into(),
            created_by: None,
            layout: layout.into(),
            is_template: false,
            is_locked: false,
        }
    }

    #[test]
    fn locked_pages_are_edited_only_by_owner_and_admin() {
        let now = Utc::now();
        let mut p = page::Model {
            id: 1,
            parent_id: None,
            title: String::new(),
            icon: String::new(),
            content: "[]".into(),
            sort_order: 0,
            created_by: Some(10),
            updated_by: None,
            created_at: now,
            updated_at: now,
            search_text: None,
            deleted_at: None,
            deleted_by: None,
            trash_root_id: None,
            version: 1,
            is_draft: false,
            visibility: "public".into(),
            layout: "page".into(),
            is_pinned: false,
            db_schema: None,
            properties: None,
            is_template: false,
            allow_guest_comments: false,
            allow_reactions: false,
            is_locked: false,
            publish_at: None,
        };
        let owner = Viewer::User { id: 10, is_admin: false, groups: HashSet::new() };
        let other = Viewer::User { id: 11, is_admin: false, groups: HashSet::new() };
        let admin = Viewer::User { id: 12, is_admin: true, groups: HashSet::new() };
        assert!(ensure_editable(&other, &p).is_ok());
        p.is_locked = true;
        assert!(ensure_editable(&owner, &p).is_ok());
        assert!(ensure_editable(&admin, &p).is_ok());
        assert!(ensure_editable(&other, &p).is_err());
    }
}
