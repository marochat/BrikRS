//! ページの設定（下書き・公開範囲・表示形式・ピン留め・テンプレート・ロックなど）

use super::{database::sanitize_properties, *};

#[derive(Deserialize)]
pub struct SettingsReq {
    /// 下書き・公開範囲は、作った人と管理者だけが変えられる
    is_draft: Option<bool>,
    visibility: Option<String>,
    /// visibility と一緒に送る（groups のときの見られるグループ）
    group_ids: Option<Vec<i32>>,
    layout: Option<String>,
    is_pinned: Option<bool>,
    is_template: Option<bool>,
    /// データベースページ自身の列定義（置き換え）。[] で全削除
    db_schema: Option<Value>,
    /// 行の列の値（置き換え）。{} で全消去
    properties: Option<Value>,
    /// タイムラインのページでのゲストコメント・リアクションの受け付け
    allow_guest_comments: Option<bool>,
    allow_reactions: Option<bool>,
    /// ロックは、作った人と管理者だけが掛け外しできる
    is_locked: Option<bool>,
    /// 掲示板の設定「投稿は書いた人と管理者だけが編集できる」。ロックと同じく、作った人と管理者だけが変えられる
    owner_edit_only: Option<bool>,
    /// 予約投稿の日時：日時なら予約（下書きにして、その日時に公開）、null なら予約の取り消し（下書きのまま）。
    /// 省略すると変えない。is_draft を変えると予約は取り消される（false なら今すぐ公開）
    #[serde(default, deserialize_with = "present")]
    publish_at: Option<Option<DateTime<Utc>>>,
}

/// 省略（None）と null（Some(None)）を区別する
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<DateTime<Utc>>>, D::Error> {
    Option::<DateTime<Utc>>::deserialize(d).map(Some)
}

/// 公開 / 下書き、表示形式、ピン留め、テンプレート、データベースの列定義・行の値、
/// ゲストコメント・リアクションの受け付けの切り替え（本文の版は増やさない）
pub async fn update_settings(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Path(id): Path<i32>,
    Json(req): Json<SettingsReq>,
) -> AppResult<Json<PageDetail>> {
    let acc = Access::load(&st.db, Some(&cu)).await?;
    let v = &acc.viewer;
    let p = find_visible_page(&st.db, id, &acc).await?;
    let parent_id = p.parent_id;
    let changes_access =
        req.is_draft.is_some() || req.visibility.is_some() || req.group_ids.is_some() || req.publish_at.is_some();
    if changes_access && !v.can_manage(p.created_by) {
        return Err(AppError::BadRequest(
            "下書き・公開範囲を変えられるのは、ページを作った人と管理者だけです".into(),
        ));
    }
    if req.is_locked.is_some() && !v.can_manage(p.created_by) {
        return Err(AppError::BadRequest(
            "ロックを掛けたり外したりできるのは、ページを作った人と管理者だけです".into(),
        ));
    }
    if let Some(on) = req.owner_edit_only {
        if !v.can_manage(p.created_by) {
            return Err(AppError::BadRequest(
                "「投稿は書いた人だけが編集」を変えられるのは、掲示板を作った人と管理者だけです".into(),
            ));
        }
        if on && req.layout.as_deref().unwrap_or(&p.layout) != "board" {
            return Err(AppError::BadRequest("「投稿は書いた人だけが編集」は掲示板のページの設定です".into()));
        }
    }
    // 「投稿は書いた人だけが編集」の掲示板は、表示形式を変えると制限が外れる（掲示板でなくなると判定が効かない）。
    // 設定そのものと同じく、変えられるのは掲示板を作った人と管理者だけ
    if p.owner_edit_only
        && req.layout.as_deref().is_some_and(|l| l != p.layout)
        && !v.can_manage(p.created_by)
    {
        return Err(AppError::BadRequest(
            "「投稿は書いた人だけが編集」の掲示板の表示形式を変えられるのは、掲示板を作った人と管理者だけです".into(),
        ));
    }
    ensure_editable(&acc, &p)?;
    // 公開範囲とグループは組で置き換える（片方だけなら、もう片方は今の値）
    let new_access = match (&req.visibility, &req.group_ids) {
        (None, None) => None,
        (vis, gs) => {
            let vis = vis.clone().unwrap_or_else(|| p.visibility.clone());
            let gs = match gs {
                Some(g) => g.clone(),
                None => access::groups_of_page(&st.db, id).await?,
            };
            Some((access::validate(&st.db, v, &vis, &gs).await?, vis))
        }
    };
    // 固定できるのはタイムラインの直下の投稿だけ（返信は固定しない）
    if req.is_pinned == Some(true) {
        let parent = match parent_id {
            Some(pid) => page::Entity::find_by_id(pid).one(&st.db).await?,
            None => None,
        };
        if parent.is_none_or(|pp| !has_posts(&pp.layout)) {
            return Err(AppError::BadRequest("固定できるのはタイムラインの投稿・掲示板のスレッドだけです".into()));
        }
    }
    let now = Utc::now();
    if let Some(Some(t)) = req.publish_at {
        if req.is_draft == Some(false) {
            return Err(AppError::BadRequest("予約と公開は一緒に指定できません".into()));
        }
        let parent = match parent_id {
            Some(pid) => page::Entity::find_by_id(pid).one(&st.db).await?,
            None => None,
        };
        crate::scheduled::ensure_timeline_post(parent.as_ref().map(|pp| pp.layout.as_str()))?;
        crate::scheduled::validate_time(t, now)?;
    }
    let was_scheduled = p.publish_at.is_some();
    let mut am: page::ActiveModel = p.into();
    if let Some(d) = req.is_draft {
        am.is_draft = Set(d);
    }
    match req.publish_at {
        // 予約：下書きにして、タイムラインで公開日時の位置に並ぶよう投稿日時も合わせる
        Some(Some(t)) => {
            am.is_draft = Set(true);
            am.publish_at = Set(Some(t));
            am.created_at = Set(t);
        }
        // 予約の取り消し・下書きの切り替え：投稿日時を今にする（未来の日時のまま残さない）
        _ if was_scheduled && (req.publish_at.is_some() || req.is_draft.is_some()) => {
            am.publish_at = Set(None);
            am.created_at = Set(now);
        }
        _ => {}
    }
    if let Some(pin) = req.is_pinned {
        am.is_pinned = Set(pin);
    }
    if let Some(t) = req.is_template {
        am.is_template = Set(t);
    }
    if let Some(l) = req.layout {
        if !LAYOUTS.contains(&l.as_str()) {
            return Err(AppError::BadRequest("不明な表示形式です".into()));
        }
        am.layout = Set(l);
    }
    if let Some(v) = req.allow_guest_comments {
        am.allow_guest_comments = Set(v);
    }
    if let Some(v) = req.allow_reactions {
        am.allow_reactions = Set(v);
    }
    if let Some(l) = req.is_locked {
        am.is_locked = Set(l);
    }
    if let Some(o) = req.owner_edit_only {
        am.owner_edit_only = Set(o);
    }
    if let Some(s) = req.db_schema {
        am.db_schema = Set(Some(s.to_string()));
    }
    if let Some(props) = req.properties {
        let props = sanitize_properties(&st.db, parent_id, props).await?;
        am.properties = Set(Some(props.to_string()));
    }
    let txn = st.db.begin().await?;
    if let Some((groups, vis)) = new_access {
        am.visibility = Set(vis);
        access::set_page_groups(&txn, id, &groups).await?;
    }
    let p = am.update(&txn).await?;
    txn.commit().await?;
    Ok(Json(detail(&st.db, p).await?))
}
