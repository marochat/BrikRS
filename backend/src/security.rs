//! 不審なアクセスの検出と記録（ROADMAP 段階9-1・9-2・9-4）。
//!
//! - パスの判定は、どの経路にも当たらずに fallback へ来たリクエストだけ（API・/p/・静的ファイルなど普段の経路には手を加えない）
//! - 判定は固定のリストとの文字列の比較だけ（正規表現・本文の検査・外部への照会はしない）
//! - 当たったものは index.html ではなく 404 を返す
//! - 記録は middleware（[`observe`]）がまとめて行う。見るのは応答の状態コードと、応答に付いた印（[`Flag`]）だけ
//!   - fallback の判定や、すでにある失敗（トークンの当て推量・CSRF など）は、応答に [`Flag`] を付けるだけ（IP を知らなくてよい）
//!   - 印の無い 401・403・404・405 は IP ごとに数え、5分に [`BURST_THRESHOLD`] 回を超えたら `4xx_burst` として記録する
//!   - それ以外の応答（ほとんどすべて）では何もしない
//! - 記録はメモリの表で「IP × 種類」ごとに数える
//! - DB へはリクエストごとに書かない。予約投稿の確認（scheduled.rs、1分ごと）に相乗りして、まとめて書く
//! - ブロックはしない（記録だけ）。止めるのはリバースプロキシ（limit_req・fail2ban）の役目
//!
//! 画面の経路（frontend/src/router.ts）は決まったものだけで、どれも `.` を含まない。
//! そのため fallback に来た `.` 付きのパスは、リストに当たらなくても 404 にする（記録はしない）。

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use sea_orm::{ConnectionTrait, EntityTrait, Set};

use crate::{AppState, auth, entity::security_event, public};

/// メモリの表に置く「IP × 種類」の上限。いっぱいのときは新しいものを足さず、捨てた数だけ数える
const MAX_ENTRIES: usize = 5_000;
/// クエリ文字列は先頭のこの文字数だけを見る
const QUERY_SCAN_CHARS: usize = 512;
/// 1回の INSERT にまとめる行数（SQLite の変数の上限 32766 を超えないように）
const INSERT_CHUNK: usize = 500;

/// 印の無い 4xx を数える状態コード
const BURST_STATUSES: [u16; 4] = [401, 403, 404, 405];
/// IP ごとに、この時間にこの回数を超えたら `4xx_burst` として記録する（普段の閲覧で 404 が続くことはほぼ無い）
pub const BURST_THRESHOLD: u32 = 30;
const BURST_WINDOW: Duration = Duration::from_secs(5 * 60);
/// 4xx を数える表の上限（超えたら窓を過ぎたものを消し、それでもいっぱいなら新しい IP は数えない）
const MAX_BURST_ENTRIES: usize = 10_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    /// よく狙われるパス（/.env・/wp-login.php・*.php など）
    Scan,
    /// ディレクトリをさかのぼる手口（`..`・/etc/passwd）
    Traversal,
    /// クエリなどの攻撃らしい値（${jndi:・<script・union select）
    Injection,
    /// 印の無い 401・403・404・405 が続いた（番号を順に試すなど）
    Burst4xx,
    /// DB に無い API トークン（当て推量）
    TokenFail,
    /// /oauth/token のクライアントの認証の失敗（secret の当て推量）
    OauthClient,
    /// CSRF トークンの不一致
    Csrf,
    /// ゲストの書き込みが他のサイトから来た（Sec-Fetch-Site・Origin）
    CrossSite,
    /// CAPTCHA・フォーム用トークンの不正（答えの違い・偽のトークン・早すぎる送信）
    Captcha,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Scan => "scan",
            Kind::Traversal => "traversal",
            Kind::Injection => "injection",
            Kind::Burst4xx => "4xx_burst",
            Kind::TokenFail => "token_fail",
            Kind::OauthClient => "oauth_client",
            Kind::Csrf => "csrf",
            Kind::CrossSite => "cross_site",
            Kind::Captcha => "captcha",
        }
    }

    /// パスの判定で見つけたもの（必ず断るので、404・400 以外を返していたら BrikRS 側の問題を疑う）
    pub fn is_probe(self) -> bool {
        matches!(self, Kind::Scan | Kind::Traversal | Kind::Injection)
    }
}

/// 応答に付ける「不審なアクセスとして数える」印。[`observe`] が見て記録する
#[derive(Clone, Copy, Debug)]
pub struct Flag(pub Kind);

/// 応答に印を付ける
pub fn flag(mut res: Response, kind: Kind) -> Response {
    res.extensions_mut().insert(Flag(kind));
    res
}

// ---------- 判定 ----------

/// 最後の区切りの拡張子（小文字）。どれも BrikRS が配らないもの
const SCAN_EXTS: &[&str] = &[
    "php", "php3", "php4", "php5", "php7", "phtml", "asp", "aspx", "ashx", "jsp", "jspx", "do", "action", "cgi",
    "pl", "env", "sql", "bak", "old", "orig", "save", "swp", "tmp", "zip", "tar", "gz", "tgz", "rar", "7z", "ini",
    "conf", "cfg", "config", "yml", "yaml", "log", "key", "pem", "sh", "py", "rb",
];

/// 区切りがこの名前と同じなら scan（小文字）
const SCAN_SEGMENTS: &[&str] = &[
    "wordpress", "wp", "phpmyadmin", "myadmin", "pma", "cgi-bin", "actuator", "boaform", "hnap1", "owa", "solr",
    "telescope", "_ignition", "jenkins", "phpunit", "webdav", "autodiscover",
];

/// パスの途中に出たら traversal（小文字）。`..` だけの区切りは別に見る
const TRAVERSAL_PATH: &[&str] = &["%2e%2e", "%2e.", ".%2e", "..%2f", "..%5c", "..\\", "etc/passwd", "etc%2fpasswd", "win.ini"];
const TRAVERSAL_QUERY: &[&str] = &["../", "..\\", "..%2f", "..%5c", "%2e%2e", "etc/passwd", "etc%2fpasswd", "win.ini"];

/// パス・クエリに出たら injection（小文字）
const INJECTION: &[&str] = &[
    "${jndi", "%24%7bjndi", "<script", "%3cscript", "union select", "union+select", "union%20select",
    "union/**/select", "/bin/sh", "%2fbin%2fsh", "<?php", "%3c%3fphp",
];

/// fallback に来たパスとクエリを判定する。当たらなければ None
pub fn classify(path: &str, query: Option<&str>) -> Option<Kind> {
    let path = path.to_ascii_lowercase();
    let query = query.map(|q| q.chars().take(QUERY_SCAN_CHARS).collect::<String>().to_ascii_lowercase());
    let query = query.as_deref().unwrap_or("");

    let segments = || path.split('/').filter(|s| !s.is_empty());
    if segments().any(|s| s == "..")
        || TRAVERSAL_PATH.iter().any(|k| path.contains(k))
        || TRAVERSAL_QUERY.iter().any(|k| query.contains(k))
    {
        return Some(Kind::Traversal);
    }
    if INJECTION.iter().any(|k| path.contains(k) || query.contains(k)) {
        return Some(Kind::Injection);
    }
    let scan_segment = |s: &str| {
        // 隠しファイル（/.env・/.git/・/.aws/ など）。/.well-known/ は標準の置き場所なので数えない
        (s.starts_with('.') && s != ".well-known")
            || s.starts_with("wp-")
            || SCAN_SEGMENTS.contains(&s)
    };
    let ext = segments()
        .next_back()
        .and_then(|last| last.rsplit_once('.'))
        .map(|(_, e)| e);
    if segments().any(scan_segment) || ext.is_some_and(|e| SCAN_EXTS.contains(&e)) {
        return Some(Kind::Scan);
    }
    None
}

/// 画面の経路ではないパス（`.` を含む）。ファイルが無かったものなので 404 にする
fn looks_like_file(path: &str) -> bool {
    path.contains('.')
}

// ---------- メモリでまとめる ----------

struct Entry {
    hits: u32,
    first: DateTime<Utc>,
    last: DateTime<Utc>,
    sample: String,
    user_agent: Option<String>,
    status: u16,
}

/// 想定どおりの応答（断った）。これ以外を返したものは、BrikRS 側の問題を疑う手がかり（段階9-5）
fn expected_status(s: u16) -> bool {
    matches!(s, 400 | 404)
}

#[derive(Default)]
pub struct Recorder {
    map: Mutex<HashMap<(String, Kind), Entry>>,
    dropped: AtomicU64,
}

pub struct Event {
    pub ip: String,
    pub kind: Kind,
    pub hits: u32,
    pub first: DateTime<Utc>,
    pub last: DateTime<Utc>,
    pub sample: String,
    pub user_agent: Option<String>,
    pub status: u16,
}

impl Recorder {
    /// 1回数える
    pub fn hit(&self, ip: &str, kind: Kind, sample: &str, user_agent: Option<&str>, status: u16, now: DateTime<Utc>) {
        self.add(ip, kind, sample, user_agent, status, 1, now);
    }

    /// n 回数える。表がいっぱいなら、新しい「IP × 種類」は足さずに捨てた数だけ数える
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &self,
        ip: &str,
        kind: Kind,
        sample: &str,
        user_agent: Option<&str>,
        status: u16,
        n: u32,
        now: DateTime<Utc>,
    ) {
        let mut map = self.map.lock().unwrap();
        if let Some(e) = map.get_mut(&(ip.to_string(), kind)) {
            e.hits = e.hits.saturating_add(n);
            e.last = now;
            // パスの判定で見つけたもので、想定外の応答を返したものがあれば、そちらを例として残す
            if kind.is_probe() && !expected_status(status) && expected_status(e.status) {
                e.status = status;
                e.sample = clean(sample, 255);
            }
            return;
        }
        if map.len() >= MAX_ENTRIES {
            self.dropped.fetch_add(u64::from(n), Ordering::Relaxed);
            return;
        }
        map.insert(
            (ip.to_string(), kind),
            Entry {
                hits: n,
                first: now,
                last: now,
                sample: clean(sample, 255),
                user_agent: user_agent.map(|u| clean(u, 255)),
                status,
            },
        );
    }

    /// まとめた分を取り出して空にする。（まとめたもの, 表がいっぱいで捨てた数）
    pub fn take(&self) -> (Vec<Event>, u64) {
        let map = std::mem::take(&mut *self.map.lock().unwrap());
        let dropped = self.dropped.swap(0, Ordering::Relaxed);
        let events = map
            .into_iter()
            .map(|((ip, kind), e)| Event {
                ip,
                kind,
                hits: e.hits,
                first: e.first,
                last: e.last,
                sample: e.sample,
                user_agent: e.user_agent,
                status: e.status,
            })
            .collect();
        (events, dropped)
    }
}

pub fn recorder() -> &'static Recorder {
    static R: OnceLock<Recorder> = OnceLock::new();
    R.get_or_init(Recorder::default)
}

/// 送ってきた人が自由に書ける値なので、制御文字を除いて短く切る
fn clean(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

/// まとめた分を DB に書く（scheduled.rs から1分ごとに呼ぶ）。書けなくても、応答や予約投稿には影響させない
pub async fn flush(db: &impl ConnectionTrait) {
    let (events, dropped) = recorder().take();
    if dropped > 0 {
        tracing::warn!(dropped, "security: 不審なアクセスの表がいっぱいで、記録できなかったものがあります");
    }
    if events.is_empty() {
        return;
    }
    for e in &events {
        // fail2ban などで読めるように、まとめた行ごとに1行（リクエストごとには出さない）
        tracing::warn!(
            ip = %e.ip,
            kind = e.kind.as_str(),
            hits = e.hits,
            status = e.status,
            path = %e.sample,
            "security: suspicious requests"
        );
    }
    let rows: Vec<security_event::ActiveModel> = events
        .into_iter()
        .map(|e| security_event::ActiveModel {
            ip: Set(e.ip),
            kind: Set(e.kind.as_str().into()),
            sample_path: Set(e.sample),
            user_agent: Set(e.user_agent),
            status: Set(i32::from(e.status)),
            hits: Set(i32::try_from(e.hits).unwrap_or(i32::MAX)),
            first_at: Set(e.first),
            last_at: Set(e.last),
            ..Default::default()
        })
        .collect();
    let mut rows = rows.into_iter().peekable();
    while rows.peek().is_some() {
        let chunk: Vec<_> = rows.by_ref().take(INSERT_CHUNK).collect();
        if let Err(e) = security_event::Entity::insert_many(chunk).exec(db).await {
            tracing::warn!("security: 不審なアクセスを記録できません: {e}");
        }
    }
}

// ---------- 印の無い 4xx を数える ----------

#[derive(Default)]
struct Bursts(Mutex<HashMap<String, (u32, Instant)>>);

impl Bursts {
    /// 1回数えて、記録に足す件数を返す。窓の中で閾値に届いたときにそれまでの分をまとめて、そのあとは1件ずつ
    fn hit(&self, ip: &str) -> u32 {
        let mut map = self.0.lock().unwrap();
        if map.len() >= MAX_BURST_ENTRIES {
            map.retain(|_, (_, t)| t.elapsed() < BURST_WINDOW);
            if map.len() >= MAX_BURST_ENTRIES && !map.contains_key(ip) {
                return 0;
            }
        }
        let e = map.entry(ip.to_string()).or_insert((0, Instant::now()));
        if e.1.elapsed() >= BURST_WINDOW {
            *e = (0, Instant::now());
        }
        e.0 = e.0.saturating_add(1);
        match e.0.cmp(&BURST_THRESHOLD) {
            std::cmp::Ordering::Less => 0,
            std::cmp::Ordering::Equal => BURST_THRESHOLD,
            std::cmp::Ordering::Greater => 1,
        }
    }
}

fn bursts() -> &'static Bursts {
    static B: OnceLock<Bursts> = OnceLock::new();
    B.get_or_init(Bursts::default)
}

// ---------- middleware ----------

/// すべての要求の外側で、応答の状態コードと印だけを見る。
/// 要求の前に取っておくのは、URI と3つのヘッダーの値（どれも参照の数を増やすだけの複製）
pub async fn observe(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let addr = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    let uri = req.uri().clone();
    // Body は Sync でないので、要求への参照を await の向こうへ持ち越さない（値だけを取り出しておく）
    let (ua, real_ip, forwarded) = {
        let h = req.headers();
        (h.get(header::USER_AGENT).cloned(), h.get("x-real-ip").cloned(), h.get("x-forwarded-for").cloned())
    };

    let res = next.run(req).await;

    let status = res.status().as_u16();
    let flagged = res.extensions().get::<Flag>().map(|f| f.0);
    if flagged.is_none() && !BURST_STATUSES.contains(&status) {
        return res;
    }
    let Some(addr) = addr else { return res };
    let mut h = HeaderMap::new();
    if let Some(v) = real_ip {
        h.insert("x-real-ip", v);
    }
    if let Some(v) = forwarded {
        h.insert("x-forwarded-for", v);
    }
    let ip = auth::client_ip(addr, &h, st.trust_proxy);
    let ua = ua.as_ref().and_then(|v| v.to_str().ok());
    let sample = uri.path_and_query().map_or(uri.path(), |p| p.as_str());
    let now = Utc::now();
    match flagged {
        Some(kind) => recorder().hit(&ip, kind, sample, ua, status, now),
        // 印の付いたものは 4xx の数に入れない（同じ要求を2つの種類で数えないように）
        None => match bursts().hit(&ip) {
            0 => {}
            n => recorder().add(&ip, Kind::Burst4xx, sample, ua, status, n, now),
        },
    }
    res
}

// ---------- fallback ----------

/// どの経路にも当たらなかったリクエスト。
/// 不審なものは印を付けて 404（[`observe`] が記録する）。`.` を含むパスは 404。それ以外は今までどおり SPA の index.html
pub async fn fallback(State(st): State<AppState>, method: Method, uri: Uri) -> Response {
    let path = uri.path();
    if let Some(kind) = classify(path, uri.query()) {
        return flag(StatusCode::NOT_FOUND.into_response(), kind);
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if looks_like_file(path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    public::spa_index(State(st)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans() {
        for p in [
            "/.env",
            "/.git/config",
            "/api/.env",
            "/.aws/credentials",
            "/.DS_Store",
            "/wp-login.php",
            "/wp-admin/",
            "/blog/wp-includes/x",
            "/xmlrpc.php",
            "/index.php",
            "/admin.php",
            "/phpmyadmin/",
            "/cgi-bin/luci",
            "/actuator/health",
            "/vendor/phpunit/phpunit/src/Util/PHP/eval-stdin.php",
            "/backup.sql",
            "/site.tar.gz",
            "/config.yml",
            "/HNAP1",
            "/WordPress/",
        ] {
            assert_eq!(classify(p, None), Some(Kind::Scan), "{p}");
        }
    }

    #[test]
    fn traversals() {
        for (p, q) in [
            ("/static/../../etc/passwd", None),
            ("/static/..%2f..%2fetc%2fpasswd", None),
            ("/%2e%2e/%2e%2e/x", None),
            ("/x/..%5c..%5cwindows/win.ini", None),
            ("/login", Some("file=../../etc/passwd")),
            ("/download", Some("f=..%2F..%2Fx")),
        ] {
            assert_eq!(classify(p, q), Some(Kind::Traversal), "{p} {q:?}");
        }
    }

    #[test]
    fn injections() {
        for (p, q) in [
            ("/login", Some("next=${jndi:ldap://x/a}")),
            ("/login", Some("next=%24%7Bjndi%3Aldap")),
            ("/threads", Some("q=%3Cscript%3Ealert(1)")),
            ("/recent", Some("id=1+UNION+SELECT+1,2")),
            ("/x", Some("cmd=%2Fbin%2Fsh")),
        ] {
            assert_eq!(classify(p, q), Some(Kind::Injection), "{p} {q:?}");
        }
    }

    #[test]
    fn normal_paths_are_not_flagged() {
        for (p, q) in [
            ("/", None),
            ("/p/12", None),
            ("/p/12/", None),
            ("/login", Some("next=/p/1")),
            ("/login", Some("next=%2Fp%2F1%3Fx%3D1")),
            ("/signup", None),
            ("/admin/users", None),
            ("/account", None),
            ("/trash", None),
            ("/recent", None),
            ("/threads", Some("unread=1")),
            (
                "/oauth/authorize",
                Some("response_type=code&client_id=abc&redirect_uri=https%3A%2F%2Fclaude.ai%2Fapi%2Fmcp%2Fauth_callback&state=a-b_c.d&code_challenge=xyz&code_challenge_method=S256"),
            ),
            ("/.well-known/security.txt", None),
            ("/assets/index-abc123.js", None),
            ("/some-page", None),
            ("/wpx", None),
        ] {
            assert_eq!(classify(p, q), None, "{p} {q:?}");
        }
    }

    #[test]
    fn long_query_is_cut() {
        let q = format!("{}${{jndi:ldap://x}}", "a".repeat(QUERY_SCAN_CHARS));
        assert_eq!(classify("/login", Some(&q)), None);
    }

    #[test]
    fn file_like_paths() {
        assert!(looks_like_file("/assets/missing.js"));
        assert!(looks_like_file("/.well-known/x"));
        assert!(!looks_like_file("/threads"));
        assert!(!looks_like_file("/p/1"));
    }

    #[test]
    fn recorder_aggregates_per_ip_and_kind() {
        let r = Recorder::default();
        let t = Utc::now();
        for _ in 0..10_000 {
            r.hit("192.0.2.1", Kind::Scan, "/.env", Some("ua"), 404, t);
        }
        r.hit("192.0.2.1", Kind::Traversal, "/x/..%2f", None, 404, t);
        r.hit("192.0.2.2", Kind::Scan, "/wp-login.php", None, 404, t);
        let (mut ev, dropped) = r.take();
        assert_eq!(dropped, 0);
        ev.sort_by_key(|e| (e.ip.clone(), e.kind.as_str()));
        let got: Vec<_> = ev.iter().map(|e| (e.ip.as_str(), e.kind, e.hits)).collect();
        assert_eq!(
            got,
            [("192.0.2.1", Kind::Scan, 10_000), ("192.0.2.1", Kind::Traversal, 1), ("192.0.2.2", Kind::Scan, 1)]
        );
        // 取り出すと空になる
        assert!(r.take().0.is_empty());
    }

    #[test]
    fn recorder_keeps_unexpected_status_as_sample() {
        let r = Recorder::default();
        let t = Utc::now();
        r.hit("192.0.2.1", Kind::Scan, "/a.php", None, 404, t);
        r.hit("192.0.2.1", Kind::Scan, "/b.php", None, 500, t);
        r.hit("192.0.2.1", Kind::Scan, "/c.php", None, 404, t);
        let (ev, _) = r.take();
        assert_eq!((ev[0].status, ev[0].sample.as_str(), ev[0].hits), (500, "/b.php", 3));
    }

    #[test]
    fn recorder_is_bounded() {
        let r = Recorder::default();
        let t = Utc::now();
        for i in 0..MAX_ENTRIES + 100 {
            r.hit(&format!("10.0.{}.{}", i / 256, i % 256), Kind::Scan, "/.env", None, 404, t);
        }
        // 表にある IP は数え続ける
        r.hit("10.0.0.0", Kind::Scan, "/.env", None, 404, t);
        let (ev, dropped) = r.take();
        assert_eq!((ev.len(), dropped), (MAX_ENTRIES, 100));
        assert_eq!(ev.iter().map(|e| u64::from(e.hits)).sum::<u64>(), MAX_ENTRIES as u64 + 1);
    }

    #[test]
    fn unexpected_status_is_only_for_probes() {
        let r = Recorder::default();
        let t = Utc::now();
        r.hit("192.0.2.1", Kind::Csrf, "/api/a", None, 403, t);
        r.hit("192.0.2.1", Kind::Csrf, "/api/b", None, 500, t);
        let (ev, _) = r.take();
        assert_eq!((ev[0].status, ev[0].sample.as_str(), ev[0].hits), (403, "/api/a", 2));
    }

    #[test]
    fn bursts_count_after_threshold() {
        let b = Bursts::default();
        let got: Vec<u32> = (0..BURST_THRESHOLD + 2).map(|_| b.hit("192.0.2.1")).collect();
        // 閾値に届くまでは 0、届いたときにそれまでの分、そのあとは1件ずつ
        assert!(got[..BURST_THRESHOLD as usize - 1].iter().all(|&n| n == 0));
        assert_eq!(&got[BURST_THRESHOLD as usize - 1..], &[BURST_THRESHOLD, 1, 1]);
        // IP ごとに別
        assert_eq!(b.hit("192.0.2.2"), 0);
    }

    #[test]
    fn bursts_are_bounded() {
        let b = Bursts::default();
        for i in 0..MAX_BURST_ENTRIES {
            b.hit(&format!("10.{}.{}.{}", i / 65536, (i / 256) % 256, i % 256));
        }
        // いっぱいで、窓の中のものしかないので、新しい IP は数えない
        for _ in 0..BURST_THRESHOLD + 1 {
            assert_eq!(b.hit("192.0.2.1"), 0);
        }
        assert_eq!(b.0.lock().unwrap().len(), MAX_BURST_ENTRIES);
    }

    #[test]
    fn samples_are_cleaned() {
        let r = Recorder::default();
        let long = format!("/.env?{}", "x".repeat(400));
        r.hit("192.0.2.1", Kind::Scan, &long, Some("a\u{7}b\nc"), 404, Utc::now());
        let (ev, _) = r.take();
        assert_eq!(ev[0].sample.chars().count(), 255);
        assert_eq!(ev[0].user_agent.as_deref(), Some("abc"));
    }
}
