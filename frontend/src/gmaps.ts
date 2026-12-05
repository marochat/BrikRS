/*
 * Google マップの埋め込み用。サーバーの gmaps.rs と同じ規則。
 * ブロックには pb（埋め込みコード）・mid（マイマップ）・q＋ll＋zoom（場所の URL）のどれかだけを保存し、
 * iframe の URL はここで組み立てる（入力された URL や HTML をそのまま src に使わない）。
 * 入力された URL・埋め込みコードを読み取るのは、編集画面のダイアログが wasm（brikrs-core の gmaps.rs）で行う。
 * ここは閲覧画面でも使うので wasm を使わない。embedUrl は brikrs-core の frame_url と同じ（src/urls.test.ts で確かめる）
 */

export type MapProps = { mapsPb: string; mapsMid: string; mapsQ: string; mapsLl: string; mapsZoom: string }

const PB = /^![A-Za-z0-9!._~*%:+,-]*$/
const MID = /^[A-Za-z0-9_.-]{10,100}$/
const NUM = /^-?[0-9.]{1,20}$/

export const isPb = (s: string) => s.length <= 4096 && PB.test(s)
export const isMid = (s: string) => MID.test(s)
// eslint-disable-next-line no-control-regex
export const isQ = (s: string) => s.trim() !== '' && [...s].length <= 200 && !/[\u0000-\u001f\u007f-\u009f]/.test(s)
export function isLl(s: string) {
  const [lat, lng, ...more] = s.split(',')
  const ok = (t: string | undefined, max: number) => !!t && NUM.test(t) && Number.isFinite(Number(t)) && Math.abs(Number(t)) <= max
  return more.length === 0 && ok(lat, 90) && ok(lng, 180)
}
export const isZoom = (s: string) => /^[0-9]{1,2}$/.test(s) && Number(s) >= 1 && Number(s) <= 21

function queryUrl(p: MapProps, embed: boolean) {
  let s = `https://www.google.com/maps?q=${encodeURIComponent(p.mapsQ)}`
  if (isLl(p.mapsLl)) s += `&ll=${p.mapsLl}`
  if (isZoom(p.mapsZoom)) s += `&z=${p.mapsZoom}`
  return embed ? `${s}&output=embed` : s
}

/** iframe の URL（CSP の frame-src で www.google.com を許可している）。表示できる値が無ければ null */
export function embedUrl(p: MapProps): string | null {
  if (isPb(p.mapsPb)) return `https://www.google.com/maps/embed?pb=${p.mapsPb}`
  if (isMid(p.mapsMid)) return `https://www.google.com/maps/d/embed?mid=${p.mapsMid}`
  if (isQ(p.mapsQ)) return queryUrl(p, true)
  return null
}

/** 「Google マップで開く」の URL（埋め込みコードの地図は、地図の中に Google のリンクがあるので無し） */
export function openUrl(p: MapProps): string | null {
  if (isPb(p.mapsPb)) return null
  if (isMid(p.mapsMid)) return `https://www.google.com/maps/d/viewer?mid=${p.mapsMid}`
  if (isQ(p.mapsQ)) return queryUrl(p, false)
  return null
}

/** ブロックの props から地図の値を取り出す（型が違うものは空にする） */
export function mapProps(p: Record<string, unknown>): MapProps {
  const s = (v: unknown) => (typeof v === 'string' ? v : '')
  return { mapsPb: s(p.mapsPb), mapsMid: s(p.mapsMid), mapsQ: s(p.mapsQ), mapsLl: s(p.mapsLl), mapsZoom: s(p.mapsZoom) }
}
