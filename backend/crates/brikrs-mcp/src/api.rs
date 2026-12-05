//! BrikRS の /api/v1/ を API トークンで呼ぶ部分

use std::{sync::Arc, time::Duration};

use reqwest::{Client, Method, RequestBuilder, StatusCode};
use serde_json::Value;
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(30);

pub struct Api {
    /// 末尾の / を除いた BrikRS の URL（例：https://wiki.example.org）
    base: String,
    token: String,
    http: Client,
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

/// サーバーが返したエラーを、AI が読んで次の手を決められる文にする
fn error_message(status: StatusCode, body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let msg = v["error"].as_str().unwrap_or("").to_string();
    match status {
        StatusCode::UNAUTHORIZED => "API トークンが使えません（失効・期限切れ）。BrikRS の「アカウント」でトークンを確かめてください".into(),
        StatusCode::FORBIDDEN if msg.is_empty() => "この操作をする権限がありません".into(),
        StatusCode::NOT_FOUND => "ページが見つかりません（無いか、見る権限がありません）".into(),
        StatusCode::CONFLICT => format!(
            "他の人が先にページを更新しました（今の版 {}、{} が {} に更新）。読み直してからやり直してください",
            v["version"], v["updated_by"].as_str().unwrap_or("?"), v["updated_at"].as_str().unwrap_or("?")
        ),
        StatusCode::TOO_MANY_REQUESTS => "回数制限にかかりました。しばらく待ってからやり直してください".into(),
        _ if !msg.is_empty() => msg,
        _ => format!("BrikRS がエラーを返しました（{status}）"),
    }
}

impl Api {
    pub fn new(base: String, token: String) -> anyhow::Result<Self> {
        let http = Client::builder()
            .tls_backend_preconfigured(tls_config())
            // 別のサイトへ転送されてトークンを渡さないように、転送には従わない
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .user_agent(concat!("brikrs-mcp/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { base, token, http })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn req(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, format!("{}/api/v1{path}", self.base)).bearer_auth(&self.token)
    }

    async fn send(&self, rb: RequestBuilder) -> Result<String, String> {
        let res = rb.send().await.map_err(|e| {
            if e.is_timeout() {
                "BrikRS から応答がありません（時間切れ）".to_string()
            } else {
                format!("BrikRS につながりません：{e}")
            }
        })?;
        let status = res.status();
        let body = res.text().await.map_err(|e| format!("応答を読めません：{e}"))?;
        if status.is_success() {
            Ok(body)
        } else if status.is_redirection() {
            Err("BrikRS が別の場所へ転送しようとしました。BRIKRS_URL を確かめてください（http と https、末尾のパスなど）".into())
        } else {
            Err(error_message(status, &body))
        }
    }

    pub async fn get_text(&self, path: &str, query: &[(&str, &str)]) -> Result<String, String> {
        self.send(self.req(Method::GET, path).query(query)).await
    }

    pub async fn get_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
        let body = self.get_text(path, query).await?;
        serde_json::from_str(&body).map_err(|e| format!("応答が JSON ではありません：{e}"))
    }

    pub async fn send_json(&self, method: Method, path: &str, body: &Value) -> Result<Value, String> {
        let body = self.send(self.req(method, path).json(body)).await?;
        serde_json::from_str(&body).map_err(|e| format!("応答が JSON ではありません：{e}"))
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

    #[test]
    fn conflict_message_has_version() {
        let m = error_message(StatusCode::CONFLICT, r#"{"id":1,"version":5,"updated_by":"alice","updated_at":"2026-12-06T00:00:00Z"}"#);
        assert!(m.contains("版 5") && m.contains("alice"), "{m}");
        assert_eq!(error_message(StatusCode::BAD_REQUEST, r#"{"error":"だめ"}"#), "だめ");
    }
}
