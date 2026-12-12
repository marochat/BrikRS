//! 権限の結合テスト：「ゲスト／登録ユーザー（グループ外）／グループ内／作った人／管理者」×「主な API」
//!
//! ビルドしたサーバーを、毎回作り直す確認用の DB で起動し、HTTP で確かめる（画面と同じ入口を通す）。
//! 期待値は、このファイルの中の小さな判定（自分の設定と、祖先をたどる）から作る。サーバーの実装は使わない。
//!
//! 時間がかかるので、ふだんの `cargo test` では走らない。MariaDB と SQLite の2つがある：
//!
//! ```sh
//! cargo test --test access_matrix -- --ignored access_matrix_sqlite   # SQLite（Docker は要らない）
//! docker compose -f compose.dev.yml up -d                              # リポジトリの最上位で
//! cargo test --test access_matrix -- --ignored                         # 両方（backend/ で）
//! ```
//!
//! MariaDB の管理者の接続先は `BRIKRS_TEST_DB_URL`（既定は compose.dev.yml の root）。
//! そこに `brikrs_test_<pid>` という DB を作り、終わったら消す。
//! SQLite は作業フォルダ（一時フォルダ）の中に DB のファイルを作る。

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
    /// API トークン（/api/v1/ 用）
    bearer: Option<String>,
}

impl Client {
    fn new(base: &str) -> Self {
        Self { http: reqwest::Client::new(), base: base.into(), cookie: None, csrf: None, bearer: None }
    }

    /// API トークンだけを持つクライアント（Cookie なし）
    fn token(base: &str, token: &str) -> Self {
        Self { bearer: Some(token.into()), ..Self::new(base) }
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
        if let Some(t) = &self.bearer {
            rq = rq.header(header::AUTHORIZATION, format!("Bearer {t}"));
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
    /// MariaDB の管理者の接続先。`sqlite` なら SQLite（作業フォルダの中のファイル）
    db_url: String,
    db_name: String,
    work: PathBuf,
}

impl Env {
    fn sqlite(&self) -> bool {
        self.db_url.starts_with("sqlite")
    }

    fn app_db_url(&self) -> String {
        if self.sqlite() {
            format!("sqlite://{}?mode=rwc", self.work.join("brikrs.db").display())
        } else {
            format!("{}/{}", self.db_url, self.db_name)
        }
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
            // トークンの回数制限に、テストの要求が引っかからないように
            .env("API_RATE_LIMIT", "1000000")
            .env("API_AUTH_FAIL_LIMIT", "1000000")
            .env("MCP_ENABLED", "true")
            // 予約投稿の確認を、1分待たずに済ませる
            .env("PUBLISH_CHECK_INTERVAL_SECS", "1")
            .env_remove("MCP_ALLOWED_ORIGINS")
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
        if self.sqlite() {
            return; // サーバーの起動時に作られる（mode=rwc）
        }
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

    /// 前回の残りを消さずに、この DB だけを作る（2つ目のサーバー用）
    async fn create_another_db(&self) {
        if self.sqlite() {
            return;
        }
        self.admin_db()
            .await
            .execute_unprepared(&format!(
                "CREATE DATABASE `{}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
                self.db_name
            ))
            .await
            .unwrap();
    }

    async fn drop_database(&self) {
        if self.sqlite() {
            return; // 作業フォルダと一緒に消える
        }
        let db = self.admin_db().await;
        let _ = db.execute_unprepared(&format!("DROP DATABASE IF EXISTS `{}`", self.db_name)).await;
    }

    async fn drop_db(&self) {
        self.drop_database().await;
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
        self.serve_with(&[]).await
    }

    /// 環境変数を足して（上書きして）起動する。値の {base} は、このサーバーの URL に置き換える
    async fn serve_with(&self, vars: &[(&str, &str)]) -> Server {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.replace("{base}", &base))).collect();
        let log = self.work.join(format!("server-{port}.log"));
        let child = self
            .command(&["serve"])
            .env("BIND_ADDR", format!("127.0.0.1:{port}"))
            .envs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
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

// ---------- タイムラインの新着（サイドバーの「新着 N」） ----------

/// タイムライン tl の新着の数（無ければ 0）
async fn unread_of(c: &Client, path: &str, tl: i32) -> i64 {
    let (_, v) = c.get(path).await;
    v.as_array()
        .and_then(|a| a.iter().find(|t| t["id"] == json!(tl)))
        .map_or(0, |t| t["count"].as_i64().unwrap_or(-1))
}

async fn check_unread(w: &World, fx: &Fixtures, rep: &mut Report) {
    let tl = fx.id("tl");
    // 見える・下書きでない投稿と、その下の見える・下書きでない返信（自分の投稿は除く）
    let counted = |i: usize, r: Role| {
        if !fx.in_timeline(i) || (r != Role::Guest && fx.0[i].creator == r) {
            return false;
        }
        let mut cur = Some(i);
        while let Some(j) = cur {
            if fx.0[j].layout == "timeline" {
                return true;
            }
            if fx.0[j].vis == Vis::Draft || !fx.visible(j, r) {
                return false;
            }
            cur = fx.0[j].parent;
        }
        false
    };
    for r in ROLES {
        let c = w.c(r);
        let want = (0..fx.0.len()).filter(|&i| counted(i, r)).count() as i64;
        rep.eq(format!("{r:?} 新着（開く前）"), unread_of(c, "/api/timelines/unread", tl).await, want);
        if r == Role::Guest {
            // ゲストは開いた時刻を送る（localStorage の分）。サーバーには残せない
            let later = chrono::Utc::now().timestamp() + 60;
            let path = format!("/api/timelines/unread?seen={tl}:{later}");
            rep.eq(format!("{r:?} 新着（開いた時刻を送る）"), unread_of(c, &path, tl).await, 0);
            let (st, _) = c.req(Method::PUT, &format!("/api/pages/{tl}/seen"), None).await;
            rep.eq(format!("{r:?} 開いた時刻を残す"), st, 401);
            continue;
        }
        let (st, v) = c.req(Method::PUT, &format!("/api/pages/{tl}/seen"), None).await;
        rep.eq(format!("{r:?} 開いた時刻を残す"), st, 200);
        rep.eq(format!("{r:?} 前に開いた時刻（初めて）"), v["previous"].clone(), Value::Null);
        let (_, v) = c.req(Method::PUT, &format!("/api/pages/{tl}/seen"), None).await;
        rep.eq(format!("{r:?} 前に開いた時刻（2回目）"), v["previous"].is_string(), true);
        rep.eq(format!("{r:?} 新着（開いたあと）"), unread_of(c, "/api/timelines/unread", tl).await, 0);
        let (st, _) = c.req(Method::PUT, &format!("/api/pages/{}/seen", fx.id("pub")), None).await;
        rep.eq(format!("{r:?} 開いた時刻（タイムラインでない）"), st, 400);
        let (st, _) = c.req(Method::PUT, &format!("/api/pages/{}/seen", fx.id("grp")), None).await;
        rep.eq(format!("{r:?} 開いた時刻（グループのページ）"), st, if fx.visible(fx.idx("grp"), r) { 400 } else { 404 });
    }
    // 開いたあとの投稿は数える（時刻は秒の単位で残るので、1秒あける）。自分の投稿は数えない
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let new_post = w.create(Role::Owner, "unread_new", Vis::Public, Some(tl), "page", World::content("mkunreadx", None)).await;
    for r in [Role::Outsider, Role::Insider, Role::Owner, Role::Admin] {
        let want = if r == Role::Owner { 0 } else { 1 };
        rep.eq(format!("{r:?} 新着（開いたあとの投稿）"), unread_of(w.c(r), "/api/timelines/unread", tl).await, want);
    }
    // 最近の更新の「タイムラインの新着」の日数（管理 › サイト）。0 は欄を出さない
    let admin = w.c(Role::Admin);
    let (_, mut site) = admin.get("/api/site").await;
    let (_, before) = w.c(Role::Guest).get("/api/recent/timelines").await;
    rep.eq("新着の欄（既定の7日）".into(), before.as_array().is_some_and(|a| !a.is_empty()), true);
    site["timeline_activity_days"] = json!("91");
    let (st, _) = admin.req(Method::PUT, "/api/site", Some(site.clone())).await;
    rep.eq("新着の日数（範囲外）".into(), st, 400);
    site["timeline_activity_days"] = json!("0");
    admin.ok(Method::PUT, "/api/site", site.clone()).await;
    let (_, off) = w.c(Role::Guest).get("/api/recent/timelines").await;
    rep.eq("新着の欄（0 は出さない）".into(), off, json!([]));
    site["timeline_activity_days"] = json!("7");
    admin.ok(Method::PUT, "/api/site", site).await;
    // あとの確認に影響しないように、ゴミ箱へ
    w.c(Role::Owner).ok(Method::DELETE, &format!("/api/pages/{new_post}"), json!(null)).await;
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
        // タイムラインの新着：見える・下書きでない投稿と、その下の見える・下書きでない返信の数
        let (_, activity) = c.get("/api/recent/timelines").await;
        let counts = activity
            .as_array()
            .and_then(|a| a.iter().find(|t| t["id"] == json!(fx.id("tl"))))
            .map(|t| (t["posts"].as_i64().unwrap_or(-1), t["replies"].as_i64().unwrap_or(-1)));
        let new_in_tl = |i: usize| {
            let mut cur = Some(i);
            while let Some(j) = cur {
                if fx.0[j].layout == "timeline" {
                    return true;
                }
                if fx.0[j].vis == Vis::Draft || trashed.contains(&j) || !fx.visible(j, r) {
                    return false;
                }
                cur = fx.0[j].parent;
            }
            false
        };
        let want_posts = (0..fx.0.len()).filter(|&i| fx.is_top_post(i) && new_in_tl(i)).count() as i64;
        let want_replies =
            (0..fx.0.len()).filter(|&i| fx.in_timeline(i) && !fx.is_top_post(i) && new_in_tl(i)).count() as i64;
        let want = (want_posts + want_replies > 0).then_some((want_posts, want_replies));
        rep.eq(format!("{r:?} タイムラインの新着"), counts, want);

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
    let (_, sitemap) = guest.raw(Method::GET, "/sitemap.xml", None).await;
    // ログインしていても、sitemap.xml はゲストとして作る
    let (_, sitemap_admin) = w.c(Role::Admin).raw(Method::GET, "/sitemap.xml", None).await;
    rep.eq("sitemap.xml はログインしていても同じ".into(), sitemap_admin == sitemap, true);
    // "/" は先頭のページへ移すだけなので sitemap.xml に入れない
    rep.eq("sitemap.xml に / は無い".into(), sitemap.contains(&format!("<loc>{}/</loc>", w.base)), false);
    // "/"：ゲストは、ゲストに見えるルートの先頭のページ（画面の JS と同じ行き先）へ 302。ログイン中は SPA のまま
    {
        let (_, list) = guest.get("/api/pages").await;
        let first = list
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["parent_id"].is_null())
            .min_by_key(|p| (p["sort_order"].as_i64(), p["id"].as_i64()))
            .and_then(|p| p["id"].as_i64())
            .expect("ゲストに見えるルートのページ");
        let no_follow = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let res = no_follow.get(format!("{}/", w.base)).send().await.unwrap();
        let loc = res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
        rep.eq("ゲストの / は先頭のページへ".into(), (res.status().as_u16(), loc), (302, Some(format!("/p/{first}"))));
        let (st, html) = w.c(Role::Admin).raw(Method::GET, "/", None).await;
        rep.eq("ログイン中の / は SPA".into(), (st, html.contains("<title>")), (200, true));
    }
    let (_, robots) = guest.raw(Method::GET, "/robots.txt", None).await;
    rep.eq("robots.txt に sitemap.xml".into(), robots.contains(&format!("Sitemap: {}/sitemap.xml", w.base)), true);
    for (i, f) in fx.0.iter().enumerate() {
        let gv = fx.visible(i, Role::Guest) && !trashed.contains(&i);
        let entry = format!("<id>{}/p/{}</id>", w.base, f.id);
        rep.eq(
            format!("sitemap.xml {}", f.key),
            sitemap.contains(&format!("<loc>{}/p/{}</loc>", w.base, f.id)),
            gv,
        );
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

// ---------- API トークン（/api/v1/） ----------

/// トークンを作る（Cookie でログインした人が、自分のパスワードを添えて）
async fn make_token(w: &World, r: Role, scope: &str) -> (i32, String) {
    let v = w
        .c(r)
        .ok(Method::POST, "/api/me/tokens", json!({ "name": format!("{r:?} {scope}"), "scope": scope, "password": PASSWORD }))
        .await;
    (v["id"].as_i64().unwrap() as i32, v["token"].as_str().unwrap().to_string())
}

/// 読み取りトークン・書き込みトークンで見える範囲は、Cookie のときと同じ。失効・期限切れは 401、読み取りトークンの書き込みは 403
async fn check_tokens(env: &Env, w: &World, fx: &Fixtures, rep: &mut Report) {
    let trashed: HashSet<usize> = [fx.idx("tr"), fx.idx("tr_child")].into();
    let users = [Role::Outsider, Role::Insider, Role::Owner, Role::Admin];
    for r in users {
        for scope in ["read", "post", "write"] {
            let (_, tok) = make_token(w, r, scope).await;
            let c = Client::token(&w.base, &tok);
            let tag = |what: &str| format!("{r:?} {scope}トークン {what}");
            let (st, me) = c.get("/api/v1/me").await;
            rep.eq(tag("me"), (st, me["username"].as_str()), (200, r.user()));
            let (_, list) = c.get("/api/v1/pages").await;
            let list = ids_in(&list);
            // 最近の更新は上限30件で、ここまでに作った子ページで埋まるので、同じ人の画面の API と一致するかと、混ざらないかを見る
            let (_, recent) = c.get("/api/v1/recent").await;
            let recent = ids_in(&recent);
            let (_, web_recent) = w.c(r).get("/api/recent").await;
            rep.eq(tag("最近の更新が画面と同じ"), &recent, &ids_in(&web_recent));
            for (i, f) in fx.0.iter().enumerate() {
                let lv = fx.visible(i, r) && !trashed.contains(&i);
                let tag = |what: &str| format!("{r:?} {scope}トークン {what} {}", f.key);
                rep.eq(tag("一覧"), list.contains(&f.id), lv);
                if recent.contains(&f.id) {
                    rep.eq(tag("最近の更新に出てよい"), lv && !fx.in_timeline(i), true);
                }
                let (st, v) = c.get(&format!("/api/v1/pages/{}", f.id)).await;
                rep.eq(tag("取得"), st, if lv { 200 } else { 404 });
                if st == 200 {
                    rep.eq(tag("取得した本文に目印"), v["markdown"].as_str().is_some_and(|m| m.contains(&format!("mk{}x", f.key))), true);
                }
                let (_, hits) = c.get(&format!("/api/v1/search?q=mk{}x", f.key)).await;
                rep.eq(tag("検索"), ids_in(&hits).contains(&f.id), lv);
                if fx.in_timeline(i) {
                    let (st, v) = c.get(&format!("/api/v1/pages/{}/thread", f.id)).await;
                    rep.eq(tag("スレッド"), st, if lv { 200 } else { 404 });
                    // スレッドに、見えない返信が混ざらない
                    if st == 200 {
                        let md = v["markdown"].as_str().unwrap_or("");
                        for (j, g) in fx.0.iter().enumerate() {
                            if fx.in_timeline(j) && md.contains(&format!("mk{}x", g.key)) {
                                rep.eq(format!("{r:?} {scope}トークン スレッド {} に {}", f.key, g.key), fx.visible(j, r), true);
                            }
                        }
                    }
                }
                // 子ページの作成（読み取りトークンは 403。見えない親の下には作れない）
                if !trashed.contains(&i) {
                    let (st, _) = c
                        .req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "# child\n\nbody", "parent_id": f.id })))
                        .await;
                    let want = if scope == "read" { 403 } else if lv { 201 } else { 404 };
                    rep.eq(tag("子ページの作成"), st, want);
                }
            }
            // トークンでは、Cookie の API（管理画面を含む）は使えない
            let (st, v) = c.get("/api/me").await;
            rep.eq(tag("Cookie の API（/api/me）はログインしていない扱い"), (st, v["user"].is_null()), (200, true));
            let (st, _) = c.get("/api/users").await;
            rep.eq(tag("管理画面の API（/api/users）"), st, 401);
            let (st, _) = c.get("/api/me/tokens").await;
            rep.eq(tag("トークンの一覧（Cookie の API）"), st, 401);
        }
    }

    // 使えないトークン
    let (revoked_id, revoked) = make_token(w, Role::Owner, "write").await;
    w.c(Role::Owner).ok(Method::DELETE, &format!("/api/me/tokens/{revoked_id}"), json!(null)).await;
    let (expired_id, expired) = make_token(w, Role::Owner, "write").await;
    let db = Database::connect(env.app_db_url()).await.unwrap();
    // 日時はサーバーと同じ型（DateTime<Utc>）で渡す（SQLite は日時を文字列で比べる）
    db.execute_raw(sea_orm::Statement::from_sql_and_values(
        db.get_database_backend(),
        "UPDATE api_tokens SET expires_at = ? WHERE id = ?",
        [(chrono::Utc::now() - chrono::Duration::minutes(1)).into(), expired_id.into()],
    ))
    .await
    .unwrap();
    let bad = format!("brk_{}", "0".repeat(64));
    for (what, tok) in [("失効したトークン", revoked.as_str()), ("期限切れのトークン", expired.as_str()), ("無いトークン", bad.as_str())] {
        let c = Client::token(&w.base, tok);
        for (m, path) in [(Method::GET, "/api/v1/me"), (Method::GET, "/api/v1/pages"), (Method::POST, "/api/v1/pages")] {
            let body = (m == Method::POST).then(|| json!({ "markdown": "x" }));
            let (st, _) = c.req(m.clone(), path, body).await;
            rep.eq(format!("{what} {m} {path}"), st, 401);
        }
    }
    let (st, _) = w.c(Role::Guest).get("/api/v1/me").await;
    rep.eq("トークンなしで /api/v1/".into(), st, 401);
    // Cookie では /api/v1/ を使えない（CSRF の対策をしない入口なので、Cookie が付いていれば断る）
    let (st, _) = w.c(Role::Owner).req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "x" }))).await;
    rep.eq("Cookie だけで /api/v1/ に書き込む".into(), st, 400);
    // Cookie とトークンを両方付けると断る
    let (_, tok) = make_token(w, Role::Owner, "write").await;
    let mut both = Client::login(&w.base, "alice").await;
    both.bearer = Some(tok);
    let (st, _) = both.get("/api/v1/me").await;
    rep.eq("Cookie とトークンを両方付ける".into(), st, 400);

    // トークンを作る・失効させる
    let (st, _) = w.c(Role::Guest).req(Method::POST, "/api/me/tokens", Some(json!({ "name": "x", "scope": "read", "password": PASSWORD }))).await;
    rep.eq("ゲストがトークンを作る".into(), st, 401);
    let (st, _) = w.c(Role::Owner).req(Method::POST, "/api/me/tokens", Some(json!({ "name": "x", "scope": "read", "password": "wrong-password" }))).await;
    rep.eq("パスワードを間違えてトークンを作る".into(), st, 400);
    let (st, _) = w.c(Role::Owner).req(Method::POST, "/api/me/tokens", Some(json!({ "name": "x", "scope": "admin", "password": PASSWORD }))).await;
    rep.eq("read・write 以外のトークンを作る".into(), st, 400);
    let (other_id, _) = make_token(w, Role::Owner, "read").await;
    let (st, _) = w.c(Role::Outsider).req(Method::DELETE, &format!("/api/me/tokens/{other_id}"), None).await;
    rep.eq("他の人のトークンを失効させる".into(), st, 404);
    let (_, list) = w.c(Role::Outsider).get("/api/me/tokens").await;
    rep.eq("トークンの一覧に他の人のものが出ない".into(), ids_in(&list).contains(&other_id), false);
}

/// トークンでの書き込み（上書き・移動・ゴミ箱）は、Cookie のときと同じ判定
async fn check_token_writes(w: &World, rep: &mut Report) {
    let owner = Role::Owner;
    let users = [Role::Outsider, Role::Insider, Role::Owner, Role::Admin];
    let mut tokens = vec![];
    for r in users {
        tokens.push((
            r,
            Client::token(&w.base, &make_token(w, r, "write").await.1),
            Client::token(&w.base, &make_token(w, r, "read").await.1),
            Client::token(&w.base, &make_token(w, r, "post").await.1),
        ));
    }
    let admin_ro = Client::token(&w.base, &make_token(w, Role::Admin, "read").await.1);
    let admin_ro = &admin_ro;
    for (vis, locked) in [(Vis::Public, false), (Vis::Members, false), (Vis::Group, false), (Vis::Draft, false), (Vis::Public, true)] {
        let restricted = vis != Vis::Public;
        let make = || async move {
            let id = w.fresh(owner, vis, None).await;
            if locked {
                w.c(owner).ok(Method::PUT, &format!("/api/pages/{id}/settings"), json!({ "is_locked": true })).await;
            }
            id
        };
        for (r, c, ro, po) in &tokens {
            let r = *r;
            let v = sees_own(r, vis, owner);
            let tag = |what: &str| format!("{r:?} トークン {what} {vis:?}{}", if locked { " ロック" } else { "" });
            let gate = |ok: u16| if !v { 404 } else { ok };

            // 上書き：base_version が必須。違えば 409
            let id = make().await;
            let (_, page) = w.c(Role::Admin).get(&format!("/api/pages/{id}")).await;
            let ver = page["version"].as_i64().unwrap();
            let (st, _) = c.req(Method::PUT, &format!("/api/v1/pages/{id}"), Some(json!({ "markdown": "上書き" }))).await;
            rep.eq(tag("base_version なしの上書き"), st, 400);
            let (st, _) = ro.req(Method::PUT, &format!("/api/v1/pages/{id}"), Some(json!({ "markdown": "上書き", "base_version": ver }))).await;
            rep.eq(tag("読み取りトークンで上書き"), st, 403);
            let (st, _) = po.req(Method::PUT, &format!("/api/v1/pages/{id}"), Some(json!({ "markdown": "上書き", "base_version": ver }))).await;
            rep.eq(tag("投稿だけのトークンで上書き"), st, 403);
            let (st, _) = c.req(Method::PUT, &format!("/api/v1/pages/{id}"), Some(json!({ "markdown": "上書き", "base_version": ver + 1 }))).await;
            rep.eq(tag("古くない版で上書き"), st, gate(if locked && !r.manages(owner) { 400 } else { 409 }));
            let (st, _) = c.req(Method::PUT, &format!("/api/v1/pages/{id}"), Some(json!({ "markdown": "上書き", "base_version": ver }))).await;
            rep.eq(tag("上書き"), st, gate(if locked && !r.manages(owner) { 400 } else { 200 }));
            if st == 200 {
                let (_, d) = admin_ro.get(&format!("/api/v1/pages/{id}")).await;
                rep.eq(tag("上書きした本文"), d["markdown"].as_str(), Some("上書き\n"));
                let (st, _) = c.req(Method::PUT, &format!("/api/v1/pages/{id}"), Some(json!({ "markdown": "もう一度", "base_version": ver }))).await;
                rep.eq(tag("同じ版でもう一度上書き"), st, 409);
            }

            let id = make().await;
            let (st, _) = ro.req(Method::DELETE, &format!("/api/v1/pages/{id}"), None).await;
            rep.eq(tag("読み取りトークンでゴミ箱へ"), st, 403);
            let (st, _) = po.req(Method::DELETE, &format!("/api/v1/pages/{id}"), None).await;
            rep.eq(tag("投稿だけのトークンでゴミ箱へ"), st, 403);
            let (st, _) = c.req(Method::DELETE, &format!("/api/v1/pages/{id}"), None).await;
            rep.eq(tag("ゴミ箱へ"), st, gate(if locked { 400 } else { 200 }));

            let target = make().await;
            let moving = w.fresh(owner, Vis::Public, None).await;
            let (st, _) = ro.req(Method::POST, &format!("/api/v1/pages/{moving}/move"), Some(json!({ "parent_id": target }))).await;
            rep.eq(tag("読み取りトークンで移動"), st, 403);
            let (st, _) = po.req(Method::POST, &format!("/api/v1/pages/{moving}/move"), Some(json!({ "parent_id": target }))).await;
            rep.eq(tag("投稿だけのトークンで移動"), st, 403);
            let (st, _) = c.req(Method::POST, &format!("/api/v1/pages/{moving}/move"), Some(json!({ "parent_id": target }))).await;
            rep.eq(tag("ページをこの下へ移す"), st, gate(if restricted && !r.manages(owner) { 400 } else { 200 }));
        }
    }

    // 返信：タイムラインの投稿への返信は作れる。投稿でないページへの reply_to は 400
    let admin = &tokens.iter().find(|(r, ..)| *r == Role::Admin).unwrap().1;
    let owner_post = &tokens.iter().find(|(r, ..)| *r == Role::Owner).unwrap().3;
    let tl = w.create(Role::Admin, "tl2", Vis::Public, None, "timeline", World::content("tl2", None)).await;
    let post = w.fresh(Role::Owner, Vis::Public, Some(tl)).await;
    let (st, v) = admin.req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "返信", "reply_to": post }))).await;
    rep.eq("トークンで返信".into(), st, 201);
    let (st, _) = owner_post.req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "投稿だけのトークンで返信", "reply_to": post }))).await;
    rep.eq("投稿だけのトークンで返信".into(), st, 201);
    if let Some(id) = v["id"].as_i64() {
        let (_, d) = admin.get(&format!("/api/v1/pages/{id}")).await;
        rep.eq("返信の親".into(), d["parent_id"].as_i64(), Some(post as i64));
    }
    let (st, md) = admin.raw(Method::GET, &format!("/api/v1/pages/{post}?format=markdown"), None).await;
    rep.eq("?format=markdown は front matter 付き".into(), (st, md.starts_with("---\nid: ") && md.contains("\nversion: ")), (200, true));
    let (st, md) = admin.raw(Method::GET, &format!("/api/v1/pages/{post}/thread?format=markdown"), None).await;
    rep.eq("スレッドの ?format=markdown".into(), (st, md.contains(&format!("#{post} "))), (200, true));
    let (st, _) = admin.req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "返信", "reply_to": tl }))).await;
    rep.eq("タイムラインそのものへの reply_to".into(), st, 400);
    let (st, _) = admin.req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "", "title": "" }))).await;
    rep.eq("タイトルも本文も無いページ".into(), st, 400);
}

// ---------- 書き込み ----------

/// API 専用ユーザー（パスワードなし）と、管理画面でのトークンの管理
/// 表示名：自分で変えられる（/api/me/display-name）、管理者は誰のものでも変えられる。空・長すぎは 400
async fn check_display_name(w: &World, rep: &mut Report) {
    let (owner, admin) = (w.c(Role::Owner), w.c(Role::Admin));
    let (_, me) = owner.get("/api/me").await;
    let (id, orig) = (me["user"]["id"].as_i64().unwrap_or_default(), me["user"]["display_name"].as_str().unwrap_or_default().to_string());
    let set = |c: &'static str| json!({ "display_name": c });
    let (st, r) = owner.req(Method::PUT, "/api/me/display-name", Some(set("  新しい名前  "))).await;
    rep.eq("自分の表示名を変える（前後の空白は除く）".into(), (st, r["display_name"].as_str()), (200, Some("新しい名前")));
    let (_, me) = owner.get("/api/me").await;
    rep.eq("変えた表示名が /api/me に出る".into(), me["user"]["display_name"].as_str(), Some("新しい名前"));
    let (st, _) = owner.req(Method::PUT, "/api/me/display-name", Some(set("   "))).await;
    rep.eq("空の表示名".into(), st, 400);
    let (st, _) = owner.req(Method::PUT, "/api/me/display-name", Some(json!({ "display_name": "あ".repeat(129) }))).await;
    rep.eq("129文字の表示名".into(), st, 400);
    let (st, _) = w.c(Role::Guest).req(Method::PUT, "/api/me/display-name", Some(set("x"))).await;
    rep.eq("Guest が表示名を変える".into(), st, 401);
    // ほかの人のユーザー名・表示名と見分けのつかない名前（大文字・小文字、見えない文字）は断る
    let (st, _) = owner.req(Method::PUT, "/api/me/display-name", Some(json!({ "display_name": "B\u{200B}OB" }))).await;
    rep.eq("ほかの人と同じ表示名に変える".into(), st, 400);
    // 見えない文字は除いて保存する
    let (st, r) = owner.req(Method::PUT, "/api/me/display-name", Some(json!({ "display_name": "新しい\u{202E}名前" }))).await;
    rep.eq("向きを変える文字は除く".into(), (st, r["display_name"].as_str()), (200, Some("新しい名前")));
    // 他の人の表示名は、管理者だけが変えられる
    let path = format!("/api/users/{id}");
    let (st, _) = w.c(Role::Insider).req(Method::PUT, &path, Some(set("乗っ取り"))).await;
    rep.eq("Insider が他の人の表示名を変える".into(), st, 403);
    let (st, r) = admin.req(Method::PUT, &path, Some(json!({ "display_name": orig }))).await;
    rep.eq("管理者が他の人の表示名を変える".into(), (st, r["display_name"].as_str()), (200, Some(orig.as_str())));
}

async fn check_api_only_users(w: &World, rep: &mut Report) {
    let admin = w.c(Role::Admin);
    let login = |user: &'static str, pw: &'static str| async move {
        Client::new(&w.base).req(Method::POST, "/api/login", Some(json!({ "username": user, "password": pw }))).await.0
    };
    let token_req = |name: &str| json!({ "name": name, "scope": "write", "password": PASSWORD });

    // 作成：パスワードは要らない。管理者にはできない
    let (st, svc) = admin.req(Method::POST, "/api/users", Some(json!({ "username": "svc", "display_name": "Bot", "api_only": true }))).await;
    rep.eq("API 専用ユーザーの作成".into(), (st, svc["api_only"].as_bool()), (200, Some(true)));
    let svc_id = svc["id"].as_i64().unwrap_or_default();
    let (st, _) = admin
        .req(Method::POST, "/api/users", Some(json!({ "username": "svc2", "display_name": "x", "api_only": true, "is_admin": true })))
        .await;
    rep.eq("API 専用の管理者は作れない".into(), st, 400);
    let (st, _) = admin.req(Method::PUT, &format!("/api/users/{svc_id}"), Some(json!({ "is_admin": true }))).await;
    rep.eq("API 専用ユーザーを管理者にできない".into(), st, 400);
    // パスワードでログインできない（空のパスワードでも）
    rep.eq("API 専用ユーザーのログイン".into(), login("svc", "").await, 400);
    rep.eq("API 専用ユーザーのログイン（何かのパスワード）".into(), login("svc", PASSWORD).await, 400);

    // 管理者がトークンを作る（パスワードは管理者自身のもの）
    let path = format!("/api/users/{svc_id}/tokens");
    let (st, _) = admin
        .req(Method::POST, &path, Some(json!({ "name": "x", "scope": "write", "password": "wrong-password" })))
        .await;
    rep.eq("管理者のパスワード違い".into(), st, 400);
    let (st, t) = admin.req(Method::POST, &path, Some(token_req("bot"))).await;
    rep.eq("API 専用ユーザーのトークンを管理者が作る".into(), st, 200);
    let tok = t["token"].as_str().unwrap_or_default().to_string();
    let bot = Client::token(&w.base, &tok);
    let (st, me) = bot.get("/api/v1/me").await;
    rep.eq("API 専用ユーザーのトークンで me".into(), (st, me["username"].as_str()), (200, Some("svc")));
    let (st, _) = bot.req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "# bot の投稿" }))).await;
    rep.eq("API 専用ユーザーのトークンで投稿".into(), st, 201);
    let (st, list) = admin.get(&path).await;
    rep.eq("管理者がトークンの一覧を見る".into(), (st, list.as_array().map(Vec::len)), (200, Some(1)));
    // 管理者以外は使えない
    for r in [Role::Guest, Role::Owner] {
        let (st, _) = w.c(r).get(&path).await;
        rep.eq(format!("{r:?} が他の人のトークンの一覧"), st, if r == Role::Guest { 401 } else { 403 });
        let (st, _) = w.c(r).req(Method::POST, &path, Some(token_req("x"))).await;
        rep.eq(format!("{r:?} が他の人のトークンを作る"), st, if r == Role::Guest { 401 } else { 403 });
    }
    // 管理者が失効させる → 401
    let tid = t["id"].as_i64().unwrap_or_default();
    let (st, v) = admin.req(Method::DELETE, &format!("{path}/{tid}"), None).await;
    rep.eq("管理者が失効".into(), (st, v["revoked_at"].is_string()), (200, true));
    rep.eq("失効した API 専用ユーザーのトークン".into(), bot.get("/api/v1/me").await.0, 401);

    // パスワードでログインする人：一覧・失効はできるが、作れない
    let alice_id = {
        let (_, users) = admin.get("/api/users").await;
        users.as_array().into_iter().flatten().find(|u| u["username"] == "alice").and_then(|u| u["id"].as_i64()).unwrap_or_default()
    };
    let (alice_tid, alice_tok) = make_token(w, Role::Owner, "read").await;
    let apath = format!("/api/users/{alice_id}/tokens");
    let (st, _) = admin.req(Method::POST, &apath, Some(token_req("x"))).await;
    rep.eq("パスワードのある人のトークンは管理者が作れない".into(), st, 400);
    let (st, list) = admin.get(&apath).await;
    rep.eq("パスワードのある人のトークンの一覧".into(), (st, ids_in(&list).contains(&alice_tid)), (200, true));
    // 別の人のトークンの id を、違うユーザーの道で失効させることはできない
    let (st, _) = admin.req(Method::DELETE, &format!("{path}/{alice_tid}"), None).await;
    rep.eq("持ち主の違うトークンの失効".into(), st, 404);
    let (st, _) = admin.req(Method::DELETE, &format!("{apath}/{alice_tid}"), None).await;
    rep.eq("パスワードのある人のトークンを管理者が失効".into(), st, 200);
    rep.eq("管理者が失効させたトークン".into(), Client::token(&w.base, &alice_tok).get("/api/v1/me").await.0, 401);

    // パスワードのある人を API 専用にする → ログイン中の端末はログアウト、ログインできない。トークンは使える。パスワードを設定し直すと戻る
    let (_, dave) = admin
        .req(Method::POST, "/api/users", Some(json!({ "username": "dave", "display_name": "dave", "password": PASSWORD })))
        .await;
    let dave_id = dave["id"].as_i64().unwrap_or_default();
    let dave_c = Client::login(&w.base, "dave").await;
    let dave_tok = dave_c.ok(Method::POST, "/api/me/tokens", token_req("dave")).await["token"].as_str().unwrap_or_default().to_string();
    let upath = format!("/api/users/{dave_id}");
    let (st, v) = admin.req(Method::PUT, &upath, Some(json!({ "disable_password": true }))).await;
    rep.eq("API 専用にする".into(), (st, v["api_only"].as_bool()), (200, Some(true)));
    let (_, me) = dave_c.get("/api/me").await;
    rep.eq("API 専用にするとログアウト".into(), me["user"].is_null(), true);
    rep.eq("API 専用にしたあとのログイン".into(), login("dave", PASSWORD).await, 400);
    rep.eq("API 専用にしたあともトークンは使える".into(), Client::token(&w.base, &dave_tok).get("/api/v1/me").await.0, 200);
    let (st, _) = admin.req(Method::PUT, &upath, Some(json!({ "password": PASSWORD }))).await;
    rep.eq("パスワードを設定し直す".into(), st, 200);
    rep.eq("パスワードを設定し直したあとのログイン".into(), login("dave", PASSWORD).await, 200);
    // 管理者（自分を含む）はパスワードを無効にできない
    let admin_id = {
        let (_, me) = admin.get("/api/me").await;
        me["user"]["id"].as_i64().unwrap_or_default()
    };
    let (st, _) = admin.req(Method::PUT, &format!("/api/users/{admin_id}"), Some(json!({ "disable_password": true }))).await;
    rep.eq("管理者のパスワードは無効にできない".into(), st, 400);
    let (st, _) = admin.req(Method::PUT, &upath, Some(json!({ "disable_password": true, "is_admin": true }))).await;
    rep.eq("API 専用にしながら管理者にはできない".into(), st, 400);
}

/// 128×128 の JPEG もどき（サーバーの検査はマーカーしか見ない）
fn fake_avatar(w: u16, h: u16) -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08];
    v.extend(h.to_be_bytes());
    v.extend(w.to_be_bytes());
    v.extend([0x01, 0x01, 0x11, 0x00, 0xFF, 0xD9]);
    v
}

async fn check_avatars(w: &World, rep: &mut Report) {
    use brikrs_core::avatar::to_data_url;
    let (owner, admin, guest) = (w.c(Role::Owner), w.c(Role::Admin), w.c(Role::Guest));
    let set = |v: Value| Some(json!({ "avatar": v }));
    let jpeg = fake_avatar(128, 128);
    let (_, me) = owner.get("/api/me").await;
    let owner_id = me["user"]["id"].as_i64().unwrap_or_default();
    rep.eq("最初はアイコンが無い".into(), me["user"]["avatar"].is_null(), true);

    // 自分のアイコン
    let (st, u) = owner.req(Method::PUT, "/api/me/avatar", set(json!(to_data_url(&jpeg)))).await;
    let url = u["avatar"].as_str().unwrap_or_default().to_string();
    rep.eq("自分のアイコンを設定".into(), (st, url.starts_with(&format!("/avatars/{owner_id}?v="))), (200, true));
    let (_, me) = owner.get("/api/me").await;
    rep.eq("アイコンが /api/me に出る".into(), me["user"]["avatar"].as_str(), Some(url.as_str()));
    for (what, body) in [
        ("PNG の data URL", json!("data:image/png;base64,iVBORw0KGgo=")),
        ("大きさの違う JPEG", json!(to_data_url(&fake_avatar(64, 64)))),
        ("上限を超える JPEG", json!(to_data_url(&[jpeg[..2].to_vec(), vec![0; 33 * 1024], jpeg[2..].to_vec()].concat()))),
        ("data URL でない", json!("https://example.com/a.jpg")),
    ] {
        rep.eq(format!("アイコンに{what}"), owner.req(Method::PUT, "/api/me/avatar", set(body)).await.0, 400);
    }
    rep.eq("Guest がアイコンを設定".into(), guest.req(Method::PUT, "/api/me/avatar", set(json!(to_data_url(&jpeg)))).await.0, 401);

    // 配信（ログイン不要）。?v= が今のものなら長くキャッシュ
    let fetch = |path: String| async move {
        let res = reqwest::get(format!("{}{path}", w.base)).await.unwrap();
        let st = res.status().as_u16();
        let h = |k: header::HeaderName| res.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let (ct, cc) = (h(header::CONTENT_TYPE), h(header::CACHE_CONTROL));
        (st, ct, cc, res.bytes().await.unwrap_or_default().to_vec())
    };
    let (st, ct, cc, body) = fetch(url.clone()).await;
    rep.eq("アイコンの配信".into(), (st, ct.as_str(), cc.contains("immutable"), body == jpeg), (200, "image/jpeg", true, true));
    let (st, _, cc, _) = fetch(format!("/avatars/{owner_id}?v=old")).await;
    rep.eq("古い ?v= ではキャッシュさせない".into(), (st, cc.as_str()), (200, "no-cache"));

    // 投稿者・コメントの管理者の返信に出る
    let pid = w.fresh(Role::Owner, Vis::Public, None).await;
    let (_, p) = guest.get(&format!("/api/pages/{pid}")).await;
    rep.eq("ページの作った人のアイコン".into(), p["created_by_avatar"].as_str(), Some(url.as_str()));
    let (_, revs) = owner.get(&format!("/api/pages/{pid}/revisions")).await;
    if let Some(r) = revs.as_array().and_then(|a| a.first()) {
        rep.eq("編集履歴の編集した人のアイコン".into(), r["created_by_avatar"].as_str(), Some(url.as_str()));
    }

    // API 専用ユーザーは管理者が設定する。ログインできる人のものは本人だけ
    let (_, users) = admin.get("/api/users").await;
    let id_of = |name: &str| {
        users.as_array().into_iter().flatten().find(|u| u["username"] == name).and_then(|u| u["id"].as_i64()).unwrap_or_default()
    };
    let (svc, alice) = (id_of("svc"), id_of("alice"));
    let (st, u) = admin.req(Method::PUT, &format!("/api/users/{svc}/avatar"), set(json!(to_data_url(&jpeg)))).await;
    rep.eq("管理者が API 専用ユーザーのアイコンを設定".into(), (st, u["avatar"].is_string()), (200, true));
    rep.eq("管理者がログインできる人のアイコンを設定".into(), admin.req(Method::PUT, &format!("/api/users/{alice}/avatar"), set(Value::Null)).await.0, 400);
    rep.eq("Owner が API 専用ユーザーのアイコンを設定".into(), owner.req(Method::PUT, &format!("/api/users/{svc}/avatar"), set(Value::Null)).await.0, 403);
    let (_, users) = admin.get("/api/users").await;
    let listed = users.as_array().into_iter().flatten().find(|u| u["username"] == "svc").map(|u| u["avatar"].is_string());
    rep.eq("ユーザーの一覧にアイコン".into(), listed, Some(true));

    // 削除
    let (st, u) = owner.req(Method::PUT, "/api/me/avatar", set(Value::Null)).await;
    rep.eq("自分のアイコンを削除".into(), (st, u["avatar"].is_null()), (200, true));
    rep.eq("削除したアイコンの配信".into(), fetch(url).await.0, 404);
    let (_, p) = guest.get(&format!("/api/pages/{pid}")).await;
    rep.eq("削除後のページの作った人のアイコン".into(), p["created_by_avatar"].is_null(), true);
}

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

// ---------- MCP（/mcp） ----------

/// /mcp に JSON-RPC を1つ送る。応答は（状態コード、本文の JSON、WWW-Authenticate）
async fn mcp_raw(base: &str, token: Option<&str>, msg: &Value, extra: &[(&str, &str)]) -> (u16, Value, String) {
    let mut rq = reqwest::Client::new()
        .post(format!("{base}/mcp"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-06-18");
    if let Some(t) = token {
        rq = rq.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    for (k, v) in extra {
        rq = rq.header(*k, *v);
    }
    let res = rq.body(msg.to_string()).send().await.expect("/mcp への送信");
    let st = res.status().as_u16();
    let www = res.headers().get(header::WWW_AUTHENTICATE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let text = res.text().await.unwrap_or_default();
    (st, serde_json::from_str(&text).unwrap_or(Value::String(text)), www)
}

fn rpc(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
}

/// 道具を呼ぶ。（失敗したか、本文）。道具の表に無い道具は JSON-RPC のエラーになるので、それも失敗に数える
async fn mcp_tool(base: &str, token: &str, name: &str, args: Value) -> (bool, String) {
    let (st, v, _) = mcp_raw(base, Some(token), &rpc("tools/call", json!({ "name": name, "arguments": args })), &[]).await;
    assert_eq!(st, 200, "tools/call {name}: {v}");
    if !v["error"].is_null() {
        return (true, v["error"].to_string());
    }
    let text = v["result"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
    (v["result"]["isError"].as_bool().unwrap_or(false), text)
}

/// /mcp（HTTP の MCP）：見える範囲は /api/v1/ と同じ。読み取りトークンでは書き込みの道具が出ない。
/// トークンなし・失効は 401、Cookie 付き・他の Origin・他の Host は断る。MCP_ENABLED が無ければ 404
async fn check_mcp(env: &Env, w: &World, fx: &Fixtures, rep: &mut Report) {
    const WRITE_TOOLS: [&str; 4] = ["create_page", "reply", "move_page", "trash_page"];
    const POST_TOOLS: [&str; 2] = ["create_page", "reply"];
    let trashed: HashSet<usize> = [fx.idx("tr"), fx.idx("tr_child")].into();
    let base = w.base.as_str();
    for r in [Role::Outsider, Role::Insider, Role::Owner, Role::Admin] {
        for scope in ["read", "post", "write"] {
            let (_, tok) = make_token(w, r, scope).await;
            let tag = |what: &str| format!("MCP {r:?} {scope}トークン {what}");
            let init = rpc(
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "access-matrix", "version": "0" } }),
            );
            let (st, v, _) = mcp_raw(base, Some(&tok), &init, &[]).await;
            let instr = v["result"]["instructions"].as_str().unwrap_or("");
            let want_word = match scope {
                "read" => "読み取りだけ",
                "post" => "読み取りと、新規作成・返信",
                _ => "読み書き",
            };
            rep.eq(tag("initialize"), (st, instr.contains(want_word)), (200, true));
            let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
            let (st, _, _) = mcp_raw(base, Some(&tok), &note, &[]).await;
            rep.eq(tag("notifications/initialized"), st, 202);
            let (st, v, _) = mcp_raw(base, Some(&tok), &rpc("tools/list", json!({})), &[]).await;
            let names: Vec<String> =
                v["result"]["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
            rep.eq(tag("tools/list"), (st, names.iter().any(|n| n == "search_pages")), (200, true));
            for wt in WRITE_TOOLS {
                let want = scope == "write" || (scope == "post" && POST_TOOLS.contains(&wt));
                rep.eq(tag(&format!("道具の表に {wt}")), names.iter().any(|n| n == wt), want);
            }
            let mut parent = None;
            for (i, f) in fx.0.iter().enumerate() {
                if trashed.contains(&i) {
                    continue;
                }
                let lv = fx.visible(i, r);
                let tag = |what: &str| format!("MCP {r:?} {scope}トークン {what} {}", f.key);
                let (err, text) = mcp_tool(base, &tok, "get_page", json!({ "id": f.id })).await;
                rep.eq(tag("get_page"), (err, text.contains(&format!("mk{}x", f.key))), (!lv, lv));
                let (_, text) = mcp_tool(base, &tok, "search_pages", json!({ "query": format!("mk{}x", f.key) })).await;
                rep.eq(tag("search_pages"), text.contains(&format!("- #{} ", f.id)), lv);
                if lv && parent.is_none() && f.layout == "page" && !fx.in_timeline(i) {
                    parent = Some(f.id);
                }
            }
            // 子ページの作成：書き込みトークンだけ
            let (err, text) = mcp_tool(base, &tok, "create_page", json!({ "markdown": "# mcp child\n\nbody", "parent_id": parent })).await;
            rep.eq(tag(&format!("create_page {text}")), err, scope == "read");
        }
    }

    // 検索 → 読む → スレッド → 返信（作った人の書き込みトークンで、見えるタイムラインの投稿に）
    let (_, tok) = make_token(w, Role::Owner, "write").await;
    let post = (0..fx.0.len())
        .find(|&i| fx.is_top_post(i) && !trashed.contains(&i) && fx.visible(i, Role::Owner))
        .expect("作った人に見えるタイムラインの投稿");
    let post_id = fx.0[post].id;
    let (err, text) = mcp_tool(base, &tok, "get_thread", json!({ "id": post_id })).await;
    rep.eq("MCP get_thread".into(), (err, text.contains(&format!("mk{}x", fx.0[post].key))), (false, true));
    let (err, text) = mcp_tool(base, &tok, "reply", json!({ "reply_to": post_id, "markdown": "mcp からの返信 mkmcpreplyx" })).await;
    rep.eq(format!("MCP reply {text}"), err, false);
    let (_, text) = mcp_tool(base, &tok, "get_thread", json!({ "id": post_id })).await;
    rep.eq("MCP 返信がスレッドに出る".into(), text.contains("mkmcpreplyx"), true);

    // ゴミ箱：タイトルが違えば移さない
    let id = w.fresh(Role::Owner, Vis::Public, None).await;
    let (err, _) = mcp_tool(base, &tok, "trash_page", json!({ "id": id, "title": "違うタイトル" })).await;
    let (st, _) = w.c(Role::Owner).get(&format!("/api/pages/{id}")).await;
    rep.eq("MCP タイトル違いの trash_page".into(), (err, st), (true, 200));

    // 入口での拒否
    let list = rpc("tools/list", json!({}));
    let (st, _, www) = mcp_raw(base, None, &list, &[]).await;
    rep.eq("MCP トークンなし".into(), (st, www.starts_with("Bearer")), (401, true));
    let (revoked_id, revoked) = make_token(w, Role::Owner, "read").await;
    w.c(Role::Owner).ok(Method::DELETE, &format!("/api/me/tokens/{revoked_id}"), json!(null)).await;
    let (st, _, _) = mcp_raw(base, Some(&revoked), &list, &[]).await;
    rep.eq("MCP 失効したトークン".into(), st, 401);
    let cookie = Client::login(base, "alice").await.cookie.unwrap();
    let (st, _, _) = mcp_raw(base, Some(&tok), &list, &[("cookie", &cookie)]).await;
    rep.eq("MCP Cookie とトークンを両方付ける".into(), st, 400);
    let (st, _, _) = mcp_raw(base, Some(&tok), &list, &[("origin", "https://evil.example")]).await;
    rep.eq("MCP 他の Origin".into(), st, 403);
    let (st, _, _) = mcp_raw(base, Some(&tok), &list, &[("host", "evil.example")]).await;
    rep.eq("MCP 他の Host".into(), st, 403);
    let (st, _, _) = mcp_raw(base, Some(&tok), &list, &[]).await;
    rep.eq("MCP 拒否のあとも使える".into(), st, 200);

    // MCP_ENABLED が無ければ 404（SPA の index.html も返さない）
    let off = env.serve_with(&[("MCP_ENABLED", "false")]).await;
    let (st, _, _) = mcp_raw(&off.base, Some(&tok), &list, &[]).await;
    rep.eq("MCP 無効".into(), st, 404);
}

// ---------- OAuth（claude.ai・Gemini のコネクタ） ----------

fn pkce_pair() -> (String, String) {
    use base64::Engine;
    use sha2::Digest;
    let verifier = format!("v{}", "0123456789abcdef".repeat(3));
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// /oauth/token に送る（client_secret_basic）。（状態コード、本文）
async fn oauth_token(base: &str, client: (&str, &str), form: &[(&str, &str)]) -> (u16, Value) {
    let res = reqwest::Client::new()
        .post(format!("{base}/oauth/token"))
        .basic_auth(client.0, Some(client.1))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish())
        .send()
        .await
        .expect("/oauth/token への送信");
    let st = res.status().as_u16();
    (st, serde_json::from_str(&res.text().await.unwrap_or_default()).unwrap_or(Value::Null))
}

/// 戻り先の URL のクエリの値
fn query_of(url: &str, key: &str) -> Option<String> {
    reqwest::Url::parse(url).ok()?.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
}

/// OAuth：PUBLIC_URL と MCP_ENABLED があるときだけ。事前登録のクライアント、PKCE（S256）、同意（パスワード・誰として・権限）、
/// コードの1回だけ・使い回しでの失効、リフレッシュでの作り直し、失効・クライアントの無効化
async fn check_oauth(env: &Env, w: &World, rep: &mut Report) {
    // PUBLIC_URL の無いサーバーでは使えない
    let (st, _) = w.c(Role::Guest).get("/.well-known/oauth-authorization-server").await;
    rep.eq("OAuth PUBLIC_URL なしのメタデータ".into(), st, 404);

    let srv = env.serve_with(&[("PUBLIC_URL", "{base}")]).await;
    let base = srv.base.as_str();
    let guest = Client::new(base);
    let (st, meta) = guest.get("/.well-known/oauth-authorization-server").await;
    rep.eq("OAuth メタデータ".into(), (st, meta["issuer"].as_str(), meta["code_challenge_methods_supported"][0].as_str()), (200, Some(base), Some("S256")));
    let (st, prm) = guest.get("/.well-known/oauth-protected-resource/mcp").await;
    rep.eq("OAuth 資源のメタデータ".into(), (st, prm["resource"].as_str().map(str::to_string)), (200, Some(format!("{base}/mcp"))));
    let (st, _, www) = mcp_raw(base, None, &rpc("tools/list", json!({})), &[]).await;
    rep.eq(
        "OAuth /mcp の 401 に resource_metadata".into(),
        (st, www.contains(&format!("resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\""))),
        (401, true),
    );

    // クライアントの登録（管理者だけ。戻り先は https か localhost）
    let admin = Client::login(base, "admin").await;
    let owner = Client::login(base, "alice").await;
    let redirect = "http://localhost:9/cb";
    let (st, _) = admin.req(Method::POST, "/api/admin/oauth-clients", Some(json!({ "name": "t", "redirect_uris": ["http://evil.example/cb"], "max_scope": "post" }))).await;
    rep.eq("OAuth http の戻り先".into(), st, 400);
    let (st, _) = owner.req(Method::POST, "/api/admin/oauth-clients", Some(json!({ "name": "t", "redirect_uris": [redirect], "max_scope": "post" }))).await;
    rep.eq("OAuth 管理者以外がクライアントを作る".into(), st, 403);
    let (st, c) = admin.req(Method::POST, "/api/admin/oauth-clients", Some(json!({ "name": "test", "redirect_uris": [redirect], "max_scope": "post" }))).await;
    rep.eq("OAuth クライアントの作成".into(), st, 200);
    let (cid, secret) = (c["client_id"].as_str().unwrap_or_default().to_string(), c["client_secret"].as_str().unwrap_or_default().to_string());
    let client = (cid.as_str(), secret.as_str());
    let client_db_id = c["id"].as_i64().unwrap_or_default();

    let (verifier, challenge) = pkce_pair();
    let authz = |extra: &str| {
        format!(
            "response_type=code&client_id={cid}&redirect_uri={}&code_challenge={challenge}&code_challenge_method=S256&state=st1&scope=write{extra}",
            urlencode(redirect)
        )
    };
    // 同意画面の情報：権限はクライアントの最大（post）で頭打ち。普通のユーザーは自分としてだけ
    let (st, info) = owner.get(&format!("/api/oauth/authorize?{}", authz(""))).await;
    rep.eq(
        "OAuth 同意画面の情報".into(),
        (st, info["scope"].as_str(), info["scopes"].as_array().map(Vec::len), info["users"].as_array().map(Vec::len)),
        (200, Some("post"), Some(3), Some(1)),
    );
    let (st, _) = guest.get(&format!("/api/oauth/authorize?{}", authz(""))).await;
    rep.eq("OAuth ログインしていない同意画面".into(), st, 401);
    let wrong_redirect = authz("").replace(&urlencode(redirect), &urlencode("http://localhost:9/other"));
    let (st, v) = owner.get(&format!("/api/oauth/authorize?{wrong_redirect}")).await;
    rep.eq("OAuth 登録と違う戻り先（転送しない）".into(), (st, v["redirect"].is_null()), (400, true));
    let (st, _) = owner.get(&format!("/api/oauth/authorize?{}", authz("").replace(&cid, "brc_nope"))).await;
    rep.eq("OAuth 無いクライアント".into(), st, 400);
    let no_pkce = authz("").replace("&code_challenge_method=S256", "");
    let (st, v) = owner.get(&format!("/api/oauth/authorize?{no_pkce}")).await;
    let back = v["redirect"].as_str().unwrap_or_default();
    rep.eq(
        "OAuth PKCE なしは戻り先へ error".into(),
        (st, query_of(back, "error"), query_of(back, "state")),
        (200, Some("invalid_request".into()), Some("st1".into())),
    );
    let (st, v) = owner.get(&format!("/api/oauth/authorize?{}", authz("&resource=https%3A%2F%2Fother.example%2Fmcp"))).await;
    rep.eq("OAuth 他の resource".into(), (st, v["redirect"].as_str().and_then(|u| query_of(u, "error"))), (200, Some("invalid_target".into())));

    // 同意
    let params: Value = reqwest::Url::parse(&format!("http://x/?{}", authz("")))
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let (_, me) = owner.get("/api/me").await;
    let owner_id = me["user"]["id"].as_i64().unwrap_or_default();
    let (_, me) = admin.get("/api/me").await;
    let admin_id = me["user"]["id"].as_i64().unwrap_or_default();
    let (st, _) = oauth_approve(&owner, &params, "post", owner_id, "wrong-password").await;
    rep.eq("OAuth パスワード違いの同意".into(), st, 400);
    let (st, _) = oauth_approve(&owner, &params, "write", owner_id, PASSWORD).await;
    rep.eq("OAuth クライアントの最大を超える権限".into(), st, 400);
    let (st, _) = oauth_approve(&owner, &params, "post", admin_id, PASSWORD).await;
    rep.eq("OAuth 他の人として許可".into(), st, 403);
    let mut no_csrf = Client::login(base, "alice").await;
    no_csrf.csrf = None;
    let (st, _) = oauth_approve(&no_csrf, &params, "post", owner_id, PASSWORD).await;
    rep.eq("OAuth CSRF トークンなしの同意".into(), st, 403);

    let get_code = |scope: &'static str| {
        let (owner, params) = (&owner, &params);
        async move {
            let (st, v) = oauth_approve(owner, params, scope, owner_id, PASSWORD).await;
            (st, v["redirect"].as_str().unwrap_or_default().to_string())
        }
    };
    let (st, url) = get_code("post").await;
    rep.eq(
        "OAuth 同意して戻り先へ".into(),
        (st, url.starts_with(redirect), query_of(&url, "state"), query_of(&url, "iss")),
        (200, true, Some("st1".into()), Some(base.to_string())),
    );
    let code = query_of(&url, "code").unwrap_or_default();

    // コードの引き換え：verifier 違いで使用済みになり、正しい verifier でももう使えない
    let redeem = |code: String, verifier: String| async move {
        oauth_token(base, client, &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", redirect), ("code_verifier", &verifier)]).await
    };
    let (st, v) = redeem(code.clone(), format!("x{}", &verifier[1..])).await;
    rep.eq("OAuth verifier 違い".into(), (st, v["error"].as_str()), (400, Some("invalid_grant")));
    let (st, _) = redeem(code.clone(), verifier.clone()).await;
    rep.eq("OAuth verifier 違いの後のコード".into(), st, 400);
    let (st, v) = oauth_token(base, (client.0, "brs_wrong"), &[("grant_type", "authorization_code"), ("code", "x"), ("redirect_uri", redirect), ("code_verifier", &verifier)]).await;
    rep.eq("OAuth secret 違い".into(), (st, v["error"].as_str()), (401, Some("invalid_client")));

    // 正しく引き換える
    let (_, url) = get_code("post").await;
    let code = query_of(&url, "code").unwrap_or_default();
    let (st, t) = redeem(code.clone(), verifier.clone()).await;
    rep.eq("OAuth トークンの発行".into(), (st, t["token_type"].as_str(), t["scope"].as_str()), (200, Some("Bearer"), Some("post")));
    let access = t["access_token"].as_str().unwrap_or_default().to_string();
    let refresh = t["refresh_token"].as_str().unwrap_or_default().to_string();
    let (st, me) = Client::token(base, &access).get("/api/v1/me").await;
    rep.eq("OAuth のトークンで me".into(), (st, me["username"].as_str(), me["token"]["scope"].as_str()), (200, Some("alice"), Some("post")));
    let (_, v, _) = mcp_raw(base, Some(&access), &rpc("tools/list", json!({})), &[]).await;
    let names: Vec<&str> = v["result"]["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
    rep.eq("OAuth のトークンで /mcp（post）".into(), (names.contains(&"create_page"), names.contains(&"trash_page")), (true, false));

    // リフレッシュ：作り直す。古いアクセス・リフレッシュトークンは使えない
    let (st, t2) = oauth_token(base, client, &[("grant_type", "refresh_token"), ("refresh_token", &refresh)]).await;
    rep.eq("OAuth リフレッシュ".into(), st, 200);
    let access2 = t2["access_token"].as_str().unwrap_or_default().to_string();
    let refresh2 = t2["refresh_token"].as_str().unwrap_or_default().to_string();
    let (st, _) = Client::token(base, &access).get("/api/v1/me").await;
    rep.eq("OAuth リフレッシュ前のアクセストークン".into(), st, 401);
    let (st, _) = Client::token(base, &access2).get("/api/v1/me").await;
    rep.eq("OAuth リフレッシュ後のアクセストークン".into(), st, 200);
    let (st, _) = oauth_token(base, client, &[("grant_type", "refresh_token"), ("refresh_token", &refresh)]).await;
    rep.eq("OAuth 古いリフレッシュトークン".into(), st, 400);
    // 同じリフレッシュトークンで同時に送っても、通るのは1回だけ
    let race_form = [("grant_type", "refresh_token"), ("refresh_token", refresh2.as_str())];
    let ((a, ta), (b, tb)) = tokio::join!(oauth_token(base, client, &race_form), oauth_token(base, client, &race_form));
    let mut sts = [a, b];
    sts.sort();
    rep.eq("OAuth 同時のリフレッシュ".into(), sts, [200, 400]);
    let refresh2 = [ta, tb].into_iter().find_map(|t| t["refresh_token"].as_str().map(str::to_string)).unwrap_or_default();
    let access2 = {
        let (_, t) = oauth_token(base, client, &[("grant_type", "refresh_token"), ("refresh_token", &refresh2)]).await;
        let refreshed = t["refresh_token"].as_str().unwrap_or_default().to_string();
        let a = t["access_token"].as_str().unwrap_or_default().to_string();
        (a, refreshed)
    };
    let (access2, refresh2) = access2;

    // 使い回されたコード：1回目で出したトークンを失効させる
    let (st, _) = redeem(code, verifier.clone()).await;
    rep.eq("OAuth コードの使い回し".into(), st, 400);
    let (st, _) = Client::token(base, &access2).get("/api/v1/me").await;
    rep.eq("OAuth 使い回しの後のトークン".into(), st, 401);
    let (st, _) = oauth_token(base, client, &[("grant_type", "refresh_token"), ("refresh_token", &refresh2)]).await;
    rep.eq("OAuth 使い回しの後のリフレッシュ".into(), st, 400);

    // 「アカウント」の一覧に出て、失効させるとリフレッシュもできない
    let (_, url) = get_code("read").await;
    let (_, t) = redeem(query_of(&url, "code").unwrap_or_default(), verifier.clone()).await;
    let refresh = t["refresh_token"].as_str().unwrap_or_default().to_string();
    rep.eq("OAuth read で許可".into(), t["scope"].as_str(), Some("read"));
    let (_, list) = owner.get("/api/me/tokens").await;
    let row = list.as_array().into_iter().flatten().find(|r| r["name"] == "OAuth：test" && r["revoked_at"].is_null() && r["scope"] == "read").cloned();
    rep.eq("OAuth トークンの一覧".into(), row.is_some(), true);
    if let Some(row) = row {
        owner.ok(Method::DELETE, &format!("/api/me/tokens/{}", row["id"]), json!(null)).await;
    }
    let (st, _) = oauth_token(base, client, &[("grant_type", "refresh_token"), ("refresh_token", &refresh)]).await;
    rep.eq("OAuth 失効させた後のリフレッシュ".into(), st, 400);

    // 管理者は API 専用ユーザーとして許可できる
    let (_, bot) = admin.req(Method::POST, "/api/users", Some(json!({ "username": "oauthbot", "display_name": "Bot", "api_only": true }))).await;
    let bot_id = bot["id"].as_i64().unwrap_or_default();
    let (st, info) = admin.get(&format!("/api/oauth/authorize?{}", authz(""))).await;
    rep.eq(
        "OAuth 管理者の同意画面に API 専用ユーザー".into(),
        (st, info["users"].as_array().is_some_and(|u| u.iter().any(|x| x["id"].as_i64() == Some(bot_id)))),
        (200, true),
    );
    let (st, v) = oauth_approve(&admin, &params, "post", bot_id, PASSWORD).await;
    let (_, t) = redeem(query_of(v["redirect"].as_str().unwrap_or_default(), "code").unwrap_or_default(), verifier.clone()).await;
    let bot_access = t["access_token"].as_str().unwrap_or_default().to_string();
    let (_, me) = Client::token(base, &bot_access).get("/api/v1/me").await;
    rep.eq("OAuth API 専用ユーザーとして許可".into(), (st, me["username"].as_str()), (200, Some("oauthbot")));
    let (st, _) = oauth_approve(&admin, &params, "post", owner_id, PASSWORD).await;
    rep.eq("OAuth 管理者が普通のユーザーとして許可".into(), st, 403);

    // identity（本人の確認だけ）：/api/v1/me だけ。ページ・/mcp は 403。信頼済みでないクライアントはパスワードが要る
    let (st, _) = oauth_approve(&owner, &params, "identity", owner_id, "").await;
    rep.eq("OAuth 信頼済みでないクライアントのパスワードなしの同意".into(), st, 400);
    let (_, url) = get_code("identity").await;
    let (_, t) = redeem(query_of(&url, "code").unwrap_or_default(), verifier.clone()).await;
    rep.eq("OAuth identity で許可".into(), t["scope"].as_str(), Some("identity"));
    let ident = Client::token(base, t["access_token"].as_str().unwrap_or_default());
    let (st, me) = ident.get("/api/v1/me").await;
    rep.eq("OAuth identity で /api/v1/me".into(), (st, me["username"].as_str(), me["is_admin"].as_bool()), (200, Some("alice"), Some(false)));
    let (st, _) = ident.get("/api/v1/pages").await;
    rep.eq("OAuth identity でページの一覧".into(), st, 403);
    let (st, _) = ident.get("/api/v1/recent").await;
    rep.eq("OAuth identity で最近の更新".into(), st, 403);
    let (st, _, _) = mcp_raw(base, t["access_token"].as_str(), &rpc("tools/list", json!({})), &[]).await;
    rep.eq("OAuth identity で /mcp".into(), st, 403);
    // 信頼済みにできるのは identity のクライアントだけ
    let (st, _) = admin
        .req(Method::POST, "/api/admin/oauth-clients", Some(json!({ "name": "t", "redirect_uris": [redirect], "max_scope": "read", "trusted": true })))
        .await;
    rep.eq("OAuth read のクライアントを信頼済みに".into(), st, 400);
    // 手で作るトークンに identity は無い
    let (st, _) = owner.req(Method::POST, "/api/me/tokens", Some(json!({ "name": "x", "scope": "identity", "password": PASSWORD }))).await;
    rep.eq("手で作るトークンに identity".into(), st, 400);

    // クライアントを無効にすると、トークンはすべて失効し、トークンの発行もできない
    let (st, _) = admin
        .req(Method::PUT, &format!("/api/admin/oauth-clients/{client_db_id}"), Some(json!({ "name": "test", "redirect_uris": [redirect], "max_scope": "post", "disabled": true })))
        .await;
    rep.eq("OAuth クライアントの無効化".into(), st, 200);
    let (st, _) = Client::token(base, &bot_access).get("/api/v1/me").await;
    rep.eq("OAuth 無効にしたクライアントのトークン".into(), st, 401);
    let (st, _) = oauth_token(base, client, &[("grant_type", "refresh_token"), ("refresh_token", "brr_x")]).await;
    rep.eq("OAuth 無効にしたクライアントの認証".into(), st, 401);
    let (st, _) = owner.get(&format!("/api/oauth/authorize?{}", authz(""))).await;
    rep.eq("OAuth 無効にしたクライアントの同意画面".into(), st, 400);
}

/// 当て推量の回数制限：数えるのは DB に無いトークンと、クライアントの認証の失敗だけ。
/// 制限を超えても、正しいトークン・クライアントは通す（claude.ai などは少数の IP から来るので、他の人の接続を止めない）
async fn check_auth_failure_limit(env: &Env, w: &World, rep: &mut Report) {
    let srv = env.serve_with(&[("API_AUTH_FAIL_LIMIT", "3"), ("PUBLIC_URL", "{base}")]).await;
    let base = srv.base.as_str();
    let (_, good) = make_token(w, Role::Owner, "read").await;
    let (revoked_id, revoked) = make_token(w, Role::Owner, "read").await;
    w.c(Role::Owner).ok(Method::DELETE, &format!("/api/me/tokens/{revoked_id}"), json!(null)).await;
    // 失効したトークン（本物）は何度送っても数えない
    for i in 0..5 {
        let (st, _) = Client::token(base, &revoked).get("/api/v1/me").await;
        rep.eq(format!("回数制限 失効したトークン {i}"), st, 401);
    }
    // 無いトークンは3回まで 401、その後は 429
    let bad = format!("brk_{}", "1".repeat(64));
    for i in 0..3 {
        let (st, _) = Client::token(base, &bad).get("/api/v1/me").await;
        rep.eq(format!("回数制限 無いトークン {i}"), st, 401);
    }
    let (st, _) = Client::token(base, &bad).get("/api/v1/me").await;
    rep.eq("回数制限 無いトークン（超えた後）".into(), st, 429);
    // 超えた後も、正しいトークンは通る（/api/v1/ も /mcp も）
    let (st, _) = Client::token(base, &good).get("/api/v1/me").await;
    rep.eq("回数制限 超えた後の正しいトークン".into(), st, 200);
    let (st, _, _) = mcp_raw(base, Some(&good), &rpc("tools/list", json!({})), &[]).await;
    rep.eq("回数制限 超えた後の正しいトークンで /mcp".into(), st, 200);
    // /oauth/token：secret 違いは同じ表で 429。正しいクライアントは通る（コードが違えば 400）
    let admin = Client::login(base, "admin").await;
    let (_, c) = admin
        .req(Method::POST, "/api/admin/oauth-clients", Some(json!({ "name": "limit", "redirect_uris": ["http://localhost:9/cb"], "max_scope": "read" })))
        .await;
    let (cid, secret) = (c["client_id"].as_str().unwrap_or_default(), c["client_secret"].as_str().unwrap_or_default());
    let form = [("grant_type", "refresh_token"), ("refresh_token", "brr_x")];
    let (st, _) = oauth_token(base, (cid, "brs_wrong"), &form).await;
    rep.eq("回数制限 超えた後の secret 違い".into(), st, 429);
    let (st, v) = oauth_token(base, (cid, secret), &form).await;
    rep.eq("回数制限 超えた後の正しいクライアント".into(), (st, v["error"].as_str()), (400, Some("invalid_grant")));
}

// ---------- 予約投稿・sitemap.xml の設定 ----------

fn iso_in(secs: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::seconds(secs)).to_rfc3339()
}

/// 予約投稿：予約中は下書きと同じ（作った人と管理者だけ）。時刻を過ぎるとタイムライン・フィード・sitemap.xml に出る。
/// タイムラインは投稿日時の順なので、後から作った投稿より新しい位置に並ぶ
async fn check_scheduled(w: &World, rep: &mut Report) {
    let (owner, admin, guest) = (w.c(Role::Owner), w.c(Role::Admin), w.c(Role::Guest));
    let tl = w.create(Role::Admin, "予約のタイムライン", Vis::Public, None, "timeline", json!([])).await;
    let page = w.create(Role::Owner, "ふつうのページ", Vis::Public, None, "page", json!([])).await;
    let post = |parent: i32, publish_at: Option<String>| {
        json!({ "parent_id": parent, "content": World::content("予約の投稿", None), "publish_at": publish_at })
    };

    // 予約できない：過去の日時、1年より先、タイムラインでない親、返信
    let (st, _) = owner.req(Method::POST, "/api/pages", Some(post(tl, Some(iso_in(-60))))).await;
    rep.eq("予約 過去の日時".into(), st, 400);
    let (st, _) = owner.req(Method::POST, "/api/pages", Some(post(tl, Some(iso_in(400 * 86400))))).await;
    rep.eq("予約 1年より先".into(), st, 400);
    let (st, _) = owner.req(Method::POST, "/api/pages", Some(post(page, Some(iso_in(3600))))).await;
    rep.eq("予約 タイムラインでない親".into(), st, 400);

    // 予約する（数秒後）。直後にふつうの投稿を作る（id はこちらが大きい）
    let at = iso_in(4);
    let v = owner.ok(Method::POST, "/api/pages", post(tl, Some(at.clone()))).await;
    let sched = v["id"].as_i64().unwrap() as i32;
    rep.eq("予約 作った直後は下書き".into(), (v["is_draft"].as_bool(), v["publish_at"].is_string()), (Some(true), true));
    let later = owner.ok(Method::POST, "/api/pages", post(tl, None)).await["id"].as_i64().unwrap() as i32;
    let (st, _) = owner.req(Method::POST, "/api/pages", Some(json!({ "parent_id": sched, "content": World::content("返信", None), "publish_at": iso_in(3600) }))).await;
    rep.eq("予約 返信".into(), st, 400);

    let seen = |r: Role| async move {
        let (st, _) = w.c(r).get(&format!("/api/pages/{sched}")).await;
        let (_, posts) = w.c(r).get(&format!("/api/pages/{tl}/posts")).await;
        (st == 200, ids_in(&posts).contains(&sched))
    };
    for r in ROLES {
        let want = matches!(r, Role::Owner | Role::Admin);
        rep.eq(format!("{r:?} 予約中の投稿"), seen(r).await, (want, want));
    }
    let entry = format!("{}/p/{sched}<", w.base);
    let (_, feed) = guest.raw(Method::GET, &format!("/p/{tl}/feed.atom"), None).await;
    rep.eq("予約中 フィード".into(), feed.contains(&entry), false);
    let (_, sm) = guest.raw(Method::GET, "/sitemap.xml", None).await;
    rep.eq("予約中 sitemap.xml".into(), sm.contains(&entry), false);
    // 作った人にとっては、予約の日時の位置（ふつうの投稿より新しい）に並ぶ
    let (_, posts) = owner.get(&format!("/api/pages/{tl}/posts")).await;
    let order: Vec<i64> = posts["posts"].as_array().unwrap().iter().filter_map(|p| p["id"].as_i64()).collect();
    rep.eq("予約中 作った人のタイムラインの並び".into(), order, vec![sched as i64, later as i64]);

    // 公開範囲だけを変えても予約は残る。下書きの切り替えでは取り消される
    let other = owner.ok(Method::POST, "/api/pages", post(tl, Some(iso_in(3600)))).await["id"].as_i64().unwrap() as i32;
    let other_path = format!("/api/pages/{other}/settings");
    let set = |body: Value| owner.req(Method::PUT, &other_path, Some(body));
    let (st, v) = set(json!({ "visibility": "members" })).await;
    rep.eq("予約中に公開範囲を変える".into(), (st, v["publish_at"].is_string(), v["is_draft"].as_bool()), (200, true, Some(true)));
    let (st, _) = w.c(Role::Insider).req(Method::PUT, &other_path, Some(json!({ "publish_at": null }))).await;
    rep.eq("Insider が他の人の予約を取り消す".into(), st, 404);
    let (st, v) = set(json!({ "publish_at": null })).await;
    rep.eq("予約の取り消し（下書きのまま）".into(), (st, v["publish_at"].is_null(), v["is_draft"].as_bool()), (200, true, Some(true)));
    let (st, v) = set(json!({ "publish_at": iso_in(7200) })).await;
    rep.eq("下書きを予約にする".into(), (st, v["publish_at"].is_string(), v["is_draft"].as_bool()), (200, true, Some(true)));
    let (st, _) = set(json!({ "publish_at": iso_in(-10) })).await;
    rep.eq("予約を過去の日時に変える".into(), st, 400);
    let (st, v) = set(json!({ "is_draft": false })).await;
    rep.eq("下書きを外す（今すぐ公開）".into(), (st, v["publish_at"].is_null(), v["is_draft"].as_bool()), (200, true, Some(false)));

    // API トークン（投稿だけ）でも予約できる
    let (_, token) = make_token(w, Role::Owner, "post").await;
    let api = Client::token(&w.base, &token);
    let (st, _) = api
        .req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "API から予約", "parent_id": tl, "publish_at": "2099-01-01T09:00:00+09:00" })))
        .await;
    rep.eq("API で1年より先の予約".into(), st, 400);
    let (st, v2) = api
        .req(Method::POST, "/api/v1/pages", Some(json!({ "markdown": "API から予約", "parent_id": tl, "publish_at": iso_in(3600) })))
        .await;
    rep.eq("API で予約".into(), (st, v2["publish_at"].is_string()), (201, true));

    // 時刻を過ぎると公開される（1秒ごとの確認）
    let mut published = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if seen(Role::Guest).await == (true, true) {
            published = true;
            break;
        }
    }
    rep.eq("予約の時刻を過ぎるとゲストに見える".into(), published, true);
    let (_, v) = owner.get(&format!("/api/pages/{sched}")).await;
    rep.eq("公開後は下書きでない".into(), (v["is_draft"].as_bool(), v["publish_at"].is_null()), (Some(false), true));
    let (_, feed) = guest.raw(Method::GET, &format!("/p/{tl}/feed.atom"), None).await;
    rep.eq("公開後 フィード".into(), feed.contains(&entry), true);
    let (_, sm) = guest.raw(Method::GET, "/sitemap.xml", None).await;
    rep.eq("公開後 sitemap.xml".into(), sm.contains(&entry), true);
    let (_, posts) = guest.get(&format!("/api/pages/{tl}/posts")).await;
    let order: Vec<i64> = posts["posts"].as_array().unwrap().iter().filter_map(|p| p["id"].as_i64()).collect();
    rep.eq("公開後 タイムラインの並び（公開日時の順）".into(), order.first().copied(), Some(sched as i64));
    // 続きの読み込み（before）は、投稿日時の順で次を返す
    let (_, rest) = guest.get(&format!("/api/pages/{tl}/posts?before={sched}")).await;
    let rest: Vec<i64> = rest["posts"].as_array().unwrap().iter().filter_map(|p| p["id"].as_i64()).collect();
    rep.eq("公開後 続きの読み込み".into(), rest.contains(&(later as i64)) && !rest.contains(&(sched as i64)), true);

    // ゴミ箱から最上位に戻した予約投稿は、予約を取り消す（タイムラインの外で公開されないように。下書きのまま）
    let tl2 = w.create(Role::Owner, "予約のタイムライン2", Vis::Group, None, "timeline", json!([])).await;
    let x = owner.ok(Method::POST, "/api/pages", post(tl2, Some(iso_in(3)))).await["id"].as_i64().unwrap() as i32;
    owner.ok(Method::DELETE, &format!("/api/pages/{x}"), json!(null)).await;
    owner.ok(Method::DELETE, &format!("/api/pages/{tl2}"), json!(null)).await;
    owner.ok(Method::POST, &format!("/api/trash/{x}/restore"), json!(null)).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (st, v) = owner.get(&format!("/api/pages/{x}")).await;
    rep.eq(
        "最上位に戻した予約投稿".into(),
        (st, v["parent_id"].is_null(), v["is_draft"].as_bool(), v["publish_at"].is_null()),
        (200, true, Some(true), true),
    );
    let (st, _) = guest.get(&format!("/api/pages/{x}")).await;
    rep.eq("最上位に戻した予約投稿 ゲスト".into(), st, 404);

    // sitemap.xml にタイムラインの投稿を入れない設定
    let (_, mut site) = admin.get("/api/site").await;
    site["sitemap_posts"] = json!("off");
    admin.ok(Method::PUT, "/api/site", site.clone()).await;
    let (_, sm) = guest.raw(Method::GET, "/sitemap.xml", None).await;
    rep.eq(
        "sitemap.xml 投稿を入れない設定".into(),
        (sm.contains(&entry), sm.contains(&format!("{}/p/{tl}<", w.base))),
        (false, true),
    );
    site["sitemap_posts"] = json!("on");
    admin.ok(Method::PUT, "/api/site", site).await;
}

async fn oauth_approve(c: &Client, params: &Value, scope: &str, user_id: i64, pw: &str) -> (u16, Value) {
    let mut body = params.clone();
    body["grant_scope"] = json!(scope);
    body["user_id"] = json!(user_id);
    body["password"] = json!(pw);
    c.req(Method::POST, "/api/oauth/approve", Some(body)).await
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

// ---------- 掲示板（スレッドの一覧） ----------

/// スレッドの一覧の id（pinned と threads を別に）
fn thread_ids(v: &Value) -> (Vec<i32>, Vec<i32>) {
    let ids = |k: &str| {
        v[k].as_array().map_or_else(Vec::new, |a| a.iter().filter_map(|t| t["id"].as_i64()).map(|i| i as i32).collect())
    };
    (ids("pinned"), ids("threads"))
}

/// 一覧の中のスレッド id の項目
fn thread_in(v: &Value, id: i32) -> Value {
    ["pinned", "threads"]
        .iter()
        .flat_map(|k| v[*k].as_array().cloned().unwrap_or_default())
        .find(|t| t["id"] == json!(id))
        .unwrap_or(Value::Null)
}

async fn check_board(w: &World, rep: &mut Report) {
    let (owner, admin, guest) = (w.c(Role::Owner), w.c(Role::Admin), w.c(Role::Guest));
    let bd = w.create(Role::Admin, "掲示板", Vis::Public, None, "board", json!([])).await;
    let plain = w.create(Role::Admin, "ふつうのページ（掲示板の確認）", Vis::Public, None, "page", json!([])).await;
    let body = |m: &str| World::content(m, None);
    // スレッド：公開・グループ・下書き（いずれも alice）→ 1秒あけて bob の公開スレッド
    let t_old = w.create(Role::Owner, "古いスレッド", Vis::Public, Some(bd), "page", body("bd1")).await;
    let t_grp = w.create(Role::Owner, "グループのスレッド", Vis::Group, Some(bd), "page", body("bd2")).await;
    let t_draft = w.create(Role::Owner, "下書きのスレッド", Vis::Draft, Some(bd), "page", body("bd3")).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let t_new = w.create(Role::Outsider, "新しいスレッド", Vis::Public, Some(bd), "page", body("bd4")).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    // 古いスレッドへの、グループだけに見える返信（見える人の一覧でだけ上に上がる）
    let r_grp = w.create(Role::Insider, "", Vis::Group, Some(t_old), "page", body("bd5")).await;
    // 新しいスレッドへの下書きの返信と、その下の公開の返信（誰の一覧でも数えない）
    let r_draft = w.create(Role::Insider, "", Vis::Draft, Some(t_new), "page", body("bd6")).await;
    let _r_under = w.create(Role::Insider, "", Vis::Public, Some(r_draft), "page", body("bd7")).await;

    let all_threads: HashSet<i32> = [t_old, t_grp, t_draft, t_new].into();
    for r in ROLES {
        let c = w.c(r);
        let group = matches!(r, Role::Insider | Role::Owner | Role::Admin);
        let mut want: HashSet<i32> = [t_old, t_new].into();
        if group {
            want.insert(t_grp);
        }
        if matches!(r, Role::Owner | Role::Admin) {
            want.insert(t_draft);
        }
        let (st, v) = c.get(&format!("/api/pages/{bd}/threads")).await;
        rep.eq(format!("{r:?} 掲示板 一覧の取得"), st, 200);
        let (pinned, threads) = thread_ids(&v);
        rep.eq(format!("{r:?} 掲示板 見えるスレッド"), threads.iter().copied().collect::<HashSet<_>>(), want.clone());
        rep.eq(format!("{r:?} 掲示板 ピン留め（無し）"), pinned, vec![]);
        // 並び：グループの返信が見える人は古いスレッドが先頭、見えない人は新しいスレッドが先頭で古いスレッドが2番目
        let head: Vec<i32> = threads.iter().copied().take(2).collect();
        let want_head = if group { vec![t_old, t_new] } else { vec![t_new, t_old] };
        rep.eq(format!("{r:?} 掲示板 最後の動きの順"), head, want_head);
        let old = thread_in(&v, t_old);
        rep.eq(format!("{r:?} 掲示板 古いスレッドの返信数"), old["replies"].as_i64(), Some(if group { 1 } else { 0 }));
        rep.eq(
            format!("{r:?} 掲示板 古いスレッドの最後に書いた人"),
            old["last_by"]["name"].as_str().map(str::to_string),
            Some(if group { "carol" } else { "alice" }.to_string()),
        );
        rep.eq(format!("{r:?} 掲示板 新しいスレッドの返信数（下書きとその下は数えない）"), thread_in(&v, t_new)["replies"].as_i64(), Some(0));
        rep.eq(format!("{r:?} 掲示板 スレッドのタイトル"), old["title"].as_str(), Some("古いスレッド"));
        // すべてのスレッド（板をまたぐ一覧）にも同じものが出る
        let (_, all) = c.get("/api/threads").await;
        let mine: HashSet<i32> = thread_ids(&all).1.into_iter().filter(|i| all_threads.contains(i)).collect();
        rep.eq(format!("{r:?} すべてのスレッド"), mine, want);
        rep.eq(format!("{r:?} すべてのスレッド 板の名前"), thread_in(&all, t_old)["board"]["id"].as_i64(), Some(bd as i64));
        // スレッドの画面（/thread）はタイムラインと同じ
        let (st, th) = c.get(&format!("/api/pages/{t_old}/thread")).await;
        rep.eq(format!("{r:?} 掲示板 スレッドの画面"), (st, th["timeline"]["id"].as_i64()), (200, Some(bd as i64)));
        rep.eq(format!("{r:?} 掲示板 スレッドの画面の返信"), ids_in(&th["replies"]).contains(&r_grp), group);
        // 最近の更新には出さない（タイムラインの投稿と同じ）
        let (_, recent) = c.get("/api/recent").await;
        rep.eq(format!("{r:?} 掲示板 最近の更新に出さない"), ids_in(&recent).contains(&t_old), false);
    }
    // 新着（サイドバーの「新着 N」）：ゲストは古い・新しいスレッドの2件、bob は自分のを除いて古いスレッドの1件
    rep.eq("Guest 掲示板 新着".into(), unread_of(guest, "/api/timelines/unread", bd).await, 2);
    rep.eq("Outsider 掲示板 新着".into(), unread_of(w.c(Role::Outsider), "/api/timelines/unread", bd).await, 1);
    let (st, _) = w.c(Role::Outsider).req(Method::PUT, &format!("/api/pages/{bd}/seen"), None).await;
    rep.eq("掲示板 開いた時刻を残す".into(), st, 200);

    // 掲示板でない・見えないページ、続きの位置の指定の誤り
    let (st, _) = guest.get(&format!("/api/pages/{plain}/threads")).await;
    rep.eq("掲示板でないページの一覧".into(), st, 404);
    let (st, _) = guest.get(&format!("/api/pages/{t_grp}/threads")).await;
    rep.eq("見えないページの一覧".into(), st, 404);
    let (st, _) = guest.get(&format!("/api/pages/{bd}/threads?before_id={t_old}")).await;
    rep.eq("続きの位置（id だけ）".into(), st, 400);
    // 続きの読み込み：先頭の位置を渡すと、先頭より後ろだけ
    let (_, v) = admin.get(&format!("/api/pages/{bd}/threads")).await;
    let first = &v["threads"][0];
    let at = first["last_activity_at"].as_str().unwrap().to_string();
    let path = format!("/api/pages/{bd}/threads?before_at={}&before_id={}", urlencode(&at), first["id"]);
    let (_, rest) = admin.get(&path).await;
    let rest_ids: HashSet<i32> = thread_ids(&rest).1.into_iter().collect();
    let want: HashSet<i32> = all_threads.iter().copied().filter(|&i| i != t_old).collect();
    rep.eq("掲示板 続きの読み込み".into(), rest_ids, want);

    // ピン留め：先頭に別に出す（見える人だけ）。続きの読み込みでは出さない
    admin.ok(Method::PUT, &format!("/api/pages/{t_grp}/settings"), json!({ "is_pinned": true })).await;
    let (_, v) = w.c(Role::Insider).get(&format!("/api/pages/{bd}/threads")).await;
    let (pinned, threads) = thread_ids(&v);
    rep.eq("掲示板 ピン留め".into(), (pinned, threads.contains(&t_grp)), (vec![t_grp], false));
    let (_, v) = guest.get(&format!("/api/pages/{bd}/threads")).await;
    rep.eq("Guest 掲示板 見えないピン留め".into(), thread_ids(&v).0, vec![]);
    let (_, rest) = w.c(Role::Insider).get(&path).await;
    rep.eq("掲示板 続きの読み込みにピン留めを出さない".into(), thread_ids(&rest).0, vec![]);

    // 予約：掲示板のスレッドは予約できる
    let (st, _) = owner
        .req(Method::POST, "/api/pages", Some(json!({ "parent_id": bd, "title": "予約のスレッド", "content": body("bd8"), "publish_at": iso_in(3600) })))
        .await;
    rep.eq("掲示板 予約のスレッド".into(), st, 200);

    // 表示形式の切り替え：タイムラインにすると同じ投稿が /posts に出て、/threads は 404。戻すと元どおり
    admin.ok(Method::PUT, &format!("/api/pages/{bd}/settings"), json!({ "layout": "timeline" })).await;
    let (_, posts) = guest.get(&format!("/api/pages/{bd}/posts")).await;
    let top: HashSet<i32> = posts["posts"].as_array().unwrap().iter().filter_map(|p| p["id"].as_i64()).map(|i| i as i32).collect();
    rep.eq("掲示板 → タイムライン 投稿".into(), top, [t_old, t_new].into());
    let (st, _) = guest.get(&format!("/api/pages/{bd}/threads")).await;
    rep.eq("掲示板 → タイムライン /threads".into(), st, 404);
    admin.ok(Method::PUT, &format!("/api/pages/{bd}/settings"), json!({ "layout": "board" })).await;
    let (_, v) = guest.get(&format!("/api/pages/{bd}/threads")).await;
    rep.eq("タイムライン → 掲示板".into(), thread_ids(&v).1.into_iter().collect::<HashSet<_>>(), [t_old, t_new].into());
}

/// 掲示板のスレッドごとの未読（6-3）
async fn check_board_unread(w: &World, rep: &mut Report) {
    let bd = w.create(Role::Admin, "未読の掲示板", Vis::Public, None, "board", json!([])).await;
    let body = |m: &str| World::content(m, None);
    let t = w.create(Role::Owner, "未読のスレッド", Vis::Public, Some(bd), "page", body("u1")).await;
    let r1 = w.create(Role::Outsider, "", Vis::Public, Some(t), "page", body("u2")).await;
    let item = |v: &Value| thread_in(v, t);
    let unread_of = |r: Role| async move {
        let (_, v) = w.c(r).get(&format!("/api/pages/{bd}/threads")).await;
        let it = item(&v);
        (it["unread"].as_i64(), it["is_new"].as_bool())
    };
    // 開く前：alice（スレッドを立てた人）は bob の返信1件、bob は自分の返信を数えないので 0 で、alice のスレッドは新しい
    rep.eq("掲示板の未読 立てた人（開く前）".into(), unread_of(Role::Owner).await, (Some(1), Some(false)));
    rep.eq("掲示板の未読 返信した人（開く前）".into(), unread_of(Role::Outsider).await, (Some(0), Some(true)));
    rep.eq("掲示板の未読 ゲスト（開く前）".into(), unread_of(Role::Guest).await, (Some(1), Some(true)));
    // スレッドを開く（開いた時刻を残す）と消える
    let (st, v) = w.c(Role::Owner).req(Method::PUT, &format!("/api/pages/{t}/seen"), None).await;
    rep.eq("掲示板の未読 スレッドを開く".into(), (st, v["previous"].clone()), (200, Value::Null));
    rep.eq("掲示板の未読 立てた人（開いたあと）".into(), unread_of(Role::Owner).await, (Some(0), Some(false)));
    // 開いたあとの返信は数える（時刻は秒の単位で残るので、1秒あける）
    tokio::time::sleep(Duration::from_millis(1100)).await;
    w.create(Role::Outsider, "", Vis::Public, Some(r1), "page", body("u3")).await;
    rep.eq("掲示板の未読 開いたあとの返信".into(), unread_of(Role::Owner).await, (Some(1), Some(false)));
    rep.eq("掲示板の未読 開いていない人は2件".into(), unread_of(Role::Insider).await, (Some(2), Some(true)));
    // ゲストは開いた時刻を送る
    let later = chrono::Utc::now().timestamp() + 60;
    let (_, v) = w.c(Role::Guest).get(&format!("/api/pages/{bd}/threads?seen={t}:{later}")).await;
    rep.eq("掲示板の未読 ゲスト（開いた時刻を送る）".into(), (item(&v)["unread"].as_i64(), item(&v)["is_new"].as_bool()), (Some(0), Some(false)));
    // 開いた時刻を残せるのは、タイムライン・掲示板・掲示板のスレッドだけ（返信は 400）
    let (st, _) = w.c(Role::Owner).req(Method::PUT, &format!("/api/pages/{r1}/seen"), None).await;
    rep.eq("掲示板の未読 返信は開いた時刻を残さない".into(), st, 400);
}

/// 本文の編集の状態コード
async fn edit_status(c: &Client, id: i32) -> u16 {
    c.req(Method::PUT, &format!("/api/pages/{id}"), Some(json!({ "content": World::content("x", None) }))).await.0
}

/// 掲示板の「投稿は書いた人だけが編集」（6-4）
async fn check_board_owner_only(w: &World, rep: &mut Report) {
    let (owner, outsider, admin) = (w.c(Role::Owner), w.c(Role::Outsider), w.c(Role::Admin));
    let bd = w.create(Role::Admin, "書いた人だけの掲示板", Vis::Public, None, "board", json!([])).await;
    let body = |m: &str| World::content(m, None);
    // 設定を変えられるのは、掲示板を作った人と管理者だけ。掲示板でないページには付けられない
    let (st, _) = outsider.req(Method::PUT, &format!("/api/pages/{bd}/settings"), Some(json!({ "owner_edit_only": true }))).await;
    rep.eq("書いた人だけ 設定（作っていない人）".into(), st, 400);
    let plain = w.create(Role::Owner, "ふつうのページ（書いた人だけ）", Vis::Public, None, "page", json!([])).await;
    let (st, _) = owner.req(Method::PUT, &format!("/api/pages/{plain}/settings"), Some(json!({ "owner_edit_only": true }))).await;
    rep.eq("書いた人だけ 設定（掲示板でない）".into(), st, 400);
    let v = admin.ok(Method::PUT, &format!("/api/pages/{bd}/settings"), json!({ "owner_edit_only": true })).await;
    rep.eq("書いた人だけ 設定".into(), v["owner_edit_only"].as_bool(), Some(true));

    let t = w.create(Role::Owner, "alice のスレッド", Vis::Public, Some(bd), "page", body("o1")).await;
    let r = w.create(Role::Outsider, "", Vis::Public, Some(t), "page", body("o2")).await;

    // 他の人の投稿：編集・設定・版の復元・移動・ゴミ箱は断る。返信は書ける
    rep.eq("書いた人だけ 他人のスレッドの編集".into(), edit_status(outsider, t).await, 400);
    let (st, _) = outsider.req(Method::PUT, &format!("/api/pages/{t}/settings"), Some(json!({ "is_pinned": true }))).await;
    rep.eq("書いた人だけ 他人のスレッドの設定".into(), st, 400);
    let rev = w.latest_revision(t).await;
    let (st, _) = outsider.req(Method::POST, &format!("/api/revisions/{rev}/restore"), None).await;
    rep.eq("書いた人だけ 他人のスレッドの版の復元".into(), st, 400);
    let (st, _) = outsider.req(Method::PUT, &format!("/api/pages/{t}/move"), Some(json!({ "parent_id": null }))).await;
    rep.eq("書いた人だけ 他人のスレッドの移動".into(), st, 400);
    let (st, _) = outsider.req(Method::DELETE, &format!("/api/pages/{t}"), None).await;
    rep.eq("書いた人だけ 他人のスレッドをゴミ箱へ".into(), st, 400);
    rep.eq("書いた人だけ 他人の返信の編集".into(), edit_status(owner, r).await, 400);
    let (st, _) = outsider.req(Method::POST, "/api/pages", Some(json!({ "parent_id": t, "content": body("o3") }))).await;
    rep.eq("書いた人だけ 返信は書ける".into(), st, 200);
    // 自分の投稿と、管理者は扱える
    rep.eq("書いた人だけ 自分のスレッドの編集".into(), edit_status(owner, t).await, 200);
    rep.eq("書いた人だけ 自分の返信の編集".into(), edit_status(outsider, r).await, 200);
    rep.eq("書いた人だけ 管理者の編集".into(), edit_status(admin, r).await, 200);
    // API トークン（/api/v1/）も同じ判定
    let (_, tok) = make_token(w, Role::Outsider, "write").await;
    let tc = Client::token(&w.base, &tok);
    let (st, _) = tc.req(Method::DELETE, &format!("/api/v1/pages/{t}"), None).await;
    rep.eq("書いた人だけ API トークンで他人のスレッドをゴミ箱へ".into(), st, 400);
    // すり抜け：掲示板の表示形式を変えて制限を外す・掲示板ごとゴミ箱へ（セキュリティ確認その5）
    let (st, _) = outsider.req(Method::PUT, &format!("/api/pages/{bd}/settings"), Some(json!({ "layout": "page" }))).await;
    rep.eq("書いた人だけ 他人の掲示板の表示形式を変える".into(), st, 400);
    rep.eq("書いた人だけ 表示形式を変えられなかったあと".into(), edit_status(outsider, t).await, 400);
    let (st, _) = outsider.req(Method::PUT, &format!("/api/pages/{bd}/settings"), Some(json!({ "layout": "board" }))).await;
    rep.eq("書いた人だけ 表示形式を同じ値で送る".into(), st, 200);
    let (st, _) = outsider.req(Method::DELETE, &format!("/api/pages/{bd}"), None).await;
    rep.eq("書いた人だけ 他人の投稿のある掲示板をゴミ箱へ".into(), st, 400);
    let (st, _) = tc.req(Method::DELETE, &format!("/api/v1/pages/{bd}"), None).await;
    rep.eq("書いた人だけ API トークンで掲示板をゴミ箱へ".into(), st, 400);
    // 自分のページの下に置かれた掲示板でも、祖先ごとゴミ箱へは移せない
    let top = w.create(Role::Outsider, "outsider の親ページ", Vis::Public, None, "page", json!([])).await;
    let bd2 = w.create(Role::Admin, "親の下の掲示板", Vis::Public, Some(top), "board", json!([])).await;
    admin.ok(Method::PUT, &format!("/api/pages/{bd2}/settings"), json!({ "owner_edit_only": true })).await;
    w.create(Role::Owner, "alice のスレッド2", Vis::Public, Some(bd2), "page", body("o4")).await;
    let (st, _) = outsider.req(Method::DELETE, &format!("/api/pages/{top}"), None).await;
    rep.eq("書いた人だけ 祖先ごとゴミ箱へ".into(), st, 400);
    // 管理者は表示形式を変えられる（戻しておく）
    let (st, _) = admin.req(Method::PUT, &format!("/api/pages/{bd2}/settings"), Some(json!({ "layout": "page" }))).await;
    rep.eq("書いた人だけ 管理者は表示形式を変えられる".into(), st, 200);
    admin.ok(Method::PUT, &format!("/api/pages/{bd2}/settings"), json!({ "layout": "board" })).await;
    // 設定を外すと、今までどおり誰でも
    admin.ok(Method::PUT, &format!("/api/pages/{bd}/settings"), json!({ "owner_edit_only": false })).await;
    rep.eq("書いた人だけ 外したあと".into(), edit_status(outsider, t).await, 200);
}

/// サイトの形「掲示板」（6-5）と、未読だけの一覧
async fn check_site_mode(w: &World, rep: &mut Report) {
    let admin = w.c(Role::Admin);
    let (_, mut site) = admin.get("/api/site").await;
    rep.eq("サイトの形 既定".into(), site["site_mode"].as_str(), Some("wiki"));
    site["site_mode"] = json!("forum");
    let (st, _) = admin.req(Method::PUT, "/api/site", Some(site.clone())).await;
    rep.eq("サイトの形 不明な値".into(), st, 400);
    site["site_mode"] = json!("board");
    let (st, _) = w.c(Role::Owner).req(Method::PUT, "/api/site", Some(site.clone())).await;
    rep.eq("サイトの形 管理者でない".into(), st, 403);
    admin.ok(Method::PUT, "/api/site", site.clone()).await;
    // ゲストの / はすべてのスレッドへ。ログイン中は SPA のまま
    let no_follow = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let res = no_follow.get(format!("{}/", w.base)).send().await.unwrap();
    let loc = res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
    rep.eq("掲示板の形 ゲストの /".into(), (res.status().as_u16(), loc), (302, Some("/threads".to_string())));
    let (st, html) = admin.raw(Method::GET, "/", None).await;
    rep.eq("掲示板の形 ログイン中の /".into(), (st, html.contains("<title>")), (200, true));
    let (st, html) = w.c(Role::Guest).raw(Method::GET, "/threads", None).await;
    rep.eq("掲示板の形 /threads は SPA".into(), (st, html.contains("<title>")), (200, true));
    // 未読だけ：開いたスレッドは消え、開いていないものは残る（ゲストは開いた時刻を送る）
    let bd = w.create(Role::Admin, "未読だけの掲示板", Vis::Public, None, "board", json!([])).await;
    let t1 = w.create(Role::Owner, "読んだスレッド", Vis::Public, Some(bd), "page", World::content("m1", None)).await;
    let t2 = w.create(Role::Owner, "読んでいないスレッド", Vis::Public, Some(bd), "page", World::content("m2", None)).await;
    let later = chrono::Utc::now().timestamp() + 60;
    let (_, v) = w.c(Role::Guest).get(&format!("/api/threads?unread=true&seen={t1}:{later}")).await;
    let ids: HashSet<i32> = thread_ids(&v).1.into_iter().collect();
    rep.eq("未読だけ ゲスト".into(), (ids.contains(&t1), ids.contains(&t2)), (false, true));
    w.c(Role::Outsider).ok(Method::PUT, &format!("/api/pages/{t1}/seen"), json!(null)).await;
    let (_, v) = w.c(Role::Outsider).get(&format!("/api/pages/{bd}/threads?unread=true")).await;
    rep.eq("未読だけ ログイン中".into(), thread_ids(&v).1, vec![t2]);
    // 戻す（ほかの確認に影響しないように）
    site["site_mode"] = json!("wiki");
    admin.ok(Method::PUT, "/api/site", site).await;
}

#[tokio::test]
#[ignore = "MariaDB が要る（cargo test --test access_matrix -- --ignored）"]
async fn access_matrix() {
    run(std::env::var("BRIKRS_TEST_DB_URL").unwrap_or_else(|_| DEFAULT_DB_URL.into()), "mariadb").await;
}

#[tokio::test]
#[ignore = "時間がかかる（cargo test --test access_matrix -- --ignored access_matrix_sqlite）"]
async fn access_matrix_sqlite() {
    run("sqlite".into(), "sqlite").await;
}

async fn run(db_url: String, tag: &str) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let env = Env {
        db_url,
        db_name: format!("brikrs_test_{}", std::process::id()),
        work: std::env::temp_dir().join(format!("brikrs-access-matrix-{tag}-{}", std::process::id())),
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
    // 新着は、check_reads が子ページを作る前に（作ったページで数が変わる）
    check_unread(&w, &fx, &mut rep).await;
    check_reads(&w, &fx, &mut rep).await;
    check_tokens(&env, &w, &fx, &mut rep).await;
    check_writes(&w, &mut rep).await;
    check_token_writes(&w, &mut rep).await;
    check_api_only_users(&w, &mut rep).await;
    check_display_name(&w, &mut rep).await;
    check_avatars(&w, &mut rep).await;
    check_mcp(&env, &w, &fx, &mut rep).await;
    check_oauth(&env, &w, &mut rep).await;
    check_auth_failure_limit(&env, &w, &mut rep).await;
    check_oauth_identity(&env, &mut rep).await;
    check_parent_login(&env, &mut rep).await;
    check_scheduled(&w, &mut rep).await;
    // 掲示板は最後に（スレッドを作るので、ほかの確認の数に影響しないように）
    check_board(&w, &mut rep).await;
    check_board_unread(&w, &mut rep).await;
    check_board_owner_only(&w, &mut rep).await;
    check_site_mode(&w, &mut rep).await;
    check_board_replies(&w, &mut rep).await;
    check_signup(&w, &mut rep).await;
    check_db_differences(&env, &w, &mut rep).await;
    check_security_events(&env, &w, &mut rep).await;
    check_security_flags(&env, &w, &mut rep).await;
    check_security_probes(&env, &w, &mut rep).await;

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

// ---------- サインアップ（承認制、ROADMAP 段階7-3） ----------

async fn set_site(admin: &Client, patch: Value) {
    let (_, mut site) = admin.get("/api/site").await;
    for (k, v) in patch.as_object().unwrap() {
        site[k] = v.clone();
    }
    admin.ok(Method::PUT, "/api/site", site).await;
}

/// サインアップのフォーム用トークン（発行から3秒たたないと送れないので待つ）
async fn signup_token(guest: &Client) -> String {
    let (st, v) = guest.get("/api/signup-token").await;
    assert_eq!(st, 200, "signup-token: {v}");
    tokio::time::sleep(Duration::from_millis(3100)).await;
    v["token"].as_str().unwrap().to_string()
}

async fn check_signup(w: &World, rep: &mut Report) {
    let (guest, admin) = (w.c(Role::Guest), w.c(Role::Admin));
    let form = |username: &str, display_name: &str, token: &str| {
        json!({ "username": username, "display_name": display_name, "password": PASSWORD, "note": "よろしく\nお願いします", "token": token })
    };

    // 既定は受け付けない
    let (st, _) = guest.get("/api/signup-token").await;
    rep.eq("サインアップが off：フォームのトークン".into(), st, 400);
    let (st, _) = guest.req(Method::POST, "/api/signup", Some(form("su-dave", "SuDave", "x"))).await;
    rep.eq("サインアップが off：申し込み".into(), st, 400);

    set_site(admin, json!({ "signup": "on", "signup_captcha": "off" })).await;
    let (st, v) = guest.get("/api/signup-token").await;
    rep.eq("CAPTCHA が off なら画像は無い".into(), (st, v["image"].is_null()), (200, true));
    // 発行から3秒たたないうちは断る（使用済みにはしない）
    let token = v["token"].as_str().unwrap_or_default().to_string();
    let (st, _) = guest.req(Method::POST, "/api/signup", Some(form("su-dave", "SuDave", &token))).await;
    rep.eq("発行直後の申し込み".into(), st, 400);
    tokio::time::sleep(Duration::from_millis(3100)).await;
    // 他のサイトからの送信
    let res = reqwest::Client::new()
        .post(format!("{}/api/signup", w.base))
        .header(header::CONTENT_TYPE, "application/json")
        .header("sec-fetch-site", "cross-site")
        .body(form("su-dave", "SuDave", &token).to_string())
        .send()
        .await
        .unwrap();
    rep.eq("他のサイトからの申し込み".into(), res.status().as_u16(), 403);
    let (st, v) = guest.req(Method::POST, "/api/signup", Some(form("su-dave", "  Su\u{200B}Dave ", &token))).await;
    rep.eq("申し込み".into(), (st, v["status"].as_str()), (202, Some("pending")));
    let (st, _) = guest.req(Method::POST, "/api/signup", Some(form("su-erin", "SuErin", &token))).await;
    rep.eq("使ったトークンでもう一度".into(), st, 400);

    // ほかのユーザーと見分けのつかない名前は断る（承認待ちの人も含む）
    for (what, username, display) in [
        ("ユーザー名が既存のユーザーと同じ（大文字・小文字違い）", "Alice", "Someone"),
        ("表示名が既存のユーザー名と同じ（見えない文字入り）", "su-frank", "a\u{2060}lice"),
        ("表示名が承認待ちの人と同じ", "su-grace", "SUDAVE"),
    ] {
        let t = signup_token(guest).await;
        let (st, _) = guest.req(Method::POST, "/api/signup", Some(form(username, display, &t))).await;
        rep.eq(what.into(), st, 400);
    }
    // ハニーポット：受け付けたように見せて、作らない
    let t = signup_token(guest).await;
    let mut hp = form("su-henry", "SuHenry", &t);
    hp["website"] = json!("http://spam.example");
    let (st, _) = guest.req(Method::POST, "/api/signup", Some(hp)).await;
    rep.eq("ハニーポット".into(), st, 202);

    // 承認待ち：ログインできない
    let login = |u: &'static str| async move {
        guest.req(Method::POST, "/api/login", Some(json!({ "username": u, "password": PASSWORD }))).await
    };
    let (st, v) = login("su-dave").await;
    rep.eq(
        "承認待ちのログイン".into(),
        (st, v["error"].as_str().is_some_and(|m| m.contains("承認待ち")) || v.to_string().contains("承認待ち")),
        (400, true),
    );

    // 管理画面：承認待ちとひとこと、バッジの数
    let (_, users) = admin.get("/api/users").await;
    let find = |users: &Value, name: &str| users.as_array().unwrap().iter().find(|u| u["username"] == json!(name)).cloned();
    let dave = find(&users, "su-dave").unwrap_or_default();
    rep.eq(
        "承認待ちの印・表示名（見えない文字を除く）・ひとこと".into(),
        (dave["is_pending"].as_bool(), dave["display_name"].as_str(), dave["signup_note"].as_str()),
        (Some(true), Some("SuDave"), Some("よろしく\nお願いします")),
    );
    rep.eq("ハニーポットの申し込みは作らない".into(), find(&users, "su-henry").is_none(), true);
    let (_, v) = admin.get("/api/admin/comments/count").await;
    rep.eq("承認待ちの数（バッジ）".into(), v["signups"].as_i64(), Some(1));
    let (st, _) = w.c(Role::Outsider).get("/api/admin/comments/count").await;
    rep.eq("管理者でない人は数を読めない".into(), st, 403);

    // 承認待ちにできるのは承認と削除だけ
    let path = format!("/api/users/{}", dave["id"].as_i64().unwrap_or_default());
    let (st, _) = admin.req(Method::PUT, &path, Some(json!({ "is_admin": true }))).await;
    rep.eq("承認待ちを管理者にする".into(), st, 400);
    let (st, _) = w.c(Role::Outsider).req(Method::PUT, &path, Some(json!({ "approve": true }))).await;
    rep.eq("管理者でない人が承認する".into(), st, 403);
    let (st, v) = admin.req(Method::PUT, &path, Some(json!({ "approve": true }))).await;
    rep.eq(
        "承認する（ひとことは消す）".into(),
        (st, v["is_pending"].as_bool(), v.get("signup_note").is_none()),
        (200, Some(false), true),
    );
    let (st, _) = admin.req(Method::PUT, &path, Some(json!({ "approve": true }))).await;
    rep.eq("承認済みをもう一度承認".into(), st, 400);
    let (st, _) = login("su-dave").await;
    rep.eq("承認したあとはログインできる".into(), st, 200);
    let (_, v) = admin.get("/api/admin/comments/count").await;
    rep.eq("承認したら数が減る".into(), v["signups"].as_i64(), Some(0));

    // 却下（削除）
    let t = signup_token(guest).await;
    let (st, _) = guest.req(Method::POST, "/api/signup", Some(form("su-ivan", "SuIvan", &t))).await;
    rep.eq("2人目の申し込み".into(), st, 202);
    let (_, users) = admin.get("/api/users").await;
    let ivan = find(&users, "su-ivan").unwrap_or_default();
    let (st, _) = admin.req(Method::DELETE, &format!("/api/users/{}", ivan["id"].as_i64().unwrap_or_default()), None).await;
    rep.eq("却下（削除）".into(), st, 200);
    let (st, _) = login("su-ivan").await;
    rep.eq("却下した人はログインできない".into(), st, 400);

    set_site(admin, json!({ "signup": "off", "signup_captcha": "on" })).await;
}

/// MariaDB と SQLite で動きが変わりうるところ（ROADMAP 段階8）。どちらの DB でも同じ結果になることを確かめる
/// 不審なアクセスの検出と記録（ROADMAP 段階9-1・9-2）：fallback に来た不審なパスは 404 にして、1分ごと（テストでは1秒）にまとめて DB に書く
async fn check_security_events(env: &Env, w: &World, rep: &mut Report) {
    let db = Database::connect(env.app_db_url()).await.unwrap();
    // 種類ごとの件数の合計（前のテストの分を引くため、先に数えておく）
    let totals = || async {
        let rows = db
            .query_all_raw(sea_orm::Statement::from_string(
                db.get_database_backend(),
                // パスの判定のものだけ（ほかのテストの 4xx は 4xx_burst として入る）
                "SELECT kind, hits, status, sample_path FROM security_events WHERE kind IN ('scan', 'traversal', 'injection')".to_string(),
            ))
            .await
            .unwrap();
        let mut t = std::collections::BTreeMap::<String, i64>::new();
        let mut samples = Vec::new();
        for r in rows {
            let kind: String = r.try_get("", "kind").unwrap();
            *t.entry(kind).or_default() += i64::from(r.try_get::<i32>("", "hits").unwrap());
            samples.push((r.try_get::<String>("", "sample_path").unwrap(), r.try_get::<i32>("", "status").unwrap()));
        }
        (t, samples)
    };
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let (before, _) = totals().await;

    let guest = Client::new(&w.base);
    let is_index = |body: &str| body.contains("<html");
    // 不審なもの：404 で、index.html を返さない
    for (method, path, kind) in [
        (Method::GET, "/.env", "scan"),
        (Method::GET, "/.git/config", "scan"),
        (Method::GET, "/wp-login.php", "scan"),
        (Method::GET, "/phpmyadmin/", "scan"),
        (Method::POST, "/xmlrpc.php", "scan"),
        (Method::GET, "/static/..%2f..%2fetc%2fpasswd", "traversal"),
        (Method::GET, "/login?file=../../etc/passwd", "traversal"),
        (Method::GET, "/login?next=%24%7Bjndi%3Aldap%3A%2F%2Fx%2Fa%7D", "injection"),
    ] {
        let (st, body) = guest.raw(method.clone(), path, None).await;
        rep.eq(format!("不審なアクセス {method} {path}（{kind}）"), (st, is_index(&body)), (404, false));
    }
    // 画面の経路は今までどおり index.html。`.` を含む無いファイルは 404（数えない）。GET 以外は 405
    for (path, want) in [
        ("/login", (200, true)),
        ("/login?next=/p/1", (200, true)),
        ("/threads?unread=1", (200, true)),
        ("/admin/users", (200, true)),
        ("/assets/missing-abc123.js", (404, false)),
        ("/.well-known/security.txt", (404, false)),
    ] {
        let (st, body) = guest.raw(Method::GET, path, None).await;
        rep.eq(format!("fallback {path}"), (st, is_index(&body)), want);
    }
    let (st, _) = guest.raw(Method::POST, "/threads", None).await;
    rep.eq("fallback POST /threads".into(), st, 405);
    // API・ページ・静的な経路は変わらない
    let (st, _) = guest.raw(Method::GET, "/robots.txt", None).await;
    rep.eq("robots.txt".into(), st, 200);

    // 1秒ごとの確認で DB に書かれる（同じ IP・種類はまとめて1行）
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let (after, samples) = totals().await;
    let diff = |k: &str| after.get(k).copied().unwrap_or(0) - before.get(k).copied().unwrap_or(0);
    rep.eq("記録 scan".into(), diff("scan"), 5);
    rep.eq("記録 traversal".into(), diff("traversal"), 2);
    rep.eq("記録 injection".into(), diff("injection"), 1);
    rep.eq(
        "画面の経路・無いファイルは記録しない".into(),
        samples.iter().any(|(p, _)| p.contains("missing-abc123") || p.contains("well-known") || p.starts_with("/login?next=/p")),
        false,
    );
    rep.eq("記録の状態コードは 404".into(), samples.iter().all(|(_, s)| *s == 404), true);

    // 管理画面の集計（ROADMAP 段階9-3）。想定外の応答と、同じ IP のログインの成功を突き合わせる
    let now = chrono::Utc::now();
    db.execute_raw(sea_orm::Statement::from_sql_and_values(
        db.get_database_backend(),
        "INSERT INTO security_events (ip, kind, sample_path, user_agent, status, hits, first_at, last_at) VALUES ('192.0.2.9', 'scan', '/x.php', '<b>ua</b>', 500, 4, ?, ?)",
        [now.into(), now.into()],
    ))
    .await
    .unwrap();
    db.execute_raw(sea_orm::Statement::from_sql_and_values(
        db.get_database_backend(),
        "INSERT INTO login_attempts (username, ip, kind, success, created_at) VALUES ('alice', '192.0.2.9', 'password', ?, ?)",
        [true.into(), now.into()],
    ))
    .await
    .unwrap();
    for r in [Role::Guest, Role::Outsider] {
        let (st, _) = w.c(r).get("/api/admin/security?days=7&tz=540").await;
        rep.eq(format!("不審なアクセスの集計 {r:?}"), st != 200, true);
    }
    let (st, v) = w.c(Role::Admin).get("/api/admin/security?days=7&tz=540").await;
    rep.eq("不審なアクセスの集計 管理者".into(), st, 200);
    let kind_hits = |k: &str| {
        v["by_kind"].as_array().unwrap().iter().find(|x| x["kind"] == k).map(|x| x["hits"].as_i64().unwrap())
    };
    rep.eq("集計 種類".into(), (kind_hits("scan").unwrap_or(0) >= 9, kind_hits("traversal"), kind_hits("injection")), (true, Some(2 + before.get("traversal").copied().unwrap_or(0)), Some(1 + before.get("injection").copied().unwrap_or(0))));
    rep.eq("集計 想定外の応答".into(), v["unexpected"].as_i64(), Some(1));
    rep.eq("集計 日別の合計".into(), v["daily"].as_array().unwrap().iter().map(|d| d["hits"].as_i64().unwrap()).sum::<i64>(), v["total_hits"].as_i64().unwrap());
    let ip = |a: &str| v["top_ips"].as_array().unwrap().iter().find(|x| x["ip"] == a).cloned().unwrap_or(Value::Null);
    let me = ip("127.0.0.1");
    // ほかのテストの 4xx（4xx_burst）なども入るので、パスの判定の3つがあることだけを見る
    let kinds: Vec<&str> = me["kinds"].as_array().unwrap().iter().filter_map(|k| k.as_str()).collect();
    rep.eq("集計 IP の種類".into(), ["injection", "scan", "traversal"].iter().all(|k| kinds.contains(k)), true);
    let x = ip("192.0.2.9");
    rep.eq("集計 IP とログインの成功".into(), (x["hits"].as_i64(), x["login_successes"].as_i64(), x["login_failures"].as_i64()), (Some(4), Some(1), Some(0)));
    let recent = v["recent"].as_array().unwrap().iter().find(|x| x["ip"] == "192.0.2.9").cloned().unwrap_or(Value::Null);
    rep.eq("集計 最近の記録".into(), (recent["status"].as_i64(), recent["unexpected"].as_bool(), recent["user_agent"].as_str()), (Some(500), Some(true), Some("<b>ua</b>")));
    rep.eq("集計 パス".into(), v["top_paths"].as_array().unwrap().iter().any(|p| p["path"] == "/x.php"), true);
}

/// 種類ごとの件数の合計（security_events）
async fn security_totals(db: &DatabaseConnection) -> std::collections::BTreeMap<String, i64> {
    let rows = db
        .query_all_raw(sea_orm::Statement::from_string(
            db.get_database_backend(),
            "SELECT kind, hits FROM security_events".to_string(),
        ))
        .await
        .unwrap();
    let mut t = std::collections::BTreeMap::new();
    for r in rows {
        *t.entry(r.try_get::<String>("", "kind").unwrap()).or_default() += i64::from(r.try_get::<i32>("", "hits").unwrap());
    }
    t
}

/// すでにある失敗と、印の無い 4xx の連続を記録する（ROADMAP 段階9-4）
async fn check_security_flags(env: &Env, w: &World, rep: &mut Report) {
    let db = Database::connect(env.app_db_url()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let before = security_totals(&db).await;
    let http = reqwest::Client::new();

    // DB に無い API トークン
    let res = http
        .get(format!("{}/api/v1/pages", w.base))
        .header(header::AUTHORIZATION, format!("Bearer brk_{}", "0".repeat(64)))
        .send()
        .await
        .unwrap();
    rep.eq("記録 トークンの当て推量の応答".into(), res.status().as_u16(), 401);
    // /mcp でも同じ 401（印が付いても、OAuth の案内の WWW-Authenticate は今までどおり）
    let res = http
        .post(format!("{}/mcp", w.base))
        .header(header::AUTHORIZATION, "Bearer brk_wrong")
        .header(header::CONTENT_TYPE, "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    rep.eq(
        "記録 /mcp の当て推量".into(),
        (res.status().as_u16(), res.headers().get(header::WWW_AUTHENTICATE).is_some()),
        (401, true),
    );
    // CSRF トークンの不一致（ログインの Cookie はあるが、ヘッダーが無い）
    let cookie = w.c(Role::Outsider).cookie.clone().unwrap();
    let res = http
        .post(format!("{}/api/pages", w.base))
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(r#"{"title":"x"}"#)
        .send()
        .await
        .unwrap();
    rep.eq("記録 CSRF の不一致の応答".into(), res.status().as_u16(), 403);
    // 他のサイトからのゲストの書き込み
    let res = http
        .put(format!("{}/api/pages/1/reactions/like", w.base))
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    rep.eq("記録 他のサイトからの送信の応答".into(), res.status().as_u16(), 403);
    // 印の無い 404 が続く（存在しない番号を順に試す）
    let guest = Client::new(&w.base);
    let mut statuses = HashSet::new();
    for i in 0..35 {
        let (st, _) = guest.get(&format!("/api/pages/{}", 900_000 + i)).await;
        statuses.insert(st);
    }
    rep.eq("記録 番号を順に試す応答".into(), statuses, HashSet::from([404]));

    tokio::time::sleep(Duration::from_millis(2500)).await;
    let after = security_totals(&db).await;
    let diff = |k: &str| after.get(k).copied().unwrap_or(0) - before.get(k).copied().unwrap_or(0);
    rep.eq("記録 token_fail".into(), diff("token_fail"), 2);
    rep.eq("記録 csrf".into(), diff("csrf"), 1);
    rep.eq("記録 cross_site".into(), diff("cross_site"), 1);
    // 窓の中で閾値（30）に届いたときにそれまでの分をまとめて足すので、35回のうち少なくとも30は入る
    rep.eq("記録 4xx_burst".into(), diff("4xx_burst") >= 30, true);
    // 印の付いたものは 4xx の連続に数えない・パスの判定のものは増えない
    rep.eq("記録 scan は増えない".into(), diff("scan"), 0);

    // 4xx の連続・CSRF などの 401・403 は「想定外の応答」に入れない（9-3 で入れた 500 の1件だけ）
    let (st, v) = w.c(Role::Admin).get("/api/admin/security?days=7&tz=540").await;
    rep.eq("集計 想定外の応答はパスの判定のものだけ".into(), (st, v["unexpected"].as_i64()), (200, Some(1)));
    let unexpected_kinds: HashSet<String> = v["recent"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["unexpected"] == true)
        .map(|r| r["kind"].as_str().unwrap().to_string())
        .collect();
    rep.eq("集計 最近の記録の想定外".into(), unexpected_kinds, HashSet::from(["scan".to_string()]));
}

/// 普通の経路への攻撃らしい要求・固有の入口・遅い応答と、記録を使った送り直し（ROADMAP 段階9-5）
async fn check_security_probes(env: &Env, w: &World, rep: &mut Report) {
    let db = Database::connect(env.app_db_url()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let before = security_totals(&db).await;
    let guest = Client::new(&w.base);

    // 普通の経路に来た攻撃らしい値：検索は 200（想定どおり）、アップロードのさかのぼりは断る
    let (st, _) = guest.raw(Method::GET, "/api/search?q=%24%7Bjndi%3Aldap%3A%2F%2Fx%7D", None).await;
    rep.eq("探り 検索の攻撃らしい値".into(), st, 200);
    let (st, _) = guest.raw(Method::GET, "/uploads/..%2f..%2fetc%2fpasswd", None).await;
    rep.eq("探り アップロードのさかのぼりは断る".into(), (400..500).contains(&st), true);
    // BrikRS 固有の入口（OAuth が無効なので 404）
    let (st, _) = guest.raw(Method::GET, "/.well-known/oauth-authorization-server", None).await;
    rep.eq("探り OAuth のメタデータ".into(), st, 404);
    let (st, _) = guest.raw(Method::POST, "/oauth/token", None).await;
    rep.eq("探り /oauth/token".into(), (400..500).contains(&st) && st != 401 && st != 429, true);
    // 遅い応答（境目を 0 にしたサーバーで、普通の GET を1つ）
    let slow = env.serve_with(&[("SECURITY_SLOW_MS", "0")]).await;
    let (st, _) = Client::new(&slow.base).get("/api/me").await;
    rep.eq("探り 遅い応答の要求".into(), st, 200);

    tokio::time::sleep(Duration::from_millis(2500)).await;
    let after = security_totals(&db).await;
    let diff = |k: &str| after.get(k).copied().unwrap_or(0) - before.get(k).copied().unwrap_or(0);
    rep.eq("記録 普通の経路の injection".into(), diff("injection"), 1);
    rep.eq("記録 普通の経路の traversal".into(), diff("traversal"), 1);
    rep.eq("記録 targeted".into(), diff("targeted"), 2);
    rep.eq("記録 slow".into(), diff("slow") >= 1, true);
    rep.eq("記録 4xx_burst に重ねない".into(), diff("4xx_burst"), 0);
    // 検索の 200 は想定外にしない
    let (_, v) = w.c(Role::Admin).get("/api/admin/security?days=7&tz=540").await;
    let search = v["recent"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "injection" && r["path"].as_str().unwrap_or("").starts_with("/api/search"))
        .cloned()
        .unwrap_or(Value::Null);
    rep.eq("集計 検索の攻撃らしい値は想定外にしない".into(), (search["status"].as_i64(), search["unexpected"].as_bool()), (Some(200), Some(false)));
    rep.eq("集計 想定外の応答は増えない".into(), v["unexpected"].as_i64(), Some(1));

    // 書き出し：種類<タブ>パス。パスの判定のものだけ。例は「IP × 種類」の1行ごとに1つ（同じ IP の /wp-login.php は /.env の行にまとまる）
    let out = env.command(&["security", "export"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    rep.eq("export 成功".into(), out.status.success(), true);
    for line in ["scan\t/.env", "traversal\t/uploads/..%2f..%2fetc%2fpasswd", "injection\t/api/search?q=%24%7Bjndi%3Aldap%3A%2F%2Fx%7D"] {
        rep.eq(format!("export {line}"), text.lines().any(|l| l == line), true);
    }
    rep.eq("export にほかの種類は出ない".into(), text.lines().all(|l| l.starts_with("scan\t") || l.starts_with("traversal\t") || l.starts_with("injection\t")), true);

    // 送り直し：書き出したものはすべて想定どおり（成功で終わる）
    let file = env.work.join("probes.txt");
    std::fs::write(&file, &text).unwrap();
    let out = env.command(&["security", "replay", &w.base, file.to_str().unwrap()]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    rep.eq("replay 書き出したもの".into(), (out.status.success(), stdout.contains("想定外 0")), (true, true));
    rep.eq("replay パスを正規化せずに送る".into(), stdout.lines().any(|l| l.ends_with(" /uploads/..%2f..%2fetc%2fpasswd") && !l.starts_with('⚠')), true);
    // 画面の経路（200）を種類なしで送ると想定外で、失敗で終わる
    std::fs::write(&file, "/.env\n/login\n").unwrap();
    let out = env.command(&["security", "replay", &w.base, file.to_str().unwrap()]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    rep.eq("replay 想定外".into(), (out.status.success(), stdout.contains("⚠ 200 /login"), stdout.contains("  404 /.env")), (false, true, true));
    // 送り先は手元だけ
    let out = env.command(&["security", "replay", "http://example.com", file.to_str().unwrap()]).output().unwrap();
    rep.eq("replay 手元以外は断る".into(), (out.status.success(), String::from_utf8_lossy(&out.stderr).contains("localhost")), (false, true));
}

async fn check_db_differences(env: &Env, w: &World, rep: &mut Report) {
    let admin = w.c(Role::Admin);
    let enc = |q: &str| url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>();

    // 検索：% _ \ は文字そのものとして当たる（SQLite には LIKE の既定のエスケープ文字が無い）
    let a = w.create(Role::Admin, "記号100%_\\テスト", Vis::Public, None, "page", json!([])).await;
    let b = w.create(Role::Admin, "記号100ab\\テスト", Vis::Public, None, "page", json!([])).await;
    let c = w.create(Role::Admin, "記号100abcテスト", Vis::Public, None, "page", json!([])).await;
    for (q, want) in [("記号100%", vec![a]), ("記号100_", vec![]), ("100%_", vec![a]), ("0%_\\", vec![a]), ("100ab\\", vec![b]), ("記号100", vec![a, b, c])] {
        let (st, v) = admin.get(&format!("/api/search?q={}", enc(q))).await;
        let mut got: Vec<i32> =
            v.as_array().map(|a| a.iter().map(|h| h["id"].as_i64().unwrap() as i32).collect()).unwrap_or_default();
        got.sort();
        rep.eq(format!("検索 {q}"), (st, got), (200, want));
    }

    // ユーザー名・グループ名は大文字・小文字を区別しない（MariaDB の _ci と同じ）
    let (st, _) = admin
        .req(Method::POST, "/api/users", Some(json!({ "username": "ALICE", "display_name": "x", "password": PASSWORD })))
        .await;
    rep.eq("大文字のユーザー名は同じ名前として断る".into(), st, 400);
    let res = reqwest::Client::new()
        .post(format!("{}/api/login", w.base))
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({ "username": "Alice", "password": PASSWORD }).to_string())
        .send()
        .await
        .unwrap();
    let st = res.status().as_u16();
    let v: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap_or_default();
    rep.eq("大文字でもログインできる".into(), (st, v["user"]["username"].as_str()), (200, Some("alice")));
    let (st, _) = admin.req(Method::POST, "/api/groups", Some(json!({ "name": "g" }))).await;
    rep.eq("小文字のグループ名は同じ名前として断る".into(), st, 400);

    // 長すぎる値はサーバーで断る（SQLite は varchar の長さを見ない）
    let long = |n: usize| "あ".repeat(n);
    for (what, path, body) in [
        ("タイトル", "/api/pages", json!({ "title": long(256) })),
        ("ユーザー名", "/api/users", json!({ "username": "a".repeat(65), "display_name": "x", "password": PASSWORD })),
        ("表示名", "/api/users", json!({ "username": "longname", "display_name": long(129), "password": PASSWORD })),
        ("グループ名", "/api/groups", json!({ "name": long(65) })),
    ] {
        let (st, _) = admin.req(Method::POST, path, Some(body)).await;
        rep.eq(format!("長すぎる{what}"), st, 400);
    }

    // アクセス解析・ログイン監視：期間の始まりより前は数えない。日付は閲覧している人のタイムゾーンで区切る
    let db = Database::connect(env.app_db_url()).await.unwrap();
    let old = chrono::Utc::now() - chrono::Duration::days(30);
    db.execute_raw(sea_orm::Statement::from_sql_and_values(
        db.get_database_backend(),
        "INSERT INTO login_attempts (username, kind, success, created_at) VALUES (?, 'password', ?, ?)",
        ["old-attempt".into(), false.into(), old.into()],
    ))
    .await
    .unwrap();
    let (st, _) = Client::new(&w.base)
        .req(Method::POST, "/api/login", Some(json!({ "username": "new-attempt", "password": "wrong-password" })))
        .await;
    rep.eq("ログインの失敗".into(), st, 400);
    let guest = Client::new(&w.base);
    let vid = "00000000-0000-0000-0000-000000000001";
    let (st, _) = guest
        .req(Method::POST, "/api/pageview", Some(json!({ "path": "/p/1", "visitor_id": vid, "session_id": vid })))
        .await;
    rep.eq("ページビューの記録".into(), st, 204);
    let today = (chrono::Utc::now() + chrono::Duration::minutes(540)).date_naive().to_string();
    let (st, v) = admin.get("/api/admin/logins?days=7&tz=540").await;
    let recent: Vec<&str> =
        v["recent_failures"].as_array().map(|a| a.iter().filter_map(|r| r["username"].as_str()).collect()).unwrap_or_default();
    rep.eq(
        "ログイン監視 期間の外・中".into(),
        (st, recent.contains(&"old-attempt"), recent.contains(&"new-attempt")),
        (200, false, true),
    );
    let day = v["daily_failures"].as_array().and_then(|a| a.iter().find(|d| d["date"] == today.as_str()).cloned());
    rep.eq("ログイン監視 今日の失敗".into(), day.is_some_and(|d| d["failures"].as_i64() >= Some(1)), true);
    let (st, v) = admin.get("/api/admin/access?days=7&tz=540").await;
    let day = v["daily"].as_array().and_then(|a| a.iter().find(|d| d["date"] == today.as_str()).cloned());
    rep.eq(
        "アクセス解析 今日のページビュー".into(),
        (st, day.is_some_and(|d| d["pageviews"].as_i64() >= Some(1))),
        (200, true),
    );
}

/// 掲示板のスレッドの返信を範囲ごとに（/replies）：見えない返信は総数・番号・範囲に入らない
async fn check_board_replies(w: &World, rep: &mut Report) {
    let guest = w.c(Role::Guest);
    let bd = w.create(Role::Admin, "掲示板（返信の範囲）", Vis::Public, None, "board", json!([])).await;
    let plain = w.create(Role::Admin, "ふつうのページ（返信の範囲）", Vis::Public, None, "page", json!([])).await;
    let body = |m: &str| World::content(m, None);
    let th = w.create(Role::Owner, "長いスレッド", Vis::Public, Some(bd), "page", body("rp0")).await;
    // a1 公開、a2 グループ（その下の a3 も見えるのはグループの人だけ）、a4 下書き（carol。その下の a5 も）、a6 は a1 への返信
    let a1 = w.create(Role::Owner, "", Vis::Public, Some(th), "page", body("rp1")).await;
    let a2 = w.create(Role::Insider, "", Vis::Group, Some(th), "page", body("rp2")).await;
    let a3 = w.create(Role::Owner, "", Vis::Public, Some(a2), "page", body("rp3")).await;
    let a4 = w.create(Role::Insider, "", Vis::Draft, Some(th), "page", body("rp4")).await;
    let a5 = w.create(Role::Insider, "", Vis::Public, Some(a4), "page", body("rp5")).await;
    let a6 = w.create(Role::Outsider, "", Vis::Public, Some(a1), "page", body("rp6")).await;
    let order = [a1, a2, a3, a4, a5, a6];
    let items = |v: &Value| -> Vec<(i32, i64)> {
        v["items"]
            .as_array()
            .map(|a| a.iter().map(|x| (x["id"].as_i64().unwrap() as i32, x["seq"].as_i64().unwrap())).collect())
            .unwrap_or_default()
    };
    for r in ROLES {
        let c = w.c(r);
        let group = matches!(r, Role::Insider | Role::Owner | Role::Admin);
        let drafts = matches!(r, Role::Insider | Role::Admin);
        let want: Vec<i32> = order
            .iter()
            .copied()
            .filter(|&i| {
                (i != a2 && i != a3 || group) && (i != a4 && i != a5 || drafts)
            })
            .collect();
        let (st, v) = c.get(&format!("/api/pages/{th}/replies")).await;
        rep.eq(format!("{r:?} 返信の範囲 取得"), st, 200);
        let got = items(&v);
        let want_seq: Vec<(i32, i64)> = want.iter().enumerate().map(|(i, &id)| (id, i as i64 + 1)).collect();
        rep.eq(format!("{r:?} 返信の範囲 見える返信と番号"), got, want_seq.clone());
        rep.eq(format!("{r:?} 返信の範囲 総数"), v["total"].as_i64(), Some(want.len() as i64));
        let seq_of = |id: i32| want_seq.iter().find(|x| x.0 == id).map(|x| x.1);
        let a6v = v["items"].as_array().unwrap().iter().find(|x| x["id"] == json!(a6)).cloned().unwrap_or_default();
        rep.eq(
            format!("{r:?} 返信の範囲 返信先"),
            (a6v["reply_to"].as_i64(), a6v["reply_to_id"].as_i64()),
            (seq_of(a1), Some(a1 as i64)),
        );
        // 最新の1件と、その前
        let (_, v) = c.get(&format!("/api/pages/{th}/replies?limit=1")).await;
        rep.eq(
            format!("{r:?} 返信の範囲 最新の1件"),
            (items(&v), v["has_before"].as_bool(), v["has_after"].as_bool()),
            (vec![*want_seq.last().unwrap()], Some(true), Some(false)),
        );
        let (_, v) = c.get(&format!("/api/pages/{th}/replies?before={a6}")).await;
        rep.eq(
            format!("{r:?} 返信の範囲 前の分"),
            items(&v),
            want_seq[..want_seq.len() - 1].to_vec(),
        );
        let (_, v) = c.get(&format!("/api/pages/{th}/replies?after={a1}&limit=1")).await;
        rep.eq(format!("{r:?} 返信の範囲 後の分"), (items(&v), v["has_before"].as_bool()), (vec![want_seq[1]], Some(true)));
        // 見えない返信を基準にはできない（中身も位置も返さない）
        if !group {
            for q in [format!("around={a2}"), format!("before={a3}"), format!("after={a2}")] {
                let (st, v) = c.get(&format!("/api/pages/{th}/replies?{q}")).await;
                rep.eq(format!("{r:?} 返信の範囲 見えない返信の位置 {q}"), (st, v.get("items").is_some()), (404, false));
            }
        }
    }
    // 開く位置：ゲストは境目のあとの最初の返信から（その前の2件を付けるが、前が無い）
    let (_, v) = guest.get(&format!("/api/pages/{th}/replies?seen=1&limit=1")).await;
    rep.eq("Guest 返信の範囲 NEW から".into(), (items(&v), v["has_before"].as_bool()), (vec![(a1, 1)], Some(false)));
    let (_, v) = guest.get(&format!("/api/pages/{th}/replies?seen=4000000000&limit=1")).await;
    rep.eq("Guest 返信の範囲 NEW が無ければ最新".into(), items(&v), vec![(a6, 2)]);
    // スレッドでないページ・指定の誤り
    for (what, id) in [("返信", a1), ("掲示板", bd), ("ふつうのページ", plain)] {
        let (st, _) = guest.get(&format!("/api/pages/{id}/replies")).await;
        rep.eq(format!("返信の範囲 {what}は 404"), st, 404);
    }
    let (st, _) = guest.get(&format!("/api/pages/{th}/replies?before={a1}&after={a1}")).await;
    rep.eq("返信の範囲 指定が2つ".into(), st, 400);
    // スレッドの画面の /thread は、返信を読まずにスレッドそのものだけ
    let (st, v) = guest.get(&format!("/api/pages/{th}/thread?replies=false")).await;
    rep.eq(
        "スレッドの画面 返信を読まない".into(),
        (st, v["replies"].as_array().map(Vec::len), v["timeline"]["id"].as_i64()),
        (200, Some(0), Some(bd as i64)),
    );
}

/// 子の BrikRS 用：/mcp を使わずに OAuth だけ（OAUTH_ENABLED）。信頼済みのクライアント（identity だけ）は同意画面を省き、
/// パスワードなしで本人として許可する。/mcp の資源のメタデータは出さない
async fn check_oauth_identity(env: &Env, rep: &mut Report) {
    let srv = env.serve_with(&[("MCP_ENABLED", "false"), ("OAUTH_ENABLED", "true"), ("PUBLIC_URL", "{base}")]).await;
    let base = srv.base.as_str();
    let guest = Client::new(base);
    let (st, meta) = guest.get("/.well-known/oauth-authorization-server").await;
    rep.eq("親 OAuth だけのメタデータ".into(), (st, meta["issuer"].as_str()), (200, Some(base)));
    let (st, _) = guest.get("/.well-known/oauth-protected-resource/mcp").await;
    rep.eq("親 /mcp が無効なら資源のメタデータは無い".into(), st, 404);

    let admin = Client::login(base, "admin").await;
    let owner = Client::login(base, "alice").await;
    let redirect = "http://localhost:9/auth/parent/callback";
    let (st, c) = admin
        .req(Method::POST, "/api/admin/oauth-clients", Some(json!({ "name": "子", "redirect_uris": [redirect], "max_scope": "identity", "trusted": true })))
        .await;
    rep.eq("親 信頼済みのクライアントの作成".into(), (st, c["trusted"].as_bool()), (200, Some(true)));
    let (cid, secret) = (c["client_id"].as_str().unwrap_or_default().to_string(), c["client_secret"].as_str().unwrap_or_default().to_string());
    let client = (cid.as_str(), secret.as_str());
    let (verifier, challenge) = pkce_pair();
    let q = format!(
        "response_type=code&client_id={cid}&redirect_uri={}&code_challenge={challenge}&code_challenge_method=S256&state=s9&scope=openid",
        urlencode(redirect)
    );
    let (st, info) = owner.get(&format!("/api/oauth/authorize?{q}")).await;
    rep.eq(
        "親 信頼済みの同意画面の情報".into(),
        (st, info["trusted"].as_bool(), info["scope"].as_str(), info["scopes"].as_array().map(Vec::len)),
        (200, Some(true), Some("identity"), Some(1)),
    );
    // resource に /mcp は指定できない（/mcp が無効）
    let (_, v) = owner.get(&format!("/api/oauth/authorize?{q}&resource={}", urlencode(&format!("{base}/mcp")))).await;
    rep.eq("親 /mcp が無効なら resource に /mcp は不可".into(), v["redirect"].as_str().and_then(|u| query_of(u, "error")), Some("invalid_target".into()));
    let params: Value = reqwest::Url::parse(&format!("http://x/?{q}"))
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let (_, me) = owner.get("/api/me").await;
    let owner_id = me["user"]["id"].as_i64().unwrap_or_default();
    let (_, me) = admin.get("/api/me").await;
    let admin_id = me["user"]["id"].as_i64().unwrap_or_default();
    let (st, _) = approve_np(&owner, &params, owner_id, "read").await;
    rep.eq("親 信頼済みで identity より広い権限".into(), st, 400);
    let (st, _) = approve_np(&admin, &params, owner_id, "identity").await;
    rep.eq("親 信頼済みで他の人として".into(), st, 403);
    let mut no_csrf = Client::login(base, "alice").await;
    no_csrf.csrf = None;
    let (st, _) = approve_np(&no_csrf, &params, owner_id, "identity").await;
    rep.eq("親 信頼済みでも CSRF トークンは要る".into(), st, 403);
    // パスワードなしで許可でき、管理者かどうかが分かる
    for (who, c, id, admin_flag) in [("alice", &owner, owner_id, false), ("admin", &admin, admin_id, true)] {
        let (st, v) = approve_np(c, &params, id, "identity").await;
        let url = v["redirect"].as_str().unwrap_or_default().to_string();
        rep.eq(format!("親 信頼済みの許可（{who}）"), (st, url.starts_with(redirect), query_of(&url, "state")), (200, true, Some("s9".into())));
        let (st, t) = oauth_token(
            base,
            client,
            &[("grant_type", "authorization_code"), ("code", &query_of(&url, "code").unwrap_or_default()), ("redirect_uri", redirect), ("code_verifier", &verifier)],
        )
        .await;
        rep.eq(format!("親 信頼済みのトークン（{who}）"), (st, t["scope"].as_str()), (200, Some("identity")));
        let tok = Client::token(base, t["access_token"].as_str().unwrap_or_default());
        let (st, me) = tok.get("/api/v1/me").await;
        rep.eq(format!("親 identity の /api/v1/me（{who}）"), (st, me["username"].as_str(), me["is_admin"].as_bool()), (200, Some(who), Some(admin_flag)));
        let (st, _) = tok.get("/api/v1/pages").await;
        rep.eq(format!("親 identity でページ（{who}）"), st, 403);
        // リフレッシュしても identity のまま
        let (st, t2) = oauth_token(base, client, &[("grant_type", "refresh_token"), ("refresh_token", t["refresh_token"].as_str().unwrap_or_default())]).await;
        rep.eq(format!("親 identity のリフレッシュ（{who}）"), (st, t2["scope"].as_str()), (200, Some("identity")));
    }
    // 信頼済みを外すと、今までどおりパスワードが要る
    let cdb = c["id"].as_i64().unwrap_or_default();
    admin
        .ok(Method::PUT, &format!("/api/admin/oauth-clients/{cdb}"), json!({ "name": "子", "redirect_uris": [redirect], "max_scope": "identity", "trusted": false }))
        .await;
    let (st, _) = approve_np(&owner, &params, owner_id, "identity").await;
    rep.eq("親 信頼済みを外したらパスワードが要る".into(), st, 400);
}

/// パスワードを付けない同意（信頼済みのクライアント）
async fn approve_np(c: &Client, params: &Value, user_id: i64, scope: &str) -> (u16, Value) {
    let mut body = params.clone();
    body["grant_scope"] = json!(scope);
    body["user_id"] = json!(user_id);
    c.req(Method::POST, "/api/oauth/approve", Some(body)).await
}

// ---------- 子の BrikRS：親の管理者でログイン（ROADMAP 7-2） ----------

/// リダイレクトを追わない HTTP クライアント（親・子の間の流れを1歩ずつ見る）
fn no_redirect() -> reqwest::Client {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

/// Set-Cookie の「名前=値」
fn set_cookie(res: &reqwest::Response, name: &str) -> Option<String> {
    res.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok()?.split(';').next().map(str::to_string))
        .find(|c| c.starts_with(&format!("{name}=")) && c.len() > name.len() + 1)
}

/// 子の「親の管理者でログイン」を、親にログインしている who で通す。（最後の移り先、子のセッションの Cookie）
async fn parent_login(child: &str, parent_who: &Client, parent_id: i64, next: &str) -> (String, Option<String>) {
    let http = no_redirect();
    let res = http.get(format!("{child}/auth/parent/login?next={}", urlencode(next))).send().await.unwrap();
    let state_cookie = set_cookie(&res, "brikrs_parent_state").unwrap_or_default();
    let to = res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let query = to.split_once('?').map(|(_, q)| q.to_string()).unwrap_or_default();
    // 親の同意画面（信頼済みなので、画面はそのまま approve を送る）
    let (_, info) = parent_who.get(&format!("/api/oauth/authorize?{query}")).await;
    assert_eq!(info["trusted"], json!(true), "信頼済みのクライアント: {info}");
    let params: Value = reqwest::Url::parse(&format!("http://x/?{query}"))
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let (_, v) = approve_np(parent_who, &params, parent_id, "identity").await;
    let back = v["redirect"].as_str().unwrap_or_default().to_string();
    let res = http.get(&back).header(header::COOKIE, &state_cookie).send().await.unwrap();
    let loc = res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    (loc, set_cookie(&res, "brikrs_session"))
}

/// 子のセッションの Cookie で /api/me
async fn child_me(child: &str, cookie: &Option<String>) -> Value {
    let mut rq = reqwest::Client::new().get(format!("{child}/api/me"));
    if let Some(c) = cookie {
        rq = rq.header(header::COOKIE, c);
    }
    serde_json::from_str(&rq.send().await.unwrap().text().await.unwrap_or_default()).unwrap_or_default()
}

async fn check_parent_login(env: &Env, rep: &mut Report) {
    // 親：OAuth だけ（/mcp なし）
    let parent = env.serve_with(&[("MCP_ENABLED", "false"), ("OAUTH_ENABLED", "true"), ("PUBLIC_URL", "{base}")]).await;
    let pbase = parent.base.as_str();
    let padmin = Client::login(pbase, "admin").await;
    let (_, c) = padmin
        .req(Method::POST, "/api/admin/oauth-clients", Some(json!({ "name": "子のサイト", "redirect_uris": ["http://localhost:9/x"], "max_scope": "identity", "trusted": true })))
        .await;
    let (cid, secret, cdb) = (
        c["client_id"].as_str().unwrap_or_default().to_string(),
        c["client_secret"].as_str().unwrap_or_default().to_string(),
        c["id"].as_i64().unwrap_or_default(),
    );
    // 子：別のデータベース。子だけの管理者 admin がいる（親の admin とは名前がぶつかる）
    let child_env = Env { db_url: env.db_url.clone(), db_name: format!("{}_child", env.db_name), work: env.work.join("child") };
    std::fs::create_dir_all(child_env.work.join("static")).unwrap();
    std::fs::copy(env.work.join("static/index.html"), child_env.work.join("static/index.html")).unwrap();
    child_env.create_another_db().await;
    child_env.create_admin();
    let child = child_env
        .serve_with(&[
            ("PUBLIC_URL", "{base}"),
            ("PARENT_URL", pbase),
            ("PARENT_CLIENT_ID", &cid),
            ("PARENT_CLIENT_SECRET", &secret),
            ("PARENT_CHECK_SECS", "1"),
        ])
        .await;
    let cbase = child.base.as_str();
    padmin
        .ok(
            Method::PUT,
            &format!("/api/admin/oauth-clients/{cdb}"),
            json!({ "name": "子のサイト", "redirect_uris": [format!("{cbase}/auth/parent/callback")], "max_scope": "identity", "trusted": true }),
        )
        .await;

    let (_, site) = Client::new(cbase).get("/api/site").await;
    rep.eq("子 ログイン画面に親のボタン".into(), site["parent_login"]["url"].as_str(), Some(pbase));
    let (_, site) = Client::new(pbase).get("/api/site").await;
    rep.eq("親 自分には親のボタンが無い".into(), site["parent_login"].is_null(), true);

    // 親の管理者：子の管理者として入れる（子に同じ名前のユーザーがいるので、名前を変えて作る）
    let (_, me) = padmin.get("/api/me").await;
    let padmin_id = me["user"]["id"].as_i64().unwrap_or_default();
    let (loc, cookie) = parent_login(cbase, &padmin, padmin_id, "/admin").await;
    rep.eq("子 親の管理者でログインして元の画面へ".into(), (loc.as_str(), cookie.is_some()), ("/admin", true));
    let me = child_me(cbase, &cookie).await;
    rep.eq(
        "子 親から来た管理者".into(),
        (me["user"]["username"].as_str(), me["user"]["is_admin"].as_bool(), me["user"]["from_parent"].as_bool()),
        (Some("admin-parent"), Some(true), Some(true)),
    );
    let child_user_id = me["user"]["id"].as_i64().unwrap_or_default();
    // 子では表示名・パスワードを変えられない、パスワードではログインできない
    let mut cu = Client::new(cbase);
    cu.cookie = cookie.clone();
    cu.csrf = me["csrf_token"].as_str().map(str::to_string);
    let (st, _) = cu.req(Method::PUT, "/api/me/display-name", Some(json!({ "display_name": "x" }))).await;
    rep.eq("子 親から来た人の表示名の変更".into(), st, 400);
    let (st, _) = Client::new(cbase).req(Method::POST, "/api/login", Some(json!({ "username": "admin-parent", "password": "" }))).await;
    rep.eq("子 親から来た人のパスワードでのログイン".into(), st, 400);
    // パスワードの要る操作（トークンの作成・2段階認証）もできない
    let (st, v) = cu.req(Method::POST, "/api/me/tokens", Some(json!({ "name": "x", "scope": "read", "password": "" }))).await;
    rep.eq("子 親から来た人のトークンの作成".into(), (st, v["error"].as_str().is_some_and(|e| e.contains("親のサイト"))), (400, true));
    let (st, _) = cu.req(Method::POST, "/api/me/totp/setup", Some(json!({ "password": "" }))).await;
    rep.eq("子 親から来た人の2段階認証".into(), st, 400);
    // 子だけの管理者は、親から来た人の権限を変えられない（削除はできる）
    let cadmin = Client::login(cbase, "admin").await;
    let (st, _) = cadmin.req(Method::PUT, &format!("/api/users/{child_user_id}"), Some(json!({ "is_admin": false }))).await;
    rep.eq("子 子の管理者が親から来た人の権限を外す".into(), st, 400);
    let (_, users) = cadmin.get("/api/users").await;
    let row = users.as_array().into_iter().flatten().find(|u| u["id"].as_i64() == Some(child_user_id)).cloned().unwrap_or_default();
    rep.eq("子 ユーザー一覧に親の印".into(), (row["from_parent"].as_bool(), row["api_only"].as_bool()), (Some(true), Some(false)));
    // 設定を保存したときの応答にも親のボタンが残る（画面はその値で描き直す）
    let (_, site) = cadmin.get("/api/site").await;
    let saved = cadmin.ok(Method::PUT, "/api/site", site).await;
    rep.eq("子 設定の保存後も親のボタン".into(), saved["parent_login"]["url"].as_str(), Some(pbase));

    // もう一度ログインしても同じユーザー。親ではトークンが1つだけ残る（前のものは失効）
    let (_, cookie2) = parent_login(cbase, &padmin, padmin_id, "/").await;
    let me2 = child_me(cbase, &cookie2).await;
    rep.eq("子 2回目のログインも同じユーザー".into(), me2["user"]["id"].as_i64(), Some(child_user_id));
    let (_, list) = padmin.get("/api/me/tokens").await;
    let live = list.as_array().into_iter().flatten().filter(|t| t["name"] == "OAuth：子のサイト" && t["revoked_at"].is_null()).count();
    rep.eq("親 信頼済みのクライアントのトークンは最新の1つ".into(), live, 1);

    // 親の管理者でない人は入れない
    let alice = Client::login(pbase, "alice").await;
    let (_, me) = alice.get("/api/me").await;
    let (loc, cookie) = parent_login(cbase, &alice, me["user"]["id"].as_i64().unwrap_or_default(), "/").await;
    rep.eq("子 親の管理者でない人".into(), (loc.as_str(), cookie.is_some()), ("/login?parent_error=not_admin", false));

    // state が合わなければ断る（Cookie なしで戻り先を開く）
    let res = no_redirect().get(format!("{cbase}/auth/parent/callback?code=x&state=y")).send().await.unwrap();
    rep.eq(
        "子 state の無い戻り".into(),
        res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string),
        Some("/login?parent_error=state".into()),
    );

    // 親で管理者を外すと、確かめ直し（1秒ごと）で子のセッションが消える
    let (_, boss) = padmin
        .req(Method::POST, "/api/users", Some(json!({ "username": "boss", "display_name": "ボス", "password": PASSWORD, "is_admin": true })))
        .await;
    let boss_id = boss["id"].as_i64().unwrap_or_default();
    let pboss = Client::login(pbase, "boss").await;
    let (_, bcookie) = parent_login(cbase, &pboss, boss_id, "/").await;
    let me = child_me(cbase, &bcookie).await;
    rep.eq("子 boss が親の管理者で入る".into(), (me["user"]["username"].as_str(), me["user"]["display_name"].as_str()), (Some("boss"), Some("ボス")));
    padmin.ok(Method::PUT, &format!("/api/users/{boss_id}"), json!({ "is_admin": false })).await;
    let mut gone = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if child_me(cbase, &bcookie).await["user"].is_null() {
            gone = true;
            break;
        }
    }
    rep.eq("子 親で管理者を外すとセッションが消える".into(), gone, true);
    let (_, users) = cadmin.get("/api/users").await;
    let b = users.as_array().into_iter().flatten().find(|u| u["username"] == "boss").cloned().unwrap_or_default();
    rep.eq("子 外された人は子でも管理者でない".into(), b["is_admin"].as_bool(), Some(false));
    // 親の表示名の変更は、確かめ直しで写る
    padmin.ok(Method::PUT, &format!("/api/users/{padmin_id}"), json!({ "display_name": "親の管理人" })).await;
    let mut synced = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if child_me(cbase, &cookie2).await["user"]["display_name"] == "親の管理人" {
            synced = true;
            break;
        }
    }
    rep.eq("子 親の表示名の変更が写る".into(), synced, true);

    drop(child);
    drop(parent);
    child_env.drop_database().await;
}
