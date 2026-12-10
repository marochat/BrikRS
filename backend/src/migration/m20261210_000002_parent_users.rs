use sea_orm_migration::{prelude::*, schema::*};

/// 子の BrikRS の「親の管理者でログイン」（ROADMAP 段階7-2）：親から来たユーザーの印と、確かめ直しに使う値
/// - parent_id：親のユーザー id（一意。ユーザー名ではなくこれで結びつける）
/// - parent_refresh：親のリフレッシュトークン（scope identity だけ。漏れても名前と管理者かどうかしか読めない）
/// - parent_checked_at：最後に親で確かめた日時
/// - parent_avatar：最後に写した親のアイコンの URL（変わったときだけ写し直す）
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("users")
                    .add_column(integer_null("parent_id").unique_key())
                    .add_column(string_len_null("parent_refresh", 200))
                    .add_column(date_time_null("parent_checked_at"))
                    .add_column(string_len_null("parent_avatar", 500))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("users")
                    .drop_column("parent_avatar")
                    .drop_column("parent_checked_at")
                    .drop_column("parent_refresh")
                    .drop_column("parent_id")
                    .to_owned(),
            )
            .await
    }
}
