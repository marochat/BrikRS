//! MCP の道具（tool）。どれも /api/v1/ を1〜2回呼ぶだけで、判定（見える・書ける）はサーバーに任せる

use std::collections::HashMap;

use http::Method;
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::backend::Client;

/// 書き込みの道具（読み取りトークンでは出さない）
pub const WRITE_TOOLS: &[&str] = &["create_page", "reply", "move_page", "trash_page"];
/// そのうち、post（投稿だけ）のトークンでも出す道具
pub const POST_TOOLS: &[&str] = &["create_page", "reply"];

/// トークンの権限（サーバーの api_tokens.scope と同じ値）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// 読むだけ
    Read,
    /// 読むのと、新規作成・返信だけ（無人の自動投稿向け）
    Post,
    /// 上書き・移動・ゴミ箱も
    Write,
}

impl Scope {
    /// 知らない値は、いちばん狭い Read として扱う
    pub fn parse(s: &str) -> Self {
        match s {
            "write" => Self::Write,
            "post" => Self::Post,
            _ => Self::Read,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Post => "post",
            Self::Write => "write",
        }
    }

    /// この権限で出す道具か
    pub fn allows(self, tool: &str) -> bool {
        match self {
            Self::Write => true,
            Self::Post => !WRITE_TOOLS.contains(&tool) || POST_TOOLS.contains(&tool),
            Self::Read => !WRITE_TOOLS.contains(&tool),
        }
    }
}

type ToolResult = Result<String, String>;

#[derive(Clone)]
pub struct BrikrsServer {
    api: Client,
    instructions: String,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// 探す語（空白で区切ると、すべてを含むページ）
    query: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct IdArgs {
    /// ページの id（一覧・検索で #123 と出る数字）
    id: i32,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListArgs {
    /// このページの下だけを出す（省略するとすべて）
    parent_id: Option<i32>,
    /// タイムラインの投稿・掲示板のスレッドと返信も1件ずつ出す（既定は件数だけ。多いので必要なときだけ）
    #[serde(default)]
    include_posts: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct CreateArgs {
    /// 本文（Markdown）。title を省略し、先頭が「# 見出し」ならそれをタイトルにする
    markdown: String,
    title: Option<String>,
    /// 親ページの id（省略すると最上位）。タイムラインの id を指定すると、そのタイムラインへの新しい投稿になる（掲示板の id なら新しいスレッド。タイトルを付ける）
    parent_id: Option<i32>,
    /// 下書き（自分だけが見られる）にする
    #[serde(default)]
    draft: bool,
    /// 公開範囲：public（既定）・members（ログインした人だけ）・groups（groups に書いたグループだけ）
    visibility: Option<String>,
    /// visibility が groups のときのグループ名
    #[serde(default)]
    groups: Vec<String>,
    /// ページのアイコン（絵文字1つ）
    icon: Option<String>,
    /// 予約投稿：この日時に公開する（RFC 3339、例：2026-12-24T09:00:00+09:00）。タイムラインへの投稿・掲示板のスレッドだけ。それまでは下書き
    publish_at: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ReplyArgs {
    /// 返信する投稿・返信の id（get_thread で #123 と出る数字）
    reply_to: i32,
    /// 返信の本文（Markdown）
    markdown: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct MoveArgs {
    /// 移すページの id
    id: i32,
    /// 新しい親の id（省略すると最上位へ）
    parent_id: Option<i32>,
    /// 新しい親の子の中での位置（0 始まり。省略すると末尾）
    index: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TrashArgs {
    /// ゴミ箱へ移すページの id
    id: i32,
    /// そのページの今のタイトル（取り違え防止。get_page などで確かめたものをそのまま書く。違えば何もしない）
    title: String,
}

#[derive(Deserialize)]
struct PageRow {
    id: i32,
    parent_id: Option<i32>,
    title: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    sort_order: i32,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    visibility: String,
    #[serde(default)]
    layout: String,
    #[serde(default)]
    is_template: bool,
    #[serde(default)]
    is_locked: bool,
}

fn title_of(title: &str) -> &str {
    if title.trim().is_empty() { "（無題）" } else { title }
}

fn label(p: &PageRow) -> String {
    let mut s = format!("#{}", p.id);
    if !p.icon.is_empty() {
        s += &format!(" {}", p.icon);
    }
    s += &format!(" {}", title_of(&p.title));
    let mut tags = Vec::new();
    match p.layout.as_str() {
        "timeline" => tags.push("タイムライン"),
        "board" => tags.push("掲示板"),
        "database" => tags.push("データベース"),
        _ => {}
    }
    if p.is_draft {
        tags.push("下書き");
    }
    match p.visibility.as_str() {
        "members" => tags.push("登録ユーザー限定"),
        "groups" => tags.push("グループ限定"),
        _ => {}
    }
    if p.is_template {
        tags.push("テンプレート");
    }
    if p.is_locked {
        tags.push("ロック");
    }
    if !tags.is_empty() {
        s += &format!(" [{}]", tags.join("・"));
    }
    s
}

/// ページの一覧を、字下げした木の Markdown にする
fn tree(pages: &[PageRow], root: Option<i32>, include_posts: bool) -> String {
    let mut kids: HashMap<Option<i32>, Vec<&PageRow>> = HashMap::new();
    for p in pages {
        kids.entry(p.parent_id).or_default().push(p);
    }
    for v in kids.values_mut() {
        v.sort_by_key(|p| (p.sort_order, p.id));
    }
    fn count(kids: &HashMap<Option<i32>, Vec<&PageRow>>, id: i32) -> usize {
        kids.get(&Some(id)).map_or(0, |v| v.iter().map(|k| 1 + count(kids, k.id)).sum())
    }
    fn walk(kids: &HashMap<Option<i32>, Vec<&PageRow>>, parent: Option<i32>, depth: usize, include_posts: bool, out: &mut String) {
        for p in kids.get(&parent).into_iter().flatten() {
            out.push_str(&"  ".repeat(depth));
            out.push_str("- ");
            out.push_str(&label(p));
            if matches!(p.layout.as_str(), "timeline" | "board") && !include_posts {
                let n = count(kids, p.id);
                if n > 0 {
                    out.push_str(&format!("（投稿・返信 {n} 件）"));
                }
                out.push('\n');
                continue;
            }
            out.push('\n');
            walk(kids, Some(p.id), depth + 1, include_posts, out);
        }
    }
    let mut out = String::new();
    walk(&kids, root, 0, include_posts, &mut out);
    out
}

fn search_lines(hits: &Value) -> String {
    let mut out = String::new();
    for h in hits.as_array().into_iter().flatten() {
        out += &format!("- #{} {}", h["id"], title_of(h["title"].as_str().unwrap_or("")));
        if let Some(s) = h["snippet"].as_str().filter(|s| !s.is_empty()) {
            out += &format!(" — {s}");
        }
        out.push('\n');
    }
    out
}

fn recent_lines(items: &Value) -> String {
    let mut out = String::new();
    for r in items.as_array().into_iter().flatten() {
        out += &format!(
            "- #{} {} — {} {}",
            r["id"],
            title_of(r["title"].as_str().unwrap_or("")),
            r["updated_at"].as_str().unwrap_or(""),
            r["updated_by"].as_str().unwrap_or(""),
        );
        if r["is_draft"].as_bool() == Some(true) {
            out += " [下書き]";
        }
        out.push('\n');
    }
    out
}

#[tool_router]
impl BrikrsServer {
    pub fn new(api: Client, instructions: String, scope: Scope) -> Self {
        let mut tool_router = Self::tool_router();
        for name in WRITE_TOOLS {
            if !scope.allows(name) {
                tool_router.remove_route(name);
            }
        }
        Self { api, instructions, tool_router }
    }

    /// 道具の定義（名前から引く）。入力の形は権限によらないので、読み取りトークンで外す道具も含めて引ける。
    /// サーバーの /mcp が、要求の検査（ServerHandler::get_tool）に使う
    pub fn find_tool(name: &str) -> Option<rmcp::model::Tool> {
        static ALL: std::sync::OnceLock<Vec<rmcp::model::Tool>> = std::sync::OnceLock::new();
        ALL.get_or_init(|| Self::tool_router().list_all()).iter().find(|t| t.name == name).cloned()
    }

    /// 作ったページの URL（サーバーに PUBLIC_URL が無いと /p/123 の形で返るので、BRIKRS_URL があれば前に付ける）
    fn url_of(&self, v: &Value) -> String {
        let url = v["url"].as_str().unwrap_or("");
        if url.starts_with('/') { format!("{}{url}", self.api.base()) } else { url.to_string() }
    }

    /// ページを全文検索する（タイトルと本文。見られるページだけ）。結果は id・タイトル・本文の冒頭。中身は get_page で読む
    #[tool(annotations(read_only_hint = true))]
    async fn search_pages(&self, Parameters(a): Parameters<SearchArgs>) -> ToolResult {
        let hits = self.api.get_json("/search", &[("q", &a.query)]).await?;
        let out = search_lines(&hits);
        Ok(if out.is_empty() { format!("「{}」に当たるページはありません", a.query) } else { out })
    }

    /// 1ページを Markdown で読む。先頭の front matter に id・タイトル・親・公開範囲・版（version）・作った人・更新日時などがある
    #[tool(annotations(read_only_hint = true))]
    async fn get_page(&self, Parameters(a): Parameters<IdArgs>) -> ToolResult {
        self.api.get_text(&format!("/pages/{}", a.id), &[("format", "markdown")]).await
    }

    /// ページの一覧を木の形で出す（見られるページだけ。ゴミ箱は除く）。タイムライン・掲示板の投稿・返信は、既定では件数だけ
    #[tool(annotations(read_only_hint = true))]
    async fn list_pages(&self, Parameters(a): Parameters<ListArgs>) -> ToolResult {
        let v = self.api.get_json("/pages", &[]).await?;
        let pages: Vec<PageRow> = serde_json::from_value(v).map_err(|e| format!("一覧を読めません：{e}"))?;
        if let Some(id) = a.parent_id
            && !pages.iter().any(|p| p.id == id)
        {
            return Err(format!("ページ #{id} が見つかりません（無いか、見る権限がありません）"));
        }
        let out = tree(&pages, a.parent_id, a.include_posts);
        Ok(if out.is_empty() { "ページはありません".into() } else { out })
    }

    /// タイムラインの投稿（掲示板のスレッド）と、その下の返信をまとめて Markdown で読む（投稿・返信のどれの id でもよい。見られるものだけ）。各見出しの #id に reply で返信できる
    #[tool(annotations(read_only_hint = true))]
    async fn get_thread(&self, Parameters(a): Parameters<IdArgs>) -> ToolResult {
        self.api.get_text(&format!("/pages/{}/thread", a.id), &[("format", "markdown")]).await
    }

    /// 最近更新されたページ（新しい順に最大30件。タイムライン・掲示板の投稿・返信は除く）
    #[tool(annotations(read_only_hint = true))]
    async fn recent_changes(&self) -> ToolResult {
        let items = self.api.get_json("/recent", &[]).await?;
        let out = recent_lines(&items);
        Ok(if out.is_empty() { "最近更新されたページはありません".into() } else { out })
    }

    /// 新しいページを作る（本文は Markdown）。タイムラインの id を parent_id にすると新しい投稿、掲示板の id なら新しいスレッドになる。返信は reply を使う
    #[tool(annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false))]
    async fn create_page(&self, Parameters(a): Parameters<CreateArgs>) -> ToolResult {
        let body = json!({
            "markdown": a.markdown,
            "title": a.title,
            "parent_id": a.parent_id,
            "draft": a.draft,
            "visibility": a.visibility,
            "groups": a.groups,
            "icon": a.icon,
            "publish_at": a.publish_at,
        });
        let v = self.api.send_json(Method::POST, "/pages", &body).await?;
        let made = format!("ページ #{} 「{}」を作りました", v["id"], v["title"].as_str().unwrap_or(""));
        Ok(match v["publish_at"].as_str() {
            Some(t) => format!("{made}（{t} に公開する予約。それまでは下書き）：{}", self.url_of(&v)),
            None => format!("{made}：{}", self.url_of(&v)),
        })
    }

    /// タイムラインの投稿・掲示板のスレッドとその返信に返信する（本文は Markdown。返信先の下に作られる）
    #[tool(annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false))]
    async fn reply(&self, Parameters(a): Parameters<ReplyArgs>) -> ToolResult {
        let body = json!({ "markdown": a.markdown, "reply_to": a.reply_to });
        let v = self.api.send_json(Method::POST, "/pages", &body).await?;
        Ok(format!("#{} に返信しました（返信 #{}）：{}", a.reply_to, v["id"], self.url_of(&v)))
    }

    /// ページを別の親の下へ移す（子ページ・返信ごと）
    #[tool(annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true))]
    async fn move_page(&self, Parameters(a): Parameters<MoveArgs>) -> ToolResult {
        let body = json!({ "parent_id": a.parent_id, "index": a.index });
        self.api.send_json(Method::POST, &format!("/pages/{}/move", a.id), &body).await?;
        Ok(match a.parent_id {
            Some(p) => format!("#{} を #{p} の下へ移しました", a.id),
            None => format!("#{} を最上位へ移しました", a.id),
        })
    }

    /// ページを子ページ・返信ごとゴミ箱へ移す。元に戻すには、BrikRS の画面のゴミ箱から復元する（30日でゴミ箱から消える）。
    /// 使う前に必ず、消すページ（id とタイトル）を利用者に見せて確認を取ること。1回の確認で消すのは1ページだけにし、確認なしで続けて消さない
    #[tool(annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false))]
    async fn trash_page(&self, Parameters(a): Parameters<TrashArgs>) -> ToolResult {
        let page = self.api.get_json(&format!("/pages/{}", a.id), &[]).await?;
        let title = page["title"].as_str().unwrap_or("");
        if title.trim() != a.title.trim() {
            return Err(format!(
                "#{} のタイトルは「{title}」で、指定の「{}」と違うので、ゴミ箱へは移しませんでした。消すページを確かめ直してください",
                a.id, a.title
            ));
        }
        let v = self.api.send_json(Method::DELETE, &format!("/pages/{}", a.id), &json!({})).await?;
        Ok(format!(
            "#{} 「{title}」をゴミ箱へ移しました（子ページ・返信を含めて {} ページ）。元に戻すには、画面のゴミ箱から復元してください",
            a.id, v["trashed"]
        ))
    }
}

// router を指定しないと、マクロが道具の表を作り直す（読み取りトークンで外した書き込みの道具が出てしまう）
#[tool_handler(router = self.tool_router)]
impl ServerHandler for BrikrsServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("brikrs-mcp", env!("CARGO_PKG_VERSION")))
            .with_instructions(self.instructions.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i32, parent: Option<i32>, title: &str, layout: &str) -> PageRow {
        PageRow {
            id,
            parent_id: parent,
            title: title.into(),
            icon: String::new(),
            sort_order: id,
            is_draft: false,
            visibility: "public".into(),
            layout: layout.into(),
            is_template: false,
            is_locked: false,
        }
    }

    #[test]
    fn tree_folds_timeline_posts() {
        let mut pages = vec![
            row(1, None, "ホーム", "page"),
            row(2, Some(1), "子", "page"),
            row(3, None, "日記", "timeline"),
            row(4, Some(3), "投稿", "page"),
            row(5, Some(4), "返信", "page"),
            row(6, None, "", "page"),
        ];
        pages[1].is_draft = true;
        pages[1].visibility = "members".into();
        let t = tree(&pages, None, false);
        assert_eq!(
            t,
            "- #1 ホーム\n  - #2 子 [下書き・登録ユーザー限定]\n- #3 日記 [タイムライン]（投稿・返信 2 件）\n- #6 （無題）\n"
        );
        let t = tree(&pages, Some(3), true);
        assert_eq!(t, "- #4 投稿\n  - #5 返信\n");
    }

    struct NoBackend;
    impl crate::backend::Backend for NoBackend {
        fn base(&self) -> &str {
            ""
        }
        fn call<'a>(
            &'a self,
            _: Method,
            _: &'a str,
            _: &'a [(&'a str, &'a str)],
            _: Option<Value>,
        ) -> crate::backend::BoxFuture<'a, Result<(http::StatusCode, String), String>> {
            Box::pin(async { Err("テストでは呼ばない".to_string()) })
        }
    }

    /// MCP のやり取りを通して、出てくる道具の名前を見る（クライアントは tools/list の結果しか見ない）
    async fn listed_tools(scope: Scope) -> Vec<String> {
        use rmcp::ServiceExt;
        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        let server = BrikrsServer::new(Client(std::sync::Arc::new(NoBackend)), String::new(), scope);
        tokio::spawn(async move { server.serve(server_io).await.unwrap().waiting().await });
        let client = ().serve(client_io).await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        let _ = client.cancel().await;
        tools.into_iter().map(|t| t.name.to_string()).collect()
    }

    #[tokio::test]
    async fn scope_decides_write_tools() {
        let read = listed_tools(Scope::Read).await;
        let post = listed_tools(Scope::Post).await;
        let write = listed_tools(Scope::Write).await;
        for w in WRITE_TOOLS {
            assert!(!read.iter().any(|n| n == w), "{read:?}");
            assert!(write.iter().any(|n| n == w), "{write:?}");
            assert_eq!(post.iter().any(|n| n == w), POST_TOOLS.contains(w), "{post:?}");
        }
        assert!(!post.iter().any(|n| n == "trash_page" || n == "move_page"), "{post:?}");
        assert!(read.iter().any(|n| n == "search_pages") && post.iter().any(|n| n == "search_pages"), "{read:?}");
        assert_eq!(write.len(), read.len() + WRITE_TOOLS.len());
        assert_eq!(post.len(), read.len() + POST_TOOLS.len());
    }

    #[test]
    fn scope_parse() {
        for s in [Scope::Read, Scope::Post, Scope::Write] {
            assert_eq!(Scope::parse(s.as_str()), s);
        }
        assert_eq!(Scope::parse("admin"), Scope::Read);
    }

    #[test]
    fn trash_tool_says_how_to_restore() {
        let t = BrikrsServer::trash_page_tool_attr();
        assert!(t.description.as_deref().unwrap_or("").contains("ゴミ箱から復元"));
        assert_eq!(t.annotations.and_then(|a| a.destructive_hint), Some(true));
    }
}
