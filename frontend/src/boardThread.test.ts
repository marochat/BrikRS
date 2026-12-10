import { describe, expect, it } from 'vitest'
import type { BoardReply } from './api'
import { firstNewReply, mergeReplies, quoteBlocks, quoteText, replyAnchor } from './boardThread'

const at = (min: number) => new Date(Date.UTC(2026, 11, 9, 0, min)).toISOString()
const reply = (id: number, min: number, seq: number, by = 1, is_draft = false): BoardReply =>
  ({ id, created_at: at(min), seq, created_by_id: by, is_draft }) as unknown as BoardReply

describe('mergeReplies', () => {
  it('id で重ね、古い順に並べ、新しく読んだ方の番号を使う', () => {
    const cur = [reply(10, 0, 1), reply(12, 5, 3)]
    // 間の返信がゴミ箱へ移って番号が詰まった後に、前後を読み直した
    const merged = mergeReplies(cur, [reply(12, 5, 2), reply(11, 3, 1), reply(13, 6, 3)])
    expect(merged.map((r) => [r.id, r.seq])).toEqual([
      [10, 1],
      [11, 1],
      [12, 2],
      [13, 3],
    ])
  })

  it('同じ時刻は id の小さい順', () => {
    expect(mergeReplies([reply(21, 1, 2)], [reply(20, 1, 1)]).map((r) => r.id)).toEqual([20, 21])
  })
})

describe('firstNewReply', () => {
  const items = [reply(1, 0, 1, 2), reply(2, 5, 2, 1), reply(3, 6, 3, 2, true), reply(4, 7, 4, 2)]
  const since = Date.parse(at(4))
  it('他の人の・下書きでない、境目より後の最初の返信', () => {
    expect(firstNewReply(items, since, 1)?.id).toBe(4)
    // ゲストは自分の分が無い
    expect(firstNewReply(items, since, null)?.id).toBe(2)
    expect(firstNewReply(items, Date.parse(at(10)), 1)).toBeUndefined()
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

  it('本文の文字だけを、ブロックごとに改行して引用する', () => {
    expect(quoteText(blocks)).toBe('こんにちは\nリンク\n子')
  })

  it('引用元の中の引用は入れない', () => {
    const quoted = [
      { type: 'quote', content: [{ type: 'text', text: '前の人の文' }] },
      { type: 'paragraph', content: [{ type: 'text', text: '返事' }] },
    ]
    expect(quoteText(quoted)).toBe('返事')
    // 引用しかなければ引用しない
    expect(quoteBlocks(quoted.slice(0, 1))).toEqual([{ type: 'paragraph' }])
  })

  it('長い本文は切り詰める', () => {
    const long = [{ type: 'paragraph', content: [{ type: 'text', text: 'あ'.repeat(300) }] }]
    expect(quoteText(long, 10)).toBe(`${'あ'.repeat(10)}…`)
  })

  it('引用のブロックと空の段落', () => {
    expect(quoteBlocks(blocks)).toEqual([
      { type: 'quote', content: [{ type: 'text', text: 'こんにちは\nリンク\n子', styles: {} }] },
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
