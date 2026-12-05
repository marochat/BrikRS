//! HTML の文字参照の解読（OGP の取得と、X の投稿の oEmbed の解析で使う）

/// `&amp;` `&lt;` `&#12354;` `&#x2764;` などの文字参照を文字に戻す（知らないものはそのまま残す）
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // 文字参照は短いので、先頭の数バイトだけで ';' を探す（バイト単位で探すので日本語の途中で切れない）
        let Some(semi) = rest.bytes().take(12).position(|b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..semi];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => ent
                .strip_prefix("#x")
                .or_else(|| ent.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_entities_next_to_multibyte_text() {
        // ';' を探す範囲が日本語の文字の途中で切れても落ちない
        assert_eq!(decode_entities("A&B 公式サイト"), "A&B 公式サイト");
        assert_eq!(decode_entities("&#12354;&amp;公"), "あ&公");
    }
}
