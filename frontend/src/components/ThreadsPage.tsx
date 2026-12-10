import { useCallback, useEffect, useState } from 'react'
import { api, type ThreadSummary } from '../api'
import { useApp } from '../AppContext'
import { navigate, pagePath, useSearch } from '../router'
import { seenQuery } from '../seen'
import { ThreadRow } from './Board'

/** すべての掲示板のスレッド（新着スレッド）：最後の動きの新しい順。「未読だけ」は ?unread=1 */
export default function ThreadsPage() {
  const { me, pages, reloadPages, setEditing } = useApp()
  const noBoards = !pages.some((p) => p.layout === 'board')
  const [creating, setCreating] = useState(false)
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

  // 掲示板が1つも無い（作ったばかりのサイト）：トップがここへ来るので、管理者には作る入口を出す
  const createBoard = async () => {
    setCreating(true)
    setError(null)
    try {
      const p = await api.createPage(null, '掲示板', undefined, false, '💬')
      await api.updateSettings(p.id, { layout: 'board' })
      await reloadPages()
      navigate(pagePath(p.id))
    } catch (e) {
      setError((e as Error).message)
      setCreating(false)
    }
  }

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
      {!loading && threads.length === 0 && noBoards && (
        <div className="text-center py-4 vstack gap-3 align-items-center">
          <p className="muted m-0">まだ掲示板がありません</p>
          {me?.is_admin && (
            <div className="hstack gap-2">
              <button className="btn btn-sm btn-primary" disabled={creating} onClick={createBoard}>
                ＋ 掲示板を作る
              </button>
              <button className="btn btn-sm btn-outline-secondary" onClick={() => setEditing(true)}>
                ✎ 編集モードにする
              </button>
            </div>
          )}
          {me?.is_admin && (
            <p className="muted small m-0">
              編集モードでは、サイドバーの「ページ」から案内のページなども作れます（ページの「…」→ 表示形式で掲示板にもできます）
            </p>
          )}
        </div>
      )}
      {!loading && !error && threads.length === 0 && !noBoards && (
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
