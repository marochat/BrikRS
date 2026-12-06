use sea_orm_migration::{prelude::*, schema::*};

/// ユーザーアイコン。本体（JPEG の data URL）は別の表に置き、users にはハッシュだけを持つ
/// （ログインのたびに読む users の行に画像を入れない。ハッシュは配信の URL の ?v= に使う）
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("users")
                    .add_column(string_len_null("avatar_hash", 16))
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("user_avatars")
                    .if_not_exists()
                    .col(integer("user_id").primary_key())
                    // data:image/jpeg;base64,…（128px、上限 32KB の JPEG）
                    .col(text("data"))
                    .col(date_time("updated_at"))
                    .foreign_key(
                        ForeignKey::create()
                            .from("user_avatars", "user_id")
                            .to("users", "id")
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("user_avatars").to_owned()).await?;
        manager
            .alter_table(
                Table::alter()
                    .table("users")
                    .drop_column("avatar_hash")
                    .to_owned(),
            )
            .await
    }
}
