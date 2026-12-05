use sea_orm_migration::{prelude::*, schema::*};

/// API トークン（/api/v1/ を、SSH なしで手元のスクリプトや AI ツールから使う）。
/// トークンそのものは保存せず、SHA-256 だけを持つ（セッションと同じ）
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("api_tokens")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(integer("user_id"))
                    .col(string_len("name", 100))
                    .col(char_len_uniq("token_hash", 64))
                    // read / write
                    .col(string_len("scope", 10))
                    .col(date_time("created_at"))
                    .col(date_time_null("last_used_at"))
                    .col(date_time_null("expires_at"))
                    .col(date_time_null("revoked_at"))
                    .foreign_key(
                        ForeignKey::create()
                            .from("api_tokens", "user_id")
                            .to("users", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_api_tokens_user")
                    .table("api_tokens")
                    .col("user_id")
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("api_tokens").to_owned()).await
    }
}
