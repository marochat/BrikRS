//! ページの移動と、ゴミ箱へ移す（子孫ごと）

use super::*;

/// ロック中のページは、作った人・管理者でも移動・ゴミ箱にできない（先にロックを外す）。
/// ゴミ箱は子孫もまとめて移すので、子孫にロック中のページがあっても断る
fn ensure_unlocked(all: &[PageSummary], ids: &[i32], root: i32, what: &str) -> AppResult<()> {
    if all.iter().any(|p| p.id == root && p.is_locked) {
        return Err(AppError::BadRequest(format!(
            "このページはロックされているため、{what}。先に「…」メニューからロックを外してください"
        )));
    }
    let ids: HashSet<i32> = ids.iter().copied().collect();
    let locked: Vec<String> = all
        .iter()
        .filter(|p| p.is_locked && p.id != root && ids.contains(&p.id))
        .map(|p| format!("「{}」", if p.title.trim().is_empty() { "無題" } else { p.title.as_str() }))
        .collect();
    if !locked.is_empty() {
        return Err(AppError::BadRequest(format!(
            "このページの下に、ロックされたページ{}があるため、{what}。ロックを外せるのは、そのページを作った人と管理者です",
            locked.join("")
        )));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct MoveReq {
    parent_id: Option<i32>,
    /// 新しい親の子の中での位置（0始まり）。省略時は末尾
    index: Option<usize>,
}

pub async fn move_page(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Path(id): Path<i32>,
    Json(req): Json<MoveReq>,
) -> AppResult<Json<Vec<PageSummary>>> {
    let acc = Access::load(&st.db, Some(&cu)).await?;
    move_checked(&st.db, &acc, id, req.parent_id, req.index).await?;
    // 移した後のツリーを返す
    Ok(Json(acc.reload(&st.db, Scope::Live).await?.visible()))
}

/// 見ている人の権限を確かめてから移す（画面の API と /api/v1/ で共用）
pub async fn move_checked(
    db: &DatabaseConnection,
    acc: &Access,
    id: i32,
    parent_id: Option<i32>,
    index: Option<usize>,
) -> AppResult<()> {
    acc.ensure_visible(id)?;
    if let Some(pid) = parent_id {
        acc.ensure_visible(pid)?;
    }
    let all = acc.all();
    let Some(me) = acc.summary(id) else { return Err(AppError::NotFound) };
    ensure_post_owner(acc, id, me.created_by, "移動")?;
    // 祖先の下書き・公開範囲の制限が変わる移動は、見える人が増える（外へ出す）か、減る（他の人の
    // ページを自分の下書きの下へ入れると、作った人も見られなくなる）。それを決められるのは作った人と管理者。
    // 同じ制限の中での付け替え（同じグループのページの下どうし）は誰でもできる
    if access::restricting_ancestors(all, me.parent_id)
        != access::restricting_ancestors(all, parent_id)
        && !acc.viewer.can_manage(me.created_by)
    {
        return Err(AppError::BadRequest(
            "移す前と後で、親ページの下書き・公開範囲の制限が変わります。そういう移動ができるのは、このページを作った人と管理者だけです（見られる人が変わるため）".into(),
        ));
    }
    move_to(db, all, id, parent_id, index).await
}

/// ページを parent_id の子の index 番目（省略時は末尾）へ移す（API と CLI で共用）。
/// all はゴミ箱を除いた全ページ（見えるかどうかの判定は呼ぶ側で済ませておく）
pub async fn move_to(
    db: &DatabaseConnection,
    all: &[PageSummary],
    id: i32,
    parent_id: Option<i32>,
    index: Option<usize>,
) -> AppResult<()> {
    if !all.iter().any(|p| p.id == id) {
        return Err(AppError::NotFound);
    }
    // 子ページは一緒に動くだけで、親との関係は変わらないので、子孫のロックは見ない
    ensure_unlocked(all, &[id], id, "移動できません")?;
    // 自分自身や自分の子孫の下には移動できない（ゴミ箱内のページの下にも移動できない）
    if let Some(pid) = parent_id {
        let parent_of: HashMap<i32, Option<i32>> =
            all.iter().map(|p| (p.id, p.parent_id)).collect();
        let mut cur = Some(pid);
        while let Some(c) = cur {
            if c == id {
                return Err(AppError::BadRequest(
                    "自分自身やその子ページの下には移動できません".into(),
                ));
            }
            cur = *parent_of.get(&c).ok_or(AppError::NotFound)?;
        }
    }

    let mut siblings: Vec<i32> = all
        .iter()
        .filter(|p| p.parent_id == parent_id && p.id != id)
        .map(|p| p.id)
        .collect();
    let idx = index.unwrap_or(siblings.len()).min(siblings.len());
    siblings.insert(idx, id);

    let txn = db.begin().await?;
    for (order, sid) in siblings.into_iter().enumerate() {
        page::ActiveModel {
            id: Set(sid),
            parent_id: Set(parent_id),
            sort_order: Set(order as i32),
            ..Default::default()
        }
        .update(&txn)
        .await?;
    }
    txn.commit().await?;
    Ok(())
}

/// ゴミ箱へ移す（子孫もまとめて）。完全な削除は trash.rs
pub async fn delete(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Path(id): Path<i32>,
) -> AppResult<Json<Value>> {
    let acc = Access::load(&st.db, Some(&cu)).await?;
    let count = trash_checked(&st.db, &acc, id).await?;
    Ok(Json(json!({ "trashed": count })))
}

/// 見ている人の権限を確かめてからゴミ箱へ移す（画面の API と /api/v1/ で共用）
pub async fn trash_checked(db: &DatabaseConnection, acc: &Access, id: i32) -> AppResult<usize> {
    let user_id = acc.viewer.user_id().ok_or(AppError::Unauthorized)?;
    acc.ensure_visible(id)?;
    // 「書いた人だけが編集できる」掲示板の投稿は、書いた人と管理者だけ（下の返信は一緒に移る）
    ensure_post_owner(acc, id, acc.summary(id).and_then(|p| p.created_by), "ゴミ箱へ移")?;
    // 見えないページ（他の人の下書きなど）まで一緒にゴミ箱へ入れてしまわないように
    let pairs: Vec<(i32, Option<i32>)> = acc.all().iter().map(|p| (p.id, p.parent_id)).collect();
    let ids: Vec<i32> = subtree_levels(&pairs, id).into_iter().flatten().collect();
    if ids.iter().any(|i| acc.hidden().contains(i)) {
        return Err(AppError::BadRequest(
            "このページの下に、あなたには見えないページ（他の人の下書きなど）があるため、ゴミ箱へ移せません".into(),
        ));
    }
    // 掲示板そのもの（やその祖先）を移して、配下の他の人の投稿をまとめてゴミ箱へ入れることもできない
    ensure_no_others_posts(acc, &ids, "ゴミ箱へ移せません")?;
    trash_page(db, acc.all(), id, user_id).await
}

/// ページを子孫ごとゴミ箱へ移し、移した件数を返す（API と CLI で共用）。
/// all はゴミ箱を除いた全ページ（見えるかどうかの判定は呼ぶ側で済ませておく）
pub async fn trash_page(
    db: &DatabaseConnection,
    all: &[PageSummary],
    id: i32,
    user_id: i32,
) -> AppResult<usize> {
    if !all.iter().any(|p| p.id == id) {
        return Err(AppError::NotFound);
    }
    // 既にゴミ箱にある子孫は all に含まれないので、それぞれの削除単位のまま残る
    let pairs: Vec<(i32, Option<i32>)> = all.iter().map(|p| (p.id, p.parent_id)).collect();
    let ids: Vec<i32> = subtree_levels(&pairs, id).into_iter().flatten().collect();
    ensure_unlocked(all, &ids, id, "ゴミ箱へ移せません")?;
    let count = ids.len();
    page::Entity::update_many()
        .col_expr(page::Column::DeletedAt, Utc::now().into())
        .col_expr(page::Column::DeletedBy, user_id.into())
        .col_expr(page::Column::TrashRootId, id.into())
        .filter(page::Column::Id.is_in(ids))
        .exec(db)
        .await?;
    Ok(count)
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::pages::tests::summary;

    #[test]
    fn locked_pages_block_move_and_trash() {
        // 1 → 2（ロック）→ 3、1 → 4
        let mut all = vec![
            summary(1, None, "page"),
            summary(2, Some(1), "page"),
            summary(3, Some(2), "page"),
            summary(4, Some(1), "page"),
        ];
        all[1].is_locked = true;
        all[1].title = "鍵".into();
        // ロック中のページ自身は、移動もゴミ箱もできない
        assert!(ensure_unlocked(&all, &[2], 2, "移動できません").is_err());
        assert!(ensure_unlocked(&all, &[2, 3], 2, "ゴミ箱へ移せません").is_err());
        // 子孫にロック中のページがあれば、親もゴミ箱にできない（名前を出す）
        match ensure_unlocked(&all, &[1, 2, 3, 4], 1, "ゴミ箱へ移せません") {
            Err(AppError::BadRequest(m)) => assert!(m.contains("「鍵」"), "{m}"),
            _ => panic!("断るはず"),
        }
        // ロックは子には効かない
        assert!(ensure_unlocked(&all, &[3], 3, "ゴミ箱へ移せません").is_ok());
        assert!(ensure_unlocked(&all, &[1], 1, "移動できません").is_ok());
        assert!(ensure_unlocked(&all, &[4], 4, "ゴミ箱へ移せません").is_ok());
    }
}
