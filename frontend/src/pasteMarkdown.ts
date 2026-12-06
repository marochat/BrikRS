// 編集画面での貼り付けを、Markdown として取り込むかの判定。
// 取り込むときは wasm の markdownToBlocks（`page post`・API・MCP と同じ変換）でブロックにする（Editor.tsx の pasteHandler）。
// テストは pasteMarkdown.test.ts

/** 貼り付けのデータ（DataTransfer のうち、判定に使う所だけ） */
export type ClipboardLike = {
  readonly types: readonly string[]
  getData(format: string): string
}

// Markdown らしい行（見出し・リスト・引用・コードフェンス・数式のブロック・表）
const MARKDOWN_LINE = /^\s{0,3}(#{1,6}\s|[-*+]\s|\d+[.)]\s|>\s?|```|~~~|\$\$|\|.*\|\s*$)/
// 1行でも Markdown と分かる書き方（http(s) へのリンク・画像、太字、インラインコード）
const MARKDOWN_INLINE = /!?\[[^\]\n]+\]\(https?:\/\/[^)\s]+\)|\*\*[^*\n]+\*\*|`[^`\n]+`/

/**
 * HTML も付いているコピーで、プレーンテキストの方が明らかに Markdown か
 * （チャットの「コピー」ボタンなど。そうでなければ、HTML の見た目のまま貼る）
 */
export function looksLikeMarkdown(text: string): boolean {
  return text.split(/\r?\n/).filter((l) => MARKDOWN_LINE.test(l)).length >= 2 || MARKDOWN_INLINE.test(text)
}

/**
 * 貼り付けを Markdown として取り込むなら、その Markdown。null なら BlockNote の既定の処理に任せる。
 * - VS Code からのコピー：言語が markdown なら Markdown（それ以外は既定の処理でコードブロック）
 * - BlockNote どうしのコピー（blocknote/html）・ファイル：既定の処理
 * - text/markdown：その中身
 * - HTML も付いているコピー：プレーンテキストが明らかに Markdown のときだけ（looksLikeMarkdown）
 * - プレーンテキストだけ：Markdown として取り込む（BlockNote の既定と同じ扱いを、サーバーと同じ変換で）
 */
export function markdownToPaste(cd: ClipboardLike): string | null {
  const text = cd.getData('text/plain')
  const vscode = cd.getData('vscode-editor-data')
  if (vscode) {
    try {
      return JSON.parse(vscode).mode === 'markdown' && text ? text : null
    } catch {
      return null
    }
  }
  if (cd.types.includes('blocknote/html') || cd.types.includes('Files')) return null
  if (cd.types.includes('text/markdown')) return cd.getData('text/markdown') || null
  if (cd.types.includes('text/html')) return looksLikeMarkdown(text) ? text : null
  return text.trim() ? text : null
}
