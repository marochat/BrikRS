// ユーザーアイコン（丸）。アイコンが無ければ、表示名の頭文字を名前から決めた色の丸に入れる。
// 閲覧者にも出す（投稿者の名前の横）ので、wasm などは使わない。画像は /avatars/<id>?v=… を img で読む

const COLORS = ['#4e79a7', '#f28e2b', '#59a14f', '#e15759', '#76b7b2', '#b07aa1', '#9c755f', '#edc948']

function colorOf(name: string) {
  let h = 0
  for (const ch of name) h = (h * 31 + ch.codePointAt(0)!) >>> 0
  return COLORS[h % COLORS.length]
}

export default function Avatar({
  url,
  name,
  size = 24,
  className = '',
}: {
  url: string | null | undefined
  name: string | null | undefined
  size?: number
  className?: string
}) {
  const style = { width: size, height: size }
  if (url)
    return <img className={`avatar ${className}`} src={url} alt="" width={size} height={size} loading="lazy" decoding="async" />
  const initial = [...(name ?? '').trim()][0]?.toUpperCase() ?? '?'
  return (
    <span
      className={`avatar avatar-initial ${className}`}
      style={{ ...style, background: colorOf(name ?? ''), fontSize: Math.round(size * 0.5) }}
      aria-hidden="true"
    >
      {initial}
    </span>
  )
}
