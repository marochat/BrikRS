//! 掲示板：スレッドの一覧（板ごと・すべての板）
//!
//! 掲示板（layout = "board"）はタイムラインの仲間で、直下の子ページがスレッド、その下が返信。
//! 一覧はスレッドの「最後の動き」（スレッド自身か、その下の返信の一番新しい投稿日時）の新しい順。
//!
//! 最後の動きは DB の列に持たず、リクエストのたびに見えるものだけから計算する。
//! 列に保存すると、見えない返信（グループ限定・下書き）でもスレッドが上がり、書き込みがあったことが伝わってしまうため。
//! 下書きの返信と、その下の返信は、返信数にも最後の動きにも数えない（新着の数え方と同じ）
//!
//! 未読：スレッドを最後に開いた時刻（ログイン中は timeline_reads、ゲストは `?seen=`）より後の、他の人の返信の数と、
//! 他の人の新しいスレッドの印。一度も開いていなければ最近7日、30日より前にはさかのぼらない（サイドバーの「新着 N」と同じ）

use super::activity::{UNREAD_MAX_DAYS, UNSEEN_DAYS, parse_guest_seen};
use super::*;
use crate::entity::timeline_read;

const MAX_THREADS_PER_REQUEST: usize = 20;

/// スレッド1件の数え上げ
#[derive(Debug, PartialEq)]
struct ThreadStat {
    id: i32,
    replies: u32,
    last_at: DateTime<Utc>,
    last_by: Option<i32>,
    /// 前に開いたあとの、他の人の返信の数
    unread: u32,
}

/// 未読の数え方：スレッドごとの境目（前に開いた時刻など）と、見ている人（ゲストなら None。自分の書き込みは数えない）
struct Unread<'a> {
    since: &'a dyn Fn(i32) -> DateTime<Utc>,
    me: Option<i32>,
}

/// threads のそれぞれについて、返信の数・最後の動き・未読の数。
/// kids は見える・下書きでないページの親子（下書きのページはここに入れないので、その下もたどらない）、
/// info は各ページの (投稿日時, 作った人)。info に無いスレッドは出さない
fn thread_stats(
    threads: &[i32],
    kids: &HashMap<i32, Vec<i32>>,
    info: &HashMap<i32, (DateTime<Utc>, Option<i32>)>,
    un: &Unread,
) -> Vec<ThreadStat> {
    threads
        .iter()
        .filter_map(|&t| {
            let &(mut last_at, mut last_by) = info.get(&t)?;
            let since = (un.since)(t);
            let (mut replies, mut unread) = (0, 0);
            let mut stack: Vec<i32> = kids.get(&t).cloned().unwrap_or_default();
            while let Some(r) = stack.pop() {
                if let Some(&(at, by)) = info.get(&r) {
                    replies += 1;
                    if at > last_at {
                        (last_at, last_by) = (at, by);
                    }
                    if at > since && (un.me.is_none() || by != un.me) {
                        unread += 1;
                    }
                }
                stack.extend(kids.get(&r).into_iter().flatten());
            }
            Some(ThreadStat { id: t, replies, last_at, last_by, unread })
        })
        .collect()
}

/// 最後の動きの新しい順（同じ時刻なら id の大きい順）に並べ、before より後ろの分から limit 件。
/// 戻り値の bool は、まだ続きがあるか
fn page_of(mut stats: Vec<ThreadStat>, before: Option<(DateTime<Utc>, i32)>, limit: usize) -> (Vec<ThreadStat>, bool) {
    stats.sort_by_key(|s| std::cmp::Reverse((s.last_at, s.id)));
    if let Some(cur) = before {
        stats.retain(|s| (s.last_at, s.id) < cur);
    }
    let more = stats.len() > limit;
    stats.truncate(limit);
    (stats, more)
}

#[derive(FromQueryResult)]
struct Row {
    id: i32,
    created_at: DateTime<Utc>,
    created_by: Option<i32>,
    is_pinned: bool,
    publish_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
pub struct ThreadsQuery {
    /// 続きの読み込み：前に受け取った最後のスレッドの last_activity_at と id
    before_at: Option<DateTime<Utc>>,
    before_id: Option<i32>,
    /// ゲストだけ：スレッドを開いた時刻（`id:UNIX秒` をカンマ区切り。ブラウザの localStorage にあるもの）
    #[serde(default)]
    seen: String,
    /// 未読（unread が 1以上か is_new）のスレッドだけ。続きの読み込みも同じ条件で
    #[serde(default)]
    unread: bool,
}

impl ThreadsQuery {
    fn cursor(&self) -> AppResult<Option<(DateTime<Utc>, i32)>> {
        match (self.before_at, self.before_id) {
            (Some(at), Some(id)) => Ok(Some((at, id))),
            (None, None) => Ok(None),
            _ => Err(AppError::BadRequest("before_at と before_id は一緒に指定してください".into())),
        }
    }
}

/// boards（見える掲示板）の下のスレッドを数えて、一覧の JSON にする。
/// split_pinned なら、ピン留めのスレッドを pinned として別に返す（続きの読み込みでは返さない）
async fn list(
    db: &impl ConnectionTrait,
    acc: &Access,
    boards: &[i32],
    q: &ThreadsQuery,
    split_pinned: bool,
) -> AppResult<Value> {
    let me = acc.viewer.user_id();
    let cursor = q.cursor()?;
    let visible: Vec<&PageSummary> = acc.all().iter().filter(|p| acc.can_see(p.id)).collect();
    let threads: Vec<i32> = visible
        .iter()
        .filter(|p| p.parent_id.is_some_and(|pid| boards.contains(&pid)))
        .map(|p| p.id)
        .collect();
    if threads.is_empty() {
        return Ok(json!({ "pinned": [], "threads": [], "has_more": false }));
    }
    // スレッドの下の、見える・下書きでない返信（下書きの下はたどらない）
    let mut kids: HashMap<i32, Vec<i32>> = HashMap::new();
    for p in visible.iter().filter(|p| !p.is_draft) {
        if let Some(pid) = p.parent_id {
            kids.entry(pid).or_default().push(p.id);
        }
    }
    let mut ids = threads.clone();
    let mut stack = threads.clone();
    while let Some(id) = stack.pop() {
        for &k in kids.get(&id).into_iter().flatten() {
            ids.push(k);
            stack.push(k);
        }
    }
    let rows: Vec<Row> = page::Entity::find()
        .select_only()
        .columns([
            page::Column::Id,
            page::Column::CreatedAt,
            page::Column::CreatedBy,
            page::Column::IsPinned,
            page::Column::PublishAt,
        ])
        .filter(page::Column::Id.is_in(ids))
        .filter(page::Column::DeletedAt.is_null())
        .into_model::<Row>()
        .all(db)
        .await?;
    let info: HashMap<i32, (DateTime<Utc>, Option<i32>)> =
        rows.iter().map(|r| (r.id, (r.created_at, r.created_by))).collect();
    let extra: HashMap<i32, &Row> = rows.iter().map(|r| (r.id, r)).collect();
    // 開いた時刻：ログイン中は DB、ゲストは送られた分
    let seen: HashMap<i32, DateTime<Utc>> = match me {
        Some(uid) => timeline_read::Entity::find()
            .filter(timeline_read::Column::UserId.eq(uid))
            .filter(timeline_read::Column::PageId.is_in(threads.clone()))
            .all(db)
            .await?
            .into_iter()
            .map(|r| (r.page_id, r.seen_at))
            .collect(),
        None => parse_guest_seen(&q.seen),
    };
    let now = Utc::now();
    let floor = now - Duration::days(UNREAD_MAX_DAYS);
    let unseen = now - Duration::days(UNSEEN_DAYS);
    let since = |t: i32| seen.get(&t).copied().unwrap_or(unseen).max(floor);
    let mut stats = thread_stats(&threads, &kids, &info, &Unread { since: &since, me });
    let is_new = |id: i32| {
        let p = acc.summary(id);
        let r = extra.get(&id);
        p.is_some_and(|p| !p.is_draft && (me.is_none() || p.created_by != me))
            && r.is_some_and(|r| r.created_at > since(id))
    };
    if q.unread {
        stats.retain(|s| s.unread > 0 || is_new(s.id));
    }
    let is_pinned = |s: &ThreadStat| split_pinned && extra.get(&s.id).is_some_and(|r| r.is_pinned);
    let (pinned, rest): (Vec<ThreadStat>, Vec<ThreadStat>) = stats.into_iter().partition(|s| is_pinned(s));
    let (mut pinned, _) = page_of(pinned, None, usize::MAX);
    if cursor.is_some() {
        pinned.clear();
    }
    let (page_items, has_more) = page_of(rest, cursor, MAX_THREADS_PER_REQUEST);
    let users = user_cards(
        db,
        pinned
            .iter()
            .chain(&page_items)
            .flat_map(|s| [s.last_by, acc.summary(s.id).and_then(|p| p.created_by)]),
    )
    .await?;
    let card = |id: Option<i32>| {
        id.and_then(|i| users.get(&i)).map(|c| json!({ "name": c.name, "avatar": c.avatar }))
    };
    let to_json = |s: &ThreadStat| -> Option<Value> {
        let p = acc.summary(s.id)?;
        let r = extra.get(&s.id)?;
        let board = p.parent_id.and_then(|b| acc.summary(b));
        Some(json!({
            "id": s.id,
            "board": board.map(|b| json!({ "id": b.id, "title": b.title, "icon": b.icon })),
            "title": p.title,
            "icon": p.icon,
            "created_at": r.created_at,
            "created_by": card(p.created_by),
            "replies": s.replies,
            "unread": s.unread,
            // 他の人の、前に開いたあと（一度も開いていなければ最近7日）に立ったスレッド
            "is_new": is_new(s.id),
            "last_activity_at": s.last_at,
            "last_by": card(s.last_by),
            "is_pinned": r.is_pinned,
            "is_draft": p.is_draft,
            "visibility": p.visibility,
            "is_locked": p.is_locked,
            "publish_at": r.publish_at,
        }))
    };
    Ok(json!({
        "pinned": pinned.iter().filter_map(to_json).collect::<Vec<_>>(),
        "threads": page_items.iter().filter_map(to_json).collect::<Vec<_>>(),
        "has_more": has_more,
    }))
}

/// 掲示板のスレッドの一覧：`{ pinned, threads, has_more }`。見えないページ・掲示板でないページは 404
pub async fn threads(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    Path(id): Path<i32>,
    Query(q): Query<ThreadsQuery>,
) -> AppResult<Json<Value>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    acc.ensure_visible(id)?;
    if acc.summary(id).is_none_or(|p| p.layout != "board") {
        return Err(AppError::NotFound);
    }
    Ok(Json(list(&st.db, &acc, &[id], &q, true).await?))
}

/// すべての掲示板のスレッド（見える掲示板だけ。ピン留めも区別せず、最後の動きの順）：`{ pinned: [], threads, has_more }`
pub async fn all_threads(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    Query(q): Query<ThreadsQuery>,
) -> AppResult<Json<Value>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    let boards: Vec<i32> = acc
        .all()
        .iter()
        .filter(|p| p.layout == "board" && acc.can_see(p.id))
        .map(|p| p.id)
        .collect();
    Ok(Json(list(&st.db, &acc, &boards, &q, false).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(min: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_000_000 + min * 60, 0).unwrap()
    }

    /// 未読を数えない（境目をずっと先に）
    fn no_unread() -> impl Fn(i32) -> DateTime<Utc> {
        |_| t(100_000)
    }

    fn kids_of(pairs: &[(i32, i32)]) -> HashMap<i32, Vec<i32>> {
        let mut m: HashMap<i32, Vec<i32>> = HashMap::new();
        for &(c, p) in pairs {
            m.entry(p).or_default().push(c);
        }
        m
    }

    #[test]
    fn last_activity_counts_nested_replies() {
        // スレッド 10 ← 11 ← 12（孫の返信）、スレッド 20 は返信なし
        let kids = kids_of(&[(11, 10), (12, 11)]);
        let info = HashMap::from([
            (10, (t(0), Some(1))),
            (11, (t(5), Some(2))),
            (12, (t(9), Some(3))),
            (20, (t(7), Some(1))),
        ]);
        let since = no_unread();
        let s = thread_stats(&[10, 20], &kids, &info, &Unread { since: &since, me: None });
        assert_eq!(s[0], ThreadStat { id: 10, replies: 2, last_at: t(9), last_by: Some(3), unread: 0 });
        assert_eq!(s[1], ThreadStat { id: 20, replies: 0, last_at: t(7), last_by: Some(1), unread: 0 });
    }

    #[test]
    fn replies_left_out_of_kids_are_not_counted() {
        // 見えない返信・下書きの返信は kids に入れない（その下の 13 もたどらない）
        let kids = kids_of(&[(11, 10)]);
        let info = HashMap::from([
            (10, (t(0), Some(1))),
            (11, (t(5), Some(2))),
            (12, (t(30), Some(3))),
            (13, (t(40), Some(3))),
        ]);
        let since = no_unread();
        let un = Unread { since: &since, me: None };
        let s = thread_stats(&[10], &kids, &info, &un);
        assert_eq!(s, vec![ThreadStat { id: 10, replies: 1, last_at: t(5), last_by: Some(2), unread: 0 }]);
        // info に無いスレッド（ゴミ箱に入った直後など）は出さない
        assert!(thread_stats(&[99], &kids, &info, &un).is_empty());
    }

    #[test]
    fn unread_counts_others_replies_after_seen() {
        // スレッド 10（0分）← 11（user 2、5分）← 12（user 3、9分）、10 ← 13（user 3、12分）
        let kids = kids_of(&[(11, 10), (12, 11), (13, 10)]);
        let info = HashMap::from([
            (10, (t(0), Some(1))),
            (11, (t(5), Some(2))),
            (12, (t(9), Some(3))),
            (13, (t(12), Some(3))),
        ]);
        let unread = |since_min: i64, me: Option<i32>| {
            let since = move |_| t(since_min);
            thread_stats(&[10], &kids, &info, &Unread { since: &since, me })[0].unread
        };
        // 6分に開いた user 3：自分の返信（12・13）は数えないので 0、user 2 なら 12・13 の 2
        assert_eq!(unread(6, Some(3)), 0);
        assert_eq!(unread(6, Some(2)), 2);
        // ゲストは自分の分が無いので、境目より後のすべて
        assert_eq!(unread(6, None), 2);
        assert_eq!(unread(0, None), 3);
        assert_eq!(unread(12, None), 0);
    }

    #[test]
    fn paging_by_last_activity() {
        let st = |id, m| ThreadStat { id, replies: 0, last_at: t(m), last_by: None, unread: 0 };
        let all = || vec![st(1, 10), st(2, 30), st(3, 20), st(4, 30), st(5, 5)];
        let ids = |v: &[ThreadStat]| v.iter().map(|s| s.id).collect::<Vec<_>>();
        let (p, more) = page_of(all(), None, 2);
        // 同じ時刻（2 と 4）は id の大きい順
        assert_eq!(ids(&p), vec![4, 2]);
        assert!(more);
        let (p, more) = page_of(all(), Some((t(30), 2)), 2);
        assert_eq!(ids(&p), vec![3, 1]);
        assert!(more);
        let (p, more) = page_of(all(), Some((t(10), 1)), 2);
        assert_eq!(ids(&p), vec![5]);
        assert!(!more);
    }
}
