use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Debug)]
pub enum AppError {
    BadRequest(String),
    Unauthorized,
    /// API トークンが無い・正しくない・失効した・期限切れ（どれかは知らせない）
    InvalidToken,
    Forbidden,
    NotFound,
    TooManyRequests,
    /// 同時編集の衝突。最新の状態を一緒に返す
    Conflict(serde_json::Value),
    Internal(anyhow::Error),
    /// 不審なアクセスとして数える失敗。応答は中の値と同じで、印（security::Flag）が付く（ROADMAP 段階9-4）
    Flagged(crate::security::Kind, Box<AppError>),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    /// 不審なアクセスとして数える印を付ける（記録は security::observe が IP・パスと一緒に行う）
    pub fn flag(self, kind: crate::security::Kind) -> Self {
        AppError::Flagged(kind, Box::new(self))
    }

    /// API トークンが無い・使えない（印が付いていても）
    pub fn is_invalid_token(&self) -> bool {
        match self {
            AppError::InvalidToken => true,
            AppError::Flagged(_, e) => e.is_invalid_token(),
            _ => false,
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, msg) = match self {
            AppError::Flagged(kind, e) => return crate::security::flag(e.into_response(), kind),
            AppError::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, "ログインが必要です".into()),
            AppError::InvalidToken => {
                let body = json!({ "error": "API トークンが無いか、使えません（失効・期限切れを含む）" });
                return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], Json(body)).into_response();
            }
            AppError::Forbidden => (StatusCode::FORBIDDEN, "権限がありません".into()),
            AppError::NotFound => (StatusCode::NOT_FOUND, "見つかりません".into()),
            AppError::TooManyRequests => (
                StatusCode::TOO_MANY_REQUESTS,
                "試行回数が多すぎます。しばらく待ってから再度お試しください".into(),
            ),
            AppError::Conflict(latest) => {
                let body = json!({
                    "error": "他の人がこのページを更新しました",
                    "latest": latest,
                });
                return (StatusCode::CONFLICT, Json(body)).into_response();
            }
            AppError::Internal(e) => {
                // 内部エラーの詳細はログにだけ出し、クライアントには返さない
                tracing::error!("internal error: {e:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "サーバーエラー".into())
            }
        };
        (status, Json(json!({ "error": msg }))).into_response()
    }
}

impl From<sea_orm::DbErr> for AppError {
    fn from(e: sea_orm::DbErr) -> Self {
        AppError::Internal(e.into())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::Internal(e)
    }
}
