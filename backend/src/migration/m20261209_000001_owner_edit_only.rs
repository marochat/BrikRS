use sea_orm_migration::{prelude::*, schema::*};

/// 掲示板の設定：投稿（スレッド・返信）を編集・移動・ゴミ箱にできるのは、書いた人と管理者だけ
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("pages")
                    .add_column(boolean("owner_edit_only").default(false))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("pages")
                    .drop_column("owner_edit_only")
                    .to_owned(),
            )
            .await
    }
}
