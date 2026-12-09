//! 道具（tools.rs）から /api/v1/ を呼ぶ口。
//!
//! - stdio 版（api.rs）：手元の PC から reqwest で HTTP を送る
//! - サーバーの /mcp（backend の mcp.rs）：同じプロセスの中で /api/v1/ のルーターを直接呼ぶ
//!
//! どちらも /api/v1/ の入口を通すので、見える・書ける範囲の判定と回数制限はサーバーの1か所だけにある

use std::{future::Future, pin::Pin, sync::Arc};

use http::{Method, StatusCode};
use serde_json::Value;

use crate::tools::Scope;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait Backend: Send + Sync + 'static {
    /// ページの URL を組み立てる土台（末尾の / を除いた BrikRS の URL）。分からなければ空
    fn base(&self) -> &str;

    /// /api/v1{path} を呼び、状態コードと本文を返す。つながらないなど、応答が無いときは Err（AI に見せる文）
    fn call<'a>(
        &'a self,
        method: Method,
        path: &'a str,
        query: &'a [(&'a str, &'a str)],
        body: Option<Value>,
    ) -> BoxFuture<'a, Result<(StatusCode, String), String>>;
}

/// サーバーが返したエラーを、AI が読んで次の手を決められる文にする
pub fn error_message(status: StatusCode, body: &str) -> String {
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

/// Backend を、成功したら本文・失敗したら AI 向けの文、の形で使う
#[derive(Clone)]
pub struct Client(pub Arc<dyn Backend>);

impl Client {
    pub fn base(&self) -> &str {
        self.0.base()
    }

    async fn send(&self, method: Method, path: &str, query: &[(&str, &str)], body: Option<Value>) -> Result<String, String> {
        let (status, text) = self.0.call(method, path, query, body).await?;
        if status.is_success() {
            Ok(text)
        } else if status.is_redirection() {
            Err("BrikRS が別の場所へ転送しようとしました。BRIKRS_URL を確かめてください（http と https、末尾のパスなど）".into())
        } else {
            Err(error_message(status, &text))
        }
    }

    pub async fn get_text(&self, path: &str, query: &[(&str, &str)]) -> Result<String, String> {
        self.send(Method::GET, path, query, None).await
    }

    pub async fn get_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
        let body = self.get_text(path, query).await?;
        serde_json::from_str(&body).map_err(|e| format!("応答が JSON ではありません：{e}"))
    }

    pub async fn send_json(&self, method: Method, path: &str, body: &Value) -> Result<Value, String> {
        let text = self.send(method, path, &[], Some(body.clone())).await?;
        serde_json::from_str(&text).map_err(|e| format!("応答が JSON ではありません：{e}"))
    }
}

/// 接続時の指示（MCP の instructions）。name・scope が分からない（サーバーの /mcp で、新しい版の MCP の initialize の無いやり取り）ときは None
pub fn instructions(base: &str, name: Option<&str>, scope: Option<Scope>) -> String {
    let perm = match scope {
        Some(Scope::Read) => "読み取りだけ",
        Some(Scope::Post) => "読み取りと、新規作成・返信",
        Some(Scope::Write) => "読み書き",
        None => "トークンしだい",
    };
    let who = match name {
        Some(n) => format!("{n} の API トークン（{perm}）でつないでいる。見られる・書き換えられる範囲は {n} と同じ。"),
        None => "API トークンでつないでいる。見られる・書き換えられる範囲は、トークンの持ち主と同じ。".into(),
    };
    let site = if base.is_empty() { String::new() } else { format!("（{base}）") };
    let write = match scope {
        Some(Scope::Read) => "このトークンでは書き込めない。",
        Some(Scope::Post) => "このトークンで書き込めるのは、新しいページ・投稿の作成（create_page）と返信（reply）だけ。\
              書き込みは利用者の頼みか、決められた手順があるときだけ行う。",
        _ => "書き込みの道具（create_page・reply・move_page・trash_page）は、トークンの権限に応じて出る。\
              書き込みは利用者の頼みがあるときだけ行い、ゴミ箱へ移す前には必ず利用者に確認する。",
    };
    format!(
        "BrikRS{site}は、ページを木の形で持つ wiki 兼ミニブログ。{who}\
         ページは #123 のような id で指す。本文は Markdown で受け渡す。\
         探すときは search_pages か list_pages、読むときは get_page、タイムライン・掲示板のやり取りは get_thread。{write}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_message_has_version() {
        let m = error_message(StatusCode::CONFLICT, r#"{"id":1,"version":5,"updated_by":"alice","updated_at":"2026-12-06T00:00:00Z"}"#);
        assert!(m.contains("版 5") && m.contains("alice"), "{m}");
        assert_eq!(error_message(StatusCode::BAD_REQUEST, r#"{"error":"だめ"}"#), "だめ");
    }

    #[test]
    fn instructions_mention_scope() {
        assert!(instructions("https://w.example", Some("alice"), Some(Scope::Read)).contains("書き込めない"));
        assert!(instructions("https://w.example", Some("alice"), Some(Scope::Post)).contains("返信（reply）だけ"));
        assert!(instructions("https://w.example", Some("alice"), Some(Scope::Write)).contains("ゴミ箱へ移す前には必ず"));
        let generic = instructions("", None, None);
        assert!(generic.contains("トークンの持ち主") && generic.contains("ゴミ箱へ移す前には必ず"), "{generic}");
    }
}
