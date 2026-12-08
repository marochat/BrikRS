use sea_orm::entity::prelude::*;

/// タイムラインを最後に開いた時刻（ログインしている人ごと）
#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "timeline_reads")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: i32,
    #[sea_orm(primary_key, auto_increment = false)]
    pub page_id: i32,
    pub seen_at: DateTimeUtc,
}

impl ActiveModelBehavior for ActiveModel {}
