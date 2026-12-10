use sea_orm::entity::prelude::*;

/// OAuth のクライアント（claude.ai・Gemini のコネクタ、子の BrikRS）。管理画面で事前に登録する。secret は SHA-256 だけ
#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "oauth_clients")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i32,
    #[sea_orm(unique)]
    pub client_id: String,
    pub secret_hash: String,
    pub name: String,
    /// 戻り先の URI（改行区切り）
    pub redirect_uris: String,
    /// 許す最大の権限（identity / read / post / write）
    pub max_scope: String,
    pub created_at: DateTimeUtc,
    pub disabled_at: Option<DateTimeUtc>,
    /// 信頼済み：同意画面を省く（権限が identity のクライアントだけ。子の BrikRS の「親の管理者でログイン」）
    pub trusted: bool,
}

impl Model {
    pub fn redirect_list(&self) -> impl Iterator<Item = &str> {
        self.redirect_uris.lines().map(str::trim).filter(|s| !s.is_empty())
    }
}

impl ActiveModelBehavior for ActiveModel {}
