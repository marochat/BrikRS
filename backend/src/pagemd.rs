//! ページを Markdown で受け渡す部品。サーバー上の CLI（`brikrs page ...`）と、API トークンで使う /api/v1/ で共用する
//! （同じ Markdown から同じページができ、同じページから同じ Markdown が出るように）

use std::collections::HashMap;

use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use serde_json::{Value, json};

use crate::{
    access,
    api::pages::{self, PageSummary},
    entity::{page, user_group},
    markdown,
};

/// タイムラインの投稿・返信なら、タイムラインと元の投稿の id（元の投稿自身なら root = 自分）
pub struct ThreadInfo {
    pub timeline: i32,
    pub root: i32,
}

pub fn thread_info(all: &[PageSummary], id: i32) -> Option<ThreadInfo> {
    let (timeline, chain) = pages::thread_position(all, id)?;
    Some(ThreadInfo { timeline, root: chain.last().copied().unwrap_or(id) })
}

/// 返信先として正しいか（id の打ち間違いで、関係ないページの下に作らないように）
pub fn check_reply_target(all: &[PageSummary], pid: i32) -> Result<(), String> {
    if all.iter().any(|s| s.id == pid && pages::has_posts(&s.layout)) {
        Err(format!("ページ {pid} はタイムライン・掲示板です。新しい投稿（スレッド）にするなら、親（parent）に {pid} を指定してください"))
    } else if thread_info(all, pid).is_none() {
        Err(format!("ページ {pid} はタイムライン・掲示板の投稿・返信ではありません（子ページを作るなら、親（parent）を指定してください）"))
    } else {
        Ok(())
    }
}

/// 先頭の「# 見出し」をタイトルとして取り出す
pub fn split_title(md: &str) -> Option<(String, &str)> {
    let s = md.trim_start();
    let line_end = s.find('\n').unwrap_or(s.len());
    let title = s[..line_end].strip_prefix("# ")?.trim();
    Some((title.to_string(), &s[line_end..]))
}

/// Markdown をブロックにする（ブロックの id は OS の乱数）
pub fn to_blocks(md: &str) -> Value {
    markdown::to_blocks(md, &mut || crate::auth::random_token()[..12].to_string())
}

/// 投稿する Markdown から、タイトルと本文（ブロック）を作る。title が無く、先頭が「# 見出し」ならそれをタイトルにする
pub fn post_content(src: &str, title: Option<String>) -> Result<(String, Value), String> {
    let (title, body) = match title {
        Some(t) => (t, src),
        None => split_title(src).map_or((String::new(), src), |(t, b)| (t, b)),
    };
    let content = to_blocks(body);
    if title.trim().is_empty() && content.as_array().is_none_or(Vec::is_empty) {
        return Err("タイトルも本文もありません".into());
    }
    Ok((title, content))
}

/// グループ名を id にする
pub async fn group_ids(db: &impl ConnectionTrait, names: &[String]) -> Result<Vec<i32>, String> {
    let mut ids = Vec::new();
    for name in names {
        let g = user_group::Entity::find()
            .filter(user_group::Column::Name.eq(name))
            .one(db)
            .await
            .map_err(|e| format!("{e}"))?
            .ok_or_else(|| format!("グループ {name} はありません"))?;
        ids.push(g.id);
    }
    Ok(ids)
}

pub fn content_of(p: &page::Model) -> Value {
    serde_json::from_str(&p.content).unwrap_or_else(|_| json!([]))
}

/// db_schema・properties（JSON文字列の列）をそのまま1行のJSONとして出す
fn json_field(s: &Option<String>) -> Option<String> {
    let v: Value = serde_json::from_str(s.as_deref()?).ok()?;
    Some(v.to_string())
}

/// ページの情報（YAML の front matter）。version は /api/v1/ で上書きするときの base_version
pub fn front_matter(p: &page::Model, names: &HashMap<i32, String>, thread: Option<&ThreadInfo>) -> String {
    let q = |s: &str| Value::String(s.into()).to_string();
    let name = |id: Option<i32>| id.and_then(|i| names.get(&i)).map_or("null".into(), |n| q(n));
    let mut out = String::from("---\n");
    out += &format!("id: {}\n", p.id);
    out += &format!("title: {}\n", q(&p.title));
    out += &format!("parent_id: {}\n", p.parent_id.map_or("null".into(), |i| i.to_string()));
    if !p.icon.is_empty() {
        out += &format!("icon: {}\n", q(&p.icon));
    }
    if p.layout != "page" {
        out += &format!("layout: {}\n", p.layout);
    }
    if let Some(t) = thread {
        out += &format!("timeline: {}\n", t.timeline);
        if t.root != p.id {
            out += &format!("thread_root: {}\n", t.root);
        }
    }
    if p.is_draft {
        out += "draft: true\n";
    }
    if let Some(t) = p.publish_at {
        out += &format!("publish_at: {}\n", t.to_rfc3339());
    }
    if p.visibility != access::PUBLIC {
        out += &format!("visibility: {}\n", p.visibility);
    }
    if p.is_template {
        out += "template: true\n";
    }
    if p.is_locked {
        out += "locked: true\n";
    }
    if let Some(s) = json_field(&p.db_schema) {
        out += &format!("db_schema: {s}\n");
    }
    if let Some(s) = json_field(&p.properties) {
        out += &format!("properties: {s}\n");
    }
    out += &format!("version: {}\n", p.version);
    out += &format!("created_at: {}\n", p.created_at.to_rfc3339());
    out += &format!("created_by: {}\n", name(p.created_by));
    out += &format!("updated_at: {}\n", p.updated_at.to_rfc3339());
    out += &format!("updated_by: {}\n", name(p.updated_by));
    out += "---\n\n";
    out
}

/// スレッド全体（元の投稿と、その下の返信）を、投稿された順の木として Markdown にする。
/// rows はスレッドのページ（見せてよいものだけ）、mark は ◀ を付けるページ
pub fn thread_markdown(
    rows: &[page::Model],
    names: &HashMap<i32, String>,
    titles: &HashMap<i32, String>,
    t: &ThreadInfo,
    mark: i32,
    reply_hint: &str,
) -> Option<String> {
    let mut kids: HashMap<Option<i32>, Vec<&page::Model>> = HashMap::new();
    for r in rows {
        kids.entry(r.parent_id).or_default().push(r);
    }
    let timeline = titles.get(&t.timeline).map_or("", String::as_str);
    let mut out = format!("<!-- タイムライン {} 「{timeline}」 のスレッド。{reply_hint} -->\n", t.timeline);
    let root = rows.iter().find(|r| r.id == t.root)?;
    let mut stack = vec![(root, 0usize)];
    while let Some((p, depth)) = stack.pop() {
        let author = p.created_by.and_then(|i| names.get(&i)).map_or("", String::as_str);
        let reply = if p.id == t.root { String::new() } else { format!(" · #{} への返信", p.parent_id.unwrap_or_default()) };
        let draft = match (p.is_draft, p.publish_at) {
            (true, Some(t)) => format!(" · 予約（{}）", t.to_rfc3339()),
            (true, None) => " · 下書き".into(),
            _ => String::new(),
        };
        let m = if p.id == mark { " ◀" } else { "" };
        out += &format!(
            "\n{} #{} · {author} · {}{reply}{draft}{m}\n\n",
            "#".repeat((depth + 2).min(6)),
            p.id,
            p.created_at.to_rfc3339(),
        );
        out += markdown::from_blocks(&content_of(p), titles).trim_end();
        out += "\n";
        // 古い返信から順に出すので、逆順に積む
        for k in kids.get(&Some(p.id)).into_iter().flatten().rev() {
            stack.push((k, depth + 1));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_title_from_first_heading() {
        let (t, b) = split_title("\n# タイトル\n\n本文\n").unwrap();
        assert_eq!(t, "タイトル");
        assert_eq!(b, "\n\n本文\n");
        assert!(split_title("## 小見出し\n").is_none());
        assert!(split_title("本文\n").is_none());
    }

    #[test]
    fn post_needs_title_or_body() {
        assert!(post_content("", None).is_err());
        assert!(post_content("  \n", Some(" ".into())).is_err());
        let (t, c) = post_content("# 見出し\n\n本文\n", None).unwrap();
        assert_eq!(t, "見出し");
        assert_eq!(c.as_array().unwrap().len(), 1);
        let (t, _) = post_content("# 見出し\n", Some("指定".into())).unwrap();
        assert_eq!(t, "指定");
    }

    fn sample_page() -> page::Model {
        let now = chrono::Utc::now();
        page::Model {
            id: 1,
            parent_id: None,
            title: "DB".into(),
            icon: String::new(),
            content: "[]".into(),
            sort_order: 0,
            created_by: None,
            updated_by: None,
            created_at: now,
            updated_at: now,
            search_text: None,
            deleted_at: None,
            deleted_by: None,
            trash_root_id: None,
            version: 7,
            is_draft: false,
            visibility: "public".into(),
            layout: "database".into(),
            is_pinned: false,
            db_schema: Some(r#"[{"id":"c1","kind":"url"}]"#.into()),
            properties: Some(r#"{"c1":"https://example.com"}"#.into()),
            is_template: true,
            allow_guest_comments: false,
            allow_reactions: false,
            is_locked: false,
            owner_edit_only: false,
            publish_at: None,
        }
    }

    #[test]
    fn front_matter_includes_template_schema_properties_and_version() {
        let fm = front_matter(&sample_page(), &HashMap::new(), None);
        assert!(fm.contains("template: true\n"), "{fm}");
        assert!(fm.contains(r#"db_schema: [{"id":"c1","kind":"url"}]"#), "{fm}");
        assert!(fm.contains(r#"properties: {"c1":"https://example.com"}"#), "{fm}");
        assert!(fm.contains("version: 7\n"), "{fm}");
    }
}
