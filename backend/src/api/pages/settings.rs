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
    let changes_access = req.is_draft.is_some() || req.visibility.is_some() || req.group_ids.is_some();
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
    ensure_editable(v, &p)?;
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
        if parent.is_none_or(|pp| pp.layout != "timeline") {
            return Err(AppError::BadRequest("固定できるのはタイムラインの投稿だけです".into()));
        }
    }
    let mut am: page::ActiveModel = p.into();
    if let Some(d) = req.is_draft {
        am.is_draft = Set(d);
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
