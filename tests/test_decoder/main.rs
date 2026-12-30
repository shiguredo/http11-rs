//! Decoder のユニットテスト
//!
//! 元は `tests/test_decoder.rs` に集約されていたが、ファイル肥大化に伴い
//! 目的別のサブモジュールに分割した。
//! - `head`: ステータス行・リクエスト行のパース、Host ヘッダー
//! - `version`: プロトコルバージョン検証と RTSP / 独自プロトコルの受理範囲
//! - `body`: ボディキンド判定 (Content-Length / chunked / close-delimited / None) と
//!   bodyless 応答のフレーミングヘッダー検証、chunked トレーラー / chunked CRLF 分割到着、
//!   peek_body_decompressed
//! - `streaming`: feed / decode_headers / decode / consume_body / take_remaining と
//!   CONNECT 2xx レスポンスのトンネルモード周辺
//! - `connect`: CONNECT リクエストのフレーミング受理・拒否とトンネルモード遷移
//! - `direct_buffer`: 直接書き込み API (mut_buf / advance_buf / available_buf)
//! - `decode_body`: 旧 `tests/test_decode_body.rs` に存在したボディデコード詳細テスト
//!   (Transfer-Encoding token 検証、chunk-ext ABNF、HTTP バージョン別 TE 拒否、
//!   IPv6 ブラケット検証など)

mod body;
mod connect;
mod decode_body;
mod direct_buffer;
mod head;
mod streaming;
mod version;
