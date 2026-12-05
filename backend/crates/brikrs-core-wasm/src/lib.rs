//! brikrs-core をブラウザの編集画面から呼ぶための wasm。JS に出す関数だけをここに書く
//! （brikrs-core 本体には wasm-bindgen を入れない）。
//!
//! 閲覧者には配らない：編集画面（Editor）を開いたときだけ読み込む。
//! ビルドは frontend の `npm run wasm`（`npm run dev` の前にも自動で走る）

use wasm_bindgen::prelude::*;

/// BrikRS の版番号（ビルドしたときの backend/Cargo.toml）。フロントの版番号と違えば wasm が古い
#[wasm_bindgen]
pub fn version() -> String {
    env!("BRIKRS_VERSION").to_string()
}

/// CSP の frame-src に入れる宛先（サーバーと同じ登録表から）
#[wasm_bindgen(js_name = frameSrc)]
pub fn frame_src() -> String {
    brikrs_core::embed::frame_src()
}

/// 編集画面のダイアログに入力されたもの（URL・ID・埋め込みコード）から、埋め込みの props を作る（サーバーと同じ判定）。
/// props は JSON の文字列で返す（serde-wasm-bindgen を入れずに済ませるため）。作れなければ undefined
#[wasm_bindgen(js_name = embedFromInput)]
pub fn embed_from_input(kind: &str, input: &str) -> Option<String> {
    brikrs_core::embed::from_input(kind, input).map(|v| v.to_string())
}
