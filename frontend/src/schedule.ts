/** 予約投稿の日時の変換と表示（入力欄は components/Schedule.tsx） */

const pad = (n: number) => String(n).padStart(2, '0')

/** Date → <input type="datetime-local"> の値（閲覧している人の時刻で、分まで） */
export const toLocalInput = (d: Date) =>
  `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`

/** 予約の既定値：1時間後を10分単位に切り上げたもの */
export function defaultScheduleValue(): string {
  const d = new Date(Date.now() + 60 * 60 * 1000)
  d.setSeconds(0, 0)
  d.setMinutes(Math.ceil(d.getMinutes() / 10) * 10)
  return toLocalInput(d)
}

/** サーバーの日時（ISO）→ 入力欄の値 */
export const isoToLocalInput = (iso: string) => toLocalInput(new Date(iso))

/** 入力欄の値 → サーバーへ送る日時（ISO、UTC）。読めなければ null */
export function localInputToIso(v: string): string | null {
  const d = new Date(v)
  return Number.isNaN(d.getTime()) ? null : d.toISOString()
}

/** 予約の日時の表示（例：12/24(水) 9:00。年が違えば年も） */
export function scheduleLabel(iso: string): string {
  const d = new Date(iso)
  const sameYear = d.getFullYear() === new Date().getFullYear()
  return d.toLocaleString('ja-JP', {
    year: sameYear ? undefined : 'numeric',
    month: 'numeric',
    day: 'numeric',
    weekday: 'short',
    hour: 'numeric',
    minute: '2-digit',
  })
}
