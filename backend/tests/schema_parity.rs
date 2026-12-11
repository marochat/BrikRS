//! MariaDB のマイグレーション（22本＋その後）と、SQLite のベースライン（＋その後）で、できるスキーマが同じかを比べる。
//!
//! 比べるもの：表、列（型の種類・長さ・NULL の可否・既定値）、主キー、一意、名前の付いた索引（idx_*）、外部キー。
//! 比べないもの：sea-orm-migration の管理表（seaql_migrations）、照合順序（SQLite はユーザー名・グループ名だけ COLLATE NOCASE で MariaDB の _ci に合わせている）、
//! MariaDB が外部キーのために自動で作る索引。
//!
//! MariaDB が要るので、ふだんの `cargo test` では走らない：
//!
//! ```sh
//! docker compose -f compose.dev.yml up -d                 # リポジトリの最上位で
//! cargo test --test schema_parity -- --ignored            # backend/ で
//! ```
//!
//! MariaDB の管理者の接続先は `BRIKRS_TEST_DB_URL`（既定は compose.dev.yml の root）。

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Command,
};

use sea_orm::{ConnectionTrait, Database, DatabaseConnection, QueryResult, Statement};

const DEFAULT_DB_URL: &str = "mysql://root:devroot@127.0.0.1:3307";

/// 列：（型の種類, 長さ, NULL 可, 既定値）
type Column = (String, Option<i64>, bool, Option<String>);

#[derive(Default, Debug, PartialEq)]
struct Schema {
    columns: BTreeMap<(String, String), Column>,
    primary_keys: BTreeMap<String, Vec<String>>,
    /// 主キー以外の一意（表, 列の並び）
    uniques: BTreeSet<(String, Vec<String>)>,
    /// 名前 → (表, 列の並び)
    indexes: BTreeMap<String, (String, Vec<String>)>,
    /// (表, 列, 参照先の表, 参照先の列, ON DELETE)
    foreign_keys: BTreeSet<(String, String, String, String, String)>,
}

impl Schema {
    fn without(mut self, table: &str) -> Self {
        self.columns.retain(|(t, _), _| t != table);
        self.primary_keys.remove(table);
        self.uniques.retain(|(t, _)| t != table);
        self.indexes.retain(|_, (t, _)| t != table);
        self.foreign_keys.retain(|(t, ..)| t != table);
        self
    }
}

fn migrate(work: &Path, url: &str) {
    let st = Command::new(env!("CARGO_BIN_EXE_brikrs"))
        .current_dir(work)
        .arg("migrate")
        .env("DATABASE_URL", url)
        .env("RUST_LOG", "warn")
        .status()
        .expect("brikrs migrate");
    assert!(st.success(), "{url} のマイグレーション");
}

async fn rows(db: &DatabaseConnection, sql: &str) -> Vec<QueryResult> {
    db.query_all_raw(Statement::from_string(db.get_database_backend(), sql.to_string()))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

fn s(r: &QueryResult, col: &str) -> String {
    r.try_get::<String>("", col).unwrap_or_else(|e| panic!("{col}: {e}"))
}

fn opt_s(r: &QueryResult, col: &str) -> Option<String> {
    r.try_get::<Option<String>>("", col).unwrap_or_else(|e| panic!("{col}: {e}"))
}

fn i(r: &QueryResult, col: &str) -> i64 {
    r.try_get::<i64>("", col).unwrap_or_else(|e| panic!("{col}: {e}"))
}

/// 型の名前を種類にまとめる（MariaDB の BOOLEAN は tinyint、SQLite の INTEGER は 64bit など、名前が違うため）
fn kind(ty: &str) -> String {
    let t = ty.to_ascii_lowercase();
    let base = t.split('(').next().unwrap_or_default().trim();
    match base {
        "tinyint" | "boolean" | "bool" => "bool",
        "int" | "integer" | "bigint" | "smallint" => "int",
        "varchar" | "char" => "string",
        "text" | "longtext" | "mediumtext" => "text",
        "datetime" | "timestamp" | "datetime_text" => "datetime",
        other => panic!("知らない型 {other}"),
    }
    .to_string()
}

/// 既定値をそろえる（MariaDB は 'page'・0、SQLite は 'page'・FALSE のように書く。NULL は無しと同じ）
fn default(v: Option<String>) -> Option<String> {
    let v = v?;
    let v = v.trim_matches('\'').to_string();
    match v.as_str() {
        "NULL" => None,
        "FALSE" | "false" => Some("0".into()),
        "TRUE" | "true" => Some("1".into()),
        _ => Some(v),
    }
}

async fn mysql_schema(db: &DatabaseConnection, name: &str) -> Schema {
    let mut sc = Schema::default();
    for r in rows(
        db,
        &format!(
            "SELECT TABLE_NAME AS t, COLUMN_NAME AS c, DATA_TYPE AS ty, CAST(CHARACTER_MAXIMUM_LENGTH AS SIGNED) AS len,
                    IS_NULLABLE AS n, COLUMN_DEFAULT AS d
             FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = '{name}'"
        ),
    )
    .await
    {
        let k = kind(&s(&r, "ty"));
        let len = if k == "string" { r.try_get::<Option<i64>>("", "len").unwrap() } else { None };
        sc.columns.insert((s(&r, "t"), s(&r, "c")), (k, len, s(&r, "n") == "YES", default(opt_s(&r, "d"))));
    }
    let mut idx: BTreeMap<(String, String), (bool, Vec<String>)> = BTreeMap::new();
    for r in rows(
        db,
        &format!(
            "SELECT TABLE_NAME AS t, INDEX_NAME AS i, COLUMN_NAME AS c, CAST(NON_UNIQUE AS SIGNED) AS nu
             FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = '{name}' ORDER BY TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX"
        ),
    )
    .await
    {
        let e = idx.entry((s(&r, "t"), s(&r, "i"))).or_insert((i(&r, "nu") == 0, vec![]));
        e.1.push(s(&r, "c"));
    }
    for ((t, i), (unique, cols)) in idx {
        if i == "PRIMARY" {
            sc.primary_keys.insert(t, cols);
        } else if unique {
            sc.uniques.insert((t, cols));
        } else if i.starts_with("idx_") {
            sc.indexes.insert(i, (t, cols));
        }
    }
    for r in rows(
        db,
        &format!(
            "SELECT k.TABLE_NAME AS t, k.COLUMN_NAME AS c, k.REFERENCED_TABLE_NAME AS rt, k.REFERENCED_COLUMN_NAME AS rc,
                    r.DELETE_RULE AS d
             FROM information_schema.KEY_COLUMN_USAGE k
             JOIN information_schema.REFERENTIAL_CONSTRAINTS r
               ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME
             WHERE k.TABLE_SCHEMA = '{name}' AND k.REFERENCED_TABLE_NAME IS NOT NULL"
        ),
    )
    .await
    {
        sc.foreign_keys.insert((s(&r, "t"), s(&r, "c"), s(&r, "rt"), s(&r, "rc"), s(&r, "d")));
    }
    sc
}

async fn sqlite_schema(db: &DatabaseConnection) -> Schema {
    let mut sc = Schema::default();
    let tables: Vec<String> = rows(db, "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .await
        .iter()
        .map(|r| s(r, "name"))
        .collect();
    for t in tables {
        let mut pk: Vec<(i64, String)> = vec![];
        for r in rows(db, &format!("SELECT name, type, \"notnull\" AS nn, dflt_value AS d, pk FROM pragma_table_info('{t}')")).await {
            let ty = s(&r, "type");
            let k = kind(&ty);
            let len = if k == "string" {
                ty.split_once('(').and_then(|(_, l)| l.trim_end_matches(')').parse().ok())
            } else {
                None
            };
            let name = s(&r, "name");
            if i(&r, "pk") > 0 {
                pk.push((i(&r, "pk"), name.clone()));
            }
            sc.columns.insert((t.clone(), name), (k, len, i(&r, "nn") == 0, default(opt_s(&r, "d"))));
        }
        pk.sort();
        if !pk.is_empty() {
            sc.primary_keys.insert(t.clone(), pk.into_iter().map(|(_, c)| c).collect());
        }
        for r in rows(db, &format!("SELECT name, \"unique\" AS u, origin FROM pragma_index_list('{t}')")).await {
            let name = s(&r, "name");
            let cols: Vec<String> = rows(db, &format!("SELECT name FROM pragma_index_info('{name}') ORDER BY seqno"))
                .await
                .iter()
                .map(|r| s(r, "name"))
                .collect();
            match s(&r, "origin").as_str() {
                "pk" => {}
                _ if i(&r, "u") == 1 => {
                    sc.uniques.insert((t.clone(), cols));
                }
                _ => {
                    sc.indexes.insert(name, (t.clone(), cols));
                }
            }
        }
        for r in rows(db, &format!("SELECT \"from\" AS c, \"table\" AS rt, \"to\" AS rc, on_delete AS d FROM pragma_foreign_key_list('{t}')")).await {
            sc.foreign_keys.insert((t.clone(), s(&r, "c"), s(&r, "rt"), s(&r, "rc"), s(&r, "d")));
        }
    }
    sc
}

/// 違いを1行ずつ
fn diff<K: Ord + std::fmt::Debug, V: PartialEq + std::fmt::Debug>(
    what: &str,
    a: &BTreeMap<K, V>,
    b: &BTreeMap<K, V>,
    out: &mut Vec<String>,
) {
    for (k, v) in a {
        match b.get(k) {
            None => out.push(format!("{what} {k:?}：MariaDB だけ")),
            Some(w) if w != v => out.push(format!("{what} {k:?}：MariaDB {v:?}、SQLite {w:?}")),
            _ => {}
        }
    }
    for k in b.keys().filter(|k| !a.contains_key(k)) {
        out.push(format!("{what} {k:?}：SQLite だけ"));
    }
}

fn diff_set<T: Ord + std::fmt::Debug>(what: &str, a: &BTreeSet<T>, b: &BTreeSet<T>, out: &mut Vec<String>) {
    for x in a.difference(b) {
        out.push(format!("{what} {x:?}：MariaDB だけ"));
    }
    for x in b.difference(a) {
        out.push(format!("{what} {x:?}：SQLite だけ"));
    }
}

#[tokio::test]
#[ignore = "MariaDB が要る（cargo test --test schema_parity -- --ignored）"]
async fn schema_parity() {
    let admin_url = std::env::var("BRIKRS_TEST_DB_URL").unwrap_or_else(|_| DEFAULT_DB_URL.into());
    let pid = std::process::id();
    let name = format!("brikrs_schema_{pid}");
    let work = std::env::temp_dir().join(format!("brikrs-schema-parity-{pid}"));
    std::fs::create_dir_all(&work).unwrap();

    let admin = Database::connect(admin_url.as_str()).await.unwrap_or_else(|e| {
        panic!("テスト用の MariaDB（{admin_url}）につながりません: {e}")
    });
    admin.execute_unprepared(&format!("DROP DATABASE IF EXISTS `{name}`")).await.unwrap();
    admin
        .execute_unprepared(&format!("CREATE DATABASE `{name}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci"))
        .await
        .unwrap();
    let mysql_url = format!("{admin_url}/{name}");
    let sqlite_url = format!("sqlite://{}?mode=rwc", work.join("brikrs.db").display());
    migrate(&work, &mysql_url);
    migrate(&work, &sqlite_url);

    let my = mysql_schema(&Database::connect(mysql_url.as_str()).await.unwrap(), &name).await;
    let sq = sqlite_schema(&Database::connect(sqlite_url.as_str()).await.unwrap()).await;
    admin.execute_unprepared(&format!("DROP DATABASE IF EXISTS `{name}`")).await.unwrap();
    let _ = std::fs::remove_dir_all(&work);

    // sea-orm-migration 自身の管理表は比べない（DB ごとに sea-orm が作る）
    let (my, sq) = (my.without("seaql_migrations"), sq.without("seaql_migrations"));
    let mut out = vec![];
    diff("列", &my.columns, &sq.columns, &mut out);
    diff("主キー", &my.primary_keys, &sq.primary_keys, &mut out);
    diff_set("一意", &my.uniques, &sq.uniques, &mut out);
    diff("索引", &my.indexes, &sq.indexes, &mut out);
    diff_set("外部キー", &my.foreign_keys, &sq.foreign_keys, &mut out);
    println!("列 {}、索引 {}、外部キー {}", my.columns.len(), my.indexes.len(), my.foreign_keys.len());
    assert!(out.is_empty(), "MariaDB と SQLite のスキーマが違います:\n{}", out.join("\n"));
}
