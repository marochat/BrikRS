use sea_orm_migration::{prelude::*, schema::*};

/// 不審なアクセスの記録（ROADMAP 段階9）。
///
/// リクエストごとには書かない。メモリで「IP × 種類」ごとにまとめ、1分ごとに1行ずつ書く（security.rs）
/// - kind：scan（よく狙われるパス）／traversal（さかのぼり）／injection（クエリの攻撃らしい値）
/// - sample_path：まとめた中のパスの例を1つ（送ってきた人が自由に書ける値。画面ではテキストとしてだけ出す）
/// - status：返した状態コード。想定外のもの（404・400 以外）があれば、そちらを残す（段階9-5）
/// - hits：まとめた件数。first_at・last_at：その中の最初と最後
///
/// SQLite でも動くよう、id は pk_auto（MariaDB の INT。まとめた行だけなので足りる）
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("security_events")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len("ip", 64))
                    .col(string_len("kind", 16))
                    .col(string_len("sample_path", 255))
                    .col(string_len_null("user_agent", 255))
                    .col(integer("status"))
                    .col(integer("hits"))
                    .col(date_time("first_at"))
                    .col(date_time("last_at"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_security_events_last")
                    .table("security_events")
                    .col("last_at")
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table("security_events").to_owned())
            .await
    }
}
