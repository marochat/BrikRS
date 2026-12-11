use sea_orm_migration::{prelude::*, schema::*};

/// サインアップ（承認制、ROADMAP 段階7-3）：承認待ちの印と、申し込みのひとこと
/// - is_pending：管理者が承認するまで true（ログインできない）
/// - signup_note：申し込みのときに書いてもらう、管理者あてのひとこと（承認の判断に使う。承認したら消す）
///
/// SQLite でも動くよう、alter_table 1回につき操作は1つ
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("users")
                    .add_column(boolean("is_pending").default(false))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("users")
                    .add_column(string_len_null("signup_note", 500))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(Table::alter().table("users").drop_column("signup_note").to_owned())
            .await?;
        manager
            .alter_table(Table::alter().table("users").drop_column("is_pending").to_owned())
            .await
    }
}
