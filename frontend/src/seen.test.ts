import { describe, expect, it } from 'vitest'
import { newSince } from './seen'

const DAY = 24 * 60 * 60 * 1000

describe('newSince', () => {
  it('前に開いた時刻があれば、その時刻', () => {
    const prev = new Date(Date.now() - 2 * DAY)
    expect(newSince(prev.toISOString())).toBe(prev.getTime())
  })
  it('初めて（null）なら最近7日', () => {
    expect(Math.abs(newSince(null) - (Date.now() - 7 * DAY))).toBeLessThan(1000)
  })
  it('30日より前にはさかのぼらない', () => {
    const old = new Date(Date.now() - 100 * DAY).toISOString()
    expect(Math.abs(newSince(old) - (Date.now() - 30 * DAY))).toBeLessThan(1000)
  })
  it('読めない値は初めてと同じ', () => {
    expect(Math.abs(newSince('xx') - (Date.now() - 7 * DAY))).toBeLessThan(1000)
  })
})
