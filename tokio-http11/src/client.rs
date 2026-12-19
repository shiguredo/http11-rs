//! Tokio ベースの HTTP クライアント
//!
//! `shiguredo_http11` の Sans I/O なエンコーダー / デコーダーと、
//! Tokio の TCP / TLS ストリームを組み合わせて 1 リクエストを送信する。

pub mod decompressor;
mod transport;

pub use transport::{http_request, https_request};
