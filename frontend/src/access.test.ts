import { describe, expect, it } from 'vitest'
import { inOwnerOnlyBoard, othersPostForMe } from './access'
import type { PageSummary, User } from './api'

const page = (id: number, parent_id: number | null, layout = 'page', owner_edit_only = false) =>
  ({ id, parent_id, layout, owner_edit_only }) as unknown as PageSummary

describe('inOwnerOnlyBoard', () => {
  // 1 掲示板（書いた人だけ）← 2 スレッド ← 3 返信、4 ふつうの掲示板 ← 5 スレッド
  const pages = [page(1, null, 'board', true), page(2, 1), page(3, 2), page(4, null, 'board'), page(5, 4)]

  it('設定のある掲示板の配下だけ（掲示板そのものは含まない）', () => {
    expect(inOwnerOnlyBoard(pages, 2)).toBe(true)
    expect(inOwnerOnlyBoard(pages, 3)).toBe(true)
    expect(inOwnerOnlyBoard(pages, 1)).toBe(false)
    expect(inOwnerOnlyBoard(pages, 5)).toBe(false)
    expect(inOwnerOnlyBoard(pages, 99)).toBe(false)
  })

  it('他の人の投稿だけを止める（書いた人・管理者は扱える）', () => {
    const user = (id: number, is_admin = false) => ({ id, is_admin }) as unknown as User
    const post = { id: 3, created_by_id: 10 }
    expect(othersPostForMe(pages, user(11), post)).toBe(true)
    expect(othersPostForMe(pages, user(10), post)).toBe(false)
    expect(othersPostForMe(pages, user(12, true), post)).toBe(false)
    expect(othersPostForMe(pages, user(11), { id: 5, created_by_id: 10 })).toBe(false)
  })
})
