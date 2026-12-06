//! BrikRS の、DB にもサーバーにも依存しない処理。
//!
//! サーバー（backend）と、これから作るブラウザ向けの wasm で同じ実装を使うため、ここには
//! tokio・SeaORM・乱数・日時に依存するものを入れない（`cargo build --target wasm32-unknown-unknown -p brikrs-core` が通ること）。
//!
//! - avatar：ユーザーアイコン（JPEG の data URL）の作成と検査
//! - sanitize：ブロック JSON の保存前の検査（URL のスキーム、埋め込みの値）
//! - plaintext：検索用のテキストの取り出し
//! - refs：本文からの参照（ページリンク・画像）の取り出し
//! - markdown：Markdown とブロック JSON の相互変換
//! - embed：埋め込みの登録表（保存時の検査・CSP の frame-src・Markdown・検索用テキストを1項目に）
//! - youtube・gmaps・tweet：埋め込みの URL の解析と値の検査
//! - html：HTML の文字参照の解読

pub mod avatar;
pub mod embed;
pub mod gmaps;
pub mod html;
pub mod markdown;
pub mod plaintext;
pub mod refs;
pub mod sanitize;
pub mod tweet;
pub mod youtube;
