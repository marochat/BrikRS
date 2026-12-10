//! タイムライン：投稿の一覧・返信の木・スレッド・月別アーカイブ

use super::*;
use sea_orm::Condition;

const MAX_POSTS_PER_REQUEST: u64 = 20;

/// タイムラインの投稿とその返信（タイムライン・掲示板のページの子孫）。最近の更新やサイトのフィードからは外す
pub fn timeline_post_ids(all: &[PageSummary]) -> HashSet<i32> {
    let pairs: Vec<(i32, Option<i32>)> = all.iter().map(|p| (p.id, p.parent_id)).collect();
    all.iter()
        .filter(|p| has_posts(&p.layout))
        .flat_map(|t| subtree_levels(&pairs, t.id).into_iter().skip(1).flatten())
        .collect()
}

/// id がタイムライン・掲示板の投稿・返信なら、そのタイムライン（掲示板）の id と、id から元の投稿までの祖先（近い順、id 自身は含まない）
pub fn thread_position(all: &[PageSummary], id: i32) -> Option<(i32, Vec<i32>)> {
    let by_id: HashMap<i32, &PageSummary> = all.iter().map(|p| (p.id, p)).collect();
    let mut chain = Vec::new();
    let mut cur = by_id.get(&id)?.parent_id;
    while let Some(c) = cur {
        let p = by_id.get(&c)?;
        if has_posts(&p.layout) {
            return Some((c, chain));
        }
        // 循環していたら諦める（move_page で防いでいるが念のため）
        if chain.contains(&c) || chain.len() > all.len() {
            return None;
        }
        chain.push(c);
        cur = p.parent_id;
    }
    None
}

#[derive(Deserialize)]
pub struct PostsQuery {
    /// この id より古い投稿を返す（続きの読み込み）
    before: Option<i32>,
    /// 月別アーカイブ（YYYY-MM）。指定するとその月の投稿だけを、ピン留めも区別せずに返す
    month: Option<String>,
    /// 月の区切りに使う、閲覧している人のタイムゾーン（UTC から東へ何分。日本なら 540）
    #[serde(default)]
    tz: i64,
}

fn clamp_tz(tz: i64) -> i64 {
    tz.clamp(-14 * 60, 14 * 60)
}

/// YYYY-MM の月の始まりと次の月の始まり（tz の 0時）を UTC で
fn month_range(month: &str, tz: i64) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let start = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").ok()?;
    let next = start.checked_add_months(chrono::Months::new(1))?;
    let utc = |d: NaiveDate| d.and_hms_opt(0, 0, 0).unwrap().and_utc() - Duration::minutes(tz);
    Some((utc(start), utc(next)))
}

/// タイムライン：子ページを投稿日時の新しい順に、本文付きで返す。
/// 最初の読み込み（before なし）では、ピン留めした投稿を pinned として別に返す（posts には含めない）
pub async fn posts(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    jar: CookieJar,
    Path(id): Path<i32>,
    Query(q): Query<PostsQuery>,
) -> AppResult<Json<Value>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    let children = visible_children(id, &acc)?;
    let timeline = find_live_page(&st.db, id).await?;
    let range = match q.month.as_deref() {
        Some(m) => Some(
            month_range(m, clamp_tz(q.tz))
                .ok_or_else(|| AppError::BadRequest("月の指定が正しくありません".into()))?,
        ),
        None => None,
    };
    let pinned = match (q.before, range) {
        (None, None) => {
            children
                .clone()
                .filter(page::Column::IsPinned.eq(true))
                .order_by_desc(page::Column::CreatedAt)
                .order_by_desc(page::Column::Id)
                .all(&st.db)
                .await?
        }
        _ => vec![],
    };
    // 続きの読み込みの位置（before の投稿の投稿日時）。見える投稿の中から探す
    let cursor = match q.before {
        Some(b) => {
            let at: Option<DateTime<Utc>> = children
                .clone()
                .select_only()
                .column(page::Column::CreatedAt)
                .filter(page::Column::Id.eq(b))
                .into_tuple()
                .one(&st.db)
                .await?;
            Some((at.ok_or_else(|| AppError::BadRequest("続きの位置の投稿が見つかりません".into()))?, b))
        }
        None => None,
    };
    let mut query = match range {
        Some((from, to)) => children
            .filter(page::Column::CreatedAt.gte(from))
            .filter(page::Column::CreatedAt.lt(to)),
        None => children.filter(page::Column::IsPinned.eq(false)),
    };
    // 投稿日時の新しい順（予約投稿は公開日時が投稿日時になるので、id の順とは限らない）
    if let Some((at, b)) = cursor {
        query = query.filter(
            Condition::any()
                .add(page::Column::CreatedAt.lt(at))
                .add(Condition::all().add(page::Column::CreatedAt.eq(at)).add(page::Column::Id.lt(b))),
        );
    }
    let mut rows = query
        .order_by_desc(page::Column::CreatedAt)
        .order_by_desc(page::Column::Id)
        .limit(MAX_POSTS_PER_REQUEST + 1)
        .all(&st.db)
        .await?;
    let has_more = rows.len() as u64 > MAX_POSTS_PER_REQUEST;
    rows.truncate(MAX_POSTS_PER_REQUEST as usize);
    let out = with_replies(&st.db, &acc, rows).await?;
    let pinned_out = with_replies(&st.db, &acc, pinned).await?;
    let top: HashSet<i32> = out.iter().chain(&pinned_out).map(|n| n.post.id).collect();
    let mut ids = Vec::new();
    collect_ids(&out, &mut ids);
    collect_ids(&pinned_out, &mut ids);
    let policy = interactions::policy_of(&st, &timeline);
    let inter = interactions::collect(&st.db, &jar, policy, &ids, &top, &acc.hidden_from_guests()).await?;
    Ok(Json(json!({
        "pinned": pinned_out,
        "posts": out,
        "has_more": has_more,
        "interactions": inter,
    })))
}

/// 木の中の投稿・返信の id を全部
fn collect_ids(nodes: &[PostNode], out: &mut Vec<i32>) {
    for n in nodes {
        out.push(n.post.id);
        collect_ids(&n.replies, out);
    }
}

/// タイムラインの投稿・返信と、その下の返信の木
#[derive(Serialize)]
pub struct PostNode {
    #[serde(flatten)]
    post: PageDetail,
    replies: Vec<PostNode>,
}

/// roots それぞれに、その下の返信（見てよいものだけ）を新しい順の木にして付ける
async fn with_replies(
    db: &impl ConnectionTrait,
    acc: &Access,
    roots: Vec<page::Model>,
) -> AppResult<Vec<PostNode>> {
    if roots.is_empty() {
        return Ok(vec![]);
    }
    let hidden = acc.hidden();
    let pairs: Vec<(i32, Option<i32>)> = acc
        .all()
        .iter()
        .filter(|p| !hidden.contains(&p.id))
        .map(|p| (p.id, p.parent_id))
        .collect();
    let reply_ids: Vec<i32> = roots
        .iter()
        .flat_map(|r| subtree_levels(&pairs, r.id).into_iter().skip(1).flatten())
        .collect();
    let replies = if reply_ids.is_empty() {
        vec![]
    } else {
        page::Entity::find()
            .filter(page::Column::Id.is_in(reply_ids))
            .filter(page::Column::DeletedAt.is_null())
            .order_by_desc(page::Column::CreatedAt)
            .order_by_desc(page::Column::Id)
            .all(db)
            .await?
    };
    let mut kids: HashMap<i32, Vec<PageDetail>> = HashMap::new();
    for d in details(db, replies).await? {
        if let Some(pid) = d.parent_id {
            kids.entry(pid).or_default().push(d);
        }
    }
    fn build(post: PageDetail, kids: &mut HashMap<i32, Vec<PageDetail>>) -> PostNode {
        let replies = kids
            .remove(&post.id)
            .unwrap_or_default()
            .into_iter()
            .map(|d| build(d, kids))
            .collect();
        PostNode { post, replies }
    }
    Ok(details(db, roots)
        .await?
        .into_iter()
        .map(|d| build(d, &mut kids))
        .collect())
}

#[derive(Deserialize)]
pub struct ThreadQuery {
    /// false なら返信の木を返さない（replies は空。interactions もこのページの分だけ）
    #[serde(default = "yes")]
    replies: bool,
}

fn yes() -> bool {
    true
}

/// タイムラインの投稿・返信のスレッド：所属するタイムライン、元の投稿から親までの投稿（古い順）、
/// このページへの返信の木。タイムラインの配下でなければ 404
pub async fn thread(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    jar: CookieJar,
    Path(id): Path<i32>,
    Query(q): Query<ThreadQuery>,
) -> AppResult<Json<Value>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    let p = find_visible_page(&st.db, id, &acc).await?;
    let all = acc.visible();
    let (timeline_id, chain) = thread_position(&all, id).ok_or(AppError::NotFound)?;
    let timeline = all.iter().find(|s| s.id == timeline_id).cloned();
    let mut ancestors = if chain.is_empty() {
        vec![]
    } else {
        page::Entity::find()
            .filter(page::Column::Id.is_in(chain.clone()))
            .all(&st.db)
            .await?
    };
    // chain は近い順なので、元の投稿が先頭に来るよう逆に並べる
    ancestors.sort_by_key(|a| std::cmp::Reverse(chain.iter().position(|&c| c == a.id)));
    // 掲示板のスレッドの画面は、返信を /replies で範囲ごとに読むので、ここでは読まない
    let replies = if q.replies {
        with_replies(&st.db, &acc, vec![p])
            .await?
            .pop()
            .map_or_else(Vec::new, |n| n.replies)
    } else {
        vec![]
    };
    // このページと返信の件数（コメントは、このページがタイムラインの直下の投稿のときだけ）
    let mut ids = vec![id];
    collect_ids(&replies, &mut ids);
    let top: HashSet<i32> = if chain.is_empty() { HashSet::from([id]) } else { HashSet::new() };
    let policy = match page::Entity::find_by_id(timeline_id).one(&st.db).await? {
        Some(t) => interactions::policy_of(&st, &t),
        None => interactions::Policy::default(),
    };
    let inter = interactions::collect(&st.db, &jar, policy, &ids, &top, &acc.hidden_from_guests()).await?;
    Ok(Json(json!({
        "timeline": timeline,
        "ancestors": details(&st.db, ancestors).await?,
        "replies": replies,
        "interactions": inter,
    })))
}

#[derive(Deserialize)]
pub struct ArchiveQuery {
    #[serde(default)]
    tz: i64,
}

/// タイムラインの月別アーカイブ：投稿のある月と件数を新しい順に
pub async fn archive(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    Path(id): Path<i32>,
    Query(q): Query<ArchiveQuery>,
) -> AppResult<Json<Vec<Value>>> {
    let tz = clamp_tz(q.tz);
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    let created: Vec<DateTime<Utc>> = visible_children(id, &acc)?
        .select_only()
        .column(page::Column::CreatedAt)
        .into_tuple()
        .all(&st.db)
        .await?;
    Ok(Json(
        count_by_month(&created, tz)
            .into_iter()
            .map(|(month, count)| json!({ "month": month, "count": count }))
            .collect(),
    ))
}

/// 日時を tz の暦で月ごとに数える（新しい月から）
fn count_by_month(times: &[DateTime<Utc>], tz: i64) -> Vec<(String, usize)> {
    let mut counts: HashMap<(i32, u32), usize> = HashMap::new();
    for t in times {
        let local = *t + Duration::minutes(tz);
        *counts.entry((local.year(), local.month())).or_default() += 1;
    }
    let mut out: Vec<_> = counts.into_iter().collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.into_iter()
        .map(|((y, m), n)| (format!("{y:04}-{m:02}"), n))
        .collect()
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::pages::tests::summary;

    fn utc(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn replies_belong_to_the_timeline_thread() {
        // 1 タイムライン → 2 投稿 → 3 返信 → 4 返信、5 は普通のページの子
        let all = vec![
            summary(1, None, "timeline"),
            summary(2, Some(1), "page"),
            summary(3, Some(2), "page"),
            summary(4, Some(3), "page"),
            summary(6, None, "page"),
            summary(5, Some(6), "page"),
        ];
        assert_eq!(timeline_post_ids(&all), HashSet::from([2, 3, 4]));
        assert_eq!(thread_position(&all, 2), Some((1, vec![])));
        assert_eq!(thread_position(&all, 4), Some((1, vec![3, 2])));
        assert_eq!(thread_position(&all, 1), None);
        assert_eq!(thread_position(&all, 5), None);
    }

    #[test]
    fn month_range_uses_viewer_timezone() {
        // 日本時間の 2026年10月 = UTC の 9/30 15:00 〜 10/31 15:00
        let (from, to) = month_range("2026-10", 540).unwrap();
        assert_eq!(from, utc("2026-09-30T15:00:00Z"));
        assert_eq!(to, utc("2026-10-31T15:00:00Z"));
        let (from, to) = month_range("2026-12", 0).unwrap();
        assert_eq!(from, utc("2026-12-01T00:00:00Z"));
        assert_eq!(to, utc("2027-01-01T00:00:00Z"));
        assert!(month_range("2026-13", 0).is_none());
        assert!(month_range("2026-1x", 0).is_none());
        assert!(month_range("", 0).is_none());
    }

    #[test]
    fn counts_posts_by_local_month() {
        let times = [
            utc("2026-09-30T14:59:00Z"), // 日本時間 9/30 23:59
            utc("2026-09-30T15:00:00Z"), // 日本時間 10/1 0:00
            utc("2026-10-20T00:00:00Z"),
            utc("2025-12-31T23:00:00Z"), // 日本時間 2026/1/1
        ];
        assert_eq!(
            count_by_month(&times, 540),
            vec![
                ("2026-10".to_string(), 2),
                ("2026-09".to_string(), 1),
                ("2026-01".to_string(), 1),
            ]
        );
        assert_eq!(count_by_month(&times, 0)[2], ("2025-12".to_string(), 1));
    }
}
