// 貼り付けを Markdown として取り込むかの判定（pasteMarkdown.ts）
import { describe, expect, test } from 'vitest'
import { markdownToPaste } from './pasteMarkdown'

const clip = (data: Record<string, string>) => ({
  types: Object.keys(data),
  getData: (f: string) => data[f] ?? '',
})
const md = '# 見出し\n\n- a\n- b\n'

describe('markdownToPaste', () => {
  test('プレーンテキストだけなら Markdown として取り込む', () => {
    expect(markdownToPaste(clip({ 'text/plain': md }))).toBe(md)
    expect(markdownToPaste(clip({ 'text/plain': 'https://example.com' }))).toBe('https://example.com')
    expect(markdownToPaste(clip({ 'text/plain': '  \n' }))).toBeNull()
  })
  test('VS Code からは言語が markdown のときだけ', () => {
    expect(markdownToPaste(clip({ 'vscode-editor-data': '{"mode":"markdown"}', 'text/plain': md }))).toBe(md)
    expect(markdownToPaste(clip({ 'vscode-editor-data': '{"mode":"rust"}', 'text/plain': 'fn main() {}' }))).toBeNull()
    expect(markdownToPaste(clip({ 'vscode-editor-data': '{', 'text/plain': md }))).toBeNull()
  })
  test('BlockNote どうしのコピー・ファイルは既定の処理', () => {
    expect(markdownToPaste(clip({ 'blocknote/html': '<p>a</p>', 'text/html': '<p>a</p>', 'text/plain': md }))).toBeNull()
    expect(markdownToPaste(clip({ Files: '', 'text/plain': 'a.png' }))).toBeNull()
  })
  test('text/markdown はその中身', () => {
    expect(markdownToPaste(clip({ 'text/markdown': md, 'text/plain': 'x' }))).toBe(md)
  })
  test('HTML 付きは、プレーンテキストが明らかに Markdown のときだけ', () => {
    expect(markdownToPaste(clip({ 'text/html': '<h1>見出し</h1>', 'text/plain': md }))).toBe(md)
    expect(markdownToPaste(clip({ 'text/html': '<p>x</p>', 'text/plain': '詳しくは [こちら](https://example.com)' }))).not.toBeNull()
    expect(markdownToPaste(clip({ 'text/html': '<p>x</p>', 'text/plain': 'これは **大事**' }))).not.toBeNull()
    expect(markdownToPaste(clip({ 'text/html': '<p>x</p>', 'text/plain': '$$\nE=mc^2\n$$' }))).not.toBeNull()
    // Web ページからのふつうのコピー
    expect(markdownToPaste(clip({ 'text/html': '<p>ふつうの文</p>', 'text/plain': 'ふつうの文\n2行目' }))).toBeNull()
    expect(markdownToPaste(clip({ 'text/html': '<ul><li>a</li></ul>', 'text/plain': '- a' }))).toBeNull()
  })
})
