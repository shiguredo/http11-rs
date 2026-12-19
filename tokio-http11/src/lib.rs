//! # shiguredo_tokio_http11
//!
//! `shiguredo_http11` の Tokio 統合用ライブラリ。
//!
//! 現在は URL 解析のみを提供する。HTTP client / server / proxy の実装は
//! 段階的に本クレートへ移行する。
//!
//! ## 特徴
//!
//! - `shiguredo_http11` の Sans I/O な HTTP/1.1 実装を Tokio と組み合わせる
//! - 接続用ホストと Host ヘッダー値を 1 回の URL パース結果から組み立てる

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod url;

pub use url::{ParsedUrl, parse_url};
