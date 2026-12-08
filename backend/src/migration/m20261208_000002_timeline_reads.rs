use sea_orm_migration::{prelude::*, schema::*};

/// タイムラインを最後に開いた時刻（ログインしている人ごと）。サイドバーの「新着 N」に使う
/// （ゲストはブラウザの localStorage に持つ）
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("timeline_reads")
                    .if_not_exists()
                    .col(integer("user_id"))
                    .col(integer("page_id"))
                    .col(date_time("seen_at"))
                    .primary_key(Index::create().col("user_id").col("page_id"))
                    .foreign_key(
                        ForeignKey::create()
                            .from("timeline_reads", "user_id")
                            .to("users", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .foreign_key(
                        ForeignKey::create()
                            .from("timeline_reads", "page_id")
                            .to("pages", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("timeline_reads").to_owned()).await
    }
}
