// Markdown ⇔ ブロックの変換を、ビルドした wasm で確かめる（編集画面の貼り付けと「Markdown をコピー」が使うもの）。
// 例は backend/crates/brikrs-core/testdata/markdown.json（Rust の cargo test も同じファイルを読む）。
// 先に `npm run wasm` が要る（`npm test` は自動で走らせる）

import { readFileSync } from 'node:fs'
import { beforeAll, describe, expect, test } from 'vitest'
import init, { markdownFromBlocks, markdownToBlocks } from './wasm/brikrs_core_wasm'

type Cases = {
  to_blocks: { name: string; md: string; blocks: unknown[] }[]
  from_blocks: { name: string; blocks: unknown[]; titles: [number, string][]; md: string }[]
}
const cases: Cases = JSON.parse(
  readFileSync(new URL('../../backend/crates/brikrs-core/testdata/markdown.json', import.meta.url), 'utf8'),
)

beforeAll(async () => {
  await init({ module_or_path: readFileSync(new URL('./wasm/brikrs_core_wasm_bg.wasm', import.meta.url)) })
})

// 貼り付け：`page post`・API・MCP の取り込みと同じブロックになる
describe('to_blocks (wasm)', () => {
  test.each(cases.to_blocks)('$name', ({ md, blocks }) => {
    expect(JSON.parse(markdownToBlocks(md, 'b'))).toEqual(blocks)
  })
})

// 「Markdown をコピー」：`page get` の本文と同じ Markdown になる
describe('from_blocks (wasm)', () => {
  test.each(cases.from_blocks)('$name', ({ blocks, titles, md }) => {
    expect(markdownFromBlocks(JSON.stringify(blocks), JSON.stringify(titles))).toBe(md)
  })
})
