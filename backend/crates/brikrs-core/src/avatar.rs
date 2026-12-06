//! ユーザーアイコン。ブラウザ（wasm）で切り取った範囲を縮めて JPEG にし、data URL（埋込テキスト）として保存する。
//!
//! - wasm（brikrs-core-wasm）：`flatten_and_resize` で白地に重ねて SIZE×SIZE に縮め、JPEG にしてから `to_data_url`
//! - サーバー：`parse_data_url` で、受け取った data URL が SIZE×SIZE の JPEG で上限以内かを確かめる
//!   （送られてくる値は信用しない。wasm と同じ検査を通す）
//!
//! 保存は正方形。円形に見せるのは表示側の CSS

use base64::{Engine, engine::general_purpose::STANDARD};

/// 保存するアイコンの一辺（px）。表示は最大 64px 程度なので、高精細の画面でも足りる
pub const SIZE: u32 = 128;
/// JPEG の上限。128px・品質 85 なら 5〜10KB 程度（data URL にしても DB の TEXT 列の 64KB に収まる）
pub const MAX_BYTES: usize = 32 * 1024;
/// 保存する data URL の頭
pub const DATA_URL_PREFIX: &str = "data:image/jpeg;base64,";

/// JPEG のバイト列を data URL にする
pub fn to_data_url(jpeg: &[u8]) -> String {
    format!("{DATA_URL_PREFIX}{}", STANDARD.encode(jpeg))
}

/// data URL を確かめて JPEG のバイト列を返す。失敗したら利用者向けの理由
pub fn parse_data_url(s: &str) -> Result<Vec<u8>, &'static str> {
    let b64 = s.strip_prefix(DATA_URL_PREFIX).ok_or("アイコンは JPEG の data URL で送ってください")?;
    // base64 は 4/3 倍。デコードする前に大きすぎるものを断る
    if b64.len() > MAX_BYTES.div_ceil(3) * 4 {
        return Err("アイコンが大きすぎます");
    }
    let bytes = STANDARD.decode(b64).map_err(|_| "アイコンの data URL が壊れています")?;
    check_jpeg(&bytes)?;
    Ok(bytes)
}

/// SIZE×SIZE の JPEG（ベースラインかプログレッシブ）で、上限以内か
pub fn check_jpeg(b: &[u8]) -> Result<(), &'static str> {
    if b.len() > MAX_BYTES {
        return Err("アイコンが大きすぎます");
    }
    if !b.starts_with(&[0xFF, 0xD8]) || !b.ends_with(&[0xFF, 0xD9]) {
        return Err("アイコンが JPEG ではありません");
    }
    let (w, h) = jpeg_size(b).ok_or("アイコンの JPEG を読み取れません")?;
    if (w, h) != (SIZE, SIZE) {
        return Err("アイコンの大きさが違います");
    }
    Ok(())
}

/// JPEG のマーカーをたどって、SOF の幅・高さを読む（画像は解読しない）
fn jpeg_size(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    loop {
        // マーカーの前の埋め草（0xFF の連続）は飛ばす
        while *b.get(i)? == 0xFF && *b.get(i + 1)? == 0xFF {
            i += 1;
        }
        if *b.get(i)? != 0xFF {
            return None;
        }
        let marker = *b.get(i + 1)?;
        match marker {
            // 長さを持たないマーカー（RST・TEM）
            0xD0..=0xD7 | 0x01 => i += 2,
            // SOS・EOI より前に SOF が無ければ読めない
            0xD9 | 0xDA => return None,
            _ => {
                let len = u16::from_be_bytes([*b.get(i + 2)?, *b.get(i + 3)?]) as usize;
                if len < 2 {
                    return None;
                }
                // SOF0〜SOF15（DHT=C4・JPG=C8・DAC=CC は除く）
                if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                    let h = u16::from_be_bytes([*b.get(i + 5)?, *b.get(i + 6)?]) as u32;
                    let w = u16::from_be_bytes([*b.get(i + 7)?, *b.get(i + 8)?]) as u32;
                    return Some((w, h));
                }
                i += 2 + len;
            }
        }
    }
}

/// 正方形の RGBA（一辺 src、ブラウザの canvas で切り取ったもの）を、白地に重ねて SIZE×SIZE の RGB にする。
/// 縮小は面積平均（各出力画素に重なる入力画素を、重なった面積で平均する）。src が SIZE より小さければ拡大（最近傍）
pub fn flatten_and_resize(rgba: &[u8], src: u32) -> Result<Vec<u8>, &'static str> {
    let n = src as usize;
    if src == 0 || rgba.len() != n * n * 4 {
        return Err("画像の大きさが合いません");
    }
    // 白地に重ねた RGB（0〜255 の f32）
    let rgb: Vec<f32> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let a = p[3] as f32 / 255.0;
            [0, 1, 2].map(move |c| p[c] as f32 * a + 255.0 * (1.0 - a))
        })
        .collect();
    let out = SIZE as usize;
    let mut dst = vec![0u8; out * out * 3];
    let scale = n as f64 / out as f64;
    // 各出力の行・列が覆う入力の範囲と重み（縦横で同じ）
    let spans: Vec<Vec<(usize, f32)>> = (0..out)
        .map(|o| {
            if scale <= 1.0 {
                return vec![(((o as f64 + 0.5) * scale) as usize, 1.0)];
            }
            let (a, b) = (o as f64 * scale, (o + 1) as f64 * scale);
            let mut v = Vec::new();
            let mut s = a.floor() as usize;
            while (s as f64) < b && s < n {
                let w = (b.min(s as f64 + 1.0) - a.max(s as f64)) / scale;
                if w > 0.0 {
                    v.push((s, w as f32));
                }
                s += 1;
            }
            v
        })
        .collect();
    for (oy, ys) in spans.iter().enumerate() {
        for (ox, xs) in spans.iter().enumerate() {
            let mut acc = [0f32; 3];
            for &(sy, wy) in ys {
                for &(sx, wx) in xs {
                    let k = (sy * n + sx) * 3;
                    let w = wy * wx;
                    for c in 0..3 {
                        acc[c] += rgb[k + c] * w;
                    }
                }
            }
            let d = (oy * out + ox) * 3;
            for c in 0..3 {
                dst[d + c] = acc[c].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SOF0 だけを持つ最小の JPEG もどき（検査はマーカーしか見ない）
    fn fake_jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        // APP0（長さ 4、中身 2 バイト）
        v.extend([0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00]);
        // SOF0：長さ 11、精度 8、高さ、幅、成分 1
        v.extend([0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        v.extend(h.to_be_bytes());
        v.extend(w.to_be_bytes());
        v.extend([0x01, 0x01, 0x11, 0x00]);
        v.extend([0xFF, 0xD9]);
        v
    }

    #[test]
    fn checks_size_and_format() {
        assert!(check_jpeg(&fake_jpeg(128, 128)).is_ok());
        assert!(check_jpeg(&fake_jpeg(256, 256)).is_err());
        assert!(check_jpeg(&fake_jpeg(128, 64)).is_err());
        assert!(check_jpeg(b"\x89PNG\r\n\x1a\n").is_err());
        let mut big = fake_jpeg(128, 128);
        big.splice(2..2, std::iter::repeat_n(0, MAX_BYTES));
        assert!(check_jpeg(&big).is_err());
        // SOF より前に SOS
        assert!(check_jpeg(&[0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02, 0xFF, 0xD9]).is_err());
        // 途中で切れている
        assert!(check_jpeg(&[0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0xFF, 0xD9]).is_err());
    }

    #[test]
    fn data_url_round_trip() {
        let j = fake_jpeg(128, 128);
        let url = to_data_url(&j);
        assert!(url.starts_with(DATA_URL_PREFIX));
        assert_eq!(parse_data_url(&url).unwrap(), j);
        assert!(parse_data_url(&url.replace("jpeg", "png")).is_err());
        assert!(parse_data_url("data:image/jpeg;base64,!!!").is_err());
        assert!(parse_data_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn resize_averages_and_flattens() {
        // 256px の左半分が黒・右半分が白 → 128px でも左右半分ずつ
        let n = 256u32;
        let mut rgba = Vec::new();
        for _y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 0 } else { 255 };
                rgba.extend([v, v, v, 255]);
            }
        }
        let out = flatten_and_resize(&rgba, n).unwrap();
        assert_eq!(out.len(), (SIZE * SIZE * 3) as usize);
        assert_eq!(out[0], 0);
        assert_eq!(out[((SIZE - 1) * 3) as usize], 255);
        // 透明は白になる
        let clear = vec![0u8; 200 * 200 * 4];
        assert!(flatten_and_resize(&clear, 200).unwrap().iter().all(|&v| v == 255));
        // 半端な比率（300 → 128）でも灰色一色は灰色のまま
        let gray: Vec<u8> = (0..300 * 300).flat_map(|_| [100, 100, 100, 255]).collect();
        assert!(flatten_and_resize(&gray, 300).unwrap().iter().all(|&v| v == 100));
        // 小さいものは拡大
        let small: Vec<u8> = (0..64 * 64).flat_map(|_| [10, 20, 30, 255]).collect();
        assert_eq!(&flatten_and_resize(&small, 64).unwrap()[..3], &[10, 20, 30]);
        assert!(flatten_and_resize(&small, 65).is_err());
    }
}
