//! 予約投稿：タイムラインの投稿を、指定した日時に公開する。
//!
//! - 予約中は下書き（is_draft = true）と同じ扱いで、作った人と管理者だけが見られる。公開範囲の判定（access.rs）は変えない
//! - 予約できるのはタイムラインの直下の投稿だけ。投稿日時（created_at）は公開日時にしておく（タイムラインは投稿日時の順）
//! - `serve` 中は1分ごとに、公開日時を過ぎた予約の下書きを外す（`PUBLISH_CHECK_INTERVAL_SECS` で変えられる。テスト用）
//! - 同じ間隔で、メモリにまとめた不審なアクセスを DB に書く（security.rs）

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QuerySelect,
    sea_query::Expr,
};

use crate::{
    entity::page,
    error::{AppError, AppResult},
};

const DEFAULT_INTERVAL_SECS: u64 = 60;
/// 予約できるのは、この先この日数まで（日付の打ち間違いで何年も先にならないように）
const MAX_DAYS_AHEAD: i64 = 366;

/// 公開日時を確かめる。未来で、1年以内であること
pub fn validate_time(t: DateTime<Utc>, now: DateTime<Utc>) -> AppResult<()> {
    if t <= now {
        return Err(AppError::BadRequest("予約の日時は、今より後にしてください".into()));
    }
    if t > now + Duration::days(MAX_DAYS_AHEAD) {
        return Err(AppError::BadRequest("予約できるのは1年先までです".into()));
    }
    Ok(())
}

/// 予約できるのはタイムラインの直下の投稿・掲示板のスレッドだけ（parent_layout は親ページの表示形式）
pub fn ensure_timeline_post(parent_layout: Option<&str>) -> AppResult<()> {
    if parent_layout.is_some_and(crate::api::pages::has_posts) {
        Ok(())
    } else {
        Err(AppError::BadRequest("予約できるのはタイムラインへの投稿・掲示板のスレッドだけです".into()))
    }
}

pub fn spawn(db: DatabaseConnection) {
    let secs = std::env::var("PUBLISH_CHECK_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n: &u64| *n > 0)
        .unwrap_or(DEFAULT_INTERVAL_SECS);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(StdDuration::from_secs(secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            match publish_due(&db, Utc::now()).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(count = n, "scheduled: published"),
                Err(e) => tracing::error!("scheduled: publish failed: {e:?}"),
            }
            // 不審なアクセスのまとめを書く（ROADMAP 段階9-2。1分ごとの確認に相乗り）
            crate::security::flush(&db).await;
        }
    });
}

/// 公開日時を過ぎた予約の下書きを外す。投稿日時・更新日時は公開日時にそろえる（予約中の編集は「編集済み」にしない）。
/// ゴミ箱の中のものは触らない（戻したあとの確認で公開される）
pub async fn publish_due(db: &impl ConnectionTrait, now: DateTime<Utc>) -> AppResult<u64> {
    let due: Vec<(i32, DateTime<Utc>)> = page::Entity::find()
        .select_only()
        .columns([page::Column::Id, page::Column::PublishAt])
        .filter(page::Column::PublishAt.lte(now))
        .filter(page::Column::DeletedAt.is_null())
        .into_tuple()
        .all(db)
        .await?;
    let mut n = 0;
    for (id, at) in due {
        // 確認の間に取り消し・変更されていたら、その行は変えない（publish_at が同じときだけ）
        n += page::Entity::update_many()
            .col_expr(page::Column::IsDraft, Expr::value(false))
            .col_expr(page::Column::CreatedAt, Expr::value(at))
            .col_expr(page::Column::UpdatedAt, Expr::value(at))
            .col_expr(page::Column::PublishAt, Expr::value(Option::<DateTime<Utc>>::None))
            .filter(page::Column::Id.eq(id))
            .filter(page::Column::PublishAt.eq(at))
            .filter(page::Column::DeletedAt.is_null())
            .exec(db)
            .await?
            .rows_affected;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_time_must_be_future_and_within_a_year() {
        let now: DateTime<Utc> = "2026-12-07T00:00:00Z".parse().unwrap();
        assert!(validate_time(now, now).is_err());
        assert!(validate_time(now - Duration::minutes(1), now).is_err());
        assert!(validate_time(now + Duration::minutes(1), now).is_ok());
        assert!(validate_time(now + Duration::days(366), now).is_ok());
        assert!(validate_time(now + Duration::days(367), now).is_err());
    }
}
