/**
 * IME の変換中、または変換を確定したキーか。Enter や矢印キーを自前で扱う入力欄で、IME のキーを除くのに使う。
 *
 * `isComposing` だけでは Safari で足りない：Safari は確定の Enter で、先に compositionend を送ってから keydown を
 * 送るので、その keydown は isComposing が false になる（keyCode は 229 のまま）。
 * Chrome・Edge・Firefox は確定の Enter も isComposing が true。
 */
export function isImeKey(e: { nativeEvent?: KeyboardEvent; isComposing?: boolean; keyCode: number }): boolean {
  const native = e.nativeEvent ?? (e as KeyboardEvent)
  return native.isComposing || e.keyCode === 229
}
