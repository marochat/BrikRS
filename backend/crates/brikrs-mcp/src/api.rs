//! stdio 版：BrikRS の /api/v1/ を、手元の PC から API トークンで呼ぶ

use std::{sync::Arc, time::Duration};

use http::{Method, StatusCode};
use reqwest::Client as Http;
use serde_json::Value;
use url::Url;

use crate::backend::{Backend, BoxFuture};

const TIMEOUT: Duration = Duration::from_secs(30);

pub struct Api {
    /// 末尾の / を除いた BrikRS の URL（例：https://wiki.example.org）
    base: String,
    token: String,
    http: Http,
}

/// BRIKRS_URL を確かめる。トークンを平文で流さないように、http は自分の PC（localhost）だけ
pub fn check_base_url(s: &str) -> Result<String, String> {
    let u = Url::parse(s.trim()).map_err(|e| format!("BRIKRS_URL が URL として読めません：{e}"))?;
    let loopback = match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err("BRIKRS_URL にホスト名がありません".into()),
    };
    match u.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => return Err("BRIKRS_URL は https にしてください（http は localhost だけ）".into()),
        _ => return Err("BRIKRS_URL は https:// で始めてください".into()),
    }
    if u.query().is_some() || u.fragment().is_some() || !u.username().is_empty() || u.password().is_some() {
        return Err("BRIKRS_URL には、? や # やユーザー名を付けないでください".into());
    }
    Ok(u.as_str().trim_end_matches('/').to_string())
}

fn tls_config() -> rustls::ClientConfig {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("rustls の既定のプロトコル")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

impl Api {
    pub fn new(base: String, token: String) -> anyhow::Result<Self> {
        let http = Http::builder()
            .tls_backend_preconfigured(tls_config())
            // 別のサイトへ転送されてトークンを渡さないように、転送には従わない
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .user_agent(concat!("brikrs-mcp/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { base, token, http })
    }
}

impl Backend for Api {
    fn base(&self) -> &str {
        &self.base
    }

    fn call<'a>(
        &'a self,
        method: Method,
        path: &'a str,
        query: &'a [(&'a str, &'a str)],
        body: Option<Value>,
    ) -> BoxFuture<'a, Result<(StatusCode, String), String>> {
        Box::pin(async move {
            let mut rb = self
                .http
                .request(method, format!("{}/api/v1{path}", self.base))
                .bearer_auth(&self.token)
                .query(query);
            if let Some(b) = body {
                rb = rb.json(&b);
            }
            let res = rb.send().await.map_err(|e| {
                if e.is_timeout() {
                    "BrikRS から応答がありません（時間切れ）".to_string()
                } else {
                    format!("BrikRS につながりません：{e}")
                }
            })?;
            let status = res.status();
            let text = res.text().await.map_err(|e| format!("応答を読めません：{e}"))?;
            Ok((status, text))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_rules() {
        assert_eq!(check_base_url("https://wiki.example.org/").unwrap(), "https://wiki.example.org");
        assert_eq!(check_base_url("https://example.org/brikrs/").unwrap(), "https://example.org/brikrs");
        assert_eq!(check_base_url("http://localhost:5173").unwrap(), "http://localhost:5173");
        assert!(check_base_url("http://127.0.0.1:8080").is_ok());
        assert!(check_base_url("http://[::1]:8080").is_ok());
        assert!(check_base_url("http://wiki.example.org").is_err());
        assert!(check_base_url("ftp://wiki.example.org").is_err());
        assert!(check_base_url("https://user:pw@wiki.example.org").is_err());
        assert!(check_base_url("https://wiki.example.org/?a=1").is_err());
        assert!(check_base_url("wiki.example.org").is_err());
    }
}
