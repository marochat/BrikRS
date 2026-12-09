import { lazy, Suspense, useEffect, useMemo, useRef, useState } from 'react'
import { othersPostForMe } from '../access'
import { api, type PageDetail, type PostNode } from '../api'
import { useApp } from '../AppContext'
import { NewSinceContext, newSince } from '../seen'
import { flattenReplies, quoteBlocks, replyAnchor, type FlatReply } from '../boardThread'
import BlockView from './BlockView'
import { ReactionBar } from './Interactions'
import { LockButton, PostHead, TrashButton, trashPost } from './Thread'

// 返信欄は BlockNote を使うので、編集者が開いたときに初めて読み込む
const QuickPost = lazy(() => import('./Editor').then((m) => ({ default: m.QuickPost })))

/** 返信欄を開いている先：スレッドそのもの（null）か返信。quote なら引用して返信 */
type Target = { to: FlatReply | null; quote: boolean }

const anchorOf = (id: number) => `reply-${id}`

/** そのページの位置へ移り、少しのあいだ目立たせる */
function scrollToReply(id: number) {
  const el = document.getElementById(anchorOf(id))
  if (!el) return
  el.scrollIntoView({ block: 'center' })
  el.classList.remove('flash')
  void el.offsetWidth
  el.classList.add('flash')
}

/**
 * 掲示板のスレッドの返信を、古い順の一列で出す（データは返信の木のまま）。
 * 返信への返信には「>> 番号」を付け、押すとその返信へ移る。各返信から「返信」「引用して返信」ができる
 */
export default function BoardThread({ id, replies: initial }: { id: number; replies: PostNode[] }) {
  const { me, pages, editing, reloadPages, markTimelineSeen } = useApp()
  const [replies, setReplies] = useState(initial)
  /** 「NEW」を付ける境目（前にこのスレッドを開いた時刻から）。開いた時刻を残して、掲示板の一覧の「未読」を消す */
  const [since, setSince] = useState<number | null>(null)
  useEffect(() => {
    markTimelineSeen(id).then((prev) => {
      const v = newSince(prev)
      // 開発時の StrictMode で2回呼ばれても、早い方（本当の前回）を使う
      setSince((s) => (s === null ? v : Math.min(s, v)))
    })
  }, [markTimelineSeen, id])
  const [target, setTarget] = useState<Target | null>(null)
  const flat = useMemo(() => flattenReplies(replies), [replies])

  // 開いたときの位置（一度だけ）：URL の #reply-<id> があればその返信（返信のページの「スレッドの中で見る」から来たとき）。
  // 無ければ、前に開いたあとの最初の返信（「NEW」の付く他の人の返信）、それも無ければ一番新しい返信が見えるところまで
  // （長いスレッドで、最新までスクロールしなくて済むように。短ければ動かない）。NEW の境目が決まってから
  const positioned = useRef(false)
  useEffect(() => {
    if (positioned.current) return
    const to = replyAnchor(location.hash)
    if (to !== null) {
      positioned.current = true
      requestAnimationFrame(() => scrollToReply(to))
      return
    }
    if (since === null) return
    positioned.current = true
    const firstNew = flat.find(
      (r) => !r.is_draft && r.created_by_id !== (me?.id ?? null) && Date.parse(r.created_at) > since,
    )
    const target = firstNew ?? flat[flat.length - 1]
    if (!target) return
    requestAnimationFrame(() =>
      document.getElementById(anchorOf(target.id))?.scrollIntoView({ block: firstNew ? 'start' : 'nearest' }),
    )
  }, [since, flat, me])

  /** 返信の木を読み直す（返信を足した・ゴミ箱へ移したあと） */
  const reload = async () => {
    const t = await api.thread(id).catch(() => null)
    if (t) setReplies(t.replies)
  }

  const onPosted = async (p: PageDetail) => {
    setTarget(null)
    await reload()
    history.replaceState(null, '', `${location.pathname}#${anchorOf(p.id)}`)
    requestAnimationFrame(() => scrollToReply(p.id))
  }

  const remove = async (r: FlatReply) => {
    if (!(await trashPost(r, '返信'))) return
    await reload()
    reloadPages()
  }

  const setLocked = (rid: number, is_locked: boolean) => {
    const walk = (rs: PostNode[]): PostNode[] =>
      rs.map((x) => (x.id === rid ? { ...x, is_locked } : { ...x, replies: walk(x.replies) }))
    setReplies(walk)
  }

  const composer = (t: Target) => (
    <Suspense fallback={<div className="card shadow-sm quick-post quick-post-loading" />}>
      <QuickPost
        // 引用の中身は作ったときだけ使うので、先が変わったら作り直す
        key={`${t.to?.id ?? 'thread'}-${t.quote}`}
        parentId={t.to?.id ?? id}
        initialContent={t.quote && t.to ? quoteBlocks(t.to.content) : []}
        onPosted={onPosted}
        onCancel={() => setTarget(null)}
        submitLabel="返信"
        autoFocus
      />
    </Suspense>
  )

  return (
    <NewSinceContext.Provider value={since}>
      <div className="board-thread-replies">
        {flat.length > 0 && (
          <ol className="board-replies">
            {flat.map((r) => (
              <li key={r.id} id={anchorOf(r.id)} className="board-reply">
                <PostHead
                  p={r}
                  lead={<span className="board-reply-seq">{r.seq}</span>}
                  lockInChildren
                >
                  {r.replyTo !== null && (
                    <button
                      type="button"
                      className="btn btn-sm btn-link text-decoration-none p-0 board-reply-to"
                      title={`${r.replyTo} への返信`}
                      onClick={() => {
                        const parent = flat[r.replyTo! - 1]
                        if (parent) scrollToReply(parent.id)
                      }}
                    >
                      &gt;&gt; {r.replyTo}
                    </button>
                  )}
                  <span className="ms-auto" />
                  <LockButton p={r} onChange={(l) => setLocked(r.id, l)} />
                  {editing && !r.is_locked && !othersPostForMe(pages, me, r) && <TrashButton onClick={() => remove(r)} />}
                </PostHead>
                <BlockView blocks={r.content} />
                <ReactionBar id={r.id} />
                {editing && (
                  <div className="thread-actions">
                    <button
                      type="button"
                      className="btn btn-sm btn-link text-decoration-none p-0"
                      onClick={() => setTarget({ to: r, quote: false })}
                    >
                      💬 返信
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-link text-decoration-none p-0"
                      onClick={() => setTarget({ to: r, quote: true })}
                    >
                      ❝ 引用して返信
                    </button>
                  </div>
                )}
                {target?.to?.id === r.id && composer(target)}
              </li>
            ))}
          </ol>
        )}
        {flat.length === 0 && !editing && <p className="muted small">まだ返信はありません</p>}
        {editing &&
          (target && target.to === null ? (
            composer(target)
          ) : (
            <div className="thread-actions">
              <button
                type="button"
                className="btn btn-sm btn-link text-decoration-none p-0"
                onClick={() => setTarget({ to: null, quote: false })}
              >
                💬 スレッドに返信する
              </button>
            </div>
          ))}
      </div>
    </NewSinceContext.Provider>
  )
}
