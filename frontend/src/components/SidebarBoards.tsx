import { useEffect, useRef, useState } from 'react'
import { api, type PageSummary, type ThreadSummary } from '../api'
import { childrenMap, displayTitle, useApp } from '../AppContext'
import { navigate, pagePath, useRoute, useSearch } from '../router'
import { seenQuery } from '../seen'

/** 板の案内に出すスレッドの数 */
const CONTEXT_THREADS = 6

/** 掲示板の「＋ 新しいスレッド」の行き先（掲示板のページで投稿欄を開く） */
const newThreadPath = (boardId: number) => `${pagePath(boardId)}?new=1`

const link = (path: string, onPick?: () => void) => (e: React.MouseEvent) => {
  e.preventDefault()
  onPick?.()
  navigate(path)
}

/**
 * 「＋ 新しいスレッド」。行き先の掲示板が決まっていればそこへ、決まっていなければ掲示板を選ぶ。
 * ログインしている人だけ
 */
function NewThreadButton({ boards, current, onPick }: { boards: PageSummary[]; current: number | null; onPick: () => void }) {
  const { me } = useApp()
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => ref.current && !ref.current.contains(e.target as Node) && setOpen(false)
    document.addEventListener('mousedown', onDown)
    return () => document.removeEventListener('mousedown', onDown)
  }, [open])
  if (!me || boards.length === 0) return null
  const target = current ?? (boards.length === 1 ? boards[0].id : null)
  const go = (id: number) => {
    setOpen(false)
    onPick()
    navigate(newThreadPath(id))
  }
  return (
    <div className="dropdown p-2 pb-0" ref={ref}>
      <button
        type="button"
        className="btn btn-sm btn-primary w-100"
        aria-expanded={open}
        onClick={() => (target !== null ? go(target) : setOpen((o) => !o))}
      >
        ＋ 新しいスレッド
      </button>
      {/* サイドバーはスクロール領域なので、浮かせずにボタンの下に広げる */}
      <ul className={`dropdown-menu side-add-menu${open ? ' show' : ''}`}>
        <li>
          <h6 className="dropdown-header">どの掲示板に？</h6>
        </li>
        {boards.map((b) => (
          <li key={b.id}>
            <button className="dropdown-item" onClick={() => go(b.id)}>
              {b.icon || '💬'} {displayTitle(b.title)}
            </button>
          </li>
        ))}
      </ul>
    </div>
  )
}

/**
 * 板の一覧（掲示板専用のサイトで、サイドバーの一番上）：「＋ 新しいスレッド」、すべてのスレッド・未読だけ、
 * 掲示板ごとの新着の数
 */
export function BoardListCard({ current, onPick }: { current: number | null; onPick: () => void }) {
  const { pages, unread } = useApp()
  const route = useRoute()
  const unreadOnly = new URLSearchParams(useSearch()).get('unread') === '1'
  const boards = pages.filter((p) => p.layout === 'board')
  const item = (path: string, active: boolean, label: React.ReactNode) => (
    <a className={`side-link${active ? ' active' : ''}`} href={path} onClick={link(path, onPick)}>
      {label}
    </a>
  )
  return (
    <div className="card side-card shadow-sm">
      <div className="card-header text-center brand-font">掲示板</div>
      <NewThreadButton boards={boards} current={current} onPick={onPick} />
      <nav className="side-links">
        {item('/threads', route.name === 'threads' && !unreadOnly, <>📰 すべてのスレッド</>)}
        {item('/threads?unread=1', route.name === 'threads' && unreadOnly, <>🔔 未読だけ</>)}
        {boards.length > 0 && <hr className="my-1" />}
        {boards.map((b) =>
          item(
            pagePath(b.id),
            route.name === 'page' && route.id === b.id,
            <>
              <span className="tree-icon">{b.icon || '💬'}</span>
              <span className="flex-grow-1">{displayTitle(b.title)}</span>
              {!!unread[b.id] && (
                <span className="tree-badge tree-badge-new" title="前に開いたあとの新しいスレッド・返信">
                  新着 {unread[b.id]}
                </span>
              )}
            </>,
          ),
        )}
      </nav>
    </div>
  )
}

/** 案内（掲示板専用のサイトで、管理者でない人に）：掲示板でない最上位のページ（使い方・ルールなど） */
export function GuideCard({ onPick }: { onPick: () => void }) {
  const { pages } = useApp()
  const route = useRoute()
  const items = (childrenMap(pages).get(null) ?? []).filter((p) => p.layout !== 'board')
  if (items.length === 0) return null
  return (
    <div className="card side-card shadow-sm mt-3">
      <div className="card-header text-center brand-font">案内</div>
      <nav className="side-links small">
        {items.map((p) => (
          <a
            key={p.id}
            className={`side-link${route.name === 'page' && route.id === p.id ? ' active' : ''}`}
            href={pagePath(p.id)}
            onClick={link(pagePath(p.id), onPick)}
          >
            <span className="tree-icon">{p.icon || '📄'}</span>
            {displayTitle(p.title)}
          </a>
        ))}
      </nav>
    </div>
  )
}

/** 板の案内（掲示板・スレッド・返信を開いているとき）：その掲示板の最近動いたスレッドと未読の印 */
export function BoardContextCard({ board, currentId, onPick }: { board: PageSummary; currentId: number; onPick: () => void }) {
  const { me, pages } = useApp()
  const [threads, setThreads] = useState<ThreadSummary[] | null>(null)
  // 開いているページが変わるたびに読み直す（スレッドを読むと未読が消えるので）
  useEffect(() => {
    let alive = true
    api
      .threads(board.id, undefined, me ? '' : seenQuery())
      .then((r) => alive && setThreads([...r.pinned, ...r.threads].slice(0, CONTEXT_THREADS)))
      .catch(() => alive && setThreads([]))
    return () => {
      alive = false
    }
  }, [board.id, currentId, me])
  const boards = pages.filter((p) => p.layout === 'board')
  return (
    <div className="card side-card shadow-sm mt-3">
      <div className="card-header text-center brand-font">
        <a href={pagePath(board.id)} onClick={link(pagePath(board.id), onPick)} className="text-reset text-decoration-none">
          {board.icon || '💬'} {displayTitle(board.title)}
        </a>
      </div>
      <NewThreadButton boards={boards} current={board.id} onPick={onPick} />
      <nav className="side-links small">
        {threads === null && <span className="muted px-3 py-1">読み込み中…</span>}
        {threads?.length === 0 && <span className="muted px-3 py-1">まだスレッドがありません</span>}
        {threads?.map((t) => (
          <a
            key={t.id}
            className={`side-link${t.id === currentId ? ' active' : ''}`}
            href={pagePath(t.id)}
            onClick={link(pagePath(t.id), onPick)}
            title={displayTitle(t.title)}
          >
            {t.is_pinned && <span>📌</span>}
            <span className="side-link-text">{displayTitle(t.title)}</span>
            {t.unread > 0 ? (
              <span className="tree-badge tree-badge-new" title="前にこのスレッドを開いたあとの返信">
                {t.unread}
              </span>
            ) : (
              t.is_new && (
                <span className="tree-badge tree-badge-new" title="前に開いたあとに立ったスレッド">
                  NEW
                </span>
              )
            )}
          </a>
        ))}
        {threads && threads.length > 0 && (
          <a className="side-link muted" href={pagePath(board.id)} onClick={link(pagePath(board.id), onPick)}>
            すべて見る →
          </a>
        )}
      </nav>
    </div>
  )
}
