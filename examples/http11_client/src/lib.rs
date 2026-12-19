//! http11_client の library 部分
//!
//! integration test (`tests/`) や他コンポーネントから本サンプルの内部関数を呼ぶための
//! 薄い library レイヤー。CLI のフロントエンドは `src/main.rs` 側に置く。

pub mod decompressor;
mod transport;

pub use shiguredo_tokio_http11::{ParsedUrl, parse_url};
pub use transport::{http_request, https_request};
