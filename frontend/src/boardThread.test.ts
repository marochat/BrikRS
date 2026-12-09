import { describe, expect, it } from 'vitest'
import type { PostNode } from './api'
import { flattenReplies, quoteBlocks, quoteText, replyAnchor } from './boardThread'

const node = (id: number, min: number, replies: PostNode[] = []): PostNode =>
  ({ id, created_at: new Date(Date.UTC(2026, 11, 9, 0, min)).toISOString(), replies }) as unknown as PostNode

describe('flattenReplies', () => {
  it('木を古い順の一列にし、返信先を番号で示す', () => {
    // 返信の木は新しい順で届く：10（0分）← 12（5分）、11（3分）
    const tree = [node(11, 3), node(10, 0, [node(12, 5)])]
    const flat = flattenReplies(tree)
    expect(flat.map((r) => [r.id, r.seq, r.replyTo])).toEqual([
      [10, 1, null],
      [11, 2, null],
      [12, 3, 1],
    ])
  })

  it('同じ時刻は id の小さい順、深い返信も一列に', () => {
    const tree = [node(21, 1, [node(23, 1, [node(24, 2)])]), node(20, 1)]
    const flat = flattenReplies(tree)
    expect(flat.map((r) => [r.id, r.replyTo])).toEqual([
      [20, null],
      [21, null],
      [23, 2],
      [24, 3],
    ])
  })

  it('返信が無ければ空', () => {
    expect(flattenReplies([])).toEqual([])
  })
})

describe('quote', () => {
  const blocks = [
    { type: 'paragraph', content: [{ type: 'text', text: 'こんにちは' }] },
    { type: 'paragraph', content: [] },
    {
      type: 'bulletListItem',
      content: [{ type: 'link', href: 'https://example.com', content: [{ type: 'text', text: 'リンク' }] }],
      children: [{ type: 'paragraph', content: [{ type: 'text', text: '子' }] }],
    },
    { type: 'image', props: { url: '/uploads/x.png' } },
  ]

  it('本文の文字だけを引用する', () => {
    expect(quoteText(blocks)).toBe('こんにちは リンク 子')
  })

  it('長い本文は切り詰める', () => {
    const long = [{ type: 'paragraph', content: [{ type: 'text', text: 'あ'.repeat(300) }] }]
    expect(quoteText(long, 10)).toBe(`${'あ'.repeat(10)}…`)
  })

  it('引用のブロックと空の段落', () => {
    expect(quoteBlocks(blocks)).toEqual([
      { type: 'quote', content: [{ type: 'text', text: 'こんにちは リンク 子', styles: {} }] },
      { type: 'paragraph' },
    ])
    // 文字の無い本文（画像だけ）は引用しない
    expect(quoteBlocks([{ type: 'image' }])).toEqual([{ type: 'paragraph' }])
  })
})

describe('replyAnchor', () => {
  it('#reply-<id> だけを読む', () => {
    expect(replyAnchor('#reply-42')).toBe(42)
    expect(replyAnchor('#reply-')).toBeNull()
    expect(replyAnchor('#heading')).toBeNull()
    expect(replyAnchor('')).toBeNull()
  })
})
