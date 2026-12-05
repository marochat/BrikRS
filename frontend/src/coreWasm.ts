// brikrs-core（サーバーと同じ Rust の処理）を wasm で使う。
// 閲覧者には配らない：このファイルは Editor（遅延読み込み）からだけ import する。
// wasm 本体（.wasm）は loadCore() を初めて呼んだときに読み込む。
// src/wasm/ は `npm run wasm` で作る（`npm run dev` の前にも自動で走る）

// `import * as` にすると、名前空間を作る補助関数が閲覧者の JS（index）に入るので、名前を並べて import する
import init, { frameSrc, version } from './wasm/brikrs_core_wasm'
import { APP_VERSION } from './version'

const core = { frameSrc, version }
export type Core = typeof core

let loading: Promise<Core> | null = null

/** wasm を読み込む（2回目以降は同じものを返す）。読み込めなければ reject する */
export function loadCore(): Promise<Core> {
  loading ??= init().then(() => {
    const v = core.version()
    // 開発中に wasm の作り直しを忘れると、古い処理のまま動いてしまう
    if (v !== APP_VERSION) console.warn(`[wasm] brikrs-core が古いままです（wasm は v${v}、画面は v${APP_VERSION}）。npm run wasm で作り直してください`)
    else if (import.meta.env.DEV) console.info(`[wasm] brikrs-core v${v} を読み込みました（frame-src: ${core.frameSrc()}）`)
    return core
  })
  return loading
}
