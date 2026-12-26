//! デコード状態の定義

/// デコード状態
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodePhase {
    /// スタートライン待ち
    StartLine,
    /// ヘッダー待ち
    Headers,
    /// ボディ読み取り中 (Content-Length)
    BodyContentLength { remaining: u64 },
    /// ボディ読み取り中 (Chunked) - チャンクサイズ待ち
    BodyChunkedSize,
    /// ボディ読み取り中 (Chunked) - チャンクデータ待ち
    BodyChunkedData { remaining: u64 },
    /// ボディ読み取り中 (Chunked) - チャンクデータ後の CRLF 待ち
    BodyChunkedDataCrlf,
    /// トレーラーヘッダー待ち
    ChunkedTrailer,
    /// ボディ読み取り中 (CloseDelimited) - 接続が閉じるまで
    BodyCloseDelimited,
    /// トンネルモード (content を持たない CONNECT リクエスト / CONNECT 2xx レスポンス用)
    ///
    /// RFC 9110 Section 9.3.6: 受理された CONNECT リクエストは content を持たず、
    /// ヘッダー終端以降のバイト列はトンネルデータとして扱う。
    /// RFC 9112 Section 6.3: CONNECT メソッドへの 2xx レスポンスはトンネルモードに
    /// 切り替わる。RFC 9931 Section 8 は CONNECT に関する追加要件
    /// (proxy に対する request smuggling 対策等) を RFC 9112 を更新する形で規定する。
    /// この状態では decode_headers() / decode() は使えない。
    /// take_remaining() でバッファ残りデータを取り出す必要がある。
    Tunnel,
    /// 完了
    Complete,
}
