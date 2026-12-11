use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "users")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i32,
    #[sea_orm(unique)]
    pub username: String,
    pub display_name: String,
    /// Argon2 のハッシュ。空なら API 専用ユーザー（パスワードでログインできない。auth::NO_PASSWORD）
    pub password_hash: String,
    pub is_admin: bool,
    pub created_at: DateTimeUtc,
    /// 2段階認証の秘密鍵（Base32）。None なら無効
    pub totp_secret: Option<String>,
    pub totp_last_step: Option<i64>,
    /// 未使用のリカバリーコードの SHA-256（JSON 配列）
    #[sea_orm(column_type = "Text", nullable)]
    pub totp_recovery: Option<String>,
    /// カラーテーマ（auto / light / dark）。None は auto
    pub theme: Option<String>,
    /// アイコン（user_avatars）の SHA-256 の先頭。None ならアイコン無し。配信の URL の ?v= に使う
    pub avatar_hash: Option<String>,
    /// 親の BrikRS から来たユーザー（「親の管理者でログイン」）なら、親のユーザー id。パスワードは持たない（NO_PASSWORD）
    #[sea_orm(unique)]
    pub parent_id: Option<i32>,
    /// 親のリフレッシュトークン（scope identity。確かめ直しに使う）
    pub parent_refresh: Option<String>,
    /// 最後に親で確かめた日時
    pub parent_checked_at: Option<DateTimeUtc>,
    /// 最後に写した親のアイコンの URL
    pub parent_avatar: Option<String>,
    /// サインアップで申し込み、管理者の承認を待っている（ログインできない）
    pub is_pending: bool,
    /// 申し込みのときの、管理者あてのひとこと（承認したら消す）
    pub signup_note: Option<String>,
}

impl ActiveModelBehavior for ActiveModel {}

impl Model {
    /// パスワードでのログインを無効にした、API トークンだけで使うユーザー（親から来たユーザーは含めない）
    pub fn api_only(&self) -> bool {
        self.password_hash == crate::auth::NO_PASSWORD && self.parent_id.is_none()
    }

    /// 親の BrikRS から来たユーザー（表示名・アイコン・管理者かどうかは親が正本。子では変えられない）
    pub fn is_from_parent(&self) -> bool {
        self.parent_id.is_some()
    }

    /// アイコンの URL（/avatars/<id>?v=<ハッシュ>）。無ければ None
    pub fn avatar_url(&self) -> Option<String> {
        avatar_url(self.id, self.avatar_hash.as_deref())
    }
}

pub fn avatar_url(id: i32, hash: Option<&str>) -> Option<String> {
    hash.map(|h| format!("/avatars/{id}?v={h}"))
}
