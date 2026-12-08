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

/** タイムラインを開いた時刻を、今にする */
export function markSeenLocally(id: number) {
  const seen = load()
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
}

/** サーバーへ送る形（`id:UNIX秒` のカンマ区切り） */
export function seenQuery(): string {
  return Object.entries(load())
    .filter(([k, v]) => /^\d+$/.test(k) && Number.isFinite(v))
    .map(([k, v]) => `${k}:${Math.floor(v)}`)
    .join(',')
}
