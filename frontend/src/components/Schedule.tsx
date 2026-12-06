/** 予約投稿の日時の入力（タイムラインの投稿欄と、予約中の投稿のページで使う） */
import { useState } from 'react'
import { defaultScheduleValue, isoToLocalInput, localInputToIso, toLocalInput } from '../schedule'

/** 予約の日時の入力欄 */
export function ScheduleInput({
  value,
  onChange,
  disabled,
}: {
  value: string
  onChange: (v: string) => void
  disabled?: boolean
}) {
  // 選べるのは今より後（開いた時点の時刻で十分）
  const [min] = useState(() => toLocalInput(new Date()))
  return (
    <input
      type="datetime-local"
      className="form-control form-control-sm schedule-input"
      aria-label="公開する日時"
      value={value}
      min={min}
      disabled={disabled}
      onChange={(e) => onChange(e.target.value)}
    />
  )
}

/**
 * 下書きの投稿のページで、予約を入れる・日時を変える・取り消す（作った人と管理者）。
 * onChange には、予約する日時（ISO）か、取り消すときの null を渡す
 */
export function ScheduleControl({
  publishAt,
  onChange,
}: {
  publishAt: string | null
  onChange: (iso: string | null) => Promise<void>
}) {
  const [value, setValue] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const run = async (iso: string | null) => {
    setBusy(true)
    try {
      await onChange(iso)
      setValue(null)
    } finally {
      setBusy(false)
    }
  }

  const save = () => {
    const iso = value === null ? null : localInputToIso(value)
    if (!iso || new Date(iso).getTime() <= Date.now()) {
      alert('予約の日時は、今より後にしてください')
      return
    }
    run(iso)
  }

  if (value !== null) {
    return (
      <span className="d-inline-flex align-items-center gap-1 ms-2 align-baseline">
        <ScheduleInput value={value} onChange={setValue} disabled={busy} />
        <button className="btn btn-sm btn-primary" onClick={save} disabled={busy}>
          予約する
        </button>
        <button className="btn btn-sm btn-link text-decoration-none" onClick={() => setValue(null)} disabled={busy}>
          やめる
        </button>
      </span>
    )
  }
  return (
    <>
      <button
        className="btn btn-link btn-sm p-0 ms-2 align-baseline"
        onClick={() => setValue(publishAt ? isoToLocalInput(publishAt) : defaultScheduleValue())}
      >
        {publishAt ? '日時を変える' : '⏰ 予約する'}
      </button>
      {publishAt && (
        <button className="btn btn-link btn-sm p-0 ms-2 align-baseline" onClick={() => run(null)} disabled={busy}>
          予約を取り消す
        </button>
      )}
    </>
  )
}
