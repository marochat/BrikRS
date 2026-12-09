import { useCallback, useEffect, useState } from 'react'
import { api, type ThreadSummary } from '../api'
import { useApp } from '../AppContext'
import { navigate, useSearch } from '../router'
import { seenQuery } from '../seen'
import { ThreadRow } from './Board'

/** すべての掲示板のスレッド（新着スレッド）：最後の動きの新しい順。「未読だけ」は ?unread=1 */
export default function ThreadsPage() {
  const { me } = useApp()
  const unreadOnly = new URLSearchParams(useSearch()).get('unread') === '1'
  const [threads, setThreads] = useState<ThreadSummary[]>([])
  const [hasMore, setHasMore] = useState(false)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(
    async (before?: ThreadSummary) => {
      setLoading(true)
      setError(null)
      try {
        // ゲストは、スレッドを開いた時刻をブラウザに残した分から送る（ログイン中はサーバーにある）
        const r = await api.allThreads({ before, seen: me ? '' : seenQuery(), unread: unreadOnly })
        setThreads((ts) => (before ? [...ts, ...r.threads.filter((t) => !ts.some((x) => x.id === t.id))] : r.threads))
        setHasMore(r.has_more)
      } catch (e) {
        setError((e as Error).message)
        setHasMore(false)
      } finally {
        setLoading(false)
      }
    },
    [me, unreadOnly],
  )
  useEffect(() => {
    load()
  }, [load])
  useEffect(() => {
    document.title = '新着スレッド'
  }, [])

  const tab = (unread: boolean, label: string) => (
    <li className="nav-item">
      <a
        className={`nav-link${unread === unreadOnly ? ' active' : ''}`}
        href={unread ? '/threads?unread=1' : '/threads'}
        onClick={(e) => (e.preventDefault(), navigate(unread ? '/threads?unread=1' : '/threads', true))}
      >
        {label}
      </a>
    </li>
  )

  return (
    <div className="admin vstack gap-3">
      <h1 className="brand-font fs-3 m-0">新着スレッド</h1>
      <ul className="nav nav-tabs">
        {tab(false, 'すべて')}
        {tab(true, '未読だけ')}
      </ul>
      {threads.length > 0 && (
        <ul className="list-group shadow-sm board-threads">
          {threads.map((t) => (
            <ThreadRow key={t.id} t={t} showBoard />
          ))}
        </ul>
      )}
      {error && <p className="error">{error}</p>}
      {!loading && !error && threads.length === 0 && (
        <p className="muted text-center py-4">{unreadOnly ? '未読のスレッドはありません' : 'まだスレッドがありません'}</p>
      )}
      <div className="timeline-sentinel">
        {loading && <span className="muted small">読み込み中…</span>}
        {!loading && hasMore && (
          <button className="btn btn-sm btn-outline-secondary" onClick={() => load(threads[threads.length - 1])}>
            もっと見る
          </button>
        )}
      </div>
    </div>
  )
}
