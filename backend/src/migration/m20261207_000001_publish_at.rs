use sea_orm_migration::{prelude::*, schema::*};

/// 予約投稿：publish_at を過ぎたら下書きを外す（予約中は is_draft = true）
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("pages")
                    .add_column(date_time_null("publish_at"))
                    .to_owned(),
            )
            .await?;
        // 1分ごとの確認で、時刻を過ぎた予約だけを引く
        manager
            .create_index(
                Index::create()
                    .name("idx_pages_publish_at")
                    .table("pages")
                    .col("publish_at")
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(Index::drop().name("idx_pages_publish_at").table("pages").to_owned())
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("pages")
                    .drop_column("publish_at")
                    .to_owned(),
            )
            .await
    }
}
