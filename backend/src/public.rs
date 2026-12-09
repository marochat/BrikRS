//! API 以外の公開ページ：Atom フィード、sitemap.xml・robots.txt と、共有用のタイトル・説明（OGP）を埋め込んだ HTML。
//!
//! どちらもログインしていない閲覧者として扱う（下書きとその子孫は出さない）。

use axum::{
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde_json::{Value, json};

use crate::{
    access::Access,
    AppState,
    api::{self, pages},
    auth::SESSION_COOKIE,
    entity::page,
    error::{AppError, AppResult},
    refs,
};

const FEED_ENTRIES: u64 = 20;
/// sitemap.xml 1つに入れられる URL の上限（sitemaps.org の決まり）
const SITEMAP_MAX_URLS: u64 = 50_000;

fn site_name(st: &AppState) -> String {
    api::site::site_title(st)
}

/// フィードや OGP に入れる絶対 URL の土台。PUBLIC_URL が無ければリクエストから組み立てる
fn base_url(st: &AppState, headers: &HeaderMap) -> String {
    if let Ok(u) = std::env::var("PUBLIC_URL") {
        return u.trim_end_matches('/').to_string();
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| {
            h.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
        })
        .unwrap_or("localhost");
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .filter(|_| st.trust_proxy)
        .filter(|p| *p == "https" || *p == "http")
        .unwrap_or(if st.cookie_secure { "https" } else { "http" });
    format!("{proto}://{host}")
}

fn absolute(base: &str, url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else if let Some(rest) = url.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        format!("{base}/{}", url.trim_start_matches('/'))
    }
}

/// HTML / XML の文字列・属性値として安全にする
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            // XML 1.0 で使えない制御文字は落とす
            c if c.is_control() && !matches!(c, '\n' | '\t') => {}
            c => out.push(c),
        }
    }
    out
}

fn display_title(t: &str) -> &str {
    if t.trim().is_empty() { "無題" } else { t }
}

// ---------- Atom フィード ----------

struct Entry {
    id: i32,
    title: String,
    summary: String,
    published: DateTime<Utc>,
    updated: DateTime<Utc>,
    author: Option<String>,
}

fn atom(base: &str, title: &str, alternate: &str, self_url: &str, entries: &[Entry]) -> Response {
    let updated = entries
        .iter()
        .map(|e| e.updated)
        .max()
        .unwrap_or_else(Utc::now);
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    x += "<feed xmlns=\"http://www.w3.org/2005/Atom\">\n";
    x += &format!("  <title>{}</title>\n", esc(title));
    x += &format!(
        "  <link rel=\"alternate\" type=\"text/html\" href=\"{}\"/>\n",
        esc(alternate)
    );
    x += &format!(
        "  <link rel=\"self\" type=\"application/atom+xml\" href=\"{}\"/>\n",
        esc(self_url)
    );
    x += &format!("  <id>{}</id>\n", esc(self_url));
    x += &format!("  <updated>{}</updated>\n", updated.to_rfc3339());
    x += &format!("  <generator>BrikRS</generator>\n");
    for e in entries {
        let url = format!("{base}/p/{}", e.id);
        x += "  <entry>\n";
        x += &format!("    <title>{}</title>\n", esc(display_title(&e.title)));
        x += &format!(
            "    <link rel=\"alternate\" type=\"text/html\" href=\"{}\"/>\n",
            esc(&url)
        );
        x += &format!("    <id>{}</id>\n", esc(&url));
        x += &format!("    <published>{}</published>\n", e.published.to_rfc3339());
        x += &format!("    <updated>{}</updated>\n", e.updated.to_rfc3339());
        if let Some(a) = &e.author {
            x += &format!("    <author><name>{}</name></author>\n", esc(a));
        }
        x += &format!("    <summary type=\"text\">{}</summary>\n", esc(&e.summary));
        x += "  </entry>\n";
    }
    x += "</feed>\n";
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/atom+xml; charset=utf-8"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=300"),
            ),
        ],
        x,
    )
        .into_response()
}

async fn to_entries(st: &AppState, rows: Vec<page::Model>) -> AppResult<Vec<Entry>> {
    let names = pages::user_names(&st.db, rows.iter().map(|p| p.created_by)).await?;
    Ok(rows
        .into_iter()
        .map(|p| Entry {
            id: p.id,
            summary: pages::snippet(p.search_text.as_deref().unwrap_or("")),
            author: p.created_by.and_then(|i| names.get(&i).cloned()),
            title: p.title,
            published: p.created_at,
            updated: p.updated_at,
        })
        .collect())
}

/// サイト全体：最近更新されたページ（タイムラインの投稿は各タイムラインのフィードで）
pub async fn site_feed(State(st): State<AppState>, headers: HeaderMap) -> AppResult<Response> {
    let base = base_url(&st, &headers);
    let hidden = pages::excluded_from_recent(&Access::guest(&st.db).await?);
    let mut q = page::Entity::find().filter(page::Column::DeletedAt.is_null());
    if !hidden.is_empty() {
        q = q.filter(page::Column::Id.is_not_in(hidden));
    }
    let rows = q
        .order_by_desc(page::Column::UpdatedAt)
        .limit(FEED_ENTRIES)
        .all(&st.db)
        .await?;
    let entries = to_entries(&st, rows).await?;
    let title = format!("{} 最近の更新", site_name(&st));
    Ok(atom(
        &base,
        &title,
        &format!("{base}/recent"),
        &format!("{base}/feed.atom"),
        &entries,
    ))
}

/// ページの子ページ（タイムラインの投稿）を新しい順に
pub async fn page_feed(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> AppResult<Response> {
    let base = base_url(&st, &headers);
    let acc = Access::guest(&st.db).await?;
    let parent = pages::find_visible_page(&st.db, id, &acc).await?;
    let hidden = acc.hidden();
    let mut q = page::Entity::find()
        .filter(page::Column::ParentId.eq(id))
        .filter(page::Column::DeletedAt.is_null());
    if !hidden.is_empty() {
        q = q.filter(page::Column::Id.is_not_in(hidden.iter().copied()));
    }
    let rows = q
        .order_by_desc(page::Column::CreatedAt)
        .order_by_desc(page::Column::Id)
        .limit(FEED_ENTRIES)
        .all(&st.db)
        .await?;
    let entries = to_entries(&st, rows).await?;
    let title = format!("{} - {}", display_title(&parent.title), site_name(&st));
    Ok(atom(
        &base,
        &title,
        &format!("{base}/p/{id}"),
        &format!("{base}/p/{id}/feed.atom"),
        &entries,
    ))
}

// ---------- sitemap.xml・robots.txt ----------

/// 検索エンジン向けのページの一覧。ログインしていない人に見えるページだけ（下書き・予約中・公開範囲を限ったもの・
/// その子孫・ゴミ箱は出さない）。タイムラインの投稿・返信は、サイトの設定（sitemap_posts）で外せる
pub async fn sitemap(State(st): State<AppState>, headers: HeaderMap) -> AppResult<Response> {
    let base = base_url(&st, &headers);
    let acc = Access::guest(&st.db).await?;
    let mut hidden = acc.hidden().clone();
    if !api::site::current(&st).sitemap_posts_on() {
        hidden.extend(pages::timeline_post_ids(acc.all()));
    }
    let mut q = page::Entity::find()
        .select_only()
        .columns([page::Column::Id, page::Column::UpdatedAt])
        .filter(page::Column::DeletedAt.is_null());
    if !hidden.is_empty() {
        q = q.filter(page::Column::Id.is_not_in(hidden));
    }
    let rows: Vec<(i32, DateTime<Utc>)> = q
        .order_by_desc(page::Column::UpdatedAt)
        .limit(SITEMAP_MAX_URLS)
        .into_tuple()
        .all(&st.db)
        .await?;
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    x += "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n";
    let mut url = |loc: &str, lastmod: Option<DateTime<Utc>>| {
        x += &format!("  <url><loc>{}</loc>", esc(loc));
        if let Some(t) = lastmod {
            x += &format!("<lastmod>{}</lastmod>", t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        }
        x += "</url>\n";
    };
    // "/" は先頭のページへ移すだけのページなので入れない（行き先の /p/{id} が正しい URL）
    for (id, updated) in &rows {
        url(&format!("{base}/p/{id}"), Some(*updated));
    }
    x += "</urlset>\n";
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/xml; charset=utf-8")),
            (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=300")),
        ],
        x,
    )
        .into_response())
}

/// robots.txt：BRANDING_DIR に robots.txt があればそれを、無ければすべて許可して sitemap.xml の場所を書く
pub async fn robots(State(st): State<AppState>, headers: HeaderMap) -> Response {
    let body = match tokio::fs::read_to_string(st.branding_dir.join("robots.txt")).await {
        Ok(s) => s,
        Err(_) => format!("User-agent: *\nAllow: /\n\nSitemap: {}/sitemap.xml\n", base_url(&st, &headers)),
    };
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8")),
            (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600")),
        ],
        body,
    )
        .into_response()
}

// ---------- サイトごとのアイコン ----------

/// サイトごとに差し替えられるファイル（BRANDING_DIR に同じ名前で置く）
pub const BRANDING_FILES: &[(&str, &str)] = &[
    ("favicon.ico", "image/x-icon"),
    ("icon-192.png", "image/png"),
    ("icon-512.png", "image/png"),
    ("apple-touch-icon.png", "image/png"),
    ("manifest.webmanifest", "application/manifest+json"),
];

/// /favicon.ico などのアイコン。BRANDING_DIR にあればそれを、無ければ同梱のもの（STATIC_DIR）を返す
pub async fn branding_file(st: AppState, name: &'static str, mime: &'static str) -> Response {
    for dir in [&st.branding_dir, &st.static_dir] {
        if let Ok(bytes) = tokio::fs::read(dir.join(name)).await {
            return (
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
                    // 差し替えたときにすぐ反映されるよう、キャッシュは短め（1時間）
                    (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600")),
                ],
                bytes,
            )
                .into_response();
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

// ---------- 共有用のタイトル・説明（OGP） ----------

/// index.html の <title> と、サイトのフィードの名前をサイトのタイトルにする。head を渡すとそれを <title> の代わりに入れる
fn render_index(st: &AppState, index: &str, head: Option<String>) -> Response {
    let site = site_name(st);
    let head = head.unwrap_or_else(|| format!("<title>{}</title>", esc(&site)));
    let html = index.replacen("<title>BrikRS</title>", &head, 1).replacen(
        "title=\"BrikRS 最近の更新\"",
        &format!("title=\"{} 最近の更新\"", esc(&site)),
        1,
    );
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        html,
    )
        .into_response()
}

/// SPA の画面（/p/{id} 以外のパスと "/"）
pub async fn spa_index(State(st): State<AppState>) -> Response {
    match st.index_html.clone() {
        Some(index) => render_index(&st, &index, None),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// "/"：ログインしていなければ、ゲストに見えるルートの先頭のページへ 302 で移す（画面の JS と同じ行き先）。
/// "/" 自体は中身の無いページなので、検索エンジンに行き先をサーバーの応答で示す。
/// 先頭のページは並べ替えで変わるので 301 にはしない。
/// ログイン中（セッションの Cookie がある）は、本人にしか見えないページが先頭のこともあるので、今までどおり画面の JS に任せる
pub async fn home(State(st): State<AppState>, jar: CookieJar) -> Response {
    let Some(index) = st.index_html.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if jar.get(SESSION_COOKIE).is_none() {
        // 掲示板専用のサイトは、すべてのスレッドの一覧へ
        if api::site::current(&st).board_mode() {
            return (
                StatusCode::FOUND,
                [
                    (header::LOCATION, HeaderValue::from_static("/threads")),
                    (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
                ],
            )
                .into_response();
        }
        match first_guest_page(&st).await {
            Ok(Some(id)) => {
                return (
                    StatusCode::FOUND,
                    [
                        (header::LOCATION, HeaderValue::from_str(&format!("/p/{id}")).unwrap()),
                        (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
                    ],
                )
                    .into_response();
            }
            // ゲストに見えるページが無ければ、画面の「まだページがありません」
            Ok(None) => {}
            Err(e) => tracing::warn!("トップの行き先の取得に失敗: {e:?}"),
        }
    }
    render_index(&st, &index, None)
}

/// ゲストに見えるルートのページのうち、並び順で先頭のもの
async fn first_guest_page(st: &AppState) -> AppResult<Option<i32>> {
    let acc = Access::guest(&st.db).await?;
    // all() は並び順（sort_order, id）で並んでいる
    Ok(acc
        .all()
        .iter()
        .find(|p| p.parent_id.is_none() && !acc.hidden().contains(&p.id))
        .map(|p| p.id))
}

/// /p/{id} の HTML。画面は SPA のままで、<head> にそのページのタイトルと説明を差し込む。
/// X などのリンクカードや検索エンジンは JS を実行しないので、ここで入れておく必要がある
pub async fn page_html(
    State(st): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Response {
    let Some(index) = st.index_html.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let head = match page_head(&st, &headers, id).await {
        Ok(h) => Some(h),
        // 見つからない・下書きのページは、ふつうの index.html を返して画面側で「見つかりません」を出す
        Err(AppError::NotFound) => None,
        Err(e) => {
            tracing::warn!("OGP の生成に失敗: {e:?}");
            None
        }
    };
    render_index(&st, &index, head)
}

async fn page_head(st: &AppState, headers: &HeaderMap, id: i32) -> AppResult<String> {
    let p = pages::find_visible_page(&st.db, id, &Access::guest(&st.db).await?).await?;
    let base = base_url(st, headers);
    let site = site_name(st);
    let title = format!(
        "{}{}",
        if p.icon.is_empty() {
            String::new()
        } else {
            format!("{} ", p.icon)
        },
        display_title(&p.title)
    );
    let desc = pages::snippet(p.search_text.as_deref().unwrap_or(""));
    let url = format!("{base}/p/{id}");
    let content: Value = serde_json::from_str(&p.content).unwrap_or_else(|_| json!([]));
    // 本文に画像が無ければサイトのアイコンを使う（カードは小さい形にする）
    let image = refs::first_image(&content).map(|u| absolute(&base, &u));
    let card_image = image.clone().unwrap_or_else(|| format!("{base}/icon-512.png"));

    let mut h = format!("<title>{} - {}</title>\n", esc(&title), esc(&site));
    let meta = |prop: &str, val: &str| {
        format!(
            "    <meta property=\"{prop}\" content=\"{}\" />\n",
            esc(val)
        )
    };
    h += &format!(
        "    <meta name=\"description\" content=\"{}\" />\n",
        esc(&desc)
    );
    h += &format!("    <link rel=\"canonical\" href=\"{}\" />\n", esc(&url));
    h += &meta("og:site_name", &site);
    h += &meta("og:type", "article");
    h += &meta("og:title", &title);
    h += &meta("og:description", &desc);
    h += &meta("og:url", &url);
    h += &meta("og:image", &card_image);
    h += &format!(
        "    <meta name=\"twitter:card\" content=\"{}\" />\n",
        if image.is_some() {
            "summary_large_image"
        } else {
            "summary"
        }
    );
    if pages::has_posts(&p.layout) {
        h += &format!(
            "    <link rel=\"alternate\" type=\"application/atom+xml\" title=\"{}\" href=\"{}\" />\n",
            esc(&title),
            esc(&format!("{url}/feed.atom"))
        );
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_markup() {
        assert_eq!(
            esc("<a href=\"x\">&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;"
        );
        assert_eq!(esc("a\u{0}b\u{1b}c\nd"), "abc\nd");
    }

    #[test]
    fn absolute_urls() {
        assert_eq!(
            absolute("https://w.example", "/uploads/a.png"),
            "https://w.example/uploads/a.png"
        );
        assert_eq!(
            absolute("https://w.example", "https://x/y.png"),
            "https://x/y.png"
        );
    }
}
