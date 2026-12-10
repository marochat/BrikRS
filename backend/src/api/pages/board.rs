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

// ---- スレッドの返信を範囲ごとに（長いスレッドで、見ている辺りの本文だけを読む） ----

/// 返信を一度に返す数の既定と上限
const REPLIES_DEFAULT: usize = 50;
const REPLIES_MAX: usize = 200;
/// 最初の NEW から読むとき、その前に付ける返信の数（話の流れが分かるように）
const CONTEXT_BEFORE_NEW: usize = 2;

/// スレッドの返信1件（番号を振る前）。parent はスレッドそのものへの返信なら None
#[derive(Debug, Clone)]
struct ReplyEntry {
    id: i32,
    parent: Option<i32>,
    at: DateTime<Utc>,
    by: Option<i32>,
    draft: bool,
}

/// 番号を振った返信。reply_to は返信先の (番号, id)
#[derive(Debug, PartialEq)]
struct Numbered {
    id: i32,
    seq: usize,
    reply_to: Option<(usize, i32)>,
}

/// 古い順（投稿日時、同じなら id の小さい順）に並べて、上から 1 始まりの番号を振る
fn number_replies(mut entries: Vec<ReplyEntry>) -> (Vec<ReplyEntry>, Vec<Numbered>) {
    entries.sort_by_key(|e| (e.at, e.id));
    let seq: HashMap<i32, usize> = entries.iter().enumerate().map(|(i, e)| (e.id, i + 1)).collect();
    let numbered = entries
        .iter()
        .enumerate()
        .map(|(i, e)| Numbered {
            id: e.id,
            seq: i + 1,
            reply_to: e.parent.and_then(|p| seq.get(&p).map(|&s| (s, p))),
        })
        .collect();
    (entries, numbered)
}

/// 読む範囲の指定
#[derive(Debug, Clone, Copy, PartialEq)]
enum Span {
    /// 最新から
    Last,
    /// この返信より古い分
    Before(i32),
    /// この返信より新しい分
    After(i32),
    /// この返信の前後
    Around(i32),
    /// 開いたとき：この時刻より後の、他の人の・下書きでない最初の返信が最新の範囲より前にあれば、その少し前から。無ければ最新
    Seen(DateTime<Utc>),
}

/// 古い順に並んだ返信のうち、読む範囲 [start, end)。基準の返信が無ければ None（見えない・無い返信）
fn span_of(entries: &[ReplyEntry], span: Span, limit: usize, me: Option<i32>) -> Option<(usize, usize)> {
    let n = entries.len();
    let pos = |id: i32| entries.iter().position(|e| e.id == id);
    let last = (n.saturating_sub(limit), n);
    Some(match span {
        Span::Last => last,
        Span::Before(id) => {
            let i = pos(id)?;
            (i.saturating_sub(limit), i)
        }
        Span::After(id) => {
            let i = pos(id)? + 1;
            (i, (i + limit).min(n))
        }
        Span::Around(id) => {
            let i = pos(id)?;
            let start = i.saturating_sub(limit / 2);
            let end = (start + limit).min(n);
            (end.saturating_sub(limit), end)
        }
        Span::Seen(since) => {
            let first = entries
                .iter()
                .position(|e| !e.draft && e.at > since && (me.is_none() || e.by != me));
            match first {
                Some(i) if i < last.0 => {
                    let start = i.saturating_sub(CONTEXT_BEFORE_NEW);
                    (start, (start + limit).min(n))
                }
                _ => last,
            }
        }
    })
}

#[derive(Deserialize)]
pub struct RepliesQuery {
    before: Option<i32>,
    after: Option<i32>,
    around: Option<i32>,
    /// 範囲の指定が無いときの開く位置（UNIX秒。前に開いた時刻から画面が決めた「NEW」の境目）
    seen: Option<i64>,
    limit: Option<usize>,
}

impl RepliesQuery {
    fn span(&self) -> AppResult<Span> {
        Ok(match (self.before, self.after, self.around) {
            (Some(id), None, None) => Span::Before(id),
            (None, Some(id), None) => Span::After(id),
            (None, None, Some(id)) => Span::Around(id),
            (None, None, None) => match self.seen {
                Some(s) => Span::Seen(
                    DateTime::from_timestamp(s, 0).ok_or_else(|| AppError::BadRequest("seen が不正です".into()))?,
                ),
                None => Span::Last,
            },
            _ => return Err(AppError::BadRequest("before・after・around はどれか1つだけ指定してください".into())),
        })
    }
}

/// 掲示板のスレッドの返信（古い順の一列）の一部：
/// `{ total, items: [PageDetail + seq・reply_to・reply_to_id], has_before, has_after, interactions }`。
/// 番号は見ている人に見える返信だけで振る（見えない返信と、その下の返信は数えない）。
/// 掲示板の直下のページでなければ 404。基準の返信が見えない・無いときも 404
pub async fn replies(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    jar: CookieJar,
    Path(id): Path<i32>,
    Query(q): Query<RepliesQuery>,
) -> AppResult<Json<Value>> {
    let span = q.span()?;
    let limit = q.limit.unwrap_or(REPLIES_DEFAULT).clamp(1, REPLIES_MAX);
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    acc.ensure_visible(id)?;
    let board_id = acc
        .summary(id)
        .and_then(|p| p.parent_id)
        .filter(|b| acc.summary(*b).is_some_and(|b| b.layout == "board"))
        .ok_or(AppError::NotFound)?;
    // スレッドの下の見える返信（見えないページの下は、もともと hidden に入っている）
    let hidden = acc.hidden();
    let pairs: Vec<(i32, Option<i32>)> = acc
        .all()
        .iter()
        .filter(|p| !hidden.contains(&p.id))
        .map(|p| (p.id, p.parent_id))
        .collect();
    let ids: Vec<i32> = subtree_levels(&pairs, id).into_iter().skip(1).flatten().collect();
    type ReplyRow = (i32, Option<i32>, DateTime<Utc>, Option<i32>, bool);
    let rows: Vec<ReplyRow> = if ids.is_empty() {
        vec![]
    } else {
        page::Entity::find()
            .select_only()
            .columns([
                page::Column::Id,
                page::Column::ParentId,
                page::Column::CreatedAt,
                page::Column::CreatedBy,
                page::Column::IsDraft,
            ])
            .filter(page::Column::Id.is_in(ids))
            .filter(page::Column::DeletedAt.is_null())
            .into_tuple()
            .all(&st.db)
            .await?
    };
    let entries = rows
        .into_iter()
        .map(|(rid, parent, at, by, draft)| ReplyEntry {
            id: rid,
            parent: parent.filter(|&p| p != id),
            at,
            by,
            draft,
        })
        .collect();
    let (entries, numbered) = number_replies(entries);
    let (start, end) =
        span_of(&entries, span, limit, acc.viewer.user_id()).ok_or(AppError::NotFound)?;
    let window = &numbered[start..end];
    let models = if window.is_empty() {
        vec![]
    } else {
        page::Entity::find()
            .filter(page::Column::Id.is_in(window.iter().map(|w| w.id)))
            .all(&st.db)
            .await?
    };
    let mut by_id: HashMap<i32, PageDetail> = details(&st.db, models).await?.into_iter().map(|d| (d.id, d)).collect();
    let items: Vec<Value> = window
        .iter()
        .filter_map(|w| {
            let d = by_id.remove(&w.id)?;
            let mut v = serde_json::to_value(d).ok()?;
            let o = v.as_object_mut()?;
            o.insert("seq".into(), json!(w.seq));
            o.insert("reply_to".into(), json!(w.reply_to.map(|r| r.0)));
            o.insert("reply_to_id".into(), json!(w.reply_to.map(|r| r.1)));
            Some(v)
        })
        .collect();
    // リアクション・ゲストコメントの件数：範囲の返信と、スレッドそのもの（コメントはスレッドそのものだけ）
    let policy = match page::Entity::find_by_id(board_id).one(&st.db).await? {
        Some(b) => interactions::policy_of(&st, &b),
        None => interactions::Policy::default(),
    };
    let mut inter_ids = vec![id];
    inter_ids.extend(window.iter().map(|w| w.id));
    let inter = interactions::collect(
        &st.db,
        &jar,
        policy,
        &inter_ids,
        &HashSet::from([id]),
        &acc.hidden_from_guests(),
    )
    .await?;
    Ok(Json(json!({
        "total": numbered.len(),
        "items": items,
        "has_before": start > 0,
        "has_after": end < numbered.len(),
        "interactions": inter,
    })))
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

    fn entry(id: i32, parent: Option<i32>, min: i64, by: i32) -> ReplyEntry {
        ReplyEntry { id, parent, at: t(min), by: Some(by), draft: false }
    }

    #[test]
    fn replies_are_numbered_oldest_first() {
        // 13 と 12 は同じ時刻（id の小さい順）。14 は 12 への返信、15 は見えない返信への返信（返信先なし扱い）
        let (_, n) = number_replies(vec![
            entry(14, Some(12), 9, 1),
            entry(12, None, 5, 1),
            entry(13, None, 5, 2),
            entry(11, None, 1, 2),
            entry(15, Some(99), 10, 1),
        ]);
        let got: Vec<_> = n.iter().map(|x| (x.id, x.seq, x.reply_to)).collect();
        assert_eq!(
            got,
            vec![(11, 1, None), (12, 2, None), (13, 3, None), (14, 4, Some((2, 12))), (15, 5, None)]
        );
    }

    #[test]
    fn reply_spans() {
        // id 1..=10、1分ごと。user 1 が奇数、user 2 が偶数を書いた
        let es: Vec<ReplyEntry> = (1..=10).map(|i| entry(i, None, i as i64, 2 - (i % 2))).collect();
        let sp = |s, limit| span_of(&es, s, limit, Some(1));
        assert_eq!(sp(Span::Last, 3), Some((7, 10)));
        assert_eq!(sp(Span::Last, 50), Some((0, 10)));
        assert_eq!(sp(Span::Before(8), 3), Some((4, 7)));
        assert_eq!(sp(Span::Before(2), 3), Some((0, 1)));
        assert_eq!(sp(Span::After(3), 3), Some((3, 6)));
        assert_eq!(sp(Span::After(10), 3), Some((10, 10)));
        assert_eq!(sp(Span::Around(5), 4), Some((2, 6)));
        assert_eq!(sp(Span::Around(10), 4), Some((6, 10)));
        assert_eq!(sp(Span::Around(1), 4), Some((0, 4)));
        // 無い・見えない返信を基準にはできない
        assert_eq!(sp(Span::Before(99), 3), None);
        // 3分より後の他の人（user 2）の最初の返信は 4 → 2件前（2）から
        assert_eq!(sp(Span::Seen(t(3)), 3), Some((1, 4)));
        // 最初の NEW が最新の範囲に入っていれば最新
        assert_eq!(sp(Span::Seen(t(8)), 3), Some((7, 10)));
        // NEW が無ければ最新
        assert_eq!(sp(Span::Seen(t(100)), 3), Some((7, 10)));
        // ゲストは自分の分が無いので、境目の次の返信から
        assert_eq!(span_of(&es, Span::Seen(t(2)), 3, None), Some((0, 3)));
        // 下書きは NEW に数えない
        let mut es2 = es.clone();
        es2[3].draft = true;
        assert_eq!(span_of(&es2, Span::Seen(t(3)), 3, Some(1)), Some((3, 6)));
    }
}
