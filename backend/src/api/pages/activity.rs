//! タイムラインの新着
//!
//! - 最近の更新の「タイムラインの新着（N日間）」：タイムラインごとの、最近 N 日の投稿・返信の数（N は管理 › サイトで。既定は7）
//! - サイドバーの「新着 N」：タイムラインを最後に開いたあとの投稿・返信の数（自分の投稿は除く）
//!
//! どちらも投稿日時（created_at）で数える。編集では増えない。予約投稿は公開日時が created_at になる（scheduled.rs）。
//! 見えないもの、下書きの投稿・返信、下書きの投稿の下の返信は数えない（新着として知らせるものではない）

use super::*;
use crate::entity::timeline_read;
use sea_orm::sea_query::OnConflict;

/// 一度も開いていないタイムラインの「新着」は、この日数の分を数える
pub(super) const UNSEEN_DAYS: i64 = 7;
/// 「新着」をさかのぼる上限（日）。長く開いていなくても、これより古い投稿は数えない
pub(super) const UNREAD_MAX_DAYS: i64 = 30;
/// ゲストが送れる、開いた時刻の数の上限
const MAX_GUEST_SEEN: usize = 500;

#[derive(FromQueryResult)]
struct NewPage {
    id: i32,
    created_at: DateTime<Utc>,
    created_by: Option<i32>,
}

/// タイムラインの新しい投稿・返信 1件
struct NewInTimeline {
    timeline: i32,
    reply: bool,
    created_at: DateTime<Utc>,
    created_by: Option<i32>,
}

/// from 以降に投稿された、見える投稿・返信（下書きと、下書きの投稿の下の返信は除く）
async fn new_in_timelines(
    db: &impl ConnectionTrait,
    acc: &Access,
    from: DateTime<Utc>,
) -> AppResult<Vec<NewInTimeline>> {
    let rows = page::Entity::find()
        .select_only()
        .columns([page::Column::Id, page::Column::CreatedAt, page::Column::CreatedBy])
        .filter(page::Column::DeletedAt.is_null())
        .filter(page::Column::IsDraft.eq(false))
        .filter(page::Column::CreatedAt.gt(from))
        .into_model::<NewPage>()
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .filter(|r| acc.can_see(r.id))
        .filter_map(|r| {
            let (timeline, chain) = thread_position(acc.all(), r.id)?;
            if chain.iter().any(|c| acc.summary(*c).is_some_and(|p| p.is_draft)) {
                return None;
            }
            Some(NewInTimeline { timeline, reply: !chain.is_empty(), created_at: r.created_at, created_by: r.created_by })
        })
        .collect())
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
    let days = crate::api::site::current(&st).timeline_activity_days();
    if days == 0 {
        return Ok(Json(vec![]));
    }
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    Ok(Json(timeline_activity_items(&st.db, &acc, days).await?))
}

/// タイムラインごとの、最近 days 日の投稿・返信の数（新しい動きの順）。自分の投稿も数える
pub async fn timeline_activity_items(db: &DatabaseConnection, acc: &Access, days: i64) -> AppResult<Vec<Value>> {
    let from = Utc::now() - Duration::days(days);
    let mut by_tl: HashMap<i32, Activity> = HashMap::new();
    for n in new_in_timelines(db, acc, from).await? {
        let a = by_tl.entry(n.timeline).or_default();
        if n.reply {
            a.replies += 1;
        } else {
            a.posts += 1;
        }
        if a.latest.is_none_or(|(t, _)| n.created_at > t) {
            a.latest = Some((n.created_at, n.created_by));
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

#[derive(Deserialize)]
pub struct UnreadQuery {
    /// ゲストだけ：開いた時刻（`id:UNIX秒` をカンマ区切り。ブラウザの localStorage にあるもの）
    #[serde(default)]
    seen: String,
}

/// ゲストの seen を読む（読めない項目は捨てる）
pub(super) fn parse_guest_seen(s: &str) -> HashMap<i32, DateTime<Utc>> {
    s.split(',')
        .filter_map(|kv| {
            let (k, v) = kv.split_once(':')?;
            let at = DateTime::from_timestamp(v.trim().parse().ok()?, 0)?;
            Some((k.trim().parse().ok()?, at))
        })
        .take(MAX_GUEST_SEEN)
        .collect()
}

/// タイムラインごとの「新着」の数（数が 0 のタイムラインは出さない）：`[{ "id": 12, "count": 3 }]`
///
/// ログインしている人は DB の開いた時刻（timeline_reads）、ゲストは `?seen=` で送られた時刻から数える。
/// 一度も開いていなければ最近 UNSEEN_DAYS 日、どちらも UNREAD_MAX_DAYS 日より前にはさかのぼらない。
/// ログインしている人の自分の投稿は数えない
pub async fn timeline_unread(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    Query(q): Query<UnreadQuery>,
) -> AppResult<Json<Vec<Value>>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    let me = cu.as_ref().map(|c| c.user.id);
    let seen: HashMap<i32, DateTime<Utc>> = match me {
        Some(uid) => timeline_read::Entity::find()
            .filter(timeline_read::Column::UserId.eq(uid))
            .all(&st.db)
            .await?
            .into_iter()
            .map(|r| (r.page_id, r.seen_at))
            .collect(),
        None => parse_guest_seen(&q.seen),
    };
    let now = Utc::now();
    let floor = now - Duration::days(UNREAD_MAX_DAYS);
    let unseen = now - Duration::days(UNSEEN_DAYS);
    let since = |tl: i32| seen.get(&tl).copied().unwrap_or(unseen).max(floor);
    let from = seen.values().copied().chain([unseen]).min().unwrap_or(unseen).max(floor);
    let mut counts: HashMap<i32, u32> = HashMap::new();
    for n in new_in_timelines(&st.db, &acc, from).await? {
        if (me.is_some() && n.created_by == me) || n.created_at <= since(n.timeline) {
            continue;
        }
        *counts.entry(n.timeline).or_default() += 1;
    }
    let mut items: Vec<_> = counts.into_iter().collect();
    items.sort();
    Ok(Json(items.into_iter().map(|(id, count)| json!({ "id": id, "count": count })).collect()))
}

/// タイムライン・掲示板・掲示板のスレッドを開いた（今の時刻を、開いた時刻として残す）。見えないページは 404、それ以外は 400。
/// スレッドの開いた時刻は、掲示板の一覧の「未読 N」とスレッドの中の「NEW」に使う
///
/// 返すのは前に開いた時刻（初めてなら null）：`{ "previous": "…" }`。画面はこれより後の投稿・返信に「NEW」を付ける
pub async fn mark_seen(
    State(st): State<AppState>,
    AuthUser(cu): AuthUser,
    Path(id): Path<i32>,
) -> AppResult<Json<Value>> {
    let acc = Access::load(&st.db, Some(&cu)).await?;
    acc.ensure_visible(id)?;
    let is_thread = |p: &PageSummary| p.parent_id.and_then(|b| acc.summary(b)).is_some_and(|b| b.layout == "board");
    if acc.summary(id).is_none_or(|p| !has_posts(&p.layout) && !is_thread(p)) {
        return Err(AppError::BadRequest("タイムライン・掲示板・掲示板のスレッドではありません".into()));
    }
    let previous = timeline_read::Entity::find_by_id((cu.user.id, id))
        .one(&st.db)
        .await?
        .map(|r| r.seen_at);
    timeline_read::Entity::insert(timeline_read::ActiveModel {
        user_id: Set(cu.user.id),
        page_id: Set(id),
        seen_at: Set(Utc::now()),
    })
    .on_conflict(
        OnConflict::columns([timeline_read::Column::UserId, timeline_read::Column::PageId])
            .update_column(timeline_read::Column::SeenAt)
            .to_owned(),
    )
    .exec(&st.db)
    .await?;
    Ok(Json(json!({ "previous": previous })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_seen() {
        let m = parse_guest_seen("12:1765000000, 15:1765000100,x:1,7:y,,9");
        assert_eq!(m.len(), 2);
        assert_eq!(m[&12].timestamp(), 1765000000);
        assert_eq!(m[&15].timestamp(), 1765000100);
        assert!(parse_guest_seen("").is_empty());
    }
}
