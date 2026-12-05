/**
 * リンク・画像の URL として出してよいか（だめなら undefined）。サーバーの保存時の検査（brikrs-core の sanitize.rs の
 * is_safe_url）と同じ判定で、同じ例（testdata/urls.json）を src/urls.test.ts で確かめている。
 * 閲覧画面で使うので wasm にはしない。allowMailto = false のときは mailto: も断る
 */
export function safeUrl(raw: unknown, allowMailto = true): string | undefined {
  const s = typeof raw === 'string' ? raw : ''
  // 空白や制御文字を挟んで "java\tscript:" のようにすり抜けるのを防ぐ（Rust の char::is_whitespace・is_control と同じ文字を除く）
  // 小文字にするのは ASCII だけ（Rust の to_ascii_lowercase と同じ）
  const norm = s.replace(/[\p{White_Space}\p{Cc}]/gu, '').replace(/[A-Z]/g, (c) => c.toLowerCase())
  if (!norm) return undefined
  if (/^[/#?]/.test(norm)) return s
  const colon = norm.indexOf(':')
  // ":" が無ければスキームの無い相対パス。あれば、その前をスキームとして見る（"foo/bar:baz" のような形も断る）
  if (colon < 0) return s
  const scheme = norm.slice(0, colon)
  if (scheme === 'http' || scheme === 'https' || (allowMailto && scheme === 'mailto')) return s
  return undefined
}
