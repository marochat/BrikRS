//! ページの API
//!
//! - ここ（mod.rs）：共通の部品（ページの一覧の読み込み・取得・詳細の組み立て）と、一覧・取得・バックリンク・最近の更新
//! - edit：作成・本文の編集・編集履歴
//! - settings：ページの設定
//! - database：データベースページの行
//! - timeline：タイムライン・スレッド・月別アーカイブ
//! - board：掲示板のスレッドの一覧と、スレッドの返信（範囲ごと）
//! - activity：タイムラインの新着（最近の更新の欄・サイドバーの「新着 N」）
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

mod activity;
mod board;
mod database;
mod edit;
mod settings;
mod timeline;
mod tree;

pub use activity::{mark_seen, timeline_activity, timeline_unread};
pub use board::{all_threads, replies, threads};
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
    /// 掲示板の設定：配下の投稿を編集・移動・ゴミ箱にできるのは、書いた人と管理者だけ
    pub owner_edit_only: bool,
}

pub const LAYOUTS: &[&str] = &["page", "timeline", "board", "database"];

/// 子ページを投稿として扱う表示形式か（timeline・board）。
/// 掲示板（board）はタイムラインの仲間で、スレッド＝投稿、返信＝返信。違うのは一覧の見せ方とスレッドのタイトルだけ
pub fn has_posts(layout: &str) -> bool {
    matches!(layout, "timeline" | "board")
}
const RECENT_LIMIT: u64 = 30;

const SUMMARY_COLUMNS: [page::Column; 12] = [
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
    page::Column::OwnerEditOnly,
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
    /// 掲示板の設定：配下の投稿を編集・移動・ゴミ箱にできるのは、書いた人と管理者だけ
    owner_edit_only: bool,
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
        owner_edit_only: p.owner_edit_only,
    }
}

/// id が「書いた人だけが編集できる」掲示板（owner_edit_only）の配下の投稿（スレッド・返信）か。掲示板そのものは含まない
pub fn in_owner_only_board(all: &[PageSummary], id: i32) -> bool {
    let by_id: HashMap<i32, &PageSummary> = all.iter().map(|p| (p.id, p)).collect();
    let mut cur = by_id.get(&id).and_then(|p| p.parent_id);
    let mut steps = 0;
    while let Some(c) = cur {
        let Some(p) = by_id.get(&c) else { return false };
        if p.layout == "board" && p.owner_edit_only {
            return true;
        }
        // 循環していたら諦める（move_page で防いでいるが念のため）
        steps += 1;
        if steps > all.len() {
            return false;
        }
        cur = p.parent_id;
    }
    false
}

/// 掲示板の配下の、他の人の投稿を扱えないとき（書いた人と管理者以外）のエラー。what は「編集」「移動」など
pub fn ensure_post_owner(acc: &Access, id: i32, created_by: Option<i32>, what: &str) -> AppResult<()> {
    check_post_owner(&acc.viewer, acc.all(), id, created_by, what)
}

fn check_post_owner(v: &Viewer, all: &[PageSummary], id: i32, created_by: Option<i32>, what: &str) -> AppResult<()> {
    if !v.can_manage(created_by) && in_owner_only_board(all, id) {
        return Err(AppError::BadRequest(format!(
            "この掲示板の投稿を{what}できるのは、書いた人と管理者だけです"
        )));
    }
    Ok(())
}

/// ids（ゴミ箱へまとめて移すページ）の中に、「書いた人だけが編集できる」掲示板の配下の、扱えない他の人の投稿があれば断る。
/// 掲示板そのもの（や、その祖先）をゴミ箱へ移して、配下の他の人の投稿をまとめて消すことを防ぐ
pub fn ensure_no_others_posts(acc: &Access, ids: &[i32], what: &str) -> AppResult<()> {
    check_no_others_posts(&acc.viewer, acc.all(), ids, what)
}

fn check_no_others_posts(v: &Viewer, all: &[PageSummary], ids: &[i32], what: &str) -> AppResult<()> {
    let by_id: HashMap<i32, &PageSummary> = all.iter().map(|p| (p.id, p)).collect();
    let blocked = ids.iter().any(|&i| {
        by_id.get(&i).is_some_and(|p| !v.can_manage(p.created_by)) && in_owner_only_board(all, i)
    });
    if blocked {
        return Err(AppError::BadRequest(format!(
            "このページの下に、「投稿は書いた人だけが編集」の掲示板の、他の人の投稿があるため、{what}。\
             扱えるのは、書いた人と管理者だけです"
        )));
    }
    Ok(())
}

/// ロック中のページと、「書いた人だけが編集できる」掲示板の配下の投稿は、作った人と管理者しか編集できない
/// （本文・タイトル・設定・版の復元）
pub fn ensure_editable(acc: &Access, p: &page::Model) -> AppResult<()> {
    check_editable(&acc.viewer, acc.all(), p)
}

fn check_editable(v: &Viewer, all: &[PageSummary], p: &page::Model) -> AppResult<()> {
    if p.is_locked && !v.can_manage(p.created_by) {
        return Err(AppError::BadRequest(
            "このページはロックされています。編集できるのは、ページを作った人と管理者だけです".into(),
        ));
    }
    check_post_owner(v, all, p.id, p.created_by, "編集")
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
            owner_edit_only: false,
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
            owner_edit_only: false,
            publish_at: None,
        };
        let owner = Viewer::User { id: 10, is_admin: false, groups: HashSet::new() };
        let other = Viewer::User { id: 11, is_admin: false, groups: HashSet::new() };
        let admin = Viewer::User { id: 12, is_admin: true, groups: HashSet::new() };
        assert!(check_editable(&other, &[], &p).is_ok());
        p.is_locked = true;
        assert!(check_editable(&owner, &[], &p).is_ok());
        assert!(check_editable(&admin, &[], &p).is_ok());
        assert!(check_editable(&other, &[], &p).is_err());

        // 「書いた人だけが編集できる」掲示板（5）の配下：スレッド 1 とその返信 2。掲示板そのものは対象外
        p.is_locked = false;
        let mut board = summary(5, None, "board");
        board.owner_edit_only = true;
        let all = vec![board, summary(1, Some(5), "page"), summary(2, Some(1), "page")];
        assert!(check_editable(&other, &all, &p).is_err());
        assert!(check_editable(&owner, &all, &p).is_ok());
        assert!(check_editable(&admin, &all, &p).is_ok());
        assert!(in_owner_only_board(&all, 2));
        assert!(!in_owner_only_board(&all, 5));
        // 設定を外した掲示板・タイムラインでは誰でも
        let mut all = all;
        all[0].owner_edit_only = false;
        assert!(check_editable(&other, &all, &p).is_ok());
        all[0].layout = "timeline".into();
        all[0].owner_edit_only = true;
        assert!(!in_owner_only_board(&all, 1));
    }

    #[test]
    fn trashing_a_board_needs_every_post_to_be_yours() {
        // 掲示板 5（作ったのは 11）の下に、10 のスレッド 1 と 11 の返信 2
        let mut board = summary(5, None, "board");
        board.owner_edit_only = true;
        board.created_by = Some(11);
        let mut thread = summary(1, Some(5), "page");
        thread.created_by = Some(10);
        let mut reply = summary(2, Some(1), "page");
        reply.created_by = Some(11);
        let all = vec![board, thread, reply];
        let owner = Viewer::User { id: 10, is_admin: false, groups: HashSet::new() };
        let other = Viewer::User { id: 11, is_admin: false, groups: HashSet::new() };
        let admin = Viewer::User { id: 12, is_admin: true, groups: HashSet::new() };
        // 掲示板ごと：他の人（10）のスレッドがあるので、11 は断られる。10 も 11 の返信があるので断られる
        assert!(check_no_others_posts(&other, &all, &[5, 1, 2], "x").is_err());
        assert!(check_no_others_posts(&owner, &all, &[5, 1, 2], "x").is_err());
        assert!(check_no_others_posts(&admin, &all, &[5, 1, 2], "x").is_ok());
        // 自分の返信だけ
        assert!(check_no_others_posts(&other, &all, &[2], "x").is_ok());
        // 設定を外せば誰でも
        let mut all = all;
        all[0].owner_edit_only = false;
        assert!(check_no_others_posts(&other, &all, &[5, 1, 2], "x").is_ok());
    }
}
