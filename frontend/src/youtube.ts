/*
 * YouTube 埋め込み用。ブロックには動画 ID（11文字）だけを保存し、サムネイル・iframe の URL はここで組み立てる
 * （入力された URL をそのまま src に使わない）。
 * 入力された URL から ID を取り出すのは、編集画面のダイアログが wasm（サーバーと同じ brikrs-core の youtube.rs）で行う。
 * ここは閲覧画面でも使うので wasm を使わない。embedUrl は brikrs-core と同じ形（src/urls.test.ts で確かめる）
 */

const VIDEO_ID = /^[A-Za-z0-9_-]{11}$/
export const isVideoId = (s: string) => VIDEO_ID.test(s)

export const thumbnailUrl = (id: string) => `https://i.ytimg.com/vi/${id}/hqdefault.jpg`

export const watchUrl = (id: string) => `https://www.youtube.com/watch?v=${id}`

/** クッキーを使わない youtube-nocookie.com の埋め込み（CSP の frame-src で許可している） */
export const embedUrl = (id: string) => `https://www.youtube-nocookie.com/embed/${id}?autoplay=1`
