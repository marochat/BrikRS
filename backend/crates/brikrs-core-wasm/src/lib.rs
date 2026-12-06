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

/// ユーザーアイコンを作る。rgba はブラウザの canvas で円の外接正方形を切り取ったもの（一辺 size、
/// 128〜512px 程度）。白地に重ねて 128px に縮め、JPEG（品質 85）の data URL（埋込テキスト）にして返す。
/// 返す前にサーバーと同じ検査（brikrs_core::avatar::parse_data_url）を通す
#[wasm_bindgen(js_name = avatarFromRgba)]
pub fn avatar_from_rgba(rgba: &[u8], size: u32) -> Result<String, JsError> {
    use brikrs_core::avatar;
    let rgb = avatar::flatten_and_resize(rgba, size).map_err(JsError::new)?;
    let mut jpeg = Vec::new();
    let side = avatar::SIZE as u16;
    jpeg_encoder::Encoder::new(&mut jpeg, 85)
        .encode(&rgb, side, side, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| JsError::new(&format!("JPEG にできませんでした：{e}")))?;
    let url = avatar::to_data_url(&jpeg);
    avatar::parse_data_url(&url).map_err(JsError::new)?;
    Ok(url)
}

/// Markdown を BlockNote のブロック配列（JSON の文字列）にする。`page post`・API・MCP の取り込みと同じ変換
/// （編集画面での Markdown の貼り付けに使う）。ブロックの id は `id_prefix` ＋ 連番（貼り付けごとに違う接頭辞を渡す）
#[wasm_bindgen(js_name = markdownToBlocks)]
pub fn markdown_to_blocks(md: &str, id_prefix: &str) -> String {
    let mut n = 0u32;
    brikrs_core::markdown::to_blocks(md, &mut || {
        n += 1;
        format!("{id_prefix}{n}")
    })
    .to_string()
}

/// ブロック配列（JSON の文字列）を Markdown にする。`page get` の本文と同じ変換（「Markdown をコピー」に使う）。
/// titles はページリンクの表示名で、`[[id, "タイトル"], …]` の JSON（見えるページだけを渡す）
#[wasm_bindgen(js_name = markdownFromBlocks)]
pub fn markdown_from_blocks(blocks: &str, titles: &str) -> Result<String, JsError> {
    let blocks: serde_json::Value =
        serde_json::from_str(blocks).map_err(|e| JsError::new(&format!("ブロックを読めません：{e}")))?;
    let titles: Vec<(i32, String)> =
        serde_json::from_str(titles).map_err(|e| JsError::new(&format!("ページの一覧を読めません：{e}")))?;
    Ok(brikrs_core::markdown::from_blocks(&blocks, &titles.into_iter().collect()))
}
