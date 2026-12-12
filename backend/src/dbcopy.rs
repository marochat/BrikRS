//! `brikrs db copy`：DB の中身を別の DB へ写す（MariaDB ⇔ SQLite、ROADMAP 段階8-2）。
//!
//! - 写し元：マイグレーションが当たりきっていること（この版のスキーマ）を確かめる。書き込みはしない
//! - 写し先：マイグレーションを当て、どの表も空であることを確かめる（空でなければ断る）
//! - 表ごとに、主キーの順に読み、id を保ったまま1つのトランザクションで入れる。ページは親の id が子より
//!   大きいことがある（移動したとき）ので、写すあいだは外部キーの検査を止める（SQLite は commit のときに検査する）
//! - 自動で振る番号の続き（AUTO_INCREMENT・sqlite_sequence）も写し元に合わせる。合わせないと、削除した
//!   ページの id が使い回され、削除済みのページへのリンク（page_links は残す）が新しいページを指してしまう
//! - 最後に表ごとの件数を比べる
//! - 画像（UPLOAD_DIR）・アイコン（BRANDING_DIR）のファイルは写さない（DB の外にある）

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, bail};
use sea_orm::{
    ActiveModelTrait, ActiveValue, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend,
    EntityName, EntityTrait, IntoActiveModel, Iterable, PaginatorTrait, PrimaryKeyToColumn, QueryOrder,
    Statement, TransactionTrait, Value,
};

use crate::entity::*;

const USAGE: &str = "使い方: brikrs db copy [--from <接続先>] --to <接続先>
  例：MariaDB で動いているサイトを SQLite へ（サーバーを止めてから）
    brikrs db copy --to 'sqlite:///data/brikrs.db?mode=rwc'
  --from を省くと DATABASE_URL。写し先は空（表が無いか、空の表だけ）でなければ断る。
  画像（UPLOAD_DIR）のファイルは写さない";

/// 1回の INSERT に入れる量の目安（MariaDB の max_allowed_packet の既定 16MB より十分小さく）
const BATCH_BYTES: usize = 4 * 1024 * 1024;
const BATCH_ROWS: usize = 200;
/// 写し元から1回に読む行数
const READ_ROWS: u64 = 500;
/// sea-orm-migration の管理表（DB ごとに作るので写さない）
const MIGRATIONS_TABLE: &str = "seaql_migrations";

pub async fn cmd(args: &[String]) -> anyhow::Result<()> {
    if args.first().map(String::as_str) != Some("copy") {
        bail!("{USAGE}");
    }
    let (mut from, mut to) = (None, None);
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--from" => from = it.next().cloned(),
            "--to" => to = it.next().cloned(),
            _ => bail!("{USAGE}"),
        }
    }
    let from = match from {
        Some(f) => f,
        None => std::env::var("DATABASE_URL").context("--from も DATABASE_URL もありません")?,
    };
    let to = to.with_context(|| USAGE.to_string())?;
    if from == to {
        bail!("写し元と写し先が同じです");
    }
    let report = copy(&from, &to).await?;
    for (table, n) in &report {
        println!("  {table:<20} {n} 行");
    }
    println!("{} の表を写しました（{} 行）。画像などのファイル（UPLOAD_DIR・BRANDING_DIR）は別に写してください", report.len(), report.values().sum::<u64>());
    Ok(())
}

/// 写す。表ごとの行数を返す
pub async fn copy(from: &str, to: &str) -> anyhow::Result<BTreeMap<String, u64>> {
    let src = crate::open_db(from).await.context("写し元につながりません")?;
    let n = crate::migration::pending(&src).await.context("写し元のマイグレーションの状態を読めません（BrikRS の DB ですか）")?;
    if n > 0 {
        bail!("写し元に、まだ当てていないマイグレーションが {n} 本あります。先に写し元で `brikrs migrate` を実行してください");
    }
    let dst = crate::open_db(to).await.context("写し先につながりません")?;
    crate::migration::up(&dst).await.context("写し先のマイグレーション")?;

    // 写す表の一覧と、DB にある表が合っているか（表を足したのにここを直し忘れたときに、黙って欠けないように）
    let known: BTreeSet<String> = TABLES.iter().map(|t| t.name().to_string()).collect();
    for (what, db) in [("写し元", &src), ("写し先", &dst)] {
        let actual = table_names(db).await?;
        if actual != known {
            let extra: Vec<_> = actual.difference(&known).collect();
            let missing: Vec<_> = known.difference(&actual).collect();
            bail!("{what}の表が、写す表の一覧（dbcopy.rs の TABLES）と合いません。一覧に無い表：{extra:?}、DB に無い表：{missing:?}");
        }
    }
    for t in TABLES {
        let n = count(&dst, t.name()).await?;
        if n > 0 {
            bail!("写し先が空ではありません（{} に {n} 行）。空の DB を指定してください", t.name());
        }
    }

    let txn = dst.begin().await?;
    match dst.get_database_backend() {
        DbBackend::Sqlite => txn.execute_unprepared("PRAGMA defer_foreign_keys = ON").await?,
        _ => txn.execute_unprepared("SET FOREIGN_KEY_CHECKS = 0").await?,
    };
    let mut report = BTreeMap::new();
    for t in TABLES {
        let n = t.copy(&src, &txn).await.with_context(|| format!("{} を写せませんでした", t.name()))?;
        report.insert(t.name().to_string(), n);
    }
    if dst.get_database_backend() != DbBackend::Sqlite {
        txn.execute_unprepared("SET FOREIGN_KEY_CHECKS = 1").await?;
    }
    txn.commit().await.context("写し先への書き込み（SQLite なら外部キーの検査で失敗したかもしれません）")?;

    copy_sequences(&src, &dst).await.context("自動で振る番号の続きを合わせられませんでした")?;

    for t in TABLES {
        let (a, b) = (count(&src, t.name()).await?, count(&dst, t.name()).await?);
        if a != b {
            bail!("{} の行数が合いません（写し元 {a}、写し先 {b}）。写しているあいだに写し元が書き換わったかもしれません", t.name());
        }
    }
    Ok(report)
}

/// 写す表（外部キーの参照先が先）
#[derive(Clone, Copy)]
enum Table {
    Users,
    OauthClients,
    UserGroups,
    Pages,
    Sessions,
    PageRevisions,
    Uploads,
    PageLinks,
    AccessLogs,
    LoginAttempts,
    SiteSettings,
    BlockSnippets,
    Comments,
    Reactions,
    UserGroupMembers,
    PageGroups,
    ApiTokens,
    UserAvatars,
    TimelineReads,
    SecurityEvents,
}

const TABLES: [Table; 20] = [
    Table::Users,
    Table::OauthClients,
    Table::UserGroups,
    Table::Pages,
    Table::Sessions,
    Table::PageRevisions,
    Table::Uploads,
    Table::PageLinks,
    Table::AccessLogs,
    Table::LoginAttempts,
    Table::SiteSettings,
    Table::BlockSnippets,
    Table::Comments,
    Table::Reactions,
    Table::UserGroupMembers,
    Table::PageGroups,
    Table::ApiTokens,
    Table::UserAvatars,
    Table::TimelineReads,
    Table::SecurityEvents,
];

/// 表ごとに、エンティティの型で何かをする
macro_rules! each {
    ($t:expr, $e:ident => $body:expr) => {
        match $t {
            Table::Users => { type $e = user::Entity; $body }
            Table::OauthClients => { type $e = oauth_client::Entity; $body }
            Table::UserGroups => { type $e = user_group::Entity; $body }
            Table::Pages => { type $e = page::Entity; $body }
            Table::Sessions => { type $e = session::Entity; $body }
            Table::PageRevisions => { type $e = page_revision::Entity; $body }
            Table::Uploads => { type $e = upload::Entity; $body }
            Table::PageLinks => { type $e = page_link::Entity; $body }
            Table::AccessLogs => { type $e = access_log::Entity; $body }
            Table::LoginAttempts => { type $e = login_attempt::Entity; $body }
            Table::SiteSettings => { type $e = site_setting::Entity; $body }
            Table::BlockSnippets => { type $e = block_snippet::Entity; $body }
            Table::Comments => { type $e = comment::Entity; $body }
            Table::Reactions => { type $e = reaction::Entity; $body }
            Table::UserGroupMembers => { type $e = user_group_member::Entity; $body }
            Table::PageGroups => { type $e = page_group::Entity; $body }
            Table::ApiTokens => { type $e = api_token::Entity; $body }
            Table::UserAvatars => { type $e = user_avatar::Entity; $body }
            Table::TimelineReads => { type $e = timeline_read::Entity; $body }
            Table::SecurityEvents => { type $e = security_event::Entity; $body }
        }
    };
}

impl Table {
    fn name(self) -> &'static str {
        each!(self, E => E::default().table_name())
    }

    async fn copy(self, src: &DatabaseConnection, dst: &DatabaseTransaction) -> anyhow::Result<u64> {
        each!(self, E => copy_rows::<E>(src, dst).await)
    }
}

/// 主キーの順に読み、まとめて入れる
async fn copy_rows<E>(src: &DatabaseConnection, dst: &DatabaseTransaction) -> anyhow::Result<u64>
where
    E: EntityTrait,
    E::Model: IntoActiveModel<E::ActiveModel> + Sync,
    E::ActiveModel: ActiveModelTrait<Entity = E> + Send,
{
    let mut q = E::find();
    for pk in E::PrimaryKey::iter() {
        q = q.order_by_asc(pk.into_column());
    }
    let mut pages = q.paginate(src, READ_ROWS);
    let (mut total, mut batch, mut bytes) = (0u64, Vec::new(), 0usize);
    while let Some(rows) = pages.fetch_and_next().await? {
        for m in rows {
            let am = m.into_active_model();
            bytes += size_of_row::<E>(&am);
            batch.push(am);
            if batch.len() >= BATCH_ROWS || bytes >= BATCH_BYTES {
                total += insert::<E>(std::mem::take(&mut batch), dst).await?;
                bytes = 0;
            }
        }
    }
    if !batch.is_empty() {
        total += insert::<E>(batch, dst).await?;
    }
    Ok(total)
}

async fn insert<E>(rows: Vec<E::ActiveModel>, dst: &DatabaseTransaction) -> anyhow::Result<u64>
where
    E: EntityTrait,
    E::ActiveModel: ActiveModelTrait<Entity = E> + Send,
{
    let n = rows.len() as u64;
    E::insert_many(rows).exec_without_returning(dst).await?;
    Ok(n)
}

/// 1行の大きさの目安（文字列と JSON は中身の長さ、ほかは小さな値として数える）
fn size_of_row<E: EntityTrait>(am: &E::ActiveModel) -> usize
where
    E::ActiveModel: ActiveModelTrait<Entity = E>,
{
    E::Column::iter()
        .map(|c| match am.get(c) {
            ActiveValue::Set(v) | ActiveValue::Unchanged(v) => match v {
                Value::String(Some(s)) => s.len(),
                Value::Json(Some(j)) => j.to_string().len(),
                _ => 16,
            },
            ActiveValue::NotSet => 0,
        })
        .sum()
}

async fn count(db: &DatabaseConnection, table: &str) -> anyhow::Result<u64> {
    let q = Statement::from_string(db.get_database_backend(), format!("SELECT COUNT(*) FROM {}", quote(db, table)));
    let r = db.query_one_raw(q).await?.context("COUNT(*) の結果が無い")?;
    Ok(r.try_get_by_index::<i64>(0)? as u64)
}

fn quote(db: &DatabaseConnection, name: &str) -> String {
    match db.get_database_backend() {
        DbBackend::MySql => format!("`{name}`"),
        _ => format!("\"{name}\""),
    }
}

/// DB にある表（sea-orm-migration の管理表を除く）
async fn table_names(db: &DatabaseConnection) -> anyhow::Result<BTreeSet<String>> {
    let sql = match db.get_database_backend() {
        DbBackend::Sqlite => "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        _ => "SELECT TABLE_NAME AS name FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'BASE TABLE'",
    };
    let rows = db.query_all_raw(Statement::from_string(db.get_database_backend(), sql.to_string())).await?;
    let mut out = BTreeSet::new();
    for r in rows {
        let name: String = r.try_get("", "name")?;
        if name != MIGRATIONS_TABLE {
            out.insert(name);
        }
    }
    Ok(out)
}

/// 自動で振る番号の「最後に使った値」（表 → 値）
async fn sequences(db: &DatabaseConnection) -> anyhow::Result<BTreeMap<String, i64>> {
    let mut out = BTreeMap::new();
    match db.get_database_backend() {
        DbBackend::Sqlite => {
            let rows = db
                .query_all_raw(Statement::from_string(DbBackend::Sqlite, "SELECT name, seq FROM sqlite_sequence".to_string()))
                .await?;
            for r in rows {
                out.insert(r.try_get::<String>("", "name")?, r.try_get::<i64>("", "seq")?);
            }
        }
        b => {
            // AUTO_INCREMENT は「次に振る値」
            let rows = db
                .query_all_raw(Statement::from_string(
                    b,
                    "SELECT TABLE_NAME AS name, CAST(AUTO_INCREMENT AS SIGNED) AS next FROM information_schema.TABLES
                     WHERE TABLE_SCHEMA = DATABASE() AND AUTO_INCREMENT IS NOT NULL"
                        .to_string(),
                ))
                .await?;
            for r in rows {
                out.insert(r.try_get::<String>("", "name")?, r.try_get::<i64>("", "next")? - 1);
            }
        }
    }
    out.remove(MIGRATIONS_TABLE);
    Ok(out)
}

/// 写し先の番号の続きを、写し元より小さくならないように上げる
async fn copy_sequences(src: &DatabaseConnection, dst: &DatabaseConnection) -> anyhow::Result<()> {
    let want = sequences(src).await?;
    let have = sequences(dst).await?;
    for (table, last) in want {
        if have.get(&table).copied().unwrap_or(0) >= last || last <= 0 {
            continue;
        }
        match dst.get_database_backend() {
            DbBackend::Sqlite => {
                // 行を入れた表には sqlite_sequence の行がある。空の表には無いので足す
                let b = DbBackend::Sqlite;
                let r = dst
                    .execute_raw(Statement::from_sql_and_values(b, "UPDATE sqlite_sequence SET seq = ? WHERE name = ?", [last.into(), table.clone().into()]))
                    .await?;
                if r.rows_affected() == 0 {
                    dst.execute_raw(Statement::from_sql_and_values(b, "INSERT INTO sqlite_sequence (name, seq) VALUES (?, ?)", [table.clone().into(), last.into()]))
                        .await?;
                }
            }
            _ => {
                dst.execute_unprepared(&format!("ALTER TABLE {} AUTO_INCREMENT = {}", quote(dst, &table), last + 1)).await?;
            }
        }
    }
    Ok(())
}
