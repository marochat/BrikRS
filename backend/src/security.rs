//! 不審なアクセスの検出と記録（ROADMAP 段階9-1・9-2・9-4・9-5）。
//!
//! - パスの判定は、どの経路にも当たらずに fallback へ来たリクエストだけ（API・/p/・静的ファイルなど普段の経路には手を加えない）
//! - 判定は固定のリストとの文字列の比較だけ（正規表現・本文の検査・外部への照会はしない）
//! - 当たったものは index.html ではなく 404 を返す
//! - 記録は middleware（[`observe`]）がまとめて行う。見るのは応答の状態コードと、応答に付いた印（[`Flag`]）だけ
//!   - fallback の判定や、すでにある失敗（トークンの当て推量・CSRF など）は、応答に [`Flag`] を付けるだけ（IP を知らなくてよい）
//!   - 普通の経路に来た要求も、パスに `.`・`%` などがあるかクエリがあるときだけ、さかのぼり・攻撃らしい値を判定する（9-5）
//!   - 5xx は `server_error`、BrikRS 固有の入口（/api/v1/・/mcp・/oauth/ など）への 4xx は `targeted`（9-5）
//!   - 印の無い 401・403・404・405 は IP ごとに数え、5分に [`BURST_THRESHOLD`] 回を超えたら `4xx_burst` として記録する
//!   - GET・HEAD で応答（ヘッダー）までに時間がかかったものは `slow`（9-5。`SECURITY_SLOW_MS`、既定 1000）
//!   - それ以外の応答（ほとんどすべて）では何もしない
//! - `brikrs security export`・`replay`：記録のパスを書き出し、手元のサーバーに送り直して、断るかを確かめる（9-5）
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
    /// 5xx を返した（想定していない入力で落ちる所は、悪用の入り口になりうる）
    ServerError,
    /// BrikRS 固有の入口（/api/v1/・/mcp・/oauth/・/auth/parent/・/.well-known/oauth）への 4xx（401・429 を除く）
    Targeted,
    /// GET・HEAD で応答までに時間がかかった（少ない回数で負荷をかけられる所）
    Slow,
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
            Kind::ServerError => "server_error",
            Kind::Targeted => "targeted",
            Kind::Slow => "slow",
        }
    }

    /// パスの判定で見つけたもの（export・replay の行の種類）
    fn probe_from_str(s: &str) -> Option<Kind> {
        [Kind::Scan, Kind::Traversal, Kind::Injection].into_iter().find(|k| k.as_str() == s)
    }

    /// パスの判定で見つけたもの（必ず断るので、404・400 以外を返していたら BrikRS 側の問題を疑う）
    pub fn is_probe(self) -> bool {
        matches!(self, Kind::Scan | Kind::Traversal | Kind::Injection)
    }
}

/// BrikRS 側の問題を疑う応答か（管理画面の「想定外の応答」。monitor.rs の SQL と同じ条件）。
/// - 5xx（`server_error`、またはパスの判定で見つけたものに 5xx）
/// - よく狙われるパス・さかのぼりに 2xx・3xx を返した（断るはずのもの）
///
/// 攻撃らしい値（injection）の 2xx は含めない。検索のように任意の文字を受け付けて 200 を返す API があるため
pub fn is_unexpected(kind: Kind, status: u16) -> bool {
    kind == Kind::ServerError
        || (kind.is_probe() && status >= 500)
        || (matches!(kind, Kind::Scan | Kind::Traversal) && status < 400)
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
    let query = lower_query(query);
    if let Some(k) = attack(&path, &query, true) {
        return Some(k);
    }
    let segments = || path.split('/').filter(|s| !s.is_empty());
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

fn lower_query(query: Option<&str>) -> String {
    query.map(|q| q.chars().take(QUERY_SCAN_CHARS).collect::<String>().to_ascii_lowercase()).unwrap_or_default()
}

/// さかのぼり・攻撃らしい値（path・query は小文字）。query_traversal はクエリの中のさかのぼりも見るか
fn attack(path: &str, query: &str, query_traversal: bool) -> Option<Kind> {
    if path.split('/').any(|s| s == "..")
        || TRAVERSAL_PATH.iter().any(|k| path.contains(k))
        || (query_traversal && TRAVERSAL_QUERY.iter().any(|k| query.contains(k)))
    {
        return Some(Kind::Traversal);
    }
    if INJECTION.iter().any(|k| path.contains(k) || query.contains(k)) {
        return Some(Kind::Injection);
    }
    None
}

/// 普通の経路に来た要求の判定（9-5）。さかのぼりはパスだけを見る
/// （クエリの `../` は、その経路が使わなければ無視されて 200 になるので、想定外の応答と見分けられない）
pub fn classify_route(path: &str, query: Option<&str>) -> Option<Kind> {
    attack(&path.to_ascii_lowercase(), &lower_query(query), false)
}

/// 判定する値打ちがあるか（文字を探すだけで、文字列を作らない）。普段の `/api/pages/12` などはここで終わる
fn worth_checking(uri: &Uri) -> bool {
    uri.query().is_some() || uri.path().bytes().any(|b| matches!(b, b'.' | b'%' | b'\\' | b'$' | b'<'))
}

/// BrikRS 固有の入口（調べてから来ていると考えられる所）
fn brikrs_specific(path: &str) -> bool {
    ["/api/v1/", "/mcp", "/oauth/", "/auth/parent/", "/.well-known/oauth"]
        .iter()
        .any(|p| path.starts_with(p))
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
            // 想定外の応答を返したものがあれば、そちらを例として残す
            if is_unexpected(kind, status) && !is_unexpected(kind, e.status) {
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

#[derive(Debug, PartialEq)]
enum Action {
    Record(Kind),
    /// 印の無い 4xx として数える
    Burst,
    Nothing,
}

/// 応答をどう記録するか（遅い応答は別に見る）。順に、印・パスの判定・5xx・固有の入口・4xx の連続
fn decide(flagged: Option<Kind>, probe: Option<Kind>, status: u16, path: &str) -> Action {
    if let Some(k) = flagged.or(probe) {
        return Action::Record(k);
    }
    if status >= 500 {
        return Action::Record(Kind::ServerError);
    }
    // 401 は期限の切れたトークン（OAuth のクライアントは1時間ごとに受ける）、429 は回数制限なので数えない
    if (400..500).contains(&status) && status != 401 && status != 429 && brikrs_specific(path) {
        return Action::Record(Kind::Targeted);
    }
    if BURST_STATUSES.contains(&status) {
        return Action::Burst;
    }
    Action::Nothing
}

/// 遅い応答の境目（SECURITY_SLOW_MS、既定 1000ミリ秒）
fn slow_threshold() -> Duration {
    static T: OnceLock<Duration> = OnceLock::new();
    *T.get_or_init(|| {
        Duration::from_millis(std::env::var("SECURITY_SLOW_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000))
    })
}

/// すべての要求の外側で、応答の状態コード・印・かかった時間を見る。
/// 要求の前に取っておくのは、URI と3つのヘッダーの値（どれも参照の数を増やすだけの複製）と時刻
pub async fn observe(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let started = Instant::now();
    let addr = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    let is_get = matches!(*req.method(), Method::GET | Method::HEAD);
    let uri = req.uri().clone();
    // Body は Sync でないので、要求への参照を await の向こうへ持ち越さない（値だけを取り出しておく）
    let (ua, real_ip, forwarded) = {
        let h = req.headers();
        (h.get(header::USER_AGENT).cloned(), h.get("x-real-ip").cloned(), h.get("x-forwarded-for").cloned())
    };

    let res = next.run(req).await;

    let slow = is_get && started.elapsed() > slow_threshold();
    let status = res.status().as_u16();
    let flagged = res.extensions().get::<Flag>().map(|f| f.0);
    let probe = match flagged {
        None if worth_checking(&uri) => classify_route(uri.path(), uri.query()),
        _ => None,
    };
    let action = decide(flagged, probe, status, uri.path());
    if action == Action::Nothing && !slow {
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
    match action {
        Action::Record(kind) => recorder().hit(&ip, kind, sample, ua, status, now),
        // 記録したものは 4xx の数に入れない（同じ要求を2つの種類で数えないように）
        Action::Burst => match bursts().hit(&ip) {
            0 => {}
            n => recorder().add(&ip, Kind::Burst4xx, sample, ua, status, n, now),
        },
        Action::Nothing => {}
    }
    if slow {
        recorder().hit(&ip, Kind::Slow, sample, ua, status, now);
    }
    res
}

// ---------- 送り直しのテスト（brikrs security） ----------

pub const USAGE: &str = "\
使い方:
  brikrs security export [--days <日数>]        記録に残った不審なパス（よく狙われるパス・さかのぼり・攻撃らしい値）を
                                                「種類<タブ>パス」の1行ずつ書き出す（同じものは1つ。--days で最近の分だけ）
  brikrs security replay <URL> [<ファイル>]      書き出したパスを、手元で動かしているサーバーに GET で送り直し、
                                                想定外の応答が無いかを確かめる。ファイルを省くと標準入力から読む。
                                                送り先は http の localhost・127.0.0.1・[::1] だけ（本番には送らない）。
                                                パスは正規化せずにそのまま送る。想定外は管理画面と同じ：5xx と、
                                                よく狙われるパス・さかのぼりへの 2xx・3xx（種類の無い行は、4xx 以外すべて）。
                                                1つでもあれば失敗で終わる";

const PROBE_KINDS: [&str; 3] = ["scan", "traversal", "injection"];

/// 記録に残った不審なパスを書き出す
pub async fn export(db: &impl ConnectionTrait, args: &[String]) -> anyhow::Result<()> {
    use anyhow::Context;
    use sea_orm::{ColumnTrait, QueryFilter, QueryOrder, QuerySelect};
    let days = match args {
        [] => None,
        [flag, n] if flag == "--days" => Some(n.parse::<i64>().ok().filter(|n| *n > 0).context("--days には日数を指定します")?),
        _ => anyhow::bail!("{USAGE}"),
    };
    let mut q = security_event::Entity::find()
        .select_only()
        .column(security_event::Column::SamplePath)
        .column(security_event::Column::Kind)
        .distinct()
        .filter(security_event::Column::Kind.is_in(PROBE_KINDS))
        .order_by_asc(security_event::Column::SamplePath);
    if let Some(d) = days {
        q = q.filter(security_event::Column::LastAt.gte(Utc::now() - chrono::Duration::days(d)));
    }
    let rows: Vec<(String, String)> = q.into_tuple().all(db).await?;
    let mut out = std::io::stdout().lock();
    for (p, kind) in rows {
        use std::io::Write;
        if let Err(e) = writeln!(out, "{kind}\t{p}") {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                break;
            }
            return Err(e.into());
        }
    }
    Ok(())
}

/// 送り先（loopback だけ）。（接続先, Host ヘッダー, パスの前に付ける部分）
fn replay_target(base: &str) -> anyhow::Result<(SocketAddr, String, String)> {
    use std::net::{IpAddr, Ipv4Addr};
    let u = url::Url::parse(base).map_err(|e| anyhow::anyhow!("URL を読めません（{base}）: {e}"))?;
    if u.scheme() != "http" {
        anyhow::bail!("送り先は http:// の手元のサーバーだけです（{base}）");
    }
    let ip = match u.host() {
        Some(url::Host::Domain(d)) if d.eq_ignore_ascii_case("localhost") => IpAddr::V4(Ipv4Addr::LOCALHOST),
        Some(url::Host::Ipv4(ip)) if ip.is_loopback() => IpAddr::V4(ip),
        Some(url::Host::Ipv6(ip)) if ip.is_loopback() => IpAddr::V6(ip),
        _ => anyhow::bail!("送り先は localhost・127.0.0.1・[::1] だけです（本番のサーバーには送らない）: {base}"),
    };
    let port = u.port_or_known_default().unwrap_or(80);
    let host = format!("{}:{port}", u.host_str().unwrap_or("localhost"));
    Ok((SocketAddr::new(ip, port), host, u.path().trim_end_matches('/').to_string()))
}

/// 1つ送って状態コードを返す（パスはそのまま。URL のライブラリを通すと `..` などが正規化されるので、HTTP/1.1 を直接書く）
async fn replay_one(addr: SocketAddr, host: &str, target: &str) -> anyhow::Result<u16> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let io = async {
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        let req = format!(
            "GET {target} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: brikrs-security-replay\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await?;
        let mut buf = [0u8; 32];
        let mut n = 0;
        while n < 12 {
            match stream.read(&mut buf[n..]).await? {
                0 => break,
                m => n += m,
            }
        }
        anyhow::Ok(buf[..n].to_vec())
    };
    let head = tokio::time::timeout(Duration::from_secs(10), io).await.map_err(|_| anyhow::anyhow!("時間切れ"))??;
    // "HTTP/1.1 404 ..."
    std::str::from_utf8(&head)
        .ok()
        .filter(|s| s.starts_with("HTTP/1."))
        .and_then(|s| s.get(9..12))
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("応答を読めません"))
}

/// 送れる形のパスか（`/` で始まり、空白・制御文字が無い）
fn replayable(line: &str) -> bool {
    line.starts_with('/') && !line.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// 書き出したパスを手元のサーバーに送り直す
pub async fn replay(args: &[String]) -> anyhow::Result<()> {
    use std::io::Read;
    let (base, file) = match args {
        [base] => (base, None),
        [base, file] => (base, Some(file)),
        _ => anyhow::bail!("{USAGE}"),
    };
    let (addr, host, prefix) = replay_target(base)?;
    let mut text = String::new();
    match file {
        Some(f) => text = std::fs::read_to_string(f).map_err(|e| anyhow::anyhow!("{f} を読めません: {e}"))?,
        None => {
            std::io::stdin().read_to_string(&mut text)?;
        }
    }
    let (mut refused, mut unexpected, mut failed, mut skipped) = (0, 0, 0, 0);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        // 「種類<タブ>パス」か、パスだけ（種類が無ければ、4xx 以外をすべて想定外とする）
        let (kind, line) = match line.split_once('\t') {
            Some((k, p)) => match Kind::probe_from_str(k) {
                Some(k) => (k, p),
                None => {
                    skipped += 1;
                    continue;
                }
            },
            None => (Kind::Scan, line),
        };
        if !replayable(line) {
            skipped += 1;
            continue;
        }
        match replay_one(addr, &host, &format!("{prefix}{line}")).await {
            Ok(st) if !is_unexpected(kind, st) => {
                refused += 1;
                println!("  {st} {line}");
            }
            Ok(st) => {
                unexpected += 1;
                println!("⚠ {st} {line}");
            }
            Err(e) => {
                failed += 1;
                println!("✗ {line}（{e}）");
            }
        }
    }
    println!("想定どおり {refused}・想定外 {unexpected}・送れなかった {failed}・読めずに飛ばした {skipped}");
    if unexpected > 0 || failed > 0 {
        anyhow::bail!("断らなかったもの・送れなかったものがあります");
    }
    Ok(())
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
    fn unexpected_responses() {
        assert!(is_unexpected(Kind::ServerError, 500));
        assert!(is_unexpected(Kind::Injection, 502));
        assert!(is_unexpected(Kind::Scan, 200));
        assert!(is_unexpected(Kind::Traversal, 302));
        assert!(!is_unexpected(Kind::Scan, 404));
        assert!(!is_unexpected(Kind::Traversal, 400));
        // 検索などは任意の文字に 200 を返す
        assert!(!is_unexpected(Kind::Injection, 200));
        assert!(!is_unexpected(Kind::Csrf, 403));
        assert!(!is_unexpected(Kind::Slow, 200));
    }

    #[test]
    fn decisions() {
        use Action::*;
        assert_eq!(decide(Some(Kind::Csrf), None, 403, "/api/pages"), Record(Kind::Csrf));
        assert_eq!(decide(None, Some(Kind::Injection), 200, "/api/search"), Record(Kind::Injection));
        assert_eq!(decide(None, None, 500, "/api/pages/1"), Record(Kind::ServerError));
        assert_eq!(decide(None, None, 503, "/api/v1/pages"), Record(Kind::ServerError));
        for p in ["/api/v1/pages/9", "/mcp", "/oauth/token", "/auth/parent/login", "/.well-known/oauth-authorization-server"] {
            assert_eq!(decide(None, None, 404, p), Record(Kind::Targeted), "{p}");
            assert_eq!(decide(None, None, 400, p), Record(Kind::Targeted), "{p}");
        }
        // 期限切れのトークン・回数制限は数えない
        assert_eq!(decide(None, None, 401, "/api/v1/pages"), Burst);
        assert_eq!(decide(None, None, 429, "/api/v1/pages"), Nothing);
        assert_eq!(decide(None, None, 404, "/api/pages/9"), Burst);
        assert_eq!(decide(None, None, 200, "/api/v1/pages"), Nothing);
        assert_eq!(decide(None, None, 302, "/"), Nothing);
    }

    #[test]
    fn routes_check_path_traversal_and_injection_only() {
        assert_eq!(classify_route("/uploads/..%2f..%2fetc%2fpasswd", None), Some(Kind::Traversal));
        assert_eq!(classify_route("/api/search", Some("q=%24%7Bjndi%3Aldap")), Some(Kind::Injection));
        // クエリのさかのぼりは、普通の経路では見ない（無視されて 200 になるだけ）
        assert_eq!(classify_route("/p/1", Some("file=../../etc/passwd")), None);
        // よく狙われるパスは fallback だけ
        assert_eq!(classify_route("/api/x.php", None), None);
        assert_eq!(classify_route("/api/search", Some("q=%E6%A4%9C%E7%B4%A2")), None);
    }

    #[test]
    fn cheap_prefilter() {
        let u = |s: &str| s.parse::<Uri>().unwrap();
        assert!(!worth_checking(&u("/api/pages/12")));
        assert!(!worth_checking(&u("/p/12")));
        assert!(worth_checking(&u("/api/search?q=x")));
        assert!(worth_checking(&u("/uploads/..%2fx")));
        assert!(worth_checking(&u("/assets/a.js")));
    }

    #[test]
    fn replay_only_to_loopback() {
        let (addr, host, prefix) = replay_target("http://127.0.0.1:8080").unwrap();
        assert_eq!((addr.to_string(), host.as_str(), prefix.as_str()), ("127.0.0.1:8080".into(), "127.0.0.1:8080", ""));
        let (addr, host, _) = replay_target("http://localhost:5173/").unwrap();
        assert_eq!((addr.to_string(), host.as_str()), ("127.0.0.1:5173".into(), "localhost:5173"));
        let (addr, _, prefix) = replay_target("http://[::1]:8080/wiki").unwrap();
        assert_eq!((addr.to_string(), prefix.as_str()), ("[::1]:8080".into(), "/wiki"));
        for bad in ["https://127.0.0.1", "http://example.com", "http://192.168.1.2:8080", "http://10.0.0.1", "ftp://localhost"] {
            assert!(replay_target(bad).is_err(), "{bad}");
        }
        assert!(replayable("/.env"));
        assert!(replayable("/login?next=%24%7Bjndi"));
        assert!(!replayable("/a b"));
        assert!(!replayable("http://x/"));
        assert!(!replayable("/a\r\nHost: x"));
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
