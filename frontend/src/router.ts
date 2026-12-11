import { useSyncExternalStore } from 'react'

// 画面数が少ないので、ルーターライブラリを入れずに History API だけで済ませる

export type Route =
  | { name: 'home' }
  | { name: 'page'; id: number }
  | { name: 'login' }
  | { name: 'signup' }
  | { name: 'users' }
  | { name: 'account' }
  | { name: 'trash' }
  | { name: 'recent' }
  | { name: 'threads' }
  | { name: 'oauthAuthorize' }
  | { name: 'notFound' }

export function parseRoute(path: string): Route {
  if (path === '/' || path === '') return { name: 'home' }
  const m = path.match(/^\/p\/(\d+)\/?$/)
  if (m) return { name: 'page', id: Number(m[1]) }
  if (path === '/login') return { name: 'login' }
  if (path === '/signup') return { name: 'signup' }
  if (path === '/admin/users') return { name: 'users' }
  if (path === '/account') return { name: 'account' }
  if (path === '/trash') return { name: 'trash' }
  if (path === '/recent') return { name: 'recent' }
  if (path === '/threads') return { name: 'threads' }
  if (path === '/oauth/authorize') return { name: 'oauthAuthorize' }
  return { name: 'notFound' }
}

const listeners = new Set<() => void>()

function subscribe(cb: () => void) {
  listeners.add(cb)
  window.addEventListener('popstate', cb)
  return () => {
    listeners.delete(cb)
    window.removeEventListener('popstate', cb)
  }
}

export function navigate(path: string, replace = false) {
  // 同じ画面なら何もしない。クエリも比べる（/threads?unread=1 → /threads のように、クエリだけが変わることがある）
  if (path === location.pathname + location.search) return
  if (replace) history.replaceState(null, '', path)
  else history.pushState(null, '', path)
  listeners.forEach((l) => l())
}

export function useRoute(): Route {
  const path = useSyncExternalStore(subscribe, () => location.pathname)
  return parseRoute(path)
}

/** URL のクエリ（?…）。同じパスのままクエリだけが変わったときも描き直す */
export function useSearch(): string {
  return useSyncExternalStore(subscribe, () => location.search)
}

export const pagePath = (id: number) => `/p/${id}`

/**
 * ログインの後に戻る先（?next=）。同じサイトの中だけ（別のサイトへは戻さない）。
 * 文字列の形で調べると、ブラウザが URL のタブ・改行を取り除くことで「/%09/evil.example」が「//evil.example」に
 * 化けるので、ブラウザと同じ URL の解釈をしてから、同じ origin かを見る
 */
export function safeNext(next: string | null, origin = location.origin): string | null {
  if (!next || !next.startsWith('/')) return null
  let u: URL
  try {
    u = new URL(next, origin)
  } catch {
    return null
  }
  if (u.origin !== origin) return null
  return u.pathname + u.search + u.hash
}
