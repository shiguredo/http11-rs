//! # shiguredo_tokio_http11
//!
//! `shiguredo_http11` の Tokio 統合用ライブラリ。
//!
//! 現在は URL 解析と HTTP client を提供する。HTTP server / proxy の実装は
//! 段階的に本クレートへ移行する。
//!
//! ## 特徴
//!
//! - `shiguredo_http11` の Sans I/O な HTTP/1.1 実装を Tokio と組み合わせる
//! - 接続用ホストと Host ヘッダー値を 1 回の URL パース結果から組み立てる
//! - Tokio の TCP / TLS ストリームで HTTP / HTTPS リクエストを送信する
//! - accept ループ、Keep-Alive、同時接続数制限、graceful shutdown を備えたサーバーを構築する
//! - 接続プールと Upgrade 対応のリバースプロキシを構築する

#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// クレート共通のエラー型
pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub mod client;
pub mod proxy;
pub mod server;
mod timeout;
pub mod url;

pub use url::{ParsedUrl, parse_url};
