import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { othersPostForMe } from '../access'
import { api, type BoardReplies, type BoardReply, type PageDetail, type RepliesSpan } from '../api'
import { useApp } from '../AppContext'
import { InteractionsContext, useInteractionsStore } from '../interactions'
import { NewSinceContext, newSince } from '../seen'
import { firstNewReply, mergeReplies, quoteBlocks, replyAnchor } from '../boardThread'
import BlockView from './BlockView'
import { ReactionBar } from './Interactions'
import { LockButton, PostHead, TrashButton, trashPost } from './Thread'

// 返信欄は BlockNote を使うので、編集者が開いたときに初めて読み込む
const QuickPost = lazy(() => import('./Editor').then((m) => ({ default: m.QuickPost })))

/** 一度に読む返信の数（サーバーの既定と同じ）と、まとめて読むときの数（サーバーの上限） */
const PAGE = 50
const PAGE_MAX = 200

/** 返信欄を開いている先：スレッドそのもの（null）か返信。quote なら引用して返信 */
type Target = { to: BoardReply | null; quote: boolean }

/** 「>> 番号」にマウスを乗せたときに出す返信先 */
type Peek = { id: number; top: number; left: number; post: PageDetail | null }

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
 * 掲示板のスレッドの返信を、古い順の一列で出す。長いスレッドでも速く開けるように、本文は見ている辺りの分だけを
 * サーバーから範囲ごとに読み（`/replies`）、上下の端に近づいたら続きを読む。番号と返信先はサーバーが振る。
 * 返信への返信には「>> 番号」を付け、押すとその返信へ移る（読んでいなければその辺りを読み直す）。
 * 各返信から「返信」「引用して返信」ができる
 */
export default function BoardThread({ id }: { id: number }) {
  const { me, pages, editing, reloadPages, markTimelineSeen } = useApp()
  const meId = me?.id ?? null
  const store = useInteractionsStore()
  const { merge } = store
  const [items, setItems] = useState<BoardReply[]>([])
  const [total, setTotal] = useState(0)
  const [hasBefore, setHasBefore] = useState(false)
  const [hasAfter, setHasAfter] = useState(false)
  const [loaded, setLoaded] = useState(false)
  /** 開いたときの位置へ移り終えた（それまでは端に近づいても続きを読まない） */
  const [positioned, setPositioned] = useState(false)
  const [loading, setLoading] = useState<'before' | 'after' | 'all' | null>(null)
  /** タブに戻ったときに見つけた、読み込んでいない新しい返信の数 */
  const [fresh, setFresh] = useState(0)
  /** 「NEW」を付ける境目（前にこのスレッドを開いた時刻から） */
  const [since, setSince] = useState<number | null>(null)
  const [target, setTarget] = useState<Target | null>(null)
  const [peek, setPeek] = useState<Peek | null>(null)

  // 非同期の処理から今の値を見るため
  const itemsRef = useRef(items)
  const hasAfterRef = useRef(hasAfter)
  useLayoutEffect(() => {
    itemsRef.current = items
    hasAfterRef.current = hasAfter
  }, [items, hasAfter])
  const busy = useRef(false)
  /** 描き終えたあと（返信の並びが変わったあと）に一度だけ行うこと：位置へ移る、前に足した分だけ戻す */
  const afterRender = useRef<(() => void) | null>(null)
  useLayoutEffect(() => {
    const f = afterRender.current
    afterRender.current = null
    f?.()
  }, [items])

  /** 読んだ範囲を反映する。replace は今の範囲を捨てて入れ替える */
  const apply = useCallback(
    (r: BoardReplies, how: 'replace' | 'before' | 'after') => {
      merge(r.interactions)
      setTotal(r.total)
      if (how === 'replace') {
        setItems(r.items)
        setHasBefore(r.has_before)
        setHasAfter(r.has_after)
      } else {
        setItems((cur) => mergeReplies(cur, r.items))
        if (how === 'before') setHasBefore(r.has_before)
        else setHasAfter(r.has_after)
      }
      if (how !== 'before' && !r.has_after) setFresh(0)
    },
    [merge],
  )

  /** refId の返信が画面上で今の位置に残るように、描き直したあとでスクロールを戻す（上に返信を足すとき） */
  const keepPosition = (refId: number) => {
    const top = document.getElementById(anchorOf(refId))?.getBoundingClientRect().top
    if (top === undefined) return
    afterRender.current = () => {
      const now = document.getElementById(anchorOf(refId))?.getBoundingClientRect().top
      if (now !== undefined) window.scrollBy(0, now - top)
    }
  }

  /** around の返信の辺りを読み直す（無ければ最新）。今読んでいる数くらいまでまとめて読む */
  const reload = useCallback(
    async (around?: number) => {
      const limit = Math.min(Math.max(itemsRef.current.length, PAGE), PAGE_MAX)
      const r =
        (around !== undefined ? await api.replies(id, { around }, limit).catch(() => null) : null) ??
        (await api.replies(id, {}, limit).catch(() => null))
      if (r) apply(r, 'replace')
      return r
    },
    [id, apply],
  )

  // 開いたとき：開いた時刻を残して NEW の境目を決め、#reply-<id> があればその辺り、無ければサーバーが決める位置
  // （前に開いたあとの最初の返信が最新の範囲より前にあればそこから、無ければ最新）を読んで、そこへ移る
  const firstSince = useRef<number | null>(null)
  useEffect(() => {
    let alive = true
    ;(async () => {
      const v = newSince(await markTimelineSeen(id))
      // 開発時の StrictMode で2回呼ばれても、早い方（本当の前回）を使う
      const s = firstSince.current === null ? v : Math.min(firstSince.current, v)
      firstSince.current = s
      if (!alive) return
      setSince(s)
      const anchor = replyAnchor(location.hash)
      const span: RepliesSpan = { seen: Math.floor(s / 1000) }
      const near = anchor !== null ? await api.replies(id, { around: anchor }).catch(() => null) : null
      const r = near ?? (await api.replies(id, span).catch(() => null))
      if (!alive || !r) return
      afterRender.current = () => {
        if (near && anchor !== null) scrollToReply(anchor)
        else {
          const first = firstNewReply(r.items, s, meId)
          const to = first ?? r.items[r.items.length - 1]
          if (to) document.getElementById(anchorOf(to.id))?.scrollIntoView({ block: first ? 'start' : 'nearest' })
        }
        // 移ったあとで、端に近づいたら続きを読むようにする
        requestAnimationFrame(() => setPositioned(true))
      }
      apply(r, 'replace')
      setLoaded(true)
    })()
    return () => {
      alive = false
    }
  }, [id, meId, markTimelineSeen, apply])

  /** 前・後の続きを読む */
  const loadMore = useCallback(
    async (dir: 'before' | 'after') => {
      const cur = itemsRef.current
      if (busy.current || cur.length === 0) return
      busy.current = true
      setLoading(dir)
      try {
        const base = dir === 'before' ? cur[0] : cur[cur.length - 1]
        const r = await api.replies(id, dir === 'before' ? { before: base.id } : { after: base.id })
        if (dir === 'before') keepPosition(base.id)
        apply(r, dir)
      } catch {
        // 基準の返信がゴミ箱へ移ったなど：今の辺りを読み直す
        await reload(cur[Math.floor(cur.length / 2)]?.id)
      } finally {
        busy.current = false
        setLoading(null)
      }
    },
    [id, apply, reload],
  )

  /** すべての返信を読む（ブラウザのページ内検索のため）。前・後を上限の数ずつ */
  const loadAll = async () => {
    if (busy.current) return
    busy.current = true
    setLoading('all')
    try {
      let cur = itemsRef.current
      let before = hasBefore
      while (before && cur.length > 0) {
        const r = await api.replies(id, { before: cur[0].id }, PAGE_MAX)
        keepPosition(cur[0].id)
        apply(r, 'before')
        cur = mergeReplies(cur, r.items)
        before = r.has_before
      }
      let after = hasAfterRef.current
      while (after && cur.length > 0) {
        const r = await api.replies(id, { after: cur[cur.length - 1].id }, PAGE_MAX)
        apply(r, 'after')
        cur = mergeReplies(cur, r.items)
        after = r.has_after
      }
    } catch {
      await reload()
    } finally {
      busy.current = false
      setLoading(null)
    }
  }

  // 上下の端に近づいたら続きを読む（開いたときの位置へ移ったあとから）
  const topSentinel = useRef<HTMLDivElement>(null)
  const bottomSentinel = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!positioned) return
    const watch = (el: HTMLElement | null, dir: 'before' | 'after') => {
      if (!el) return null
      const io = new IntersectionObserver((es) => es.some((e) => e.isIntersecting) && loadMore(dir), {
        rootMargin: '600px 0px',
      })
      io.observe(el)
      return io
    }
    const ios = [
      hasBefore ? watch(topSentinel.current, 'before') : null,
      hasAfter ? watch(bottomSentinel.current, 'after') : null,
    ]
    return () => ios.forEach((io) => io?.disconnect())
  }, [positioned, hasBefore, hasAfter, loadMore])

  // タブに戻ったとき：最後まで読んでいれば、新しい返信があるかを確かめる
  useEffect(() => {
    const onVisible = async () => {
      if (document.visibilityState !== 'visible' || hasAfterRef.current) return
      const last = itemsRef.current[itemsRef.current.length - 1]
      const r = await api.replies(id, last ? { after: last.id } : {}, 1).catch(() => null)
      if (!r) return
      const n = last ? r.total - last.seq : r.total
      setFresh(n > 0 ? n : 0)
    }
    document.addEventListener('visibilitychange', onVisible)
    return () => document.removeEventListener('visibilitychange', onVisible)
  }, [id])

  /** 新しい返信を読む（タブに戻ったときのお知らせから） */
  const loadFresh = async () => {
    setFresh(0)
    if (itemsRef.current.length === 0) await reload()
    else await loadMore('after')
  }

  /** その返信へ移る。読んでいなければ、その辺りを読み直してから */
  const jumpTo = async (rid: number) => {
    setPeek(null)
    if (itemsRef.current.some((r) => r.id === rid)) {
      scrollToReply(rid)
      return
    }
    afterRender.current = () => scrollToReply(rid)
    if (!(await reload(rid))) afterRender.current = null
  }

  const onPosted = async (p: PageDetail) => {
    setTarget(null)
    history.replaceState(null, '', `${location.pathname}#${anchorOf(p.id)}`)
    afterRender.current = () => scrollToReply(p.id)
    const last = itemsRef.current[itemsRef.current.length - 1]
    // 最後まで読んでいれば差分だけを足す。そうでなければ書いた返信の辺りを読み直す
    if (!hasAfterRef.current && last) {
      const r = await api.replies(id, { after: last.id }, PAGE_MAX).catch(() => null)
      if (r && !r.has_after) {
        apply(r, 'after')
        return
      }
    }
    await reload(p.id)
  }

  const remove = async (r: BoardReply) => {
    if (!(await trashPost({ ...r, replies: [] }, '返信'))) return
    // 消した返信とその下の返信が抜け、番号が詰まるので、今の辺りを読み直す
    const cur = itemsRef.current
    const i = cur.findIndex((x) => x.id === r.id)
    const near = cur[i - 1] ?? cur[i + 1]
    await reload(near?.id)
    reloadPages()
  }

  const setLocked = (rid: number, is_locked: boolean) =>
    setItems((cur) => cur.map((x) => (x.id === rid ? { ...x, is_locked } : x)))

  /** 「>> 番号」にマウスを乗せたとき：返信先を小さな枠で見せる（読んでいなければ1件だけ取る） */
  const peekCache = useRef(new Map<number, PageDetail>())
  const showPeek = async (rid: number, el: HTMLElement) => {
    const rect = el.getBoundingClientRect()
    const local = itemsRef.current.find((r) => r.id === rid) ?? peekCache.current.get(rid) ?? null
    const left = Math.max(8, Math.min(rect.left, window.innerWidth - 420))
    setPeek({ id: rid, top: rect.bottom + 4, left, post: local })
    if (local) return
    const post = await api.getPage(rid).catch(() => null)
    if (!post) return
    peekCache.current.set(rid, post)
    setPeek((cur) => (cur?.id === rid ? { ...cur, post } : cur))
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

  const first = items[0]
  const last = items[items.length - 1]

  return (
    <InteractionsContext.Provider value={store}>
      <NewSinceContext.Provider value={since}>
        <div className="board-thread-replies">
          {(hasBefore || hasAfter) && (
            <div className="board-replies-bar small muted">
              <span>
                全 {total} 件中 {first?.seq ?? 0}〜{last?.seq ?? 0} を表示
              </span>
              <button
                type="button"
                className="btn btn-sm btn-link text-decoration-none p-0"
                disabled={loading !== null}
                onClick={loadAll}
              >
                {loading === 'all' ? '読み込み中…' : 'すべて読み込む'}
              </button>
            </div>
          )}
          {hasBefore && first && (
            <div ref={topSentinel} className="board-replies-more">
              <button
                type="button"
                className="btn btn-sm btn-outline-secondary"
                disabled={loading !== null}
                onClick={() => loadMore('before')}
              >
                {loading === 'before' ? '読み込み中…' : `▲ 前の返信を読む（残り ${first.seq - 1} 件）`}
              </button>
            </div>
          )}
          {items.length > 0 && (
            <ol className="board-replies">
              {items.map((r) => (
                <li key={r.id} id={anchorOf(r.id)} className="board-reply">
                  <PostHead p={r} lead={<span className="board-reply-seq">{r.seq}</span>} lockInChildren>
                    {r.reply_to !== null && r.reply_to_id !== null && (
                      <button
                        type="button"
                        className="btn btn-sm btn-link text-decoration-none p-0 board-reply-to"
                        title={`${r.reply_to} への返信`}
                        onClick={() => jumpTo(r.reply_to_id!)}
                        onPointerEnter={(e) => e.pointerType === 'mouse' && showPeek(r.reply_to_id!, e.currentTarget)}
                        onPointerLeave={() => setPeek(null)}
                      >
                        &gt;&gt; {r.reply_to}
                      </button>
                    )}
                    <span className="ms-auto" />
                    <LockButton p={r} onChange={(l) => setLocked(r.id, l)} />
                    {editing && !r.is_locked && !othersPostForMe(pages, me, r) && (
                      <TrashButton onClick={() => remove(r)} />
                    )}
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
          {hasAfter && last && (
            <div ref={bottomSentinel} className="board-replies-more">
              <button
                type="button"
                className="btn btn-sm btn-outline-secondary"
                disabled={loading !== null}
                onClick={() => loadMore('after')}
              >
                {loading === 'after' ? '読み込み中…' : `▼ 続きを読む（残り ${total - last.seq} 件）`}
              </button>
            </div>
          )}
          {fresh > 0 && !hasAfter && (
            <div className="board-replies-more">
              <button type="button" className="btn btn-sm btn-outline-primary" onClick={loadFresh}>
                新しい返信が {fresh} 件あります
              </button>
            </div>
          )}
          {loaded && total === 0 && !editing && <p className="muted small">まだ返信はありません</p>}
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
        {peek && (
          <div className="board-reply-peek card shadow" style={{ top: peek.top, left: peek.left }}>
            {peek.post ? (
              <>
                <PostHead p={peek.post} />
                <BlockView blocks={peek.post.content} />
              </>
            ) : (
              <span className="muted small">読み込み中…</span>
            )}
          </div>
        )}
      </NewSinceContext.Provider>
    </InteractionsContext.Provider>
  )
}
