//! BrikRS の MCP サーバー（stdio）。MCP クライアント（Claude Code・Claude デスクトップなど）が起動し、
//! 標準入出力で話す。BrikRS には API トークンで /api/v1/ を呼ぶだけで、サーバー側に新しい入口は無い。
//!
//! 設定は環境変数：
//! - BRIKRS_URL：BrikRS の URL（例：https://wiki.example.org。http は localhost だけ）
//! - BRIKRS_TOKEN：「アカウント」で作った API トークン（brk_…）。読み取りトークンなら書き込みの道具は出ない
//!
//! 標準出力は MCP のやり取りに使うので、メッセージは標準エラーに出す

mod api;
mod tools;

use rmcp::{ServiceExt, transport::stdio};

use api::Api;
use tools::BrikrsServer;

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
    let api = Api::new(base, token)?;

    // 起動時にトークンを確かめ、権限（read / write）で出す道具を決める
    let me = api.get_json("/me", &[]).await.map_err(anyhow::Error::msg)?;
    let scope = me["token"]["scope"].as_str().unwrap_or("read");
    let can_write = scope == "write";
    let name = me["display_name"].as_str().filter(|s| !s.is_empty()).or(me["username"].as_str()).unwrap_or("?");
    eprintln!("brikrs-mcp: {} に {name} としてつなぎました（{scope} トークン）", api.base());

    let instructions = format!(
        "BrikRS（{base}）は、ページを木の形で持つ wiki 兼ミニブログ。{name} の API トークン（{perm}）でつないでいる。\
         見られる・書き換えられる範囲は {name} と同じ。\
         ページは #123 のような id で指す。本文は Markdown で受け渡す。\
         探すときは search_pages か list_pages、読むときは get_page、タイムラインのやり取りは get_thread。{write}",
        base = api.base(),
        perm = if can_write { "読み書き" } else { "読み取りだけ" },
        write = if can_write {
            "書き込み（create_page・reply・move_page・trash_page）は利用者の頼みがあるときだけ行い、\
             ゴミ箱へ移す前には必ず利用者に確認する。"
        } else {
            "このトークンでは書き込めない。"
        },
    );

    let server = BrikrsServer::new(api, instructions, can_write);
    let service = server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
