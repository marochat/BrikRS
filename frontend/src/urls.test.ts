// サーバー（Rust の brikrs-core）とフロントで、URL の判定が同じ答えになるかを確かめる。
// 例は backend/crates/brikrs-core/testdata/urls.json（Rust の cargo test も同じファイルを読む）。
// `npm test`（先に npm run wasm で wasm を作る）

import { readFileSync } from 'node:fs'
import { beforeAll, describe, expect, test } from 'vitest'
import { embedUrl as mapEmbedUrl, type MapProps } from './gmaps'
import { safeUrl } from './safeUrl'
import { embedUrl as tweetEmbedUrl, isTweetId } from './tweet'
import init, { embedFromInput } from './wasm/brikrs_core_wasm'
import { embedUrl as youtubeEmbedUrl, isVideoId } from './youtube'

type Cases = {
  from_input: { kind: string; input: string; props: unknown }[]
  frame_url: { kind: string; props: Record<string, string>; url: string | null }[]
  safe_url: { url: string; safe: boolean }[]
}
const cases: Cases = JSON.parse(
  readFileSync(new URL('../../backend/crates/brikrs-core/testdata/urls.json', import.meta.url), 'utf8'),
)

// 閲覧画面（TS）の safeUrl は、サーバーの保存時の検査と同じ答え
describe('safe_url', () => {
  test.each(cases.safe_url)('$url', ({ url, safe }) => {
    expect(safeUrl(url) !== undefined).toBe(safe)
    // mailto: を断る使い方（画像・ブックマークなど）
    const mailto = /^mailto:/i.test(url.trim())
    expect(safeUrl(url, false) !== undefined).toBe(safe && !mailto)
  })
})

// 閲覧画面（TS）が組み立てる iframe の URL は、brikrs-core の frame_url と同じ（Rust 側で frame-src に入っていることも確かめている）
const frameUrl: Record<string, (p: Record<string, string>) => string | null> = {
  youtube: (p) => (isVideoId(p.videoId ?? '') ? youtubeEmbedUrl(p.videoId) : null),
  googleMap: (p) => mapEmbedUrl(p as MapProps),
  tweet: (p) => (isTweetId(p.tweetId ?? '') ? tweetEmbedUrl(p.tweetId, false) : null),
}
describe('frame_url', () => {
  test.each(cases.frame_url)('$kind $props', ({ kind, props, url }) => {
    expect(frameUrl[kind], `${kind} の組み立てがテストに無い`).toBeDefined()
    expect(frameUrl[kind](props)).toBe(url)
  })
})

// 編集画面のダイアログが使う wasm の判定（ビルドした wasm そのものを読み込んで呼ぶ）
describe('from_input (wasm)', () => {
  beforeAll(async () => {
    await init({ module_or_path: readFileSync(new URL('./wasm/brikrs_core_wasm_bg.wasm', import.meta.url)) })
  })
  test.each(cases.from_input)('$kind: $input', ({ kind, input, props }) => {
    const json = embedFromInput(kind, input)
    expect(json === undefined ? null : JSON.parse(json)).toEqual(props)
  })
})
