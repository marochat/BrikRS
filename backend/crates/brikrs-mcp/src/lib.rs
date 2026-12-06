//! BrikRS の MCP の道具。stdio 版（main.rs、手元の PC で動かす）と、サーバーの /mcp（backend の mcp.rs）で共用する。
//!
//! 道具は /api/v1/ を呼ぶだけで、見える・書ける範囲の判定はサーバーに任せる（backend.rs）

pub mod backend;
pub mod tools;

#[cfg(feature = "stdio")]
pub mod api;

pub use backend::{Backend, BoxFuture, Client, error_message, instructions};
pub use tools::{BrikrsServer, POST_TOOLS, Scope, WRITE_TOOLS};
