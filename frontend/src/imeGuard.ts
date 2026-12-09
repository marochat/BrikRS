import { createExtension } from '@blocknote/core'
import { Extension } from '@tiptap/core'
import { Plugin, type Transaction } from 'prosemirror-state'
import type { EditorView } from 'prosemirror-view'

/**
 * IME の変換中に Backspace を押すと、ひらがなのまま確定してしまう問題の対策（Chrome・Edge・Firefox）。
 *
 * 変換中の文字が Backspace で減ると、ProseMirror は DOM の変化を読み込む途中で「Backspace が押された」として
 * handleKeyDown を呼ぶ（prosemirror-view の readDOMChange）。BlockNote の Backspace の処理は
 * Tiptap の commands.first で、どの処理も当てはまらなくても中身の無いトランザクションを送ってしまう。
 * それを受けた ProseMirror が、IME の変化を読み込む前の古い状態で変換中のテキストノードを描き直すため、
 * ブラウザが変換を確定させる。
 *
 * そこで変換中は、本文・選択・meta のどれも変えないトランザクションを捨てる
 * （Tiptap は捨てられたトランザクションでは描き直さない）。
 */

/** 何も変えないトランザクション（meta は公開 API で列挙できないので内部の meta を見る） */
const isNoop = (tr: Transaction) =>
  !tr.docChanged &&
  !tr.selectionSet &&
  !tr.storedMarksSet &&
  Object.keys((tr as unknown as { meta?: object }).meta ?? {}).length === 0

const imeGuardPlugin = () => {
  let current: EditorView | undefined
  return new Plugin({
    view(v) {
      current = v
      return { destroy: () => (current = undefined) }
    },
    filterTransaction: (tr) => !(current?.composing && isNoop(tr)),
  })
}

/**
 * Safari で、複数の文節を変換して、先頭でない文節を選んだまま確定すると、前の文節が二重になる問題の対策。
 * 例：「今日は|今晩は」の「今晩は」を選んで確定すると「今日は今日は今晩は」になる。
 *
 * Safari は確定のとき、変換中の文字を DOM から全部消してから（deleteCompositionText）、確定した文字を入れ直す
 * （insertFromComposition）。ProseMirror は「選択の始まりより前の文字が消えた」ことから、これを Backspace と
 * みなして（readDOMChange の推測）、DOM の変化を取り込む代わりに Backspace のキー操作を作って流す。
 * 選択は Safari が選んでいる文節（「今晩は」）なので、Backspace はそこだけを消し、前の文節が残る。
 *
 * 確定の deleteCompositionText の直後に、ProseMirror が作った Backspace（本物のキーではない）を受けたら、
 * Backspace として扱わず、段落の本文を DOM の文字に合わせる（Chrome・Firefox で ProseMirror が DOM を読んだときと同じ結果）。
 * 変換中の Backspace（Safari では insertCompositionText で文字が減る）でも同じ推測が働くが、そこで本文を変えると
 * 変換中の文字が描き直されて確定してしまうので、そちらは今までどおり（上の imeGuardPlugin が何もしない処理を捨てる）。
 * Chrome などは上の対策で動いているので変えない。段落に文字以外（ページリンク・数式など）があるときも
 * 合わせ方が分からないので、今までどおりにする。
 */
const isSafari = typeof navigator !== 'undefined' && /Apple Computer/.test(navigator.vendor)

/** 2つの文字列の違う所：先頭と末尾の同じ部分を除いた範囲（old の from..to を text に置き換えると now になる） */
export function textChange(old: string, now: string): { from: number; to: number; text: string } | null {
  if (old === now) return null
  let start = 0
  const max = Math.min(old.length, now.length)
  while (start < max && old[start] === now[start]) start++
  let end = 0
  while (end < max - start && old[old.length - 1 - end] === now[now.length - 1 - end]) end++
  return { from: start, to: old.length - end, text: now.slice(start, now.length - end) }
}

/** カーソルのある段落の本文を DOM の文字に合わせる。合わせたら true */
function syncTextblockFromDOM(view: EditorView): boolean {
  const $from = view.state.selection.$from
  const block = $from.parent
  if (!block.isTextblock || !block.content.content.every((n) => n.isText)) return false
  const { node } = view.domAtPos($from.start())
  const el = (node.nodeType === Node.TEXT_NODE ? node.parentElement : (node as Element))?.closest('.bn-inline-content')
  if (!el) return false
  const change = textChange(block.textContent, el.textContent ?? '')
  if (!change) return false
  const from = $from.start() + change.from
  const to = $from.start() + change.to
  view.dispatch(change.text ? view.state.tr.insertText(change.text, from, to) : view.state.tr.delete(from, to))
  return true
}

const SafariCompositionCommit = Extension.create({
  name: 'brikSafariCompositionCommit',
  // BlockNote の Backspace（KeyboardShortcutsExtension、priority 100）より先に呼ばれるように
  priority: 10000,
  addProseMirrorPlugins: () => {
    // 最後の beforeinput の種類（確定の deleteCompositionText の直後かを見る）
    let lastInputType = ''
    return [
      new Plugin({
        view(v) {
          const onBeforeInput = (e: Event) => (lastInputType = (e as InputEvent).inputType)
          v.dom.addEventListener('beforeinput', onBeforeInput, true)
          return { destroy: () => v.dom.removeEventListener('beforeinput', onBeforeInput, true) }
        },
        props: {
          handleKeyDown: (view, event) =>
            isSafari &&
            view.composing &&
            !event.isTrusted &&
            event.key === 'Backspace' &&
            lastInputType === 'deleteCompositionText' &&
            syncTextblockFromDOM(view),
        },
      }),
    ]
  },
})

/** エディタごとに作る（プラグインが自分のエディタの view を覚えるので） */
export const imeGuard = createExtension(() => ({
  key: 'imeGuard',
  prosemirrorPlugins: [imeGuardPlugin()],
  tiptapExtensions: [SafariCompositionCommit],
}))
