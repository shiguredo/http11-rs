//! ストリーミング API と CONNECT トンネルモードのテスト
//!
//! - `decode()` と streaming API (`decode_headers` / `peek_body` / `consume_body` /
//!   `progress` / `take_remaining`) の混在エラー
//! - `consume_body(0)` / トンネル中の `consume_body` / 残量超過の `consume_body` エラー
//! - CONNECT メソッドへの 2xx レスポンスでのトンネル化と非トンネル化の判定
//! - chunked 完了後の streaming API によるパイプライン処理

use shiguredo_http11::compression::{
    CompressionError, CompressionStatus, Decompressor, NoCompression,
};
use shiguredo_http11::{BodyKind, BodyProgress, Error, HttpHead, RequestDecoder, ResponseDecoder};

// ========================================
// Keep-Alive 接続での Decompressor リセット検証
// ========================================

use std::cell::Cell;
use std::rc::Rc;

/// テスト用のラッパー実装: NoCompression をラップし reset() 呼び出し回数をカウントする
struct CountingDecompressor {
    inner: NoCompression,
    reset_count: Rc<Cell<usize>>,
}

impl Decompressor for CountingDecompressor {
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        self.inner.decompress(input, output)
    }

    fn reset(&mut self) {
        self.inner.reset();
        let count = self.reset_count.get();
        self.reset_count.set(count + 1);
    }
}

/// 2 メッセージ連続 decode で RequestDecoder 側の decompressor.reset() が呼ばれること
#[test]
fn test_decompressor_reset_request_pipelined() {
    let reset_count = Rc::new(Cell::new(0));
    let decomp = CountingDecompressor {
        inner: NoCompression::new(),
        reset_count: reset_count.clone(),
    };
    let mut decoder = RequestDecoder::with_decompressor(decomp);

    // 1 件目のリクエスト (Content-Length: 0)
    let req1 = "GET /1 HTTP/1.1\r\nHost: example.com\r\nContent-Length: 0\r\n\r\n";
    decoder
        .feed(req1.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let request = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(request.method(), "GET");

    assert_eq!(
        reset_count.get(),
        1,
        "1 件目のメッセージ完了後に reset() が呼ばれる"
    );

    // 2 件目のリクエスト (Content-Length: 0)
    let req2 = "GET /2 HTTP/1.1\r\nHost: example.com\r\nContent-Length: 0\r\n\r\n";
    decoder
        .feed(req2.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let request = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(request.method(), "GET");

    assert_eq!(
        reset_count.get(),
        2,
        "2 件目のメッセージ完了後に reset() が呼ばれる"
    );
}

/// 2 メッセージ連続 decode で ResponseDecoder 側の decompressor.reset() が呼ばれること
#[test]
fn test_decompressor_reset_response_pipelined() {
    let reset_count = Rc::new(Cell::new(0));
    let decomp = CountingDecompressor {
        inner: NoCompression::new(),
        reset_count: reset_count.clone(),
    };
    let mut decoder = ResponseDecoder::with_decompressor(decomp);

    // 1 件目のレスポンス (Content-Length: 0)
    let res1 = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
    decoder
        .feed(res1.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let response = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(response.status_code(), 200);

    assert_eq!(
        reset_count.get(),
        1,
        "1 件目のメッセージ完了後に reset() が呼ばれる"
    );

    // 2 件目のレスポンス (Content-Length: 0)
    let res2 = "HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n";
    decoder
        .feed(res2.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let response = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(response.status_code(), 201);

    assert_eq!(
        reset_count.get(),
        2,
        "2 件目のメッセージ完了後に reset() が呼ばれる"
    );
}

// ========================================
// CONNECT トンネルモードのテスト (RFC 9110 Section 9.3.6 / RFC 9112 Section 6.3)
//
// RFC 9112 Section 6.3:
//   "Any 2xx (Successful) response to a CONNECT request implies that
//    the connection will become a tunnel immediately after the empty
//    line that concludes the header fields."
//
// RFC 9110 Section 9.3.6:
//   "A server MUST NOT send any Transfer-Encoding or Content-Length
//    header fields in a 2xx (Successful) response to CONNECT.
//    A client MUST ignore any Content-Length or Transfer-Encoding
//    header fields received in a successful response to CONNECT."
//
// デコーダーはクライアント側 (受信側) なので、CONNECT 2xx で TE/CL が
// 存在していてもエラーにせず無視し、BodyKind::Tunnel を返す。
// ========================================

/// CONNECT + 2xx レスポンスでトンネルモードになることを確認。
/// Content-Length が付いていても無視して Tunnel を返す (MUST ignore)。
/// 実装上は item 1 の bodyless 判定より先に item 2 のトンネル判定を行う
/// (RFC 9110 Section 9.3.6 / RFC 9112 Section 6.3 item 2)。
#[test]
fn test_connect_2xx_tunnel_mode() {
    for status in [200, 201, 202, 204, 299] {
        let mut decoder = ResponseDecoder::new();
        decoder.set_request_method("CONNECT");

        // サーバーが MUST NOT に違反して Content-Length を付けても、
        // クライアントは MUST ignore に従い無視する
        let response = format!("HTTP/1.1 {} OK\r\nContent-Length: 100\r\n\r\n", status);
        decoder
            .feed(response.as_bytes())
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");

        let result = decoder
            .decode_headers()
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert!(result.is_some(), "CONNECT {} 応答でヘッダーを期待", status);

        let (head, body_kind) = result.expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert_eq!(head.status_code(), status);
        assert_eq!(
            body_kind,
            BodyKind::Tunnel,
            "CONNECT {} 応答は BodyKind::Tunnel を期待",
            status
        );
        assert!(decoder.is_tunnel());
    }
}

/// CONNECT + 204 No Content は `BodyKind::Tunnel` になり、ヘッダーの
/// Content-Length / Transfer-Encoding を無視して除去することを確認する。
/// あわせて take_remaining() による後続バイト取得、decode_headers() の再呼び出し
/// エラー、decode() のトンネルモードエラーを検証する。
///
/// RFC 9110 Section 9.3.6 の "Any 2xx" と RFC 9112 Section 6.3 item 2 により、
/// 204 も 2xx としてヘッダー終端でトンネルモードへ遷移する。item 1 はメッセージ
/// ボディ長の規則であり、トンネル遷移を否定しない。
#[test]
fn test_connect_204_tunnel() {
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");

    let response =
        "HTTP/1.1 204 No Content\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(head.status_code(), 204);
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert_eq!(
        head.get_header("Content-Length"),
        None,
        "CONNECT + 204 でも Content-Length は除去されるはず"
    );
    assert_eq!(
        head.get_header("Transfer-Encoding"),
        None,
        "CONNECT + 204 でも Transfer-Encoding は除去されるはず"
    );
    assert!(!head.is_chunked());
    assert_eq!(
        head.content_length()
            .expect("Content-Length ヘッダーの解析は成功するはず (実装バグ)"),
        None
    );
    assert!(decoder.is_tunnel());
    assert_eq!(
        decoder.take_remaining(),
        b"hello",
        "204 の後続バイトはトンネルデータとして取得できる"
    );

    // トンネルモードで decode_headers() を再度呼ぶとエラー
    let err = decoder
        .decode_headers()
        .expect_err("トンネルモードで decode_headers() を呼ぶとエラーになるはず (実装バグ)");
    assert!(
        matches!(&err, Error::InvalidData(message) if message.contains("tunnel")),
        "トンネルモードの InvalidData を期待したが {err:?} だった"
    );

    // decode() 一括 API でもトンネルモードのエラーになる
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");
    decoder
        .feed(b"HTTP/1.1 204 No Content\r\n\r\n")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let err = decoder
        .decode()
        .expect_err("トンネルモードの 204 は decode() でエラーになるはず (実装バグ)");
    assert!(
        matches!(&err, Error::InvalidData(message) if message.contains("tunnel")),
        "トンネルモードの InvalidData を期待したが {err:?} だった"
    );
}

/// CONNECT + 非 2xx レスポンスはトンネルモードにならず、通常のボディ判定に従う。
/// RFC 9112 Section 6.3: "Any response other than a successful response
/// indicates that the tunnel has not yet been formed."
#[test]
fn test_connect_non_2xx_normal_body() {
    for status in [301, 400, 401, 403, 404, 500, 502, 503] {
        let mut decoder = ResponseDecoder::new();
        decoder.set_request_method("CONNECT");

        let response = format!(
            "HTTP/1.1 {} Error\r\nContent-Length: 5\r\n\r\nhello",
            status
        );
        decoder
            .feed(response.as_bytes())
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");

        let result = decoder
            .decode_headers()
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert!(result.is_some(), "CONNECT {} 応答でヘッダーを期待", status);

        let (_head, body_kind) = result.expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert_ne!(
            body_kind,
            BodyKind::Tunnel,
            "CONNECT {} 応答は Tunnel 以外を期待",
            status
        );
        assert!(!decoder.is_tunnel());
    }
}

/// CONNECT + 1xx はトンネルにならず、禁止ヘッダーはエラーになる
///
/// 1xx は 2xx ではないためトンネルにしない。1xx の Content-Length
/// (RFC 9110 Section 8.6) と Transfer-Encoding (RFC 9112 Section 6.1) は拒否する。
#[test]
fn test_connect_1xx_rejects_forbidden_headers() {
    for status in [100, 101] {
        for (header, expected) in [
            (
                "Content-Length: 5\r\n",
                format!("Content-Length not allowed for {status} response (RFC 9110 Section 8.6)"),
            ),
            (
                "Transfer-Encoding: gzip\r\n",
                format!(
                    "Transfer-Encoding not allowed for {status} response (RFC 9112 Section 6.1)"
                ),
            ),
        ] {
            let mut decoder = ResponseDecoder::new();
            decoder.set_request_method("CONNECT");
            let response = format!("HTTP/1.1 {status} Error\r\n{header}\r\n");
            decoder
                .feed(response.as_bytes())
                .expect("ストリーミングのデコードは成功するはず (実装バグ)");

            let err = decoder
                .decode_headers()
                .expect_err("CONNECT + 1xx + 禁止ヘッダーはエラーになるはず (実装バグ)");
            match err {
                Error::InvalidData(message) => {
                    assert_eq!(
                        message, expected,
                        "CONNECT + {status} + {header:?} のエラーメッセージが異なる (実装バグ)"
                    );
                }
                other => {
                    panic!(
                        "CONNECT + {status} + {header:?}: InvalidData を期待したが {other:?} だった (実装バグ)"
                    );
                }
            }
            assert!(!decoder.is_tunnel());
        }
    }
}

/// CONNECT + 1xx (禁止ヘッダーなし) はトンネルにならず BodyKind::None になる
#[test]
fn test_connect_1xx_without_forbidden_headers_is_none() {
    for status in [100, 101] {
        let mut decoder = ResponseDecoder::new();
        decoder.set_request_method("CONNECT");
        let response = format!("HTTP/1.1 {status} Error\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");

        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert_eq!(head.status_code(), status);
        assert_eq!(
            body_kind,
            BodyKind::None,
            "CONNECT + {status} 応答は BodyKind::None を期待 (実装バグ)"
        );
        assert!(!decoder.is_tunnel());
    }
}

/// 非 CONNECT + 2xx レスポンスはトンネルモードにならない。
/// トンネルモードは CONNECT メソッドへの 2xx レスポンス限定。
#[test]
fn test_non_connect_2xx_normal_body() {
    for method in ["GET", "POST", "PUT", "DELETE", "HEAD", "OPTIONS"] {
        let mut decoder = ResponseDecoder::new();
        decoder.set_request_method(method);

        let response = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        decoder
            .feed(response.as_bytes())
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");

        let result = decoder
            .decode_headers()
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert!(result.is_some(), "{} レスポンスでヘッダーを期待", method);

        let (_head, body_kind) = result.expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert_ne!(
            body_kind,
            BodyKind::Tunnel,
            "{} 応答は Tunnel 以外を期待",
            method
        );
        assert!(!decoder.is_tunnel());
    }
}

/// CONNECT 2xx で Transfer-Encoding / Content-Length は無視される。
/// RFC 9110 Section 9.3.6:
///   "A client MUST ignore any Content-Length or Transfer-Encoding
///    header fields received in a successful response to CONNECT."
/// サーバーが MUST NOT に違反して送ってきても、エラーにせず無視する。
#[test]
fn test_connect_2xx_ignores_body_headers() {
    // Transfer-Encoding: chunked を無視して Tunnel + ResponseHead から TE が消える
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert_eq!(head.get_header("Transfer-Encoding"), None);
    assert!(!head.is_chunked());

    // Content-Length: 1000 を無視して Tunnel + ResponseHead から CL が消える
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert_eq!(head.get_header("Content-Length"), None);
    assert_eq!(
        head.content_length()
            .expect("ストリーミングのデコードは成功するはず (実装バグ)"),
        None
    );

    // Transfer-Encoding + Content-Length の両方があっても Tunnel、両方とも消える
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 100\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert_eq!(head.get_header("Transfer-Encoding"), None);
    assert_eq!(head.get_header("Content-Length"), None);
    assert!(!head.is_chunked());
    assert_eq!(
        head.content_length()
            .expect("ストリーミングのデコードは成功するはず (実装バグ)"),
        None
    );

    // CONNECT 非 2xx (例: 502) では従来通り CL が ResponseHead.headers に残る
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");
    let response = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 5\r\n\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::ContentLength(5));
    assert_eq!(head.get_header("Content-Length"), Some("5"));
    assert_eq!(
        head.content_length()
            .expect("ストリーミングのデコードは成功するはず (実装バグ)"),
        Some(5)
    );
}

/// take_remaining() でヘッダー後のデータを取得
#[test]
fn test_connect_take_remaining() {
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");

    let response = "HTTP/1.1 200 OK\r\n\r\ntunnel data here";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::Tunnel);

    // take_remaining でトンネルデータを取得
    let remaining = decoder.take_remaining();
    assert_eq!(remaining, b"tunnel data here");

    // 2 回目は空
    let remaining = decoder.take_remaining();
    assert!(remaining.is_empty());
}

/// トンネルモードで decode_headers() を再度呼ぶとエラー
#[test]
fn test_connect_tunnel_decode_headers_error() {
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");

    let response = "HTTP/1.1 200 OK\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // 最初の decode_headers は成功
    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::Tunnel);

    // トンネルモードで再度 decode_headers を呼ぶとエラー
    let result = decoder.decode_headers();
    assert!(result.is_err());
}

/// トンネルモードで decode() を呼ぶとエラー
#[test]
fn test_connect_tunnel_decode_error() {
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");

    let response = "HTTP/1.1 200 OK\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // decode() はトンネルモードではエラー
    let result = decoder.decode();
    assert!(result.is_err());
}

// ========================================
// consume_body エラーパスのテスト
// ========================================

/// consume_body(0) はエラー (progress() を使うべき)
#[test]
fn test_request_consume_body_zero_error() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\nhello";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    let result = decoder.consume_body(0);
    assert!(result.is_err());
}

/// consume_body(0) はエラー (レスポンス)
#[test]
fn test_response_consume_body_zero_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    let result = decoder.consume_body(0);
    assert!(result.is_err());
}

/// トンネルモードで consume_body() はエラー
#[test]
fn test_response_consume_body_in_tunnel_error() {
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("CONNECT");
    let response = "HTTP/1.1 200 OK\r\n\r\ndata";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    let result = decoder.consume_body(4);
    assert!(result.is_err());
}

// ========================================
// decode() と streaming API 混在エラーのテスト
// ========================================

/// decode() をストリーミング API と混在して使うとエラー (リクエスト)
#[test]
fn test_request_decode_mixed_with_streaming_error() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\nhello";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // streaming API でヘッダーをデコード
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // その後 decode() を呼ぶとエラー
    let result = decoder.decode();
    assert!(result.is_err());
}

/// decode() をストリーミング API と混在して使うとエラー (レスポンス)
#[test]
fn test_response_decode_mixed_with_streaming_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // streaming API でヘッダーをデコード
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // その後 decode() を呼ぶとエラー
    let result = decoder.decode();
    assert!(result.is_err());
}

/// ボディデコード中に decode_headers() を呼ぶとエラー (リクエスト)
#[test]
fn test_request_decode_headers_during_body_error() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100\r\n\r\nhello";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // ボディ未消費のまま decode_headers を再度呼ぶ
    // (Complete でないフェーズなのでエラー)
    // 注: ボディが残っているのでフェーズは BodyContentLength
    let result = decoder.decode_headers();
    assert!(result.is_err());
}

/// ボディデコード中に decode_headers() を呼ぶとエラー (レスポンス)
#[test]
fn test_response_decode_headers_during_body_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // ボディ未消費のまま decode_headers を再度呼ぶ
    let result = decoder.decode_headers();
    assert!(result.is_err());
}

// ========================================
// consume_body の len 超過エラーのテスト
// ========================================

/// Content-Length で remaining を超える consume_body はエラー
#[test]
fn test_consume_body_exceeds_remaining_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // 5 バイトしかないのに 10 バイト消費しようとする
    let result = decoder.consume_body(10);
    assert!(result.is_err());
}

/// close-delimited で buf を超える consume_body はエラー
#[test]
fn test_consume_body_exceeds_buffer_close_delimited_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\n\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    // バッファにある以上のバイト数を消費しようとする
    let result = decoder.consume_body(100);
    assert!(result.is_err());
}

/// 1xx の後も request_method を保持し、HEAD の最終応答をボディなしと判定する
#[test]
fn test_response_decoder_preserves_request_method_after_1xx_head() {
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("HEAD");
    decoder
        .feed(
            b"HTTP/1.1 100 Continue\r\n\r\n\
              HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
        )
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(head.status_code(), 100);
    assert_eq!(body_kind, BodyKind::None);

    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(head.status_code(), 200);
    assert_eq!(
        body_kind,
        BodyKind::None,
        "1xx の後も HEAD 判定が維持されるはず"
    );
}

/// 1xx の後も request_method を保持し、CONNECT の最終応答 (200 / 204) をトンネルと判定する
#[test]
fn test_response_decoder_preserves_request_method_after_1xx_connect() {
    for final_status in [200, 204] {
        let mut decoder = ResponseDecoder::new();
        decoder.set_request_method("CONNECT");
        let response = format!(
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 {} OK\r\n\r\ntunnel",
            final_status
        );
        decoder
            .feed(response.as_bytes())
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");

        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert_eq!(head.status_code(), 100);
        assert_eq!(
            body_kind,
            BodyKind::None,
            "1xx は 2xx ではないためトンネルにしない"
        );
        assert!(!decoder.is_tunnel());

        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");
        assert_eq!(head.status_code(), final_status);
        assert_eq!(
            body_kind,
            BodyKind::Tunnel,
            "1xx の後の CONNECT {} 応答もトンネルになるはず",
            final_status
        );
        assert!(decoder.is_tunnel());
        assert_eq!(decoder.take_remaining(), b"tunnel");
    }
}

/// decode() 一括 API でも 1xx の後に request_method を保持する
#[test]
fn test_response_decode_preserves_request_method_after_1xx() {
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("HEAD");
    decoder
        .feed(
            b"HTTP/1.1 100 Continue\r\n\r\n\
              HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
        )
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");

    let interim = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("デコードは成功するはず (実装バグ)");
    assert_eq!(interim.status_code(), 100);

    let final_response = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("デコードは成功するはず (実装バグ)");
    assert_eq!(final_response.status_code(), 200);
    assert_eq!(
        final_response.body_bytes(),
        None,
        "HEAD の最終応答はボディなしとして扱うはず"
    );
}

// ========================================
// chunked 完了後のパイプライン処理 (streaming API)
// ========================================

/// chunked レスポンスの完了後に streaming API で次のレスポンスのヘッダーを読める
#[test]
fn test_chunked_response_streaming_pipeline_next_headers() {
    let mut decoder = ResponseDecoder::new();
    let data = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n\
                 HTTP/1.1 201 Created\r\nContent-Length: 5\r\n\r\nworld";
    decoder
        .feed(data)
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head1, kind1) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(
        head1.status_code(),
        200,
        "1 件目のレスポンスのステータスコードが一致しない (実装バグ)"
    );
    assert!(
        matches!(kind1, BodyKind::Chunked),
        "chunked として判定されるはず (実装バグ)"
    );

    // 1 件目の chunked ボディを最後まで消費する
    loop {
        if let Some(data) = decoder.peek_body() {
            let len = data.len();
            let progress = decoder
                .consume_body(len)
                .expect("ストリーミングのデコードは成功するはず (実装バグ)");
            if matches!(progress, BodyProgress::Complete { .. }) {
                break;
            }
            continue;
        }
        match decoder
            .progress()
            .expect("ストリーミングのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => break,
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => panic!("追加データが必要になった (実装バグ)"),
        }
    }

    // Complete 分岐で前詰めされ、次のレスポンスが buf[0] から始まる
    let (head2, kind2) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(
        head2.status_code(),
        201,
        "次のレスポンスのヘッダーが読めるはず (実装バグ)"
    );
    assert!(
        matches!(kind2, BodyKind::ContentLength(5)),
        "次のレスポンスは Content-Length: 5 として判定されるはず (実装バグ)"
    );
    let body = decoder
        .peek_body()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        body, b"world",
        "次のレスポンスのボディが一致しない (実装バグ)"
    );
    decoder
        .consume_body(5)
        .expect("ボディのデコードは成功するはず (実装バグ)");
}

/// chunked リクエストの完了後に streaming API で次のリクエストのヘッダーを読める
#[test]
fn test_chunked_request_streaming_pipeline_next_headers() {
    let mut decoder = RequestDecoder::new();
    let data = b"POST /1 HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n\
                 5\r\nhello\r\n0\r\n\r\n\
                 POST /2 HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\n\r\nworld";
    decoder
        .feed(data)
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head1, kind1) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(
        head1.method(),
        "POST",
        "1 件目のリクエストのメソッドが一致しない (実装バグ)"
    );
    assert_eq!(
        head1.uri(),
        "/1",
        "1 件目のリクエストの URI が一致しない (実装バグ)"
    );
    assert!(
        matches!(kind1, BodyKind::Chunked),
        "chunked として判定されるはず (実装バグ)"
    );

    // 1 件目の chunked ボディを最後まで消費する
    loop {
        if let Some(data) = decoder.peek_body() {
            let len = data.len();
            let progress = decoder
                .consume_body(len)
                .expect("ストリーミングのデコードは成功するはず (実装バグ)");
            if matches!(progress, BodyProgress::Complete { .. }) {
                break;
            }
            continue;
        }
        match decoder
            .progress()
            .expect("ストリーミングのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => break,
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => panic!("追加データが必要になった (実装バグ)"),
        }
    }

    // Complete 分岐で前詰めされ、次のリクエストが buf[0] から始まる
    let (head2, kind2) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(
        head2.method(),
        "POST",
        "次のリクエストのメソッドが一致しない (実装バグ)"
    );
    assert_eq!(
        head2.uri(),
        "/2",
        "次のリクエストのヘッダーが読めるはず (実装バグ)"
    );
    assert!(
        matches!(kind2, BodyKind::ContentLength(5)),
        "次のリクエストは Content-Length: 5 として判定されるはず (実装バグ)"
    );
    let body = decoder
        .peek_body()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        body, b"world",
        "次のリクエストのボディが一致しない (実装バグ)"
    );
    decoder
        .consume_body(5)
        .expect("ボディのデコードは成功するはず (実装バグ)");
}
