import { lazy, Suspense, useCallback, useEffect, useState } from 'react'
import { accessBadge } from '../access'
import { api, type ThreadSummary } from '../api'
import { displayTitle, useApp } from '../AppContext'
import { seenQuery } from '../seen'
import { navigate, pagePath, useSearch } from '../router'
import { ago } from '../time'
import Avatar from './Avatar'

// 投稿欄は BlockNote を使うので、編集者にだけ後から読み込む
const QuickPost = lazy(() => import('./Editor').then((m) => ({ default: m.QuickPost })))

/** 掲示板：スレッド（子ページ）を、最後の動き（スレッドか、その下の返信の一番新しい投稿）の新しい順に一覧で出す */
export default function Board({ pageId }: { pageId: number }) {
  const { me, editing, markTimelineSeen } = useApp()
  const [composing, setComposing] = useState(false)
  // サイドバーの「＋ 新しいスレッド」（?new=1）から来たら、投稿欄を開く（URL からは消す）
  const search = useSearch()
  useEffect(() => {
    if (new URLSearchParams(search).get('new') !== '1') return
    setComposing(true)
    history.replaceState(null, '', location.pathname)
  }, [search])
  const [pinned, setPinned] = useState<ThreadSummary[]>([])
  const [threads, setThreads] = useState<ThreadSummary[]>([])
  const [hasMore, setHasMore] = useState(false)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)

  // 開いたら新着を消す（サイドバーの「新着 N」）
  useEffect(() => {
    markTimelineSeen(pageId)
  }, [markTimelineSeen, pageId])

  const load = useCallback(
    async (before?: ThreadSummary) => {
      setLoading(true)
      setError(null)
      try {
        // ゲストは、スレッドを開いた時刻をブラウザに残した分から送る（ログイン中はサーバーにある）
        const r = await api.threads(pageId, before, me ? '' : seenQuery())
        if (!before) setPinned(r.pinned)
        setThreads((ts) => (before ? [...ts, ...r.threads.filter((t) => !ts.some((x) => x.id === t.id))] : r.threads))
        setHasMore(r.has_more)
      } catch (e) {
        setError((e as Error).message)
        setHasMore(false)
      } finally {
        setLoading(false)
      }
    },
    [pageId, me],
  )
  useEffect(() => {
    load()
  }, [load])

  return (
    <section className="timeline board">
      {editing &&
        (composing ? (
          <Suspense fallback={<div className="card shadow-sm quick-post quick-post-loading" />}>
            <QuickPost
              parentId={pageId}
              withTitle
              chooseAccess
              autoFocus
              submitLabel="スレッドを作る"
              onCancel={() => setComposing(false)}
              onPosted={(p) => navigate(pagePath(p.id))}
            />
          </Suspense>
        ) : (
          <div>
            <button type="button" className="btn btn-sm btn-primary" onClick={() => setComposing(true)}>
              ＋ 新しいスレッド
            </button>
          </div>
        ))}
      {(pinned.length > 0 || threads.length > 0) && (
        <ul className="list-group shadow-sm board-threads">
          {pinned.map((t) => (
            <ThreadRow key={t.id} t={t} />
          ))}
          {threads.map((t) => (
            <ThreadRow key={t.id} t={t} />
          ))}
        </ul>
      )}
      {error && <p className="error">{error}</p>}
      {!loading && !error && pinned.length + threads.length === 0 && (
        <p className="muted text-center py-4">まだスレッドがありません</p>
      )}
      <div className="timeline-sentinel">
        {loading && <span className="muted small">読み込み中…</span>}
        {!loading && hasMore && (
          <button className="btn btn-sm btn-outline-secondary" onClick={() => load(threads[threads.length - 1])}>
            もっと見る
          </button>
        )}
      </div>
    </section>
  )
}

/** スレッドの一覧の1行：タイトルと印、作った人・返信数・最後の動き */
export function ThreadRow({ t, showBoard = false }: { t: ThreadSummary; showBoard?: boolean }) {
  const access = accessBadge(t)
  const href = pagePath(t.id)
  return (
    <li className={`list-group-item board-thread${t.is_pinned ? ' pinned' : ''}`}>
      <div className="board-thread-title">
        {t.is_pinned && <span title="固定">📌</span>}
        <a href={href} onClick={(e) => (e.preventDefault(), navigate(href))} className={t.is_draft ? 'draft' : ''}>
          {t.icon && `${t.icon} `}
          {displayTitle(t.title)}
        </a>
        {t.is_new && (
          <span className="badge text-bg-danger" title="前に開いたあとに立ったスレッド">
            NEW
          </span>
        )}
        {t.unread > 0 && (
          <span className="badge rounded-pill text-bg-danger" title="前にこのスレッドを開いたあとの返信">
            未読 {t.unread}
          </span>
        )}
        {t.publish_at ? (
          <span className="badge text-bg-warning" title="この日時に公開されます。それまでは作った人と管理者だけが見られます">
            ⏰ 予約
          </span>
        ) : (
          t.is_draft && <span className="badge text-bg-secondary">下書き</span>
        )}
        {access && (
          <span className="badge text-bg-light border" title="公開範囲を限っています（返信も含む）">
            {access}
          </span>
        )}
        {t.is_locked && (
          <span className="badge text-bg-light border" title="ロック中（編集できるのは作った人と管理者だけ）">
            🔐
          </span>
        )}
      </div>
      <div className="board-thread-meta muted small">
        {showBoard && t.board && (
          <span>
            {t.board.icon && `${t.board.icon} `}
            {displayTitle(t.board.title)}
          </span>
        )}
        <span className="board-thread-author">
          <Avatar url={t.created_by?.avatar} name={t.created_by?.name} size={18} />
          {t.created_by?.name ?? '（不明）'}
        </span>
        <span>返信 {t.replies}</span>
        <span title={new Date(t.last_activity_at).toLocaleString('ja-JP')}>
          {t.replies > 0 && t.last_by ? `最後の返信：${t.last_by.name}・` : ''}
          {ago(t.last_activity_at)}
        </span>
      </div>
    </li>
  )
}
