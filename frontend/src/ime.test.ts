import { describe, expect, it } from 'vitest'
import { isImeKey } from './ime'

const key = (isComposing: boolean, keyCode: number) => ({ nativeEvent: { isComposing } as KeyboardEvent, keyCode })

describe('isImeKey', () => {
  it('Chrome・Edge・Firefox の確定の Enter（変換中）', () => {
    expect(isImeKey(key(true, 229))).toBe(true)
  })
  it('Safari の確定の Enter（compositionend のあとで isComposing は false、keyCode は 229）', () => {
    expect(isImeKey(key(false, 229))).toBe(true)
  })
  it('ふつうの Enter', () => {
    expect(isImeKey(key(false, 13))).toBe(false)
  })
})
