import { createContext } from 'react'

// ゲストがタイムラインを最後に開いた時刻（サイドバーの「新着 N」用）。ブラウザの localStorage に置く
// ログインしている人の分はサーバー（timeline_reads）にあるので、ここは使わない
const KEY = 'brikrs.timelineSeen'
/** 残す数の上限（サーバーが受け付ける数と同じ） */
const MAX = 500

function load(): Record<string, number> {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? '{}')
    return v && typeof v === 'object' ? v : {}
  } catch {
    return {}
  }
}

/** 一度も開いていないタイムラインの新着は、この日数の分（サーバーの activity.rs の UNSEEN_DAYS と同じ） */
const UNSEEN_DAYS = 7
/** 新着をさかのぼる上限（サーバーの activity.rs の UNREAD_MAX_DAYS と同じ） */
const UNREAD_MAX_DAYS = 30
const DAY = 24 * 60 * 60 * 1000

/** 前に開いた時刻（ISO 文字列、初めてなら null）から、「NEW」を付ける境目（ミリ秒）を決める。サイドバーの「新着 N」と同じ数え方 */
export function newSince(previous: string | null): number {
  const now = Date.now()
  const prev = previous ? Date.parse(previous) : NaN
  return Math.max(Number.isNaN(prev) ? now - UNSEEN_DAYS * DAY : prev, now - UNREAD_MAX_DAYS * DAY)
}

/** タイムラインを開いた時刻を今にして、前に開いた時刻（ISO 文字列、初めてなら null）を返す */
export function markSeenLocally(id: number): string | null {
  const seen = load()
  const prev = seen[id]
  seen[id] = Math.floor(Date.now() / 1000)
  // 古いものから捨てる
  const kept = Object.entries(seen)
    .sort((a, b) => b[1] - a[1])
    .slice(0, MAX)
  try {
    localStorage.setItem(KEY, JSON.stringify(Object.fromEntries(kept)))
  } catch {
    /* 保存できなければ、新着は毎回「最近7日」になるだけ */
  }
  return typeof prev === 'number' && Number.isFinite(prev) ? new Date(prev * 1000).toISOString() : null
}

/** サーバーへ送る形（`id:UNIX秒` のカンマ区切り） */
export function seenQuery(): string {
  return Object.entries(load())
    .filter(([k, v]) => /^\d+$/.test(k) && Number.isFinite(v))
    .map(([k, v]) => `${k}:${Math.floor(v)}`)
    .join(',')
}

/**
 * タイムラインで「NEW」を付ける境目（ミリ秒）。これより後に投稿された、他の人の投稿・返信に付ける。
 * タイムラインの画面だけが渡す（スレッドの画面では付けない）
 */
export const NewSinceContext = createContext<number | null>(null)
