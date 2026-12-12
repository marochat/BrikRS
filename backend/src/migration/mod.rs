use sea_orm_migration::prelude::*;

mod m20261024_000001_init;
mod m20261025_000001_prototype2;
mod m20261026_000001_links_version;
mod m20261026_000002_totp;
mod m20261026_000003_user_theme;
mod m20261027_000001_draft_layout;
mod m20261027_000002_pinned;
mod m20261028_000001_logs;
mod m20261029_000001_site_settings;
mod m20261030_000001_database;
mod m20261030_000002_snippets;
mod m20261125_000001_guest_interactions;
mod m20261125_000002_visibility;
mod m20261127_000001_lock;
mod m20261205_000001_api_tokens;
mod m20261206_000001_oauth;
mod m20261207_000001_publish_at;
mod m20261208_000001_avatars;
mod m20261208_000002_timeline_reads;
mod m20261209_000001_owner_edit_only;
mod m20261210_000001_oauth_trusted;
mod m20261210_000002_parent_users;
mod m20261211_000001_sqlite_baseline;
mod m20261211_000002_signup;
mod m20261212_000001_security_events;

/// MariaDB のマイグレーション。
///
/// SQLite は [`SqliteMigrator`]（ベースライン1本から始める）。**新しいマイグレーションは両方に足す**。
/// 書き方は両方で動くものに限る：alter_table 1回につき操作は1つ、既存の表に外部キーを足さない
/// （外部キーが要る列は、新しい表を作るときに create_table の中で作る）、生の SQL は避ける
pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261024_000001_init::Migration),
            Box::new(m20261025_000001_prototype2::Migration),
            Box::new(m20261026_000001_links_version::Migration),
            Box::new(m20261026_000002_totp::Migration),
            Box::new(m20261026_000003_user_theme::Migration),
            Box::new(m20261027_000001_draft_layout::Migration),
            Box::new(m20261027_000002_pinned::Migration),
            Box::new(m20261028_000001_logs::Migration),
            Box::new(m20261029_000001_site_settings::Migration),
            Box::new(m20261030_000001_database::Migration),
            Box::new(m20261030_000002_snippets::Migration),
            Box::new(m20261125_000001_guest_interactions::Migration),
            Box::new(m20261125_000002_visibility::Migration),
            Box::new(m20261127_000001_lock::Migration),
            Box::new(m20261205_000001_api_tokens::Migration),
            Box::new(m20261206_000001_oauth::Migration),
            Box::new(m20261207_000001_publish_at::Migration),
            Box::new(m20261208_000001_avatars::Migration),
            Box::new(m20261208_000002_timeline_reads::Migration),
            Box::new(m20261209_000001_owner_edit_only::Migration),
            Box::new(m20261210_000001_oauth_trusted::Migration),
            Box::new(m20261210_000002_parent_users::Migration),
            Box::new(m20261211_000002_signup::Migration),
            Box::new(m20261212_000001_security_events::Migration),
        ]
    }
}

/// SQLite のマイグレーション。MariaDB の 22本を当てたあとのスキーマをベースラインで一度に作り、
/// そのあとに足したものは [`Migrator`] と同じものを並べる
pub struct SqliteMigrator;

#[async_trait::async_trait]
impl MigratorTrait for SqliteMigrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261211_000001_sqlite_baseline::Migration),
            Box::new(m20261211_000002_signup::Migration),
            Box::new(m20261212_000001_security_events::Migration),
        ]
    }
}

/// 接続先の DB に合わせてマイグレーションを当てる
pub async fn up(db: &sea_orm::DatabaseConnection) -> Result<(), DbErr> {
    match db.get_database_backend() {
        sea_orm::DbBackend::Sqlite => SqliteMigrator::up(db, None).await,
        _ => Migrator::up(db, None).await,
    }
}

/// まだ当てていないマイグレーションの数（DB には書き込まない。知らないマイグレーションが当たっていればエラー）
pub async fn pending(db: &sea_orm::DatabaseConnection) -> Result<usize, DbErr> {
    Ok(match db.get_database_backend() {
        sea_orm::DbBackend::Sqlite => SqliteMigrator::get_pending_migrations_read_only(db).await?.len(),
        _ => Migrator::get_pending_migrations_read_only(db).await?.len(),
    })
}
