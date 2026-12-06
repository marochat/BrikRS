use sea_orm_migration::{prelude::*, schema::*};

/// OAuth（claude.ai・Gemini のコネクタから /mcp を使う）。
/// - oauth_clients：管理画面で事前に登録するクライアント。secret は SHA-256 だけ
/// - api_tokens に、OAuth で発行したトークンの印（oauth_client_id）とリフレッシュトークンを足す。
///   アクセストークンは token_hash・expires_at（短い）、リフレッシュトークンは refresh_hash・refresh_expires_at
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("oauth_clients")
                    .if_not_exists()
                    .col(pk_auto("id"))
                    .col(string_len_uniq("client_id", 80))
                    .col(char_len("secret_hash", 64))
                    .col(string_len("name", 100))
                    // 戻り先の URI（改行区切り。完全一致で比べる）
                    .col(text("redirect_uris"))
                    // 許す最大の権限：read / post / write
                    .col(string_len("max_scope", 10))
                    .col(date_time("created_at"))
                    .col(date_time_null("disabled_at"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("api_tokens")
                    .add_column(integer_null("oauth_client_id"))
                    .add_column(ColumnDef::new("refresh_hash").char_len(64).null().unique_key())
                    .add_column(date_time_null("refresh_expires_at"))
                    .add_foreign_key(
                        TableForeignKey::new()
                            .name("fk_api_tokens_oauth_client")
                            .from_tbl("api_tokens")
                            .from_col("oauth_client_id")
                            .to_tbl("oauth_clients")
                            .to_col("id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("api_tokens")
                    .drop_foreign_key("fk_api_tokens_oauth_client")
                    .drop_column("oauth_client_id")
                    .drop_column("refresh_hash")
                    .drop_column("refresh_expires_at")
                    .to_owned(),
            )
            .await?;
        manager.drop_table(Table::drop().table("oauth_clients").to_owned()).await
    }
}
