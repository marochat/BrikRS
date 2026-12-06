// ユーザーアイコンの設定：画像を選ぶ → 円の中に入る範囲を、ドラッグ（移動）とスライダー・ホイール（拡大）で決める →
// wasm（brikrs-core）で 128px の JPEG にして、data URL（埋込テキスト）で保存する。
// 画像の読み込み（形式・スマホ写真の向き）はブラウザ、縮小と JPEG 化は wasm。
// 閲覧者に wasm を配らないよう、このファイルは「アカウント」と管理画面から lazy で読み込む

import { useEffect, useRef, useState } from 'react'
import { coreStatusText, useCore } from '../coreWasm'
import Avatar from './Avatar'

/** 切り取り画面の一辺（CSS px）。円はこの正方形に内接する */
const STAGE = 240
/** wasm に渡す切り取り範囲の一辺の上限・下限（px）。大きな写真は canvas でここまで縮めてから渡す */
const MAX_SRC = 512
const MIN_SRC = 128
const MAX_ZOOM = 6

type Crop = { zoom: number; cx: number; cy: number }

export default function AvatarEditor({
  current,
  name,
  onSave,
}: {
  current: string | null
  name: string
  /** data URL（null で削除）を保存する。失敗したら例外 */
  onSave: (avatar: string | null) => Promise<void>
}) {
  const { core, failed } = useCore()
  const [bitmap, setBitmap] = useState<ImageBitmap | null>(null)
  const [crop, setCrop] = useState<Crop>({ zoom: 1, cx: 0, cy: 0 })
  const [preview, setPreview] = useState<string | null>(null)
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null)
  const [busy, setBusy] = useState(false)
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const drag = useRef<{ x: number; y: number; crop: Crop } | null>(null)

  useEffect(() => () => bitmap?.close(), [bitmap])

  /** 切り取る正方形（元画像の px）。中心を、正方形がはみ出さない範囲に収める */
  const square = (c: Crop, b: ImageBitmap) => {
    const side = Math.min(b.width, b.height) / c.zoom
    const half = side / 2
    const cx = Math.min(Math.max(c.cx, half), b.width - half)
    const cy = Math.min(Math.max(c.cy, half), b.height - half)
    return { sx: cx - half, sy: cy - half, side, cx, cy }
  }
  const clamp = (c: Crop, b: ImageBitmap): Crop => {
    const zoom = Math.min(Math.max(c.zoom, 1), MAX_ZOOM)
    const { cx, cy } = square({ ...c, zoom }, b)
    return { zoom, cx, cy }
  }

  // 切り取り画面を描く（高精細の画面では実際の画素数で）
  useEffect(() => {
    const cv = canvasRef.current
    if (!cv || !bitmap) return
    const dpr = window.devicePixelRatio || 1
    cv.width = cv.height = Math.round(STAGE * dpr)
    const ctx = cv.getContext('2d')
    if (!ctx) return
    const { sx, sy, side } = square(crop, bitmap)
    ctx.imageSmoothingQuality = 'high'
    ctx.drawImage(bitmap, sx, sy, side, side, 0, 0, cv.width, cv.height)
  }, [bitmap, crop])

  // 範囲を変えたら作り直す（少し待ってから。ドラッグ中に毎回作らない）
  useEffect(() => {
    if (!bitmap || !core) return
    const t = setTimeout(() => {
      try {
        const { sx, sy, side } = square(crop, bitmap)
        const n = Math.min(Math.max(Math.round(side), MIN_SRC), MAX_SRC)
        const cv = document.createElement('canvas')
        cv.width = cv.height = n
        const ctx = cv.getContext('2d', { willReadFrequently: true })
        if (!ctx) throw new Error('canvas を使えません')
        ctx.imageSmoothingQuality = 'high'
        ctx.drawImage(bitmap, sx, sy, side, side, 0, 0, n, n)
        const rgba = ctx.getImageData(0, 0, n, n).data
        setPreview(core.avatarFromRgba(new Uint8Array(rgba.buffer, rgba.byteOffset, rgba.byteLength), n))
      } catch (e) {
        setPreview(null)
        setMsg({ ok: false, text: `アイコンを作れませんでした：${(e as Error).message ?? e}` })
      }
    }, 120)
    return () => clearTimeout(t)
  }, [bitmap, crop, core])

  const pick = async (file: File | undefined) => {
    if (!file) return
    setMsg(null)
    try {
      // スマホの写真も、向きを直した状態で読む
      const b = await createImageBitmap(file, { imageOrientation: 'from-image' })
      setBitmap(b)
      setCrop({ zoom: 1, cx: b.width / 2, cy: b.height / 2 })
    } catch {
      setMsg({ ok: false, text: 'この画像は読み込めません（JPEG・PNG・WebP・GIF などを選んでください）' })
    }
  }

  const onPointerDown = (e: React.PointerEvent) => {
    e.currentTarget.setPointerCapture(e.pointerId)
    drag.current = { x: e.clientX, y: e.clientY, crop }
  }
  const onPointerMove = (e: React.PointerEvent) => {
    const d = drag.current
    if (!d || !bitmap) return
    // 画面の 1px が元画像の何 px か
    const k = square(d.crop, bitmap).side / STAGE
    setCrop(clamp({ ...d.crop, cx: d.crop.cx - (e.clientX - d.x) * k, cy: d.crop.cy - (e.clientY - d.y) * k }, bitmap))
  }
  const onPointerUp = () => {
    drag.current = null
  }
  const zoomTo = (zoom: number) => bitmap && setCrop((c) => clamp({ ...c, zoom }, bitmap))

  // ホイールでの拡大（ページのスクロールを止めるため、passive でない listener にする）
  useEffect(() => {
    const cv = canvasRef.current
    if (!cv || !bitmap) return
    const onWheel = (e: WheelEvent) => {
      e.preventDefault()
      setCrop((c) => clamp({ ...c, zoom: c.zoom * Math.exp(-e.deltaY / 500) }, bitmap))
    }
    cv.addEventListener('wheel', onWheel, { passive: false })
    return () => cv.removeEventListener('wheel', onWheel)
  }, [bitmap])

  const reset = () => {
    setBitmap(null)
    setPreview(null)
  }

  const save = async (value: string | null) => {
    setBusy(true)
    setMsg(null)
    try {
      await onSave(value)
      reset()
      setMsg({ ok: true, text: value ? 'アイコンを保存しました' : 'アイコンを削除しました' })
    } catch (e) {
      setMsg({ ok: false, text: (e as Error).message })
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="avatar-editor vstack gap-3">
      <div className="d-flex align-items-center gap-3 flex-wrap">
        <Avatar url={bitmap ? preview : current} name={name} size={64} />
        <label className="btn btn-outline-secondary btn-sm mb-0">
          画像を選ぶ
          <input
            type="file"
            accept="image/*"
            className="d-none"
            onChange={(e) => {
              pick(e.target.files?.[0])
              e.target.value = ''
            }}
          />
        </label>
        {current && !bitmap && (
          <button type="button" className="btn btn-outline-danger btn-sm" disabled={busy} onClick={() => save(null)}>
            削除
          </button>
        )}
      </div>
      {bitmap && (
        <>
          <p className="muted small m-0">ドラッグで位置、スライダー（またはホイール）で大きさを決めます。円の中がアイコンになります。</p>
          <div className="avatar-crop" style={{ width: STAGE, height: STAGE }}>
            <canvas
              ref={canvasRef}
              style={{ width: STAGE, height: STAGE }}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerUp}
              onPointerCancel={onPointerUp}
            />
            <div className="avatar-crop-ring" />
          </div>
          <label className="form-label mb-0 small" style={{ maxWidth: STAGE }}>
            大きさ
            <input
              type="range"
              className="form-range"
              min={1}
              max={MAX_ZOOM}
              step={0.01}
              value={crop.zoom}
              onChange={(e) => zoomTo(Number(e.target.value))}
            />
          </label>
          {!core && <p className="muted small m-0">{coreStatusText(failed)}</p>}
          <div className="d-flex gap-2">
            <button type="button" className="btn btn-primary btn-sm" disabled={busy || !preview} onClick={() => save(preview)}>
              保存
            </button>
            <button type="button" className="btn btn-outline-secondary btn-sm" disabled={busy} onClick={reset}>
              やめる
            </button>
          </div>
        </>
      )}
      {msg && <p className={`m-0 small ${msg.ok ? 'ok' : 'error'}`}>{msg.text}</p>}
    </div>
  )
}
