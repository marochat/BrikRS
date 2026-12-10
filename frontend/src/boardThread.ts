/** 掲示板のスレッドの一列表示：範囲ごとに読んだ返信の重ね合わせ・NEW の位置・引用 */

import type { BoardReply } from './api'

/** 読み込み済みの返信に、新しく読んだ分を重ねる（id で重ね、新しく読んだ方の番号で上書き）。古い順（投稿日時、同じなら id） */
export function mergeReplies(cur: BoardReply[], incoming: BoardReply[]): BoardReply[] {
  const byId = new Map(cur.map((r) => [r.id, r]))
  for (const r of incoming) byId.set(r.id, r)
  return [...byId.values()].sort((a, b) => Date.parse(a.created_at) - Date.parse(b.created_at) || a.id - b.id)
}

/** 前に開いたあとの最初の返信（他の人の、下書きでない、since より後）。NEW の付く最初の返信 */
export function firstNewReply(items: BoardReply[], since: number, me: number | null): BoardReply | undefined {
  return items.find((r) => !r.is_draft && r.created_by_id !== me && Date.parse(r.created_at) > since)
}

type Node = { type?: unknown; text?: unknown; content?: unknown; children?: unknown }

function inlineText(content: unknown): string {
  if (!Array.isArray(content)) return ''
  return (content as Node[])
    .map((c) => (c?.type === 'text' && typeof c.text === 'string' ? c.text : c?.type === 'link' ? inlineText(c.content) : ''))
    .join('')
}

/**
 * 引用する文：本文の文字だけを、ブロックごとに改行して（空の行は除く）、max 文字まで。
 * 引用元の中の引用（前の人の文）は入れない（引用を重ねると、誰の文か分からなくなるため）
 */
export function quoteText(blocks: unknown, max = 200): string {
  const lines: string[] = []
  const walk = (list: unknown) => {
    if (!Array.isArray(list)) return
    for (const b of list as Node[]) {
      if (b?.type === 'quote') continue
      const t = inlineText(b?.content).trim()
      if (t) lines.push(t)
      walk(b?.children)
    }
  }
  walk(blocks)
  const s = lines.join('\n')
  return [...s].length > max ? `${[...s].slice(0, max).join('')}…` : s
}

/** 「引用して返信」の返信欄の初めの中身：引用のブロックと、書き始める空の段落 */
export function quoteBlocks(blocks: unknown): unknown[] {
  const text = quoteText(blocks)
  return text
    ? [{ type: 'quote', content: [{ type: 'text', text, styles: {} }] }, { type: 'paragraph' }]
    : [{ type: 'paragraph' }]
}

/** URL の #reply-<id> の id */
export function replyAnchor(hash: string): number | null {
  const m = /^#reply-(\d+)$/.exec(hash)
  return m ? Number(m[1]) : null
}
