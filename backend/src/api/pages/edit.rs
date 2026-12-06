//! ページの作成・本文の編集・編集履歴（版）

use super::*;

const MAX_TITLE_CHARS: usize = 255;
const MAX_ICON_CHARS: usize = 8;
/// 同じ人の連続した編集を1つの版にまとめる時間幅
const REVISION_MERGE_WINDOW_MIN: i64 = 15;
const AUTO_TITLE_CHARS: usize = 40;

fn validate_title(t: &str) -> AppResult<()> {
    if t.chars().count() > MAX_TITLE_CHARS {
        return Err(AppError::BadRequest("タイトルが長すぎます".into()));
    }
    Ok(())
}

fn validate_icon(t: &str) -> AppResult<()> {
    if t.chars().count() > MAX_ICON_CHARS {
        return Err(AppError::BadRequest("アイコンが長すぎます".into()));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct CreateReq {
    pub parent_id: Option<i32>,
    #[serde(default)]
    pub title: String,
    /// タイムラインへの投稿のように、本文付きで作るとき
    pub content: Option<Value>,
    /// 下書きとして作る（タイムラインの「下書き保存」）
    #[serde(default)]
    pub is_draft: bool,
    /// テンプレートから作るとき、テンプレートのアイコンを引き継ぐ
    pub icon: Option<String>,
    /// テンプレートから作るとき、テンプレートの表示形式を引き継ぐ
    pub layout: Option<String>,
    /// テンプレートから作るとき、テンプレートの列定義（データベースページ）を引き継ぐ
    pub db_schema: Option<Value>,
    /// テンプレートから作るとき true にする（本文があってもタイトルを自動生成しない）
    #[serde(default)]
    pub from_template: bool,
    /// 公開範囲（省略時は public。親の範囲は引き継がれるので、親と同じ範囲になる）
    pub visibility: Option<String>,
    /// 公開範囲が groups のとき、見られるグループ
    #[serde(default)]
    pub group_ids: Vec<i32>,
    /// 予約投稿：この日時に公開する（タイムラインへの投稿だけ。それまでは下書き）
    #[serde(default)]
    pub publish_at: Option<DateTime<Utc>>,
}

/// 本文の最初の行から、タイトルを作る（タイムラインの投稿用）
fn auto_title(content: &Value) -> String {
    let text = plaintext::extract(content);
    let line = text.lines().next().unwrap_or("").trim();
    let mut t: String = line.chars().take(AUTO_TITLE_CHARS).collect();
    if line.chars().count() > AUTO_TITLE_CHARS {
        t.push('…');
    }
    t
}

pub async fn create(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Json(req): Json<CreateReq>,
) -> AppResult<Json<PageDetail>> {
    let acc = Access::load(&st.db, Some(&cu)).await?;
    let p = create_page(&st.db, &acc, req).await?;
    Ok(Json(detail(&st.db, p).await?))
}

/// ページを兄弟の末尾に作る（API と CLI で共用）。親は見えるページでなければならない
pub async fn create_page(
    db: &DatabaseConnection,
    acc: &Access,
    req: CreateReq,
) -> AppResult<page::Model> {
    let user_id = acc.viewer.user_id().ok_or(AppError::Unauthorized)?;
    validate_title(&req.title)?;
    let visibility = req.visibility.unwrap_or_else(|| access::PUBLIC.into());
    let group_ids = access::validate(db, &acc.viewer, &visibility, &req.group_ids).await?;
    let content = match req.content {
        Some(c) => Some(sanitize::sanitize_blocks(c).map_err(|e| AppError::BadRequest(e.into()))?),
        None => None,
    };
    let title = match &content {
        Some(c) if req.title.trim().is_empty() && !req.from_template => auto_title(c),
        _ => req.title,
    };
    let icon = match &req.icon {
        Some(i) => {
            validate_icon(i)?;
            i.clone()
        }
        None => String::new(),
    };
    let layout = match req.layout {
        Some(l) if LAYOUTS.contains(&l.as_str()) => l,
        Some(_) => return Err(AppError::BadRequest("不明な表示形式です".into())),
        None => "page".into(),
    };
    let parent = match req.parent_id {
        Some(pid) => Some(find_visible_page(db, pid, acc).await?),
        None => None,
    };
    let now = Utc::now();
    if let Some(t) = req.publish_at {
        crate::scheduled::ensure_timeline_post(parent.as_ref().map(|p| p.layout.as_str()))?;
        crate::scheduled::validate_time(t, now)?;
    }
    // 兄弟の末尾に追加する
    let last = page::Entity::find()
        .filter(match req.parent_id {
            Some(pid) => page::Column::ParentId.eq(pid),
            None => page::Column::ParentId.is_null(),
        })
        .order_by_desc(page::Column::SortOrder)
        .one(db)
        .await?;
    let txn = db.begin().await?;
    let p = page::ActiveModel {
        parent_id: Set(req.parent_id),
        title: Set(title),
        icon: Set(icon),
        content: Set(content.as_ref().map_or("[]".into(), Value::to_string)),
        search_text: Set(Some(content.as_ref().map(plaintext::extract).unwrap_or_default())),
        sort_order: Set(last.map_or(0, |l| l.sort_order + 1)),
        created_by: Set(Some(user_id)),
        updated_by: Set(Some(user_id)),
        // 予約投稿は、タイムラインで公開日時の位置に並ぶよう、投稿日時を公開日時にしておく
        created_at: Set(req.publish_at.unwrap_or(now)),
        updated_at: Set(now),
        version: Set(1),
        is_draft: Set(req.is_draft || req.publish_at.is_some()),
        publish_at: Set(req.publish_at),
        visibility: Set(visibility),
        layout: Set(layout),
        db_schema: Set(req.db_schema.map(|s| s.to_string())),
        is_pinned: Set(false),
        is_template: Set(false),
        ..Default::default()
    }
    .insert(&txn)
    .await?;
    access::set_page_groups(&txn, p.id, &group_ids).await?;
    if let Some(c) = &content {
        replace_links(&txn, p.id, c).await?;
        record_revision(&txn, &p, user_id, true).await?;
    }
    txn.commit().await?;
    Ok(p)
}

/// 保存後の状態を履歴に残す。同じ人が直近に始めた版があればそこへまとめる
pub async fn record_revision(
    db: &impl ConnectionTrait,
    p: &page::Model,
    user_id: i32,
    force_new: bool,
) -> AppResult<()> {
    let now = Utc::now();
    let latest = page_revision::Entity::find()
        .filter(page_revision::Column::PageId.eq(p.id))
        .order_by_desc(page_revision::Column::Id)
        .one(db)
        .await?;
    match latest {
        Some(r)
            if !force_new
                && r.created_by == Some(user_id)
                && now - r.started_at < Duration::minutes(REVISION_MERGE_WINDOW_MIN) =>
        {
            let mut am: page_revision::ActiveModel = r.into();
            am.title = Set(p.title.clone());
            am.icon = Set(p.icon.clone());
            am.content = Set(p.content.clone());
            am.updated_at = Set(now);
            am.update(db).await?;
        }
        _ => {
            page_revision::ActiveModel {
                page_id: Set(p.id),
                title: Set(p.title.clone()),
                icon: Set(p.icon.clone()),
                content: Set(p.content.clone()),
                created_by: Set(Some(user_id)),
                started_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            }
            .insert(db)
            .await?;
        }
    }
    Ok(())
}

pub struct PagePatch {
    pub title: Option<String>,
    pub icon: Option<String>,
    pub content: Option<Value>,
}

/// タイトル・アイコン・本文を更新し、履歴を残す（通常の保存と版の復元で共用）
pub async fn apply_patch(
    db: &impl ConnectionTrait,
    p: page::Model,
    patch: PagePatch,
    user_id: i32,
    force_new_revision: bool,
) -> AppResult<page::Model> {
    let id = p.id;
    let version = p.version;
    let mut am: page::ActiveModel = p.into();
    if let Some(t) = patch.title {
        validate_title(&t)?;
        am.title = Set(t);
    }
    if let Some(i) = patch.icon {
        validate_icon(&i)?;
        am.icon = Set(i);
    }
    if let Some(c) = patch.content {
        let c = sanitize::sanitize_blocks(c).map_err(|e| AppError::BadRequest(e.into()))?;
        am.search_text = Set(Some(plaintext::extract(&c)));
        replace_links(db, id, &c).await?;
        am.content = Set(c.to_string());
    }
    am.version = Set(version + 1);
    am.updated_by = Set(Some(user_id));
    am.updated_at = Set(Utc::now());
    let p = am.update(db).await?;
    record_revision(db, &p, user_id, force_new_revision).await?;
    Ok(p)
}

/// このページから出ているリンクを、本文の内容で作り直す
pub(crate) async fn replace_links(db: &impl ConnectionTrait, from: i32, content: &Value) -> AppResult<()> {
    page_link::Entity::delete_many()
        .filter(page_link::Column::FromPageId.eq(from))
        .exec(db)
        .await?;
    let links: Vec<page_link::ActiveModel> = refs::page_links(content)
        .into_iter()
        .filter(|&to| to != from)
        .map(|to| page_link::ActiveModel {
            from_page_id: Set(from),
            to_page_id: Set(to),
        })
        .collect();
    if !links.is_empty() {
        page_link::Entity::insert_many(links).exec(db).await?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct UpdateReq {
    /// 編集を始めたときの版番号。今の版と違えば 409 を返す（省略時は確認せず上書き）
    base_version: Option<i32>,
    title: Option<String>,
    icon: Option<String>,
    content: Option<Value>,
}

pub async fn update(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Path(id): Path<i32>,
    Json(req): Json<UpdateReq>,
) -> AppResult<Json<PageDetail>> {
    let patch = PagePatch {
        title: req.title,
        icon: req.icon,
        content: req.content,
    };
    let p = update_page(&st.db, &cu.user, id, req.base_version, patch).await?;
    Ok(Json(detail(&st.db, p).await?))
}

/// タイトル・アイコン・本文を、見ている人の権限と版番号を確かめてから更新する（画面の API と /api/v1/ で共用）。
/// base_version が今の版と違えば 409（最新の状態を添える）。None なら確かめない
pub async fn update_page(
    db: &DatabaseConnection,
    user: &user::Model,
    id: i32,
    base_version: Option<i32>,
    patch: PagePatch,
) -> AppResult<page::Model> {
    let txn = db.begin().await?;
    let p = find_live_page_for_update(&txn, id).await?;
    // 行ロックを取った後に、同じトランザクションで判定する
    let acc = Access::for_user(&txn, user, Scope::Live).await?;
    acc.ensure_visible(id)?;
    ensure_editable(&acc.viewer, &p)?;
    if base_version.is_some_and(|v| v != p.version) {
        let latest = serde_json::to_value(detail(&txn, p).await?).map_err(anyhow::Error::from)?;
        return Err(AppError::Conflict(latest));
    }
    let p = apply_patch(&txn, p, patch, user.id, false).await?;
    txn.commit().await?;
    Ok(p)
}

/// 検索用テキストが未生成のページ（マイグレーション直後のデータ）について、検索用テキストとリンク表を作る
pub async fn backfill_index(db: &DatabaseConnection) -> AppResult<()> {
    let pages = page::Entity::find()
        .filter(page::Column::SearchText.is_null())
        .all(db)
        .await?;
    for p in pages {
        let v: Value = serde_json::from_str(&p.content).unwrap_or_else(|_| json!([]));
        replace_links(db, p.id, &v).await?;
        let mut am: page::ActiveModel = p.into();
        am.search_text = Set(Some(plaintext::extract(&v)));
        am.update(db).await?;
    }
    Ok(())
}
