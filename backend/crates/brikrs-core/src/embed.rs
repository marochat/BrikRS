//! 埋め込みの登録表。
//!
//! 埋め込み（YouTube・Google マップ・X の投稿・Gist・Web ブックマーク・リンクカード）について、
//! 保存時の検査・CSP の frame-src・Markdown の取り込みと書き出し・検索用テキストを、ここの1項目にまとめる。
//! sanitize・plaintext・markdown とサーバーの CSP は、この表を引くだけにする。
//!
//! 新しい埋め込みを足すときは、ここに1項目を足し（下の `EMBEDS`）、フロントにブロックの定義を足す。
//! URL の受け付けの例は `testdata/urls.json` に足す（Rust と、フロントの vitest の両方で確かめる）。
//!
//! 編集画面のダイアログの判定（`from_input`）は wasm（brikrs-core-wasm）からも呼ぶ。
//! iframe の URL（`frame_url`）は閲覧画面ではフロントの TS で組み立てる（閲覧者に wasm を配らないため）。
//! ここの実装は、TS と同じ答えになることと、CSP の frame-src に入っていることを、テストで確かめる。
//!
//! Gist と Web ブックマークの中身の取得（サーバーから相手のサイトへ取りに行く）は backend に残す。
//! ここでは保存された値の扱いだけを持つ。

use serde_json::{Value, json};

use crate::{gmaps, tweet, youtube};

/// props の値の検査（空文字は「まだ設定されていない」・「分からない」として、検査せずに通す）
pub type PropCheck = fn(&str) -> bool;

pub struct Embed {
    /// ブロックの type
    pub kind: &'static str,
    /// 表示側で URL に組み立てる props と、その正しい形。形が違えば保存時に空にする。
    /// キーはどのブロックの中にあっても検査する（埋め込みの間でキーが重ならないこと）
    pub props: &'static [(&'static str, PropCheck)],
    /// iframe で表示するときに、CSP の frame-src で許すオリジン
    pub frame_src: &'static [&'static str],
    /// URL だけの段落から作る（Markdown の取り込み）。作れれば props を返す
    pub from_url: Option<fn(&str) -> Option<Value>>,
    /// 編集画面のダイアログに入力されたもの（URL のほか、ID そのもの・埋め込みコードなど）から作る。
    /// 作れれば props を返す（ダイアログで選ぶので、ほかの埋め込みの形かどうかは見ない）
    pub from_input: Option<fn(&str) -> Option<Value>>,
    /// iframe の URL（閲覧画面ではフロントの TS が同じものを組み立てる）。frame_src のオリジンでなければならない
    pub frame_url: Option<fn(&Value) -> Option<String>>,
    /// Markdown への書き出し（props、ブロックの中身の Markdown、字下げ、出力先）
    pub to_markdown: fn(&Value, &str, &str, &mut String),
    /// 検索用テキストに入れる（props にしかない文字を拾う。1つの値ごとに改行で区切る）
    pub search: fn(&Value, &mut String),
}

/// 登録表。URL からの取り込みはこの順に試す。frame-src もこの順に並べる
pub const EMBEDS: &[Embed] = &[
    Embed {
        kind: "youtube",
        props: &[("videoId", youtube::is_video_id)],
        frame_src: &["https://www.youtube-nocookie.com"],
        from_url: Some(|url| youtube::video_id(url).map(|id| json!({ "videoId": id }))),
        from_input: Some(|input| youtube::from_input(input).map(|id| json!({ "videoId": id }))),
        frame_url: Some(|props| youtube::frame_url(props["videoId"].as_str()?)),
        to_markdown: |props, _, indent, out| {
            if let Some(id) = props["videoId"].as_str().filter(|s| !s.is_empty()) {
                out.push_str(&format!("{indent}[YouTube](https://www.youtube.com/watch?v={id})\n"));
            }
        },
        search: |_, _| {},
    },
    Embed {
        kind: "googleMap",
        props: &[
            ("mapsPb", gmaps::is_pb),
            ("mapsMid", gmaps::is_mid),
            ("mapsQ", gmaps::is_q),
            ("mapsLl", gmaps::is_ll),
            ("mapsZoom", gmaps::is_zoom),
        ],
        frame_src: &["https://www.google.com"],
        from_url: Some(|url| gmaps::parse(url).map(|m| map_json(&m))),
        from_input: Some(|input| gmaps::from_input(input).map(|m| map_json(&m))),
        frame_url: Some(|props| gmaps::frame_url(&map_props(props))),
        to_markdown: |props, _, indent, out| {
            if let Some(url) = gmaps::open_url(&map_props(props)) {
                out.push_str(&format!("{indent}[Google マップ]({url})\n"));
            }
        },
        // 場所の名前（座標だけのときは座標）
        search: |props, out| push_props(props, &["mapsQ"], out),
    },
    Embed {
        kind: "tweet",
        props: &[("tweetId", tweet::is_tweet_id), ("tweetHandle", tweet::is_handle)],
        frame_src: &["https://platform.twitter.com"],
        // ID そのもの（数字だけの段落）は投稿にしない
        from_url: Some(|url| {
            tweet::tweet_id(url).filter(|_| url.contains('/')).map(|id| json!({ "tweetId": id }))
        }),
        // ID そのものも受け付ける（投稿者・本文は、挿入するときにサーバーが oEmbed から取る）
        from_input: Some(|input| tweet::tweet_id(input).map(|id| json!({ "tweetId": id }))),
        frame_url: Some(|props| tweet::frame_url(props["tweetId"].as_str()?)),
        // 本文を引用で、その後ろに投稿へのリンク（取り込むと tweet ブロックに戻る）
        to_markdown: |props, _, indent, out| {
            let Some(id) = props["tweetId"].as_str().filter(|s| !s.is_empty()) else { return };
            let handle = props["tweetHandle"].as_str().unwrap_or("");
            let body = props["body"].as_str().unwrap_or("").trim();
            if !body.is_empty() {
                let author = props["author"].as_str().unwrap_or("");
                let date = props["date"].as_str().unwrap_or("");
                let who = match (author.is_empty(), handle.is_empty()) {
                    (false, false) => format!("{author} (@{handle})"),
                    (false, true) => author.to_string(),
                    (true, false) => format!("@{handle}"),
                    (true, true) => String::new(),
                };
                let sign = [who.as_str(), date].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
                let quote = if sign.is_empty() { body.to_string() } else { format!("{body}\n\n— {sign}") };
                for l in quote.lines() {
                    out.push_str(&format!("{indent}> {l}\n"));
                }
                out.push('\n');
            }
            out.push_str(&format!("{indent}[X の投稿]({})\n", tweet::status_url(id, handle)));
        },
        // 投稿者と本文
        search: |props, out| push_props(props, &["author", "tweetHandle", "body"], out),
    },
    Embed {
        kind: "gist",
        // url は sanitize のふつうの URL の検査で足りる（中身の取得は backend）
        props: &[],
        frame_src: &[],
        from_url: None,
        from_input: None,
        frame_url: None,
        // リンクと、各ファイルをコードブロックで（読み出した側で中身も読めるように）
        to_markdown: |props, _, indent, out| {
            let url = props["url"].as_str().unwrap_or("");
            let desc = props["description"].as_str().filter(|s| !s.is_empty()).unwrap_or("Gist");
            out.push_str(&format!("{indent}[{desc}]({url})\n"));
            for f in gist_files(props) {
                let name = f["name"].as_str().unwrap_or("");
                let src = f["content"].as_str().unwrap_or("");
                let fence = if src.contains("```") { "````" } else { "```" };
                out.push_str(&format!("\n{indent}{fence}\n"));
                for l in src.lines() {
                    out.push_str(&format!("{indent}{l}\n"));
                }
                out.push_str(&format!("{indent}{fence}\n{indent}（{name}）\n"));
            }
        },
        // 説明と、ファイル（名前・内容）
        search: |props, out| {
            push_props(props, &["description"], out);
            for f in gist_files(props) {
                push_props(&f, &["name", "content"], out);
            }
        },
    },
    Embed {
        kind: "bookmark",
        // url・image は sanitize のふつうの URL の検査で足りる（OGP の取得は backend）
        props: &[],
        frame_src: &[],
        from_url: None,
        from_input: None,
        frame_url: None,
        to_markdown: |props, _, indent, out| {
            let url = props["url"].as_str().unwrap_or("");
            let title = props["title"].as_str().filter(|s| !s.is_empty()).unwrap_or(url);
            out.push_str(&format!("{indent}[{title}]({url})\n"));
        },
        // タイトルと説明
        search: |props, out| push_props(props, &["title", "description"], out),
    },
    Embed {
        kind: "linkCard",
        props: &[],
        frame_src: &[],
        from_url: None,
        from_input: None,
        frame_url: None,
        // linkCard はタイトルを props ではなく content（インライン）に持つ
        to_markdown: |props, body, indent, out| {
            let url = props["url"].as_str().unwrap_or("");
            let title = if body.trim().is_empty() { url } else { body.trim() };
            out.push_str(&format!("{indent}[{title}]({url})\n"));
        },
        // タイトルは content にあり、ふつうの文字として拾われる
        search: |_, _| {},
    },
];

pub fn find(kind: &str) -> Option<&'static Embed> {
    EMBEDS.iter().find(|e| e.kind == kind)
}

/// props のキーの検査（どの埋め込みのキーでもなければ None）
pub fn prop_check(key: &str) -> Option<PropCheck> {
    EMBEDS.iter().flat_map(|e| e.props).find(|(k, _)| *k == key).map(|(_, f)| *f)
}

/// URL だけの段落から作る埋め込み（type と props）。どれでもなければ None
pub fn from_url(url: &str) -> Option<(&'static str, Value)> {
    EMBEDS.iter().find_map(|e| e.from_url.and_then(|f| f(url)).map(|props| (e.kind, props)))
}

/// 編集画面のダイアログに入力されたものから、その種類の埋め込みの props を作る。作れなければ None
pub fn from_input(kind: &str, input: &str) -> Option<Value> {
    find(kind)?.from_input?(input)
}

/// iframe の URL。iframe で表示しない種類・値が正しくないときは None
pub fn frame_url(kind: &str, props: &Value) -> Option<String> {
    find(kind)?.frame_url?(props)
}

fn map_props(props: &Value) -> gmaps::MapProps {
    let get = |k: &str| props[k].as_str().unwrap_or("").to_string();
    gmaps::MapProps { pb: get("mapsPb"), mid: get("mapsMid"), q: get("mapsQ"), ll: get("mapsLl"), zoom: get("mapsZoom") }
}

fn map_json(m: &gmaps::MapProps) -> Value {
    json!({ "mapsPb": m.pb, "mapsMid": m.mid, "mapsQ": m.q, "mapsLl": m.ll, "mapsZoom": m.zoom })
}

/// CSP の frame-src に並べるオリジン（空白区切り）
pub fn frame_src() -> String {
    EMBEDS.iter().flat_map(|e| e.frame_src).copied().collect::<Vec<_>>().join(" ")
}

/// gist ブロックの props.files（JSON 文字列）を読む。読めなければ空
pub fn gist_files(props: &Value) -> Vec<Value> {
    props
        .get("files")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
        .unwrap_or_default()
}

fn push_props(props: &Value, keys: &[&str], out: &mut String) {
    for key in keys {
        if let Some(s) = props.get(key).and_then(Value::as_str) {
            out.push_str(s);
            out.push('\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// testdata/urls.json（フロントの vitest も同じものを読む）
    fn cases(name: &str) -> Vec<Value> {
        let all: Value = serde_json::from_str(include_str!("../testdata/urls.json")).unwrap();
        all[name].as_array().unwrap_or_else(|| panic!("urls.json に {name} がありません")).clone()
    }

    #[test]
    fn from_url_cases() {
        for c in cases("from_url") {
            let url = c["url"].as_str().unwrap();
            assert_eq!(from_url(url).map(|(k, _)| k), c["kind"].as_str(), "{url}");
        }
    }

    #[test]
    fn from_input_cases() {
        for c in cases("from_input") {
            let (kind, input) = (c["kind"].as_str().unwrap(), c["input"].as_str().unwrap());
            assert_eq!(from_input(kind, input).unwrap_or(Value::Null), c["props"], "{kind}: {input}");
        }
    }

    #[test]
    fn frame_url_cases() {
        for c in cases("frame_url") {
            let kind = c["kind"].as_str().unwrap();
            let got = frame_url(kind, &c["props"]);
            assert_eq!(got.as_deref(), c["url"].as_str(), "{kind}: {}", c["props"]);
            // iframe の URL は、その埋め込みの frame-src のオリジンでなければ CSP で止まる
            if let Some(u) = got {
                let origin = url::Url::parse(&u).unwrap().origin().ascii_serialization();
                assert!(find(kind).unwrap().frame_src.contains(&origin.as_str()), "{u} は frame-src に無い");
            }
        }
    }

    #[test]
    fn every_iframe_embed_has_frame_url_cases() {
        let kinds: Vec<String> = cases("frame_url").iter().map(|c| c["kind"].as_str().unwrap().to_string()).collect();
        for e in EMBEDS.iter().filter(|e| e.frame_url.is_some()) {
            assert!(!e.frame_src.is_empty(), "{} は frame_src が空", e.kind);
            assert!(kinds.iter().any(|k| k == e.kind), "{} の frame_url の例が urls.json に無い", e.kind);
        }
    }

    #[test]
    fn safe_url_cases() {
        for c in cases("safe_url") {
            let url = c["url"].as_str().unwrap();
            assert_eq!(crate::sanitize::is_safe_url(url), c["safe"].as_bool().unwrap(), "{url:?}");
        }
    }

    #[test]
    fn from_url_returns_props() {
        assert_eq!(from_url("https://youtu.be/dQw4w9WgXcQ"), Some(("youtube", json!({ "videoId": "dQw4w9WgXcQ" }))));
        assert_eq!(from_url("https://x.com/a/status/20"), Some(("tweet", json!({ "tweetId": "20" }))));
        let (_, m) = from_url("https://www.google.com/maps/d/viewer?mid=1AbCdEfGhIjKlMn").unwrap();
        assert_eq!(m["mapsMid"], "1AbCdEfGhIjKlMn");
        assert_eq!(m["mapsPb"], "");
    }

    #[test]
    fn kinds_and_prop_keys_are_unique() {
        let mut kinds: Vec<&str> = EMBEDS.iter().map(|e| e.kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), EMBEDS.len());
        let mut keys: Vec<&str> = EMBEDS.iter().flat_map(|e| e.props).map(|(k, _)| *k).collect();
        let n = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), n, "埋め込みの間で props のキーが重なっている");
    }

    #[test]
    fn frame_src_is_unchanged() {
        // 0.16.5 までの CSP と同じ（並び順も）
        assert_eq!(frame_src(), "https://www.youtube-nocookie.com https://www.google.com https://platform.twitter.com");
    }

    #[test]
    fn checks_props() {
        let check = |k: &str, s: &str| prop_check(k).map(|f| s.is_empty() || f(s));
        assert_eq!(check("mapsZoom", "22"), Some(false));
        assert_eq!(check("mapsLl", "91,0"), Some(false));
        assert_eq!(check("mapsQ", ""), Some(true));
        assert_eq!(check("mapsPb", "!1m2\"><script>"), Some(false));
        assert_eq!(check("videoId", "dQw4w9WgXcQ"), Some(true));
        assert_eq!(check("tweetHandle", "a/b"), Some(false));
        assert_eq!(check("title", "x"), None);
    }
}
