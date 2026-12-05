//! 権限の結合テスト：「ゲスト／登録ユーザー（グループ外）／グループ内／作った人／管理者」×「主な API」
//!
//! ビルドしたサーバーを、毎回作り直す確認用の DB で起動し、HTTP で確かめる（画面と同じ入口を通す）。
//! 期待値は、このファイルの中の小さな判定（自分の設定と、祖先をたどる）から作る。サーバーの実装は使わない。
//!
//! MariaDB が要るので、ふだんの `cargo test` では走らない：
//!
//! ```sh
//! docker compose -f compose.dev.yml up -d          # リポジトリの最上位で
//! cargo test --test access_matrix -- --ignored     # backend/ で
//! ```
//!
//! DB の管理者の接続先は `BRIKRS_TEST_DB_URL`（既定は compose.dev.yml の root）。
//! そこに `brikrs_test_<pid>` という DB を作り、終わったら消す。

use std::{
    collections::HashSet,
    fmt::Debug,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

use reqwest::{Method, header};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection};
use serde_json::{Value, json};

const DEFAULT_DB_URL: &str = "mysql://root:devroot@127.0.0.1:3307";
const PASSWORD: &str = "access-matrix-password";

// ---------- 視点とページ ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    /// ログインしていない
    Guest,
    /// ログインしているが、グループ G に入っていない（bob）
    Outsider,
    /// グループ G に入っている（carol）
    Insider,
    /// ページを作った人。グループ G に入っている（alice）
    Owner,
    /// 管理者（どのグループにも入っていない）
    Admin,
}

const ROLES: [Role; 5] = [Role::Guest, Role::Outsider, Role::Insider, Role::Owner, Role::Admin];

impl Role {
    fn user(self) -> Option<&'static str> {
        match self {
            Role::Guest => None,
            Role::Outsider => Some("bob"),
            Role::Insider => Some("carol"),
            Role::Owner => Some("alice"),
            Role::Admin => Some("admin"),
        }
    }
    fn manages(self, creator: Role) -> bool {
        self == Role::Admin || self == creator
    }
}

/// ページ自身の公開範囲
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Vis {
    Public,
    Members,
    /// グループ G だけ
    Group,
    Draft,
}

const VISES: [Vis; 4] = [Vis::Public, Vis::Members, Vis::Group, Vis::Draft];

/// このページ自身の設定で見られるか（祖先は見ない）
fn sees_own(r: Role, vis: Vis, creator: Role) -> bool {
    match vis {
        Vis::Public => true,
        Vis::Members => r != Role::Guest,
        Vis::Group => matches!(r, Role::Insider | Role::Owner | Role::Admin),
        Vis::Draft => r == creator || r == Role::Admin,
    }
}

struct Fixture {
    key: &'static str,
    id: i32,
    vis: Vis,
    creator: Role,
    parent: Option<usize>,
    layout: &'static str,
}

struct Fixtures(Vec<Fixture>);

impl Fixtures {
    fn idx(&self, key: &str) -> usize {
        self.0.iter().position(|f| f.key == key).unwrap_or_else(|| panic!("{key} がない"))
    }
    fn id(&self, key: &str) -> i32 {
        self.0[self.idx(key)].id
    }
    /// 自分と祖先のすべてが見えるか
    fn visible(&self, i: usize, r: Role) -> bool {
        let f = &self.0[i];
        sees_own(r, f.vis, f.creator) && f.parent.is_none_or(|p| self.visible(p, r))
    }
    /// タイムラインの投稿・返信（タイムラインの子孫）か
    fn in_timeline(&self, i: usize) -> bool {
        let mut cur = self.0[i].parent;
        while let Some(p) = cur {
            if self.0[p].layout == "timeline" {
                return true;
            }
            cur = self.0[p].parent;
        }
        false
    }
    /// タイムラインの直下の投稿か
    fn is_top_post(&self, i: usize) -> bool {
        self.0[i].parent.is_some_and(|p| self.0[p].layout == "timeline")
    }
}

// ---------- HTTP ----------

struct Client {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
    csrf: Option<String>,
}

impl Client {
    fn new(base: &str) -> Self {
        Self { http: reqwest::Client::new(), base: base.into(), cookie: None, csrf: None }
    }

    async fn login(base: &str, user: &str) -> Self {
        let mut c = Self::new(base);
        let res = c
            .http
            .post(format!("{base}/api/login"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({ "username": user, "password": PASSWORD }).to_string())
            .send()
            .await
            .expect("ログインの送信");
        assert_eq!(res.status().as_u16(), 200, "{user} のログイン");
        let cookie: Vec<String> = res
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok()?.split(';').next().map(str::to_string))
            .collect();
        c.cookie = Some(cookie.join("; "));
        let body: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        c.csrf = body["csrf_token"].as_str().map(str::to_string);
        c
    }

    async fn raw(&self, method: Method, path: &str, body: Option<Value>) -> (u16, String) {
        let mut rq = self
            .http
            .request(method, format!("{}{path}", self.base))
            .header(header::ORIGIN, &self.base);
        if let Some(c) = &self.cookie {
            rq = rq.header(header::COOKIE, c);
        }
        if let Some(t) = &self.csrf {
            rq = rq.header("x-csrf-token", t);
        }
        if let Some(b) = body {
            rq = rq.header(header::CONTENT_TYPE, "application/json").body(b.to_string());
        }
        let res = rq.send().await.unwrap_or_else(|e| panic!("{path}: {e}"));
        let st = res.status().as_u16();
        (st, res.text().await.unwrap_or_default())
    }

    async fn req(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let (st, text) = self.raw(method, path, body).await;
        (st, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.req(Method::GET, path, None).await
    }

    /// 成功するはずの呼び出し（準備用）
    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (st, v) = self.req(method, path, Some(body)).await;
        assert_eq!(st, 200, "{path}: {v}");
        v
    }
}

/// 応答（配列や木）に含まれるページの id
fn ids_in(v: &Value) -> HashSet<i32> {
    fn walk(v: &Value, out: &mut HashSet<i32>) {
        match v {
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => {
                if let Some(id) = o.get("id").and_then(Value::as_i64) {
                    out.insert(id as i32);
                }
                for k in ["posts", "pinned", "replies"] {
                    if let Some(x) = o.get(k) {
                        walk(x, out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = HashSet::new();
    walk(v, &mut out);
    out
}

// ---------- 結果の記録 ----------

#[derive(Default)]
struct Report {
    checks: usize,
    failures: Vec<String>,
}

impl Report {
    fn eq<T: PartialEq + Debug>(&mut self, what: String, got: T, want: T) {
        self.checks += 1;
        if got != want {
            self.failures.push(format!("{what}: 結果 {got:?}、期待 {want:?}"));
        }
    }
}

// ---------- サーバーと DB ----------

struct Server {
    child: Child,
    base: String,
    log: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Env {
    db_url: String,
    db_name: String,
    work: PathBuf,
}

impl Env {
    fn app_db_url(&self) -> String {
        format!("{}/{}", self.db_url, self.db_name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_brikrs"));
        // 作業フォルダを分けて、backend/.env を読ませない
        c.current_dir(&self.work)
            .args(args)
            .env("DATABASE_URL", self.app_db_url())
            .env("STATIC_DIR", self.work.join("static"))
            .env("UPLOAD_DIR", self.work.join("uploads"))
            .env("BRANDING_DIR", self.work.join("branding"))
            .env("COOKIE_SECURE", "false")
            .env("TRUST_PROXY", "false")
            .env("SEED_SAMPLES", "false")
            .env("SITE_NAME", "BrikRS")
            .env("RUST_LOG", "warn")
            .env_remove("PUBLIC_URL")
            .env_remove("COMMENT_NOTIFY_TO");
        c
    }

    async fn admin_db(&self) -> DatabaseConnection {
        Database::connect(self.db_url.as_str()).await.unwrap_or_else(|e| {
            panic!(
                "テスト用の MariaDB（{}）につながりません: {e}\n\
                 リポジトリの最上位で `docker compose -f compose.dev.yml up -d` を実行するか、\
                 BRIKRS_TEST_DB_URL で接続先を指定してください",
                self.db_url
            )
        })
    }

    async fn create_db(&self) {
        let db = self.admin_db().await;
        // 前回のテストが途中で止まって残った DB を消す
        let rows = db
            .query_all_raw(sea_orm::Statement::from_string(
                db.get_database_backend(),
                "SHOW DATABASES LIKE 'brikrs\\_test\\_%'".to_string(),
            ))
            .await
            .unwrap();
        for r in rows {
            let name: String = r.try_get_by_index(0).unwrap();
            db.execute_unprepared(&format!("DROP DATABASE `{name}`")).await.unwrap();
        }
        db.execute_unprepared(&format!(
            "CREATE DATABASE `{}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
            self.db_name
        ))
        .await
        .unwrap();
    }

    async fn drop_db(&self) {
        let db = self.admin_db().await;
        let _ = db.execute_unprepared(&format!("DROP DATABASE IF EXISTS `{}`", self.db_name)).await;
        let _ = std::fs::remove_dir_all(&self.work);
    }

    fn create_admin(&self) {
        use std::io::Write;
        let mut c = self
            .command(&["create-user", "admin", "--admin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(c.stdin.take().unwrap(), "{PASSWORD}").unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "create-user: {}", String::from_utf8_lossy(&out.stderr));
    }

    async fn serve(&self) -> Server {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let log = self.work.join("server.log");
        let child = self
            .command(&["serve"])
            .env("BIND_ADDR", format!("127.0.0.1:{port}"))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let mut srv = Server { child, base, log };
        let http = reqwest::Client::new();
        for _ in 0..150 {
            if let Some(status) = srv.child.try_wait().unwrap() {
                panic!("サーバーが終了しました（{status}）:\n{}", std::fs::read_to_string(&srv.log).unwrap_or_default());
            }
            if http.get(format!("{}/api/pages", srv.base)).send().await.is_ok() {
                return srv;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("サーバーが起動しません:\n{}", std::fs::read_to_string(&srv.log).unwrap_or_default());
    }
}

// ---------- 準備 ----------

struct World {
    base: String,
    clients: Vec<(Role, Client)>,
    group: i32,
}

impl World {
    fn c(&self, r: Role) -> &Client {
        &self.clients.iter().find(|(x, _)| *x == r).unwrap().1
    }

    /// 本文に、検索用の目印と、link_to へのリンクを入れる
    fn content(marker: &str, link_to: Option<i32>) -> Value {
        let mut inline = vec![json!({ "type": "text", "text": format!("{marker} "), "styles": {} })];
        if let Some(to) = link_to {
            inline.push(json!({
                "type": "link",
                "href": format!("/p/{to}"),
                "content": [{ "type": "text", "text": "リンク", "styles": {} }],
            }));
        }
        json!([{ "type": "paragraph", "content": inline }])
    }

    async fn create(&self, by: Role, title: &str, vis: Vis, parent: Option<i32>, layout: &str, content: Value) -> i32 {
        let mut body = json!({
            "title": title,
            "parent_id": parent,
            "content": content,
            "layout": layout,
            "is_draft": vis == Vis::Draft,
            "visibility": if vis == Vis::Members { "members" } else if vis == Vis::Group { "groups" } else { "public" },
        });
        if vis == Vis::Group {
            body["group_ids"] = json!([self.group]);
        }
        let v = self.c(by).ok(Method::POST, "/api/pages", body).await;
        v["id"].as_i64().unwrap() as i32
    }

    async fn fresh(&self, by: Role, vis: Vis, parent: Option<i32>) -> i32 {
        self.create(by, "fresh", vis, parent, "page", Self::content("fresh", None)).await
    }

    async fn latest_revision(&self, id: i32) -> i32 {
        let (_, v) = self.c(Role::Admin).get(&format!("/api/pages/{id}/revisions")).await;
        v[0]["id"].as_i64().expect("版がある") as i32
    }
}

async fn setup(base: &str) -> World {
    let admin = Client::login(base, "admin").await;
    let mut ids = std::collections::HashMap::new();
    for u in ["alice", "bob", "carol"] {
        let v = admin
            .ok(Method::POST, "/api/users", json!({ "username": u, "display_name": u, "password": PASSWORD }))
            .await;
        ids.insert(u, v["id"].as_i64().unwrap());
    }
    let g = admin.ok(Method::POST, "/api/groups", json!({ "name": "G" })).await["id"].as_i64().unwrap() as i32;
    admin
        .ok(Method::PUT, &format!("/api/groups/{g}"), json!({ "user_ids": [ids["alice"], ids["carol"]] }))
        .await;
    // リアクション・ゲストコメントを受け付ける（CAPTCHA なし）
    let (_, mut site) = admin.get("/api/site").await;
    site["reactions"] = json!("on");
    site["guest_comments"] = json!("on");
    site["comment_captcha"] = json!("off");
    admin.ok(Method::PUT, "/api/site", site).await;
    let mut clients = vec![(Role::Guest, Client::new(base)), (Role::Admin, admin)];
    for r in [Role::Outsider, Role::Insider, Role::Owner] {
        clients.push((r, Client::login(base, r.user().unwrap()).await));
    }
    World { base: base.into(), clients, group: g }
}

/// 読み取りの確認に使うページ（key, 公開範囲, 親, 作った人, 表示形式）
const TREE: &[(&str, Vis, Option<&str>, Role, &str)] = &[
    ("pub", Vis::Public, None, Role::Owner, "page"),
    ("mem", Vis::Members, None, Role::Owner, "page"),
    ("grp", Vis::Group, None, Role::Owner, "page"),
    ("draft", Vis::Draft, None, Role::Owner, "page"),
    ("under_mem", Vis::Public, Some("mem"), Role::Outsider, "page"),
    ("under_grp", Vis::Public, Some("grp"), Role::Insider, "page"),
    ("under_draft", Vis::Public, Some("draft"), Role::Admin, "page"),
    ("locked", Vis::Public, None, Role::Owner, "page"),
    ("tl", Vis::Public, None, Role::Admin, "timeline"),
    ("post_pub", Vis::Public, Some("tl"), Role::Owner, "page"),
    ("post_mem", Vis::Members, Some("tl"), Role::Owner, "page"),
    ("post_grp", Vis::Group, Some("tl"), Role::Owner, "page"),
    ("post_draft", Vis::Draft, Some("tl"), Role::Outsider, "page"),
    ("reply_pub", Vis::Public, Some("post_pub"), Role::Outsider, "page"),
    ("reply_draft", Vis::Draft, Some("post_pub"), Role::Insider, "page"),
    ("reply_in_grp", Vis::Public, Some("post_grp"), Role::Insider, "page"),
    ("db", Vis::Public, None, Role::Owner, "database"),
    ("row_pub", Vis::Public, Some("db"), Role::Owner, "page"),
    ("row_mem", Vis::Members, Some("db"), Role::Outsider, "page"),
    ("row_grp", Vis::Group, Some("db"), Role::Insider, "page"),
    ("row_draft", Vis::Draft, Some("db"), Role::Owner, "page"),
    // ゴミ箱に入れる（親ごと）
    ("tr", Vis::Group, None, Role::Owner, "page"),
    ("tr_child", Vis::Public, Some("tr"), Role::Insider, "page"),
];

async fn build_tree(w: &World) -> Fixtures {
    let mut fx = Fixtures(vec![]);
    for &(key, vis, parent, creator, layout) in TREE {
        let parent_idx = parent.map(|p| fx.idx(p));
        let parent_id = parent_idx.map(|i| fx.0[i].id);
        let link = (key != "pub").then(|| fx.id("pub"));
        let id = w.create(creator, key, vis, parent_id, layout, World::content(&format!("mk{key}x"), link)).await;
        fx.0.push(Fixture { key, id, vis, creator, parent: parent_idx, layout });
    }
    let admin = w.c(Role::Admin);
    admin.ok(Method::PUT, &format!("/api/pages/{}/settings", fx.id("locked")), json!({ "is_locked": true })).await;
    admin
        .ok(
            Method::PUT,
            &format!("/api/pages/{}/settings", fx.id("tl")),
            json!({ "allow_guest_comments": true, "allow_reactions": true }),
        )
        .await;
    fx
}

// ---------- 読み取り ----------

async fn check_reads(w: &World, fx: &Fixtures, rep: &mut Report) {
    let tr = fx.idx("tr");
    // ゴミ箱に入れる前に、版の id を控えておく
    let tr_rev = w.latest_revision(fx.id("tr")).await;
    w.c(Role::Owner).ok(Method::DELETE, &format!("/api/pages/{}", fx.id("tr")), json!(null)).await;
    let trashed: HashSet<usize> = [tr, fx.idx("tr_child")].into();

    for r in ROLES {
        let c = w.c(r);
        let (_, tree) = c.get("/api/pages").await;
        let tree = ids_in(&tree);
        let (_, recent) = c.get("/api/recent").await;
        let recent = ids_in(&recent);
        let (_, backlinks) = c.get(&format!("/api/pages/{}/backlinks", fx.id("pub"))).await;
        let backlinks = ids_in(&backlinks);
        let (_, posts) = c.get(&format!("/api/pages/{}/posts", fx.id("tl"))).await;
        let posts = ids_in(&posts);
        let (_, rows) = c.get(&format!("/api/pages/{}/rows", fx.id("db"))).await;
        let rows = ids_in(&rows);

        for (i, f) in fx.0.iter().enumerate() {
            let v = fx.visible(i, r);
            let live = !trashed.contains(&i);
            let lv = v && live;
            let tag = |what: &str| format!("{r:?} {what} {}", f.key);
            let (st, _) = c.get(&format!("/api/pages/{}", f.id)).await;
            rep.eq(tag("ページ取得"), st, if lv { 200 } else { 404 });
            rep.eq(tag("ツリー"), tree.contains(&f.id), lv);
            let (_, hits) = c.get(&format!("/api/search?q=mk{}x", f.key)).await;
            rep.eq(tag("検索"), ids_in(&hits).contains(&f.id), lv);
            rep.eq(tag("最近の更新"), recent.contains(&f.id), lv && !fx.in_timeline(i));
            if f.key != "pub" {
                rep.eq(tag("バックリンク"), backlinks.contains(&f.id), lv);
            }
            let (st, _) = c.get(&format!("/api/pages/{}/revisions", f.id)).await;
            rep.eq(tag("履歴の一覧"), st, if r == Role::Guest { 401 } else if lv { 200 } else { 404 });
            if fx.in_timeline(i) {
                rep.eq(tag("タイムライン"), posts.contains(&f.id), lv);
                let (st, _) = c.get(&format!("/api/pages/{}/thread", f.id)).await;
                rep.eq(tag("スレッド"), st, if lv { 200 } else { 404 });
                let (st, _) = c.req(Method::PUT, &format!("/api/pages/{}/reactions/like", f.id), None).await;
                rep.eq(tag("リアクション"), st, if lv { 200 } else { 404 });
            }
            if f.parent == Some(fx.idx("db")) {
                rep.eq(tag("データベースの行"), rows.contains(&f.id), lv);
            }
        }

        // ゴミ箱：削除する前の位置で判定する
        let (st, list) = c.get("/api/trash").await;
        if r == Role::Guest {
            rep.eq(format!("{r:?} ゴミ箱の一覧"), st, 401);
        } else {
            rep.eq(format!("{r:?} ゴミ箱の一覧に tr"), ids_in(&list).contains(&fx.id("tr")), fx.visible(tr, r));
        }
        let (st, _) = c.get(&format!("/api/revisions/{tr_rev}")).await;
        let want = if r == Role::Guest { 401 } else if fx.visible(tr, r) { 200 } else { 404 };
        rep.eq(format!("{r:?} ゴミ箱のページの版"), st, want);
    }

    // ゲストとして判定するもの（ログインしていても同じ）：フィード・OGP・ゲストコメント
    let guest = w.c(Role::Guest);
    let (_, site_feed) = guest.raw(Method::GET, "/feed.atom", None).await;
    let (_, tl_feed) = guest.raw(Method::GET, &format!("/p/{}/feed.atom", fx.id("tl")), None).await;
    for (i, f) in fx.0.iter().enumerate() {
        let gv = fx.visible(i, Role::Guest) && !trashed.contains(&i);
        let entry = format!("<id>{}/p/{}</id>", w.base, f.id);
        rep.eq(format!("サイトのフィード {}", f.key), site_feed.contains(&entry), gv && !fx.in_timeline(i));
        if fx.is_top_post(i) {
            rep.eq(format!("タイムラインのフィード {}", f.key), tl_feed.contains(&entry), gv);
        }
        let (st, html) = guest.raw(Method::GET, &format!("/p/{}", f.id), None).await;
        rep.eq(format!("OGP {}", f.key), (st, html.contains("og:type")), (200, gv));
        let (st, feed) = guest.raw(Method::GET, &format!("/p/{}/feed.atom", f.id), None).await;
        rep.eq(format!("ページのフィード {}", f.key), st == 200 && feed.contains("<feed"), gv);
        if fx.in_timeline(i) {
            for r in ROLES {
                // コメント欄は、ログインしていてもゲストに見えるかで決まる
                let (_, v) = w.c(r).get(&format!("/api/pages/{}/comments", f.id)).await;
                rep.eq(format!("{r:?} コメント欄 {}", f.key), v["enabled"].as_bool(), Some(gv && fx.is_top_post(i)));
            }
            let (st, _) = guest.get(&format!("/api/comment-token?page_id={}", f.id)).await;
            let want = if !gv { 404 } else if fx.is_top_post(i) { 200 } else { 400 };
            rep.eq(format!("コメント用トークン {}", f.key), st, want);
        }
    }

    // 子ページを作る（見えない親の下には作れない）。ページが増えると「最近の更新」・フィードの件数の上限で
    // 押し出されるので、ほかの確認が終わってから
    for r in ROLES {
        for (i, f) in fx.0.iter().enumerate() {
            if r == Role::Guest || trashed.contains(&i) {
                continue;
            }
            let (st, _) = w
                .c(r)
                .req(Method::POST, "/api/pages", Some(json!({ "title": "child", "parent_id": f.id })))
                .await;
            let want = if fx.visible(i, r) { 200 } else { 404 };
            rep.eq(format!("{r:?} 子ページの作成 {}", f.key), st, want);
        }
    }
}

// ---------- 書き込み ----------

async fn check_writes(w: &World, rep: &mut Report) {
    // ロック中のページも、公開範囲としては公開
    #[derive(Clone, Copy, Debug)]
    enum Target {
        V(Vis),
        Locked,
    }
    let targets = [Target::V(Vis::Public), Target::V(Vis::Members), Target::V(Vis::Group), Target::V(Vis::Draft), Target::Locked];
    let owner = Role::Owner;
    for t in targets {
        let vis = match t {
            Target::V(v) => v,
            Target::Locked => Vis::Public,
        };
        let locked = matches!(t, Target::Locked);
        let restricted = vis != Vis::Public;
        let make = || async move {
            let id = w.fresh(owner, vis, None).await;
            if locked {
                w.c(owner).ok(Method::PUT, &format!("/api/pages/{id}/settings"), json!({ "is_locked": true })).await;
            }
            id
        };
        for r in ROLES {
            let c = w.c(r);
            let v = sees_own(r, vis, owner);
            let tag = |what: &str| format!("{r:?} {what} {t:?}");
            // 見えなければ 404、ログインしていなければ 401
            let gate = |ok: u16| if r == Role::Guest { 401 } else if !v { 404 } else { ok };

            let id = make().await;
            let (st, _) = c.req(Method::PUT, &format!("/api/pages/{id}"), Some(json!({ "content": World::content("x", None) }))).await;
            rep.eq(tag("本文の編集"), st, gate(if locked && !r.manages(owner) { 400 } else { 200 }));

            let id = make().await;
            let (st, _) = c.req(Method::PUT, &format!("/api/pages/{id}/settings"), Some(json!({ "visibility": "public" }))).await;
            rep.eq(tag("公開範囲の変更"), st, gate(if r.manages(owner) { 200 } else { 400 }));

            let id = make().await;
            let (st, _) = c.req(Method::PUT, &format!("/api/pages/{id}/settings"), Some(json!({ "is_locked": !locked }))).await;
            rep.eq(tag("ロックの掛け外し"), st, gate(if r.manages(owner) { 200 } else { 400 }));

            let id = make().await;
            let (st, _) = c.req(Method::DELETE, &format!("/api/pages/{id}"), None).await;
            rep.eq(tag("ゴミ箱へ"), st, gate(if locked { 400 } else { 200 }));

            let id = make().await;
            let rev = w.latest_revision(id).await;
            let (st, _) = c.req(Method::POST, &format!("/api/revisions/{rev}/restore"), None).await;
            rep.eq(tag("版の復元"), st, gate(if locked && !r.manages(owner) { 400 } else { 200 }));

            // 他の人（作った人）の公開ページを、このページの下へ移す。制限が変わるなら作った人と管理者だけ
            let target = make().await;
            let moving = w.fresh(owner, Vis::Public, None).await;
            let (st, _) = c.req(Method::PUT, &format!("/api/pages/{moving}/move"), Some(json!({ "parent_id": target }))).await;
            rep.eq(tag("ページをこの下へ移す"), st, gate(if restricted && !r.manages(owner) { 400 } else { 200 }));

            // このページの下にある、作った人の公開ページを最上位へ出す
            let parent = make().await;
            let child = w.fresh(owner, Vis::Public, Some(parent)).await;
            let (st, _) = c.req(Method::PUT, &format!("/api/pages/{child}/move"), Some(json!({ "parent_id": null }))).await;
            rep.eq(tag("この下から外へ出す"), st, gate(if restricted && !r.manages(owner) { 400 } else { 200 }));

            // ゴミ箱：子だけを戻すと最上位に出る。制限を受けていたなら下書きにして戻す（0.11.1）
            if !locked {
                let parent = make().await;
                let child = w.fresh(owner, Vis::Public, Some(parent)).await;
                w.c(owner).ok(Method::DELETE, &format!("/api/pages/{child}"), json!(null)).await;
                w.c(owner).ok(Method::DELETE, &format!("/api/pages/{parent}"), json!(null)).await;
                let (st, res) = c.req(Method::POST, &format!("/api/trash/{child}/restore"), None).await;
                rep.eq(tag("ゴミ箱から子だけ戻す"), st, gate(200));
                if st == 200 {
                    rep.eq(tag("戻した子が下書きになるか"), res["made_draft"].as_bool(), Some(restricted));
                    // 下書きになったなら、グループ外の人・ゲストには見えない
                    let (st, _) = w.c(Role::Outsider).get(&format!("/api/pages/{child}")).await;
                    rep.eq(tag("戻した子をグループ外の人が見る"), st, if restricted { 404 } else { 200 });
                }

                let parent = make().await;
                w.c(owner).ok(Method::DELETE, &format!("/api/pages/{parent}"), json!(null)).await;
                let (st, _) = c.req(Method::DELETE, &format!("/api/trash/{parent}"), None).await;
                rep.eq(tag("完全に削除"), st, gate(200));
            }
        }
    }

    // 見えないページ（他の人の下書き）を含むツリーは、ゴミ箱へ移せない
    let top = w.fresh(Role::Owner, Vis::Public, None).await;
    w.fresh(Role::Insider, Vis::Draft, Some(top)).await;
    let (st, _) = w.c(Role::Outsider).req(Method::DELETE, &format!("/api/pages/{top}"), None).await;
    rep.eq("見えない下書きを含むツリーをゴミ箱へ".into(), st, 400);
    let (st, _) = w.c(Role::Admin).req(Method::DELETE, &format!("/api/pages/{top}"), None).await;
    rep.eq("見えない下書きを含むツリーを管理者がゴミ箱へ".into(), st, 200);

    // 公開範囲で、自分が入っていないグループだけにすると自分も見られなくなるので断る
    let (st, _) = w
        .c(Role::Outsider)
        .req(Method::POST, "/api/pages", Some(json!({ "title": "x", "visibility": "groups", "group_ids": [w.group] })))
        .await;
    rep.eq("入っていないグループだけのページを作る".into(), st, 400);

    // 全部の公開範囲の組み合わせで、親の下に子を作るとその範囲を受け継ぐ
    for pv in VISES {
        let parent = w.fresh(Role::Owner, pv, None).await;
        let child = w.fresh(Role::Owner, Vis::Public, Some(parent)).await;
        for r in ROLES {
            let (st, _) = w.c(r).get(&format!("/api/pages/{child}")).await;
            let want = if sees_own(r, pv, Role::Owner) { 200 } else { 404 };
            rep.eq(format!("{r:?} {pv:?} の下の公開ページ"), st, want);
        }
    }
}

#[tokio::test]
#[ignore = "MariaDB が要る（cargo test --test access_matrix -- --ignored）"]
async fn access_matrix() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let env = Env {
        db_url: std::env::var("BRIKRS_TEST_DB_URL").unwrap_or_else(|_| DEFAULT_DB_URL.into()),
        db_name: format!("brikrs_test_{}", std::process::id()),
        work: std::env::temp_dir().join(format!("brikrs-access-matrix-{}", std::process::id())),
    };
    std::fs::create_dir_all(env.work.join("static")).unwrap();
    std::fs::create_dir_all(env.work.join("uploads")).unwrap();
    // OGP の確認用（<title>BrikRS</title> を差し替える）
    std::fs::write(
        env.work.join("static/index.html"),
        "<!doctype html><html><head><title>BrikRS</title></head><body></body></html>",
    )
    .unwrap();
    env.create_db().await;
    env.create_admin();
    let srv = env.serve().await;

    let w = setup(&srv.base).await;
    let fx = build_tree(&w).await;
    let mut rep = Report::default();
    check_reads(&w, &fx, &mut rep).await;
    check_writes(&w, &mut rep).await;

    drop(srv);
    env.drop_db().await;
    println!("確認した項目：{}", rep.checks);
    assert!(
        rep.failures.is_empty(),
        "{} / {} 件が期待と違います:\n{}",
        rep.failures.len(),
        rep.checks,
        rep.failures.join("\n")
    );
}
