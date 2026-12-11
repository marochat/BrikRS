use sea_orm_migration::{prelude::*, schema::*};

/// SQLite 用のベースライン：MariaDB の m20261024〜m20261210（22本）を当てたあとのスキーマを、一度に作る。
///
/// MariaDB のマイグレーションは、1つの alter_table に複数の操作がある・既存の表に外部キーを足す、など
/// SQLite で動かないものがあるため、SQLite ではこれ1本から始める（ROADMAP 段階8）。
/// - 列・既定値・NULL の可否・一意・外部キー・索引は MariaDB と同じにする（tests/schema_parity.rs で比べる）
/// - MariaDB の LONGTEXT は text（SQLite に長さの違いは無い）
/// - access_logs・login_attempts の id は MariaDB では BIGINT。SQLite の AUTOINCREMENT は INTEGER の主キーにしか
///   付けられないので pk_auto にする（SQLite の INTEGER は 64bit なので同じ範囲）
/// - MariaDB の照合順序（_ci）では大文字・小文字を区別しない。ユーザー名・グループ名は一意の判定とログインの
///   検索で同じ動きになるよう、COLLATE NOCASE にする（ASCII の範囲）
///
/// これから足すマイグレーションは、両方の Migrator に入れ、両方で動く書き方にする
/// （alter_table 1回につき操作は1つ、外部キーは create_table の中で作る）
#[derive(DeriveMigrationName)]
pub struct Migration;

/// 作る順（外部キーの参照先が先）。down はこの逆順に消す
const TABLES: &[&str] = &[
    "users",
    "sessions",
    "pages",
    "page_revisions",
    "uploads",
    "page_links",
    "access_logs",
    "login_attempts",
    "site_settings",
    "block_snippets",
    "comments",
    "reactions",
    "user_groups",
    "user_group_members",
    "page_groups",
    "oauth_clients",
    "api_tokens",
    "user_avatars",
    "timeline_reads",
];

fn fk(from: &'static str, col: &'static str, to: &'static str, on_delete: ForeignKeyAction) -> ForeignKeyCreateStatement {
    ForeignKey::create().from(from, col).to(to, "id").on_delete(on_delete).to_owned()
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        use ForeignKeyAction::{Cascade, SetNull};

        manager
            .create_table(
                Table::create()
                    .table("users")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len_uniq("username", 64).extra("COLLATE NOCASE"))
                    .col(string_len("display_name", 128))
                    .col(string_len("password_hash", 255))
                    .col(boolean("is_admin").default(false))
                    .col(date_time("created_at"))
                    .col(string_len_null("totp_secret", 64))
                    .col(big_integer_null("totp_last_step"))
                    .col(text_null("totp_recovery"))
                    .col(string_len_null("theme", 16))
                    .col(string_len_null("avatar_hash", 16))
                    .col(integer_null("parent_id").unique_key())
                    .col(string_len_null("parent_refresh", 200))
                    .col(date_time_null("parent_checked_at"))
                    .col(string_len_null("parent_avatar", 500))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("sessions")
                    .if_not_exists()
                    .col(char_len("id", 64).primary_key())
                    .col(integer("user_id"))
                    .col(char_len("csrf_token", 64))
                    .col(date_time("expires_at"))
                    .col(date_time("created_at"))
                    .foreign_key(&mut fk("sessions", "user_id", "users", Cascade))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("pages")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(integer_null("parent_id"))
                    .col(string_len("title", 255).default(""))
                    .col(string_len("icon", 16).default(""))
                    .col(text("content"))
                    .col(integer("sort_order").default(0))
                    .col(integer_null("created_by"))
                    .col(integer_null("updated_by"))
                    .col(date_time("created_at"))
                    .col(date_time("updated_at"))
                    .col(text_null("search_text"))
                    .col(date_time_null("deleted_at"))
                    .col(integer_null("deleted_by"))
                    .col(integer_null("trash_root_id"))
                    .col(integer("version").default(1))
                    .col(boolean("is_draft").default(false))
                    .col(string_len("layout", 16).default("page"))
                    .col(boolean("is_pinned").default(false))
                    .col(text_null("db_schema"))
                    .col(text_null("properties"))
                    .col(boolean("is_template").default(false))
                    .col(boolean("allow_guest_comments").default(false))
                    .col(boolean("allow_reactions").default(false))
                    .col(string_len("visibility", 16).default("public"))
                    .col(boolean("is_locked").default(false))
                    .col(date_time_null("publish_at"))
                    .col(boolean("owner_edit_only").default(false))
                    .foreign_key(&mut fk("pages", "parent_id", "pages", Cascade))
                    .foreign_key(&mut fk("pages", "created_by", "users", SetNull))
                    .foreign_key(&mut fk("pages", "updated_by", "users", SetNull))
                    .foreign_key(&mut fk("pages", "deleted_by", "users", SetNull))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("page_revisions")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(integer("page_id"))
                    .col(string_len("title", 255))
                    .col(string_len("icon", 16))
                    .col(text("content"))
                    .col(integer_null("created_by"))
                    .col(date_time("started_at"))
                    .col(date_time("updated_at"))
                    .foreign_key(&mut fk("page_revisions", "page_id", "pages", Cascade))
                    .foreign_key(&mut fk("page_revisions", "created_by", "users", SetNull))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("uploads")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len_uniq("filename", 64))
                    .col(string_len("original_name", 255))
                    .col(string_len("mime", 64))
                    .col(big_integer("size"))
                    .col(integer_null("uploaded_by"))
                    .col(date_time("created_at"))
                    .foreign_key(&mut fk("uploads", "uploaded_by", "users", SetNull))
                    .to_owned(),
            )
            .await?;

        // リンク先は削除済みでも残すので外部キーにしない
        manager
            .create_table(
                Table::create()
                    .table("page_links")
                    .if_not_exists()
                    .col(integer("from_page_id"))
                    .col(integer("to_page_id"))
                    .primary_key(Index::create().col("from_page_id").col("to_page_id"))
                    .foreign_key(
                        ForeignKey::create()
                            .from("page_links", "from_page_id")
                            .to("pages", "id")
                            .on_delete(Cascade),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("access_logs")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len("path", 255))
                    .col(char_len("visitor_id", 36))
                    .col(char_len("session_id", 36))
                    .col(string_len_null("ip", 64))
                    .col(string_len_null("user_agent", 255))
                    .col(string_len_null("referrer", 255))
                    .col(boolean("is_bot").default(false))
                    .col(date_time("created_at"))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("login_attempts")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len("username", 150))
                    .col(string_len_null("ip", 64))
                    .col(string_len_null("user_agent", 255))
                    .col(string_len("kind", 16))
                    .col(boolean("success"))
                    .col(date_time("created_at"))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("site_settings")
                    .if_not_exists()
                    .col(string_len("name", 64).primary_key())
                    .col(text("value"))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("block_snippets")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len("name", 64))
                    .col(string_len("icon", 16).default(""))
                    .col(text("content"))
                    .col(integer("sort_order").default(0))
                    .col(integer_null("created_by"))
                    .col(date_time("created_at"))
                    .col(date_time("updated_at"))
                    .foreign_key(&mut fk("block_snippets", "created_by", "users", SetNull))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("comments")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(integer("page_id"))
                    .col(integer_null("parent_id"))
                    .col(integer_null("user_id"))
                    .col(string_len("author_name", 64))
                    .col(text("body"))
                    .col(string_len("status", 16))
                    .col(small_integer("link_count").default(0))
                    .col(string_len_null("ip", 64))
                    .col(string_len_null("user_agent", 255))
                    .col(char_len_null("delete_token_hash", 64))
                    .col(date_time("created_at"))
                    .col(date_time_null("approved_at"))
                    .col(integer_null("approved_by"))
                    .foreign_key(&mut fk("comments", "page_id", "pages", Cascade))
                    .foreign_key(&mut fk("comments", "parent_id", "comments", Cascade))
                    .foreign_key(&mut fk("comments", "user_id", "users", SetNull))
                    .foreign_key(&mut fk("comments", "approved_by", "users", SetNull))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("reactions")
                    .if_not_exists()
                    .col(integer("page_id"))
                    .col(string_len("kind", 16))
                    .col(char_len("visitor_hash", 64))
                    .col(string_len_null("ip", 64))
                    .col(date_time("created_at"))
                    .primary_key(Index::create().col("page_id").col("kind").col("visitor_hash"))
                    .foreign_key(&mut fk("reactions", "page_id", "pages", Cascade))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("user_groups")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len_uniq("name", 64).extra("COLLATE NOCASE"))
                    .col(date_time("created_at"))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("user_group_members")
                    .if_not_exists()
                    .col(integer("group_id"))
                    .col(integer("user_id"))
                    .primary_key(Index::create().col("group_id").col("user_id"))
                    .foreign_key(&mut fk("user_group_members", "group_id", "user_groups", Cascade))
                    .foreign_key(&mut fk("user_group_members", "user_id", "users", Cascade))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("page_groups")
                    .if_not_exists()
                    .col(integer("page_id"))
                    .col(integer("group_id"))
                    .primary_key(Index::create().col("page_id").col("group_id"))
                    .foreign_key(&mut fk("page_groups", "page_id", "pages", Cascade))
                    .foreign_key(&mut fk("page_groups", "group_id", "user_groups", Cascade))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("oauth_clients")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len_uniq("client_id", 80))
                    .col(char_len("secret_hash", 64))
                    .col(string_len("name", 100))
                    .col(text("redirect_uris"))
                    .col(string_len("max_scope", 10))
                    .col(date_time("created_at"))
                    .col(date_time_null("disabled_at"))
                    .col(boolean("trusted").default(false))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("api_tokens")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(integer("user_id"))
                    .col(string_len("name", 100))
                    .col(char_len_uniq("token_hash", 64))
                    .col(string_len("scope", 10))
                    .col(date_time("created_at"))
                    .col(date_time_null("last_used_at"))
                    .col(date_time_null("expires_at"))
                    .col(date_time_null("revoked_at"))
                    .col(integer_null("oauth_client_id"))
                    .col(ColumnDef::new("refresh_hash").char_len(64).null().unique_key())
                    .col(date_time_null("refresh_expires_at"))
                    .foreign_key(&mut fk("api_tokens", "user_id", "users", Cascade))
                    .foreign_key(&mut fk("api_tokens", "oauth_client_id", "oauth_clients", Cascade))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("user_avatars")
                    .if_not_exists()
                    .col(integer("user_id").primary_key())
                    .col(text("data"))
                    .col(date_time("updated_at"))
                    .foreign_key(&mut fk("user_avatars", "user_id", "users", Cascade))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table("timeline_reads")
                    .if_not_exists()
                    .col(integer("user_id"))
                    .col(integer("page_id"))
                    .col(date_time("seen_at"))
                    .primary_key(Index::create().col("user_id").col("page_id"))
                    .foreign_key(&mut fk("timeline_reads", "user_id", "users", Cascade))
                    .foreign_key(&mut fk("timeline_reads", "page_id", "pages", Cascade))
                    .to_owned(),
            )
            .await?;

        // 索引（名前・列は MariaDB と同じ）
        for (name, table, cols) in [
            ("idx_pages_parent_sort", "pages", &["parent_id", "sort_order"][..]),
            ("idx_pages_trash_root", "pages", &["trash_root_id"][..]),
            ("idx_pages_updated", "pages", &["updated_at"][..]),
            ("idx_pages_publish_at", "pages", &["publish_at"][..]),
            ("idx_revisions_page", "page_revisions", &["page_id", "id"][..]),
            ("idx_page_links_to", "page_links", &["to_page_id"][..]),
            ("idx_access_logs_created", "access_logs", &["created_at"][..]),
            ("idx_login_attempts_created", "login_attempts", &["created_at"][..]),
            ("idx_comments_page_status", "comments", &["page_id", "status", "id"][..]),
            ("idx_comments_status", "comments", &["status", "id"][..]),
            ("idx_comments_ip", "comments", &["ip", "created_at"][..]),
            ("idx_reactions_page_ip", "reactions", &["page_id", "ip"][..]),
            ("idx_reactions_created", "reactions", &["created_at"][..]),
            ("idx_user_group_members_user", "user_group_members", &["user_id"][..]),
            ("idx_api_tokens_user", "api_tokens", &["user_id"][..]),
        ] {
            let mut idx = Index::create();
            idx.name(name).table(table);
            for c in cols {
                idx.col(*c);
            }
            manager.create_index(idx.to_owned()).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for t in TABLES.iter().rev() {
            manager.drop_table(Table::drop().table(*t).to_owned()).await?;
        }
        Ok(())
    }
}
