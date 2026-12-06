import { useSyncExternalStore } from 'react'

// 画面数が少ないので、ルーターライブラリを入れずに History API だけで済ませる

export type Route =
  | { name: 'home' }
  | { name: 'page'; id: number }
  | { name: 'login' }
  | { name: 'users' }
  | { name: 'account' }
  | { name: 'trash' }
  | { name: 'recent' }
  | { name: 'oauthAuthorize' }
  | { name: 'notFound' }

export function parseRoute(path: string): Route {
  if (path === '/' || path === '') return { name: 'home' }
  const m = path.match(/^\/p\/(\d+)\/?$/)
  if (m) return { name: 'page', id: Number(m[1]) }
  if (path === '/login') return { name: 'login' }
  if (path === '/admin/users') return { name: 'users' }
  if (path === '/account') return { name: 'account' }
  if (path === '/trash') return { name: 'trash' }
  if (path === '/recent') return { name: 'recent' }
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
  if (path === location.pathname) return
  if (replace) history.replaceState(null, '', path)
  else history.pushState(null, '', path)
  listeners.forEach((l) => l())
}

export function useRoute(): Route {
  const path = useSyncExternalStore(subscribe, () => location.pathname)
  return parseRoute(path)
}

export const pagePath = (id: number) => `/p/${id}`

/** ログインの後に戻る先（?next=）。同じサイトの中のパスだけ（//evil.example のような別のサイトへは戻さない） */
export function safeNext(next: string | null): string | null {
  if (!next || !next.startsWith('/') || next.startsWith('//') || next.startsWith('/\\')) return null
  return next
}
