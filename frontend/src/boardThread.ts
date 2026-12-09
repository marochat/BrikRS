/** 掲示板のスレッドの一列表示：返信の木を古い順の一列にし、返信先を番号で示す */

import type { PostNode } from './api'

/** 一列にした返信。seq は上からの番号（1から）、replyTo は返信先の番号（スレッドそのものへの返信なら null） */
export type FlatReply = PostNode & { seq: number; replyTo: number | null }

/** 返信の木（スレッドの直下の返信の配列）を、投稿日時の古い順（同じなら id の小さい順）の一列にする */
export function flattenReplies(replies: PostNode[]): FlatReply[] {
  const all: { node: PostNode; parent: number | null }[] = []
  const walk = (rs: PostNode[], parent: number | null) => {
    for (const r of rs) {
      all.push({ node: r, parent })
      walk(r.replies, r.id)
    }
  }
  walk(replies, null)
  all.sort((a, b) => Date.parse(a.node.created_at) - Date.parse(b.node.created_at) || a.node.id - b.node.id)
  const seqOf = new Map(all.map((x, i) => [x.node.id, i + 1]))
  return all.map(({ node, parent }, i) => ({
    ...node,
    seq: i + 1,
    replyTo: parent === null ? null : (seqOf.get(parent) ?? null),
  }))
}

type Node = { type?: unknown; text?: unknown; content?: unknown; children?: unknown }

function inlineText(content: unknown): string {
  if (!Array.isArray(content)) return ''
  return (content as Node[])
    .map((c) => (c?.type === 'text' && typeof c.text === 'string' ? c.text : c?.type === 'link' ? inlineText(c.content) : ''))
    .join('')
}

/** 引用する文：本文の文字だけを行ごとに（空の行は除く）、max 文字まで */
export function quoteText(blocks: unknown, max = 200): string {
  const lines: string[] = []
  const walk = (list: unknown) => {
    if (!Array.isArray(list)) return
    for (const b of list as Node[]) {
      const t = inlineText(b?.content).trim()
      if (t) lines.push(t)
      walk(b?.children)
    }
  }
  walk(blocks)
  const s = lines.join(' ')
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
