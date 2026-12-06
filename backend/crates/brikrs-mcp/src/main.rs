//! BrikRS の MCP サーバー（stdio）。MCP クライアント（Claude Code・Claude デスクトップなど）が起動し、
//! 標準入出力で話す。BrikRS には API トークンで /api/v1/ を呼ぶだけ。
//! （BrikRS のサーバー自身の /mcp（MCP_ENABLED）を使えば、これを入れずに HTTP でつなげる）
//!
//! 設定は環境変数：
//! - BRIKRS_URL：BrikRS の URL（例：https://wiki.example.org。http は localhost だけ）
//! - BRIKRS_TOKEN：「アカウント」で作った API トークン（brk_…）。読み取りトークンなら書き込みの道具は出ない（post なら作成・返信だけ）
//!
//! 標準出力は MCP のやり取りに使うので、メッセージは標準エラーに出す

use std::sync::Arc;

use brikrs_mcp::{BrikrsServer, Client, Scope, api::{self, Api}, instructions};
use rmcp::{ServiceExt, transport::stdio};

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("brikrs-mcp: {e}");
        std::process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    let url = std::env::var("BRIKRS_URL").map_err(|_| anyhow::anyhow!("環境変数 BRIKRS_URL を設定してください"))?;
    let token = std::env::var("BRIKRS_TOKEN").map_err(|_| anyhow::anyhow!("環境変数 BRIKRS_TOKEN を設定してください"))?;
    let token = token.trim().to_string();
    if !token.starts_with("brk_") {
        anyhow::bail!("BRIKRS_TOKEN が API トークン（brk_ で始まる）ではありません");
    }
    let base = api::check_base_url(&url).map_err(anyhow::Error::msg)?;
    let api = Client(Arc::new(Api::new(base, token)?));

    // 起動時にトークンを確かめ、権限（read / post / write）で出す道具を決める
    let me = api.get_json("/me", &[]).await.map_err(anyhow::Error::msg)?;
    let scope = Scope::parse(me["token"]["scope"].as_str().unwrap_or("read"));
    let name = me["display_name"].as_str().filter(|s| !s.is_empty()).or(me["username"].as_str()).unwrap_or("?");
    eprintln!("brikrs-mcp: {} に {name} としてつなぎました（{} トークン）", api.base(), scope.as_str());

    let instructions = instructions(api.base(), Some(name), Some(scope));

    let server = BrikrsServer::new(api, instructions, scope);
    let service = server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
