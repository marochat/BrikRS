// brikrs-core（サーバーと同じ Rust の処理）を wasm で使う。
// 閲覧者には配らない：このファイルは Editor（遅延読み込み）と、そこから開くダイアログ、
// アイコンの切り取り（AvatarEditor、遅延読み込み）からだけ import する。
// それ以外（ページの「…」メニューの「Markdown をコピー」）からは `import('./coreWasm')` で後から読み込む。
// wasm 本体（.wasm）は loadCore() を初めて呼んだときに読み込む。
// src/wasm/ は `npm run wasm` で作る（`npm run dev` の前にも自動で走る）

import { useEffect, useState } from 'react'
// `import * as` にすると、名前空間を作る補助関数が閲覧者の JS（index）に入るので、名前を並べて import する
import init, {
  avatarFromRgba,
  embedFromInput,
  frameSrc,
  markdownFromBlocks,
  markdownToBlocks,
  version,
} from './wasm/brikrs_core_wasm'
import type { MapProps } from './gmaps'
import { APP_VERSION } from './version'

/** 編集画面のダイアログで読み取る埋め込みの種類と、作られる props */
export type EmbedInputs = {
  youtube: { videoId: string }
  googleMap: MapProps
  tweet: { tweetId: string }
}

const core = {
  version,
  frameSrc,
  /** ダイアログに入力されたもの（URL・ID・埋め込みコード）から props を作る（サーバーと同じ判定）。読み取れなければ null */
  embedFromInput<K extends keyof EmbedInputs>(kind: K, input: string): EmbedInputs[K] | null {
    const json = embedFromInput(kind, input)
    return json === undefined ? null : (JSON.parse(json) as EmbedInputs[K])
  },
  /**
   * ユーザーアイコンを作る：切り取った正方形の RGBA（一辺 size）を 128px の JPEG にして data URL で返す
   * （サーバーと同じ検査を通したもの）。作れなければ例外
   */
  avatarFromRgba,
  /**
   * Markdown をブロックにする（`page post`・API・MCP の取り込みと同じ変換）。
   * ブロックの id は貼り付けごとに違う接頭辞＋連番（crypto.randomUUID は http の開発環境で使えないので Math.random）
   */
  markdownToBlocks(md: string): unknown[] {
    const prefix = Math.random().toString(36).slice(2, 10) + '-'
    return JSON.parse(markdownToBlocks(md, prefix)) as unknown[]
  },
  /** ブロックを Markdown にする（`page get` の本文と同じ変換）。titles はページリンクの表示名（見えるページだけ） */
  markdownFromBlocks(blocks: unknown[], titles: { id: number; title: string }[]): string {
    return markdownFromBlocks(JSON.stringify(blocks), JSON.stringify(titles.map((p) => [p.id, p.title])))
  },
}
export type Core = typeof core

let loading: Promise<Core> | null = null
let loaded: Core | null = null

/** wasm を読み込む（2回目以降は同じものを返す）。読み込めなければ reject する */
export function loadCore(): Promise<Core> {
  loading ??= init().then(() => {
    const v = core.version()
    // 開発中に wasm の作り直しを忘れると、古い処理のまま動いてしまう
    if (v !== APP_VERSION) console.warn(`[wasm] brikrs-core が古いままです（wasm は v${v}、画面は v${APP_VERSION}）。npm run wasm で作り直してください`)
    else if (import.meta.env.DEV) console.info(`[wasm] brikrs-core v${v} を読み込みました（frame-src: ${core.frameSrc()}）`)
    loaded = core
    return core
  })
  return loading
}

/** 読み込み済みなら wasm、まだなら null（貼り付けのように、待てない所で使う） */
export const loadedCore = (): Core | null => loaded

/**
 * コンポーネントから wasm を使う。読み込み中は core が null。
 * 読み込めなかったとき（古いブラウザ・通信の失敗など）は failed が true
 */
export function useCore(): { core: Core | null; failed: boolean } {
  const [state, setState] = useState<{ core: Core | null; failed: boolean }>({ core: loaded, failed: false })
  useEffect(() => {
    if (state.core) return
    let alive = true
    loadCore().then(
      (c) => alive && setState({ core: c, failed: false }),
      (e: unknown) => {
        console.error('[wasm] 読み込めませんでした', e)
        if (alive) setState({ core: null, failed: true })
      },
    )
    return () => {
      alive = false
    }
  }, [state.core])
  return state
}

/** wasm がまだ使えないときの、ダイアログの案内 */
export const coreStatusText = (failed: boolean) =>
  failed ? '入力を確かめる仕組み（wasm）を読み込めませんでした。ページを読み込み直してください。' : '準備しています…'
