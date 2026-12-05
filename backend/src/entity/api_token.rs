use sea_orm::entity::prelude::*;

/// API トークン。トークンそのものは保存せず、SHA-256 だけを持つ
#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "api_tokens")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i32,
    pub user_id: i32,
    /// 何に使うかのメモ（「家の PC のスクリプト」など）
    pub name: String,
    #[sea_orm(unique)]
    pub token_hash: String,
    /// read（読み出しだけ）/ write（書き込みも）
    pub scope: String,
    pub created_at: DateTimeUtc,
    pub last_used_at: Option<DateTimeUtc>,
    pub expires_at: Option<DateTimeUtc>,
    pub revoked_at: Option<DateTimeUtc>,
}

impl ActiveModelBehavior for ActiveModel {}
