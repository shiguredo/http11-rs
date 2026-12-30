//! Tokio ベースの HTTP クライアント
//!
//! `shiguredo_http11` の Sans I/O なエンコーダー / デコーダーと、
//! Tokio の TCP / TLS ストリームを組み合わせて 1 リクエストを送信する。

pub mod decompressor;
mod transport;

use std::time::Duration;
use tokio::time::Instant;

use crate::Error;

/// リクエスト送信の開始からレスポンスのボディ完了までの総時間上限の既定値
///
/// 大きなレスポンスを遅い回線で受信する経路を壊さないための安全側の値である。
const DEFAULT_TOTAL_TIMEOUT: Duration = Duration::from_secs(300);
/// `total_timeout` が 0 の場合の設定エラーメッセージ
const TOTAL_TIMEOUT_ZERO: &str = "total_timeout must be greater than zero";
/// `total_timeout` が `Instant` に加算できない場合の設定エラーメッセージ
const TOTAL_TIMEOUT_TOO_LARGE: &str = "total_timeout is too large";

/// HTTP / HTTPS クライアントの設定
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// リクエスト送信の開始からレスポンス完了 (ボディのデコード完了) までの総時間上限
    ///
    /// 既定値は 300 秒。connect と TLS ハンドシェイクはこの上限に含まれず、
    /// 個別の 30 秒のタイムアウトで抑える。write_all / flush / read には、
    /// 個別の 30 秒とこの残り時間の短い方を適用する。
    /// 応答の構築と timing ログの出力は完了判定に含めない。
    ///
    /// 総時間上限を超えると `total timeout exceeded` で失敗する。
    ///
    /// 0 または期限を計算できない値は設定エラーとなり、
    /// `http_request_with_config` / `https_request_with_config` は接続前に
    /// エラーを返す。エラーメッセージはそれぞれ
    /// `total_timeout must be greater than zero` と
    /// `total_timeout is too large` である。
    pub total_timeout: Duration,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            total_timeout: DEFAULT_TOTAL_TIMEOUT,
        }
    }
}

impl ClientConfig {
    /// 設定値を検証する
    ///
    /// `total_timeout` が 0 の場合と、現在時刻に加算できない場合にエラーを返す。
    /// `http_request_with_config` / `https_request_with_config` の入口で
    /// 接続前に呼ぶ。
    fn validate(&self) -> Result<(), Error> {
        if self.total_timeout.is_zero() {
            return Err(TOTAL_TIMEOUT_ZERO.into());
        }
        if Instant::now().checked_add(self.total_timeout).is_none() {
            return Err(TOTAL_TIMEOUT_TOO_LARGE.into());
        }
        Ok(())
    }
}

pub use transport::{
    http_request, http_request_with_config, https_request, https_request_with_config,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_client_config_default_total_timeout() {
        assert_eq!(
            ClientConfig::default().total_timeout,
            Duration::from_secs(300),
            "既定の総時間上限は 300 秒のはず (実装バグ)"
        );
    }
}
