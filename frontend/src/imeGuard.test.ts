import { describe, expect, it } from 'vitest'
import { textChange } from './imeGuard'

describe('textChange', () => {
  it('同じなら null', () => {
    expect(textChange('今日は', '今日は')).toBeNull()
  })
  it('Safari の確定：変換中の文字が全部消えた', () => {
    expect(textChange('今日は今晩は', '')).toEqual({ from: 0, to: 6, text: '' })
  })
  it('前後に文字があっても、消えた所だけ', () => {
    expect(textChange('あ今日は今晩はい', 'あい')).toEqual({ from: 1, to: 7, text: '' })
  })
  it('置き換え', () => {
    expect(textChange('あこんい', 'あ今いい')).toEqual({ from: 1, to: 3, text: '今い' })
  })
  it('同じ文字が続くときも、結果は DOM と同じになる', () => {
    const old = '今日は今日は'
    const now = '今日は'
    const c = textChange(old, now)!
    expect(old.slice(0, c.from) + c.text + old.slice(c.to)).toBe(now)
  })
})
