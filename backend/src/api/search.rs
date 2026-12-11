//! ページ検索。
//!
//! MariaDB の FULLTEXT は日本語の分かち書きができない（ngram パーサーは MySQL 専用）ため、
//! 保存時に作った search_text に対する LIKE 検索にしている。個人・身内用の規模なら十分速い。

use axum::{
    Json,
    extract::{Query, State},
};
use sea_orm::{
    ColumnTrait, Condition, DatabaseConnection, EntityTrait, FromQueryResult, QueryFilter, QueryOrder,
    QuerySelect, sea_query::LikeExpr,
};
use serde::{Deserialize, Serialize};

use crate::{AppState, access::Access, auth::MaybeUser, entity::page, error::AppResult};

const MAX_TERMS: usize = 5;
const MAX_RESULTS: u64 = 50;
const SNIPPET_CHARS: usize = 40;

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
}

#[derive(FromQueryResult)]
struct Row {
    id: i32,
    title: String,
    icon: String,
    search_text: Option<String>,
}

#[derive(Serialize)]
pub struct Hit {
    id: i32,
    title: String,
    icon: String,
    snippet: String,
}

/// LIKE の特殊文字を無効化する。エスケープ文字は \（SQLite には既定のエスケープ文字が無いので、
/// 使う側で `ESCAPE '\'` を付ける。[`like`]）
fn like_pattern(term: &str) -> String {
    let mut s = String::with_capacity(term.len() + 2);
    s.push('%');
    for c in term.chars() {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('%');
    s
}

/// `ESCAPE '\'` 付きの LIKE。MariaDB では既定と同じ、SQLite ではこれが無いと \% \_ が効かない
fn like(pat: &str) -> LikeExpr {
    LikeExpr::new(pat).escape('\\')
}

/// 最初に見つかった語の前後を切り出す
fn snippet(text: &str, terms: &[String]) -> String {
    let lower = text.to_lowercase();
    let chars: Vec<char> = text.chars().collect();
    let hit = terms
        .iter()
        .filter_map(|t| lower.find(&t.to_lowercase()))
        .min()
        // to_lowercase で長さが変わる文字は稀なので、バイト位置→文字位置の変換で十分
        .map(|byte_pos| lower[..byte_pos].chars().count())
        .unwrap_or(0);
    let start = hit.saturating_sub(SNIPPET_CHARS / 2);
    let end = (start + SNIPPET_CHARS * 2).min(chars.len());
    let mut s: String = chars[start.min(chars.len())..end]
        .iter()
        .map(|&c| if c == '\n' { ' ' } else { c })
        .collect();
    if start > 0 {
        s.insert(0, '…');
    }
    if end < chars.len() {
        s.push('…');
    }
    s
}

pub async fn search(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    Query(q): Query<SearchQuery>,
) -> AppResult<Json<Vec<Hit>>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    Ok(Json(hits(&st.db, &acc, &q.q).await?))
}

/// 見ている人に見えるページから探す（画面の API と /api/v1/ で共用）
pub async fn hits(db: &DatabaseConnection, acc: &Access, q: &str) -> AppResult<Vec<Hit>> {
    let terms: Vec<String> = q
        .split_whitespace()
        .take(MAX_TERMS)
        .map(|t| t.chars().take(100).collect())
        .collect();
    if terms.is_empty() {
        return Ok(vec![]);
    }
    // すべての語を含むページ（語ごとにタイトルか本文のどちらかに含まれればよい）
    let mut cond = Condition::all().add(page::Column::DeletedAt.is_null());
    // 見えないページ（下書き・公開範囲の外と、その子孫）を出さない
    let hidden = acc.hidden();
    if !hidden.is_empty() {
        cond = cond.add(page::Column::Id.is_not_in(hidden.iter().copied()));
    }
    for t in &terms {
        let pat = like_pattern(t);
        cond = cond.add(
            Condition::any()
                .add(page::Column::Title.like(like(&pat)))
                .add(page::Column::SearchText.like(like(&pat))),
        );
    }
    let rows = page::Entity::find()
        .select_only()
        .columns([
            page::Column::Id,
            page::Column::Title,
            page::Column::Icon,
            page::Column::SearchText,
        ])
        .filter(cond)
        .order_by_desc(page::Column::UpdatedAt)
        .limit(MAX_RESULTS)
        .into_model::<Row>()
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| Hit {
            snippet: snippet(r.search_text.as_deref().unwrap_or(""), &terms),
            id: r.id,
            title: r.title,
            icon: r.icon,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_like_wildcards() {
        assert_eq!(like_pattern("100%_a\\b"), "%100\\%\\_a\\\\b%");
    }

    /// どちらの DB でも ESCAPE を付ける（SQLite には既定のエスケープ文字が無い）
    #[test]
    fn like_has_escape_clause() {
        use sea_orm::{DbBackend, QueryTrait};
        let sql = |b| page::Entity::find().filter(page::Column::Title.like(like("%a%"))).build(b).sql;
        assert!(sql(DbBackend::MySql).ends_with(r"LIKE ? ESCAPE '\\'"), "{}", sql(DbBackend::MySql));
        assert!(sql(DbBackend::Sqlite).ends_with(r"LIKE ? ESCAPE '\'"), "{}", sql(DbBackend::Sqlite));
    }

    #[test]
    fn snippet_centers_on_hit() {
        let text = format!("{}目印{}", "あ".repeat(100), "い".repeat(100));
        let s = snippet(&text, &["目印".into()]);
        assert!(s.starts_with('…') && s.ends_with('…'));
        assert!(s.contains("目印"));
        assert_eq!(snippet("短い本文", &["本文".into()]), "短い本文");
    }
}
