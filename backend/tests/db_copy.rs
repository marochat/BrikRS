//! `brikrs db copy` の確認：すべての表に行がある DB を写し、中身が同じかを比べる。
//!
//! ```sh
//! cargo test --test db_copy -- --ignored db_copy_sqlite     # SQLite → SQLite（Docker は要らない）
//! docker compose -f compose.dev.yml up -d                   # リポジトリの最上位で
//! cargo test --test db_copy -- --ignored                    # SQLite → MariaDB → SQLite も（backend/ で）
//! ```
//!
//! MariaDB の管理者の接続先は `BRIKRS_TEST_DB_URL`（既定は compose.dev.yml の root）。

use std::{
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use chrono::{DateTime, Utc};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, Statement, Value};

const DEFAULT_DB_URL: &str = "mysql://root:devroot@127.0.0.1:3307";

const TABLES: [&str; 20] = [
    "users",
    "oauth_clients",
    "user_groups",
    "pages",
    "sessions",
    "page_revisions",
    "uploads",
    "page_links",
    "access_logs",
    "login_attempts",
    "site_settings",
    "block_snippets",
    "comments",
    "reactions",
    "user_group_members",
    "page_groups",
    "api_tokens",
    "user_avatars",
    "timeline_reads",
    "security_events",
];

fn brikrs(work: &Path, url: &str, args: &[&str], stdin: Option<&str>) -> Output {
    use std::io::Write;
    let mut c = Command::new(env!("CARGO_BIN_EXE_brikrs"))
        .current_dir(work)
        .args(args)
        .env("DATABASE_URL", url)
        .env("UPLOAD_DIR", work.join("uploads"))
        .env("RUST_LOG", "warn")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("brikrs");
    let mut input = c.stdin.take().unwrap();
    if let Some(s) = stdin {
        input.write_all(s.as_bytes()).unwrap();
    }
    drop(input);
    c.wait_with_output().unwrap()
}

fn ok(o: Output, what: &str) -> String {
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success(), "{what}: {}\n{out}", String::from_utf8_lossy(&o.stderr));
    out
}

fn sqlite_url(work: &Path, name: &str) -> String {
    format!("sqlite://{}?mode=rwc", work.join(name).display())
}

async fn exec(db: &DatabaseConnection, sql: &str, values: Vec<Value>) {
    db.execute_raw(Statement::from_sql_and_values(db.get_database_backend(), sql, values))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn one_i64(db: &DatabaseConnection, sql: &str) -> i64 {
    let r = db.query_one_raw(Statement::from_string(db.get_database_backend(), sql.to_string())).await.unwrap().unwrap();
    r.try_get_by_index::<i64>(0).unwrap()
}

/// 写し元：サンプルページ・管理者に加えて、すべての表に行を入れる。
/// 親の id が子より大きいページと、削除して欠けた id も作る。消した id を返す
async fn fill_source(work: &Path, url: &str) -> i64 {
    ok(brikrs(work, url, &["create-user", "admin", "--admin"], Some("db-copy-password\n")), "create-user");
    ok(brikrs(work, url, &["seed"], None), "seed");
    let db = Database::connect(url).await.unwrap();
    let now = || Value::from(Utc::now());
    let s = |v: &str| Value::from(v.to_string());
    exec(&db, "INSERT INTO sessions (id, user_id, csrf_token, expires_at, created_at) VALUES (?, 1, ?, ?, ?)", vec![s(&"a".repeat(64)), s(&"b".repeat(64)), now(), now()]).await;
    exec(&db, "INSERT INTO page_revisions (page_id, title, icon, content, started_at, updated_at) VALUES (1, 'r', '', '[]', ?, ?)", vec![now(), now()]).await;
    exec(&db, "INSERT INTO page_links (from_page_id, to_page_id) VALUES (1, 99999)", vec![]).await;
    exec(&db, "INSERT INTO access_logs (path, visitor_id, session_id, created_at) VALUES ('/p/1', ?, ?, ?)", vec![s(&"0".repeat(36)), s(&"1".repeat(36)), now()]).await;
    exec(&db, "INSERT INTO security_events (ip, kind, sample_path, status, hits, first_at, last_at) VALUES ('192.0.2.1', 'scan', '/.env', 404, 3, ?, ?)", vec![now(), now()]).await;
    exec(&db, "INSERT INTO login_attempts (username, kind, success, created_at) VALUES ('admin', 'password', ?, ?)", vec![true.into(), now()]).await;
    exec(&db, "INSERT INTO block_snippets (name, content, created_at, updated_at) VALUES ('スニペット', '[]', ?, ?)", vec![now(), now()]).await;
    exec(&db, "INSERT INTO comments (page_id, author_name, body, status, created_at) VALUES (7, 'ゲスト', '本文', 'approved', ?)", vec![now()]).await;
    exec(&db, "INSERT INTO reactions (page_id, kind, visitor_hash, created_at) VALUES (7, 'like', ?, ?)", vec![s(&"c".repeat(64)), now()]).await;
    exec(&db, "INSERT INTO user_groups (name, created_at) VALUES ('G', ?)", vec![now()]).await;
    exec(&db, "INSERT INTO user_group_members (group_id, user_id) VALUES (1, 1)", vec![]).await;
    exec(&db, "INSERT INTO page_groups (page_id, group_id) VALUES (2, 1)", vec![]).await;
    exec(&db, "INSERT INTO oauth_clients (client_id, secret_hash, name, redirect_uris, max_scope, created_at) VALUES ('cid', ?, 'c', 'https://x.example/cb', 'read', ?)", vec![s(&"d".repeat(64)), now()]).await;
    exec(&db, "INSERT INTO api_tokens (user_id, name, token_hash, scope, created_at, oauth_client_id) VALUES (1, 't', ?, 'read', ?, 1)", vec![s(&"e".repeat(64)), now()]).await;
    exec(&db, "INSERT INTO user_avatars (user_id, data, updated_at) VALUES (1, 'data:image/jpeg;base64,AA==', ?)", vec![now()]).await;
    exec(&db, "INSERT INTO timeline_reads (user_id, page_id, seen_at) VALUES (1, 6, ?)", vec![now()]).await;
    // ページを足して、写すときに INSERT が複数に分かれるようにする（dbcopy.rs の BATCH_ROWS は 200）。
    // SQLite は外部キーを文の終わりで検査するので、親子が同じ文に入ると、検査を止めなくても通ってしまう
    for i in 0..250 {
        exec(&db, "INSERT INTO pages (title, content, created_at, updated_at) VALUES (?, '[]', ?, ?)", vec![s(&format!("足したページ {i}")), now(), now()]).await;
    }
    // 古いページを、後から作ったページの下へ（親の id が子より大きい）
    let newest = one_i64(&db, "SELECT MAX(id) FROM pages").await;
    exec(&db, "UPDATE pages SET parent_id = ? WHERE id = 1", vec![newest.into()]).await;
    // 作って消したページ（その id は使い回さない）
    exec(&db, "INSERT INTO pages (title, content, created_at, updated_at) VALUES ('消すページ', '[]', ?, ?)", vec![now(), now()]).await;
    let gone = one_i64(&db, "SELECT MAX(id) FROM pages").await;
    exec(&db, "DELETE FROM pages WHERE id = ?", vec![gone.into()]).await;
    for t in TABLES {
        assert!(one_i64(&db, &format!("SELECT COUNT(*) FROM {t}")).await > 0, "写し元の {t} が空");
    }
    gone
}

/// 比べるための中身：ページ（id・親・タイトル・本文・作成日時（秒まで）・下書き）と、表ごとの行数
async fn snapshot(url: &str) -> (Vec<(i32, Option<i32>, String, String, i64, bool)>, Vec<i64>) {
    let db = Database::connect(url).await.unwrap();
    let rows = db
        .query_all_raw(Statement::from_string(
            db.get_database_backend(),
            "SELECT id, parent_id, title, content, created_at, is_draft FROM pages ORDER BY id".to_string(),
        ))
        .await
        .unwrap();
    let pages = rows
        .iter()
        .map(|r| {
            (
                r.try_get::<i32>("", "id").unwrap(),
                r.try_get::<Option<i32>>("", "parent_id").unwrap(),
                r.try_get::<String>("", "title").unwrap(),
                r.try_get::<String>("", "content").unwrap(),
                r.try_get::<DateTime<Utc>>("", "created_at").unwrap().timestamp(),
                r.try_get::<bool>("", "is_draft").unwrap(),
            )
        })
        .collect();
    let mut counts = vec![];
    for t in TABLES {
        counts.push(one_i64(&db, &format!("SELECT COUNT(*) FROM {t}")).await);
    }
    (pages, counts)
}

/// 写したあと：新しいページの id が、消した id より大きい。ログインに使うユーザーがいる
async fn check_after(work: &Path, url: &str, gone: i64) {
    let db = Database::connect(url).await.unwrap();
    exec(&db, "INSERT INTO pages (title, content, created_at, updated_at) VALUES ('写したあと', '[]', ?, ?)", vec![Utc::now().into(), Utc::now().into()]).await;
    let id = one_i64(&db, "SELECT MAX(id) FROM pages").await;
    assert!(id > gone, "消した id {gone} が使い回された（新しいページ {id}）");
    exec(&db, "DELETE FROM pages WHERE id = ?", vec![id.into()]).await;
    let out = ok(brikrs(work, url, &["page", "list"], None), "page list");
    assert!(out.contains("BrikRS へようこそ"), "{out}");
}

fn work_dir(tag: &str) -> PathBuf {
    let w = std::env::temp_dir().join(format!("brikrs-db-copy-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&w);
    std::fs::create_dir_all(w.join("uploads")).unwrap();
    w
}

#[tokio::test]
#[ignore = "サーバーの実行ファイルを使う（cargo test --test db_copy -- --ignored db_copy_sqlite）"]
async fn db_copy_sqlite() {
    let work = work_dir("sqlite");
    let (a, b) = (sqlite_url(&work, "a.db"), sqlite_url(&work, "b.db"));
    let gone = fill_source(&work, &a).await;
    let out = ok(brikrs(&work, &a, &["db", "copy", "--to", &b], None), "db copy");
    assert!(out.contains("20 の表を写しました"), "{out}");
    assert_eq!(snapshot(&a).await, snapshot(&b).await);
    // 空でない写し先は断る
    let again = brikrs(&work, &a, &["db", "copy", "--to", &b], None);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("空ではありません"));
    check_after(&work, &b, gone).await;
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test]
#[ignore = "MariaDB が要る（cargo test --test db_copy -- --ignored）"]
async fn db_copy_mariadb() {
    let work = work_dir("mariadb");
    let admin_url = std::env::var("BRIKRS_TEST_DB_URL").unwrap_or_else(|_| DEFAULT_DB_URL.into());
    let name = format!("brikrs_copy_{}", std::process::id());
    let admin = Database::connect(admin_url.as_str()).await.unwrap_or_else(|e| panic!("MariaDB（{admin_url}）につながりません: {e}"));
    admin.execute_unprepared(&format!("DROP DATABASE IF EXISTS `{name}`")).await.unwrap();
    admin
        .execute_unprepared(&format!("CREATE DATABASE `{name}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci"))
        .await
        .unwrap();
    let my = format!("{admin_url}/{name}");
    let (a, c) = (sqlite_url(&work, "a.db"), sqlite_url(&work, "c.db"));

    let gone = fill_source(&work, &a).await;
    // SQLite → MariaDB → SQLite（--from を省いて DATABASE_URL から）
    ok(brikrs(&work, &a, &["db", "copy", "--to", &my], None), "SQLite → MariaDB");
    ok(brikrs(&work, &my, &["db", "copy", "--to", &c], None), "MariaDB → SQLite");
    let original = snapshot(&a).await;
    assert_eq!(snapshot(&my).await, original, "MariaDB");
    assert_eq!(snapshot(&c).await, original, "往復した SQLite");
    check_after(&work, &my, gone).await;
    check_after(&work, &c, gone).await;

    admin.execute_unprepared(&format!("DROP DATABASE IF EXISTS `{name}`")).await.unwrap();
    let _ = std::fs::remove_dir_all(&work);
}
