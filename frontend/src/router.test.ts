import { describe, expect, it } from 'vitest'
import { parseRoute, safeNext } from './router'

describe('safeNext', () => {
  const origin = 'https://wiki.example.org'
  const next = (raw: string) => safeNext(new URLSearchParams(`next=${raw}`).get('next'), origin)

  it('同じサイトのパスは通す', () => {
    expect(next('/oauth/authorize%3Fclient_id%3Dx%26state%3Dy')).toBe('/oauth/authorize?client_id=x&state=y')
    expect(next('/p/12')).toBe('/p/12')
  })

  it('別のサイトへは戻さない', () => {
    for (const raw of ['//evil.example', '/%5Cevil.example', '/%09/evil.example', '/%0a/evil.example', '/%0d/evil.example', 'https://evil.example/', 'javascript:alert(1)', '']) {
      expect(next(raw), raw).toBeNull()
    }
    expect(safeNext(null, origin)).toBeNull()
  })
})

describe('parseRoute', () => {
  it('すべてのスレッド（掲示板）', () => {
    expect(parseRoute('/threads')).toEqual({ name: 'threads' })
    expect(parseRoute('/recent')).toEqual({ name: 'recent' })
    expect(parseRoute('/p/12')).toEqual({ name: 'page', id: 12 })
    expect(parseRoute('/threads/1')).toEqual({ name: 'notFound' })
  })
})
