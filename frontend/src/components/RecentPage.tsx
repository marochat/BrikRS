import { useEffect, useState } from 'react'
import { api, type RecentItem, type TimelineActivity } from '../api'
import { displayTitle, useApp } from '../AppContext'
import { navigate, pagePath } from '../router'
import { ago } from '../time'

export default function RecentPage() {
  const { unread, site } = useApp()
  const [items, setItems] = useState<RecentItem[] | null>(null)
  const [timelines, setTimelines] = useState<TimelineActivity[]>([])
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    document.title = '最近の更新'
    api.recent().then(setItems).catch((e) => setError(e.message))
    // 新着の知らせは添え物なので、失敗しても一覧の表示は止めない
    api.timelineActivity().then(setTimelines).catch(() => {})
  }, [])

  return (
    <div className="admin vstack gap-3">
      <div className="d-flex align-items-center justify-content-between">
        <h1 className="brand-font fs-3 m-0">最近の更新</h1>
        <a className="btn btn-sm btn-outline-secondary" href="/feed.atom" title="Atom フィード">
          フィード
        </a>
      </div>
      {error && <p className="error">{error}</p>}
      {timelines.length > 0 && (
        <section className="timeline-activity">
          <h2 className="timeline-activity-head">タイムラインの新着（{site.timeline_activity_days}日間）</h2>
          <ul className="list-group shadow-sm recent-list">
            {timelines.map((t) => (
              <li key={t.id} className="list-group-item">
                <a
                  className="recent-title"
                  href={pagePath(t.id)}
                  onClick={(e) => (e.preventDefault(), navigate(pagePath(t.id)))}
                >
                  <span className="tree-icon">{t.icon || '📄'}</span>
                  {displayTitle(t.title)}
                </a>
                <span className="timeline-activity-counts">
                  {!!unread[t.id] && (
                    <span className="badge rounded-pill text-bg-danger" title="前に開いたあとの新しい投稿・返信">
                      新着 {unread[t.id]}
                    </span>
                  )}
                  {t.posts > 0 && <span className="badge rounded-pill text-bg-primary">投稿 {t.posts}</span>}
                  {t.replies > 0 && <span className="badge rounded-pill text-bg-info">返信 {t.replies}</span>}
                </span>
                <span className="recent-meta" title={new Date(t.latest_at).toLocaleString('ja-JP')}>
                  最新 {ago(t.latest_at)}
                  {t.latest_by && ` · ${t.latest_by}`}
                </span>
              </li>
            ))}
          </ul>
        </section>
      )}
      {items?.length === 0 && <p className="muted">まだページがありません</p>}
      {!!items?.length && (
        <ul className="list-group shadow-sm recent-list">
          {items.map((it) => (
            <li key={it.id} className="list-group-item">
              <a
                className="recent-title"
                href={pagePath(it.id)}
                onClick={(e) => (e.preventDefault(), navigate(pagePath(it.id)))}
              >
                <span className="tree-icon">{it.icon || '📄'}</span>
                {displayTitle(it.title)}
                {it.is_draft && <span className="badge text-bg-secondary ms-2">下書き</span>}
              </a>
              <span className="recent-meta" title={new Date(it.updated_at).toLocaleString('ja-JP')}>
                {ago(it.updated_at)}
                {it.updated_by && ` · ${it.updated_by}`}
              </span>
              {it.snippet && <p className="recent-snippet">{it.snippet}</p>}
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
