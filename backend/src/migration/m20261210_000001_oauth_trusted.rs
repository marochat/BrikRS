use sea_orm_migration::{prelude::*, schema::*};

/// OAuth のクライアントの「信頼済み」の印（同意画面を省く。権限が identity のクライアントだけ）。
/// 子の BrikRS が「親の管理者でログイン」に使う（ROADMAP 段階7）
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("oauth_clients")
                    .add_column(boolean("trusted").default(false))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("oauth_clients")
                    .drop_column("trusted")
                    .to_owned(),
            )
            .await
    }
}
