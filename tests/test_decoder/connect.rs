//! CONNECT リクエストのフレーミングテスト
//!
//! - ヘッダーのみと Content-Length: 0 (同一値の複数行 / カンマ区切り 0, 0) の受理
//! - 不正な Content-Length、0 以外の Content-Length、Transfer-Encoding の拒否
//! - Host 必須エラーとの検証順序と max_body_size 非適用
//! - トンネルモードでの decode_headers エラーと reset による復帰

use shiguredo_http11::{BodyKind, DecoderLimits, Error, RequestDecoder};

// ========================================
// CONNECT リクエストのテスト (RFC 9110 Section 9.3.6 / RFC 9112 Section 6 / 6.3)
//
// RFC 9110 Section 9.3.6:
//   "A CONNECT request message does not have content."
//
// RFC 9112 Section 6:
//   "The presence of a message body in a request is signaled by a
//    Content-Length or Transfer-Encoding header field. Request message
//    framing is independent of method semantics."
//
// CONNECT リクエストは content を持たないため、ヘッダーのみまたは
// Content-Length: 0 だけを受理して BodyKind::Tunnel に遷移する。
// Transfer-Encoding と 0 以外の Content-Length は content を宣言する
// フレーミングとして拒否する。デコーダーは RFC 9112 Section 6.3 item 5 の
// 受信者向け例外として、同一値の複数 Content-Length ヘッダー行と
// カンマ区切り 0, 0 を受理する。
// ========================================

/// CONNECT リクエストの拒否ケースで発生したエラーを返す
///
/// トンネルモードに遷移しないことも確認する。
fn connect_request_error(request: &str) -> Error {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let err = match decoder.decode_headers() {
        Ok(result) => panic!("{request:?} はエラーになるはず: {result:?}"),
        Err(err) => err,
    };
    assert!(
        !decoder.is_tunnel(),
        "拒否された CONNECT リクエストはトンネルモードに遷移してはならない: {request:?}"
    );
    err
}

/// CONNECT リクエストの拒否ケースを検証するヘルパー
///
/// エラーは `Error::InvalidData` であり、トンネルモードに遷移しないことを確認する。
fn assert_connect_request_rejected(request: &str) {
    let err = connect_request_error(request);
    assert!(
        matches!(err, Error::InvalidData(_)),
        "InvalidData を期待したが {err:?} だった: {request:?}"
    );
}

/// CONNECT リクエストの拒否ケースをエラーメッセージ付きで検証するヘルパー
fn assert_connect_request_rejected_with_message(request: &str, expected: &str) {
    match connect_request_error(request) {
        Error::InvalidData(message) => {
            assert_eq!(
                message, expected,
                "エラーメッセージが一致するはず: {request:?}"
            );
        }
        other => {
            panic!("InvalidData を期待したが {other:?} だった: {request:?}");
        }
    }
}

/// CONNECT リクエストはヘッダーのみまたは Content-Length: 0 で
/// BodyKind::Tunnel に遷移する。
#[test]
fn test_connect_request_enters_tunnel_mode() {
    // ヘッダーのみ + 後続バイト
    let mut decoder = RequestDecoder::new();
    let request = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\ntunnel-data";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(head.method(), "CONNECT");
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert!(decoder.is_tunnel(), "CONNECT 受信後はトンネルモード");
    assert_eq!(
        decoder.take_remaining(),
        b"tunnel-data",
        "ヘッダー終端後のバイトは take_remaining で取得できる"
    );

    // Content-Length: 0
    let mut decoder = RequestDecoder::new();
    let request = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\n\r\ntunnel-data";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(head.method(), "CONNECT");
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert!(decoder.is_tunnel());
    assert_eq!(
        decoder.take_remaining(),
        b"tunnel-data",
        "Content-Length: 0 の CONNECT でもヘッダー終端後のバイトはトンネルデータになる"
    );

    // 同一値の複数 Content-Length ヘッダー行 (受信者向け例外)
    let mut decoder = RequestDecoder::new();
    let request = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\ntunnel-data";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert!(decoder.is_tunnel());
    assert_eq!(
        decoder.take_remaining(),
        b"tunnel-data",
        "同一値の複数 Content-Length: 0 でも後続バイトはトンネルデータになる"
    );

    // カンマ区切りの Content-Length: 0, 0 (受信者向け例外)
    let mut decoder = RequestDecoder::new();
    let request = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0, 0\r\n\r\ntunnel-data";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert!(decoder.is_tunnel());
    assert_eq!(
        decoder.take_remaining(),
        b"tunnel-data",
        "カンマ区切りの Content-Length: 0, 0 でも後続バイトはトンネルデータになる"
    );
}

/// CONNECT リクエストの不正な Content-Length と 0 以外の Content-Length は拒否される
#[test]
fn test_connect_request_content_length_rejected() {
    for request in [
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: abc\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 3\r\n\r\nabc",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0, 3\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\nContent-Length: 3\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 18446744073709551616\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length:\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: ,\r\n\r\n",
    ] {
        assert_connect_request_rejected(request);
    }
}

/// CONNECT リクエストの Transfer-Encoding は構文違反も content を宣言する有効値も拒否される
#[test]
fn test_connect_request_transfer_encoding_error() {
    for request in [
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: gzip\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding:\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.0\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chu/nked\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked, chunked\r\n\r\n",
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked; q=1.0\r\n\r\n",
        "CONNECT example.com:443 HTTP/0.9\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\n\r\n",
        "CONNECT example.com:443 RTSP/1.0\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\n\r\n",
    ] {
        assert_connect_request_rejected(request);
    }
}

/// CONNECT リクエストの拒否エラーは代表ケースで期待したメッセージになる
#[test]
fn test_connect_request_rejected_error_messages() {
    // CONNECT の content 禁止が TE version 検査より先に判定される
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.0\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\n\r\n",
        "CONNECT request must not have content",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 3\r\n\r\nabc",
        "CONNECT request must not have content",
    );

    // Host 必須エラーはフレーミング検証より前で発生する
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc",
        "HTTP/1.1 request missing Host header",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\n\r\n",
        "HTTP/1.1 request missing Host header",
    );

    // TE の構文違反は既存の Transfer-Encoding 検証エラーになる
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chu/nked\r\n\r\n",
        "invalid Transfer-Encoding: not a valid token",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked, chunked\r\n\r\n",
        "invalid Transfer-Encoding: duplicate chunked",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked; q=1.0\r\n\r\n",
        "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: gzip; q\r\n\r\n",
        "invalid Transfer-Encoding: invalid transfer-coding parameter",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: gzip; foo=bar\r\n\r\n",
        "invalid Transfer-Encoding: compression coding does not accept parameters (RFC 9112 Section 7.2)",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: gzip; foo = bar\r\n\r\n",
        "invalid Transfer-Encoding: compression coding does not accept parameters (RFC 9112 Section 7.2)",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: foo; bar = baz, chunked\r\n\r\n",
        "invalid Transfer-Encoding: unsupported coding",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: foo; bar=\"a,b\", chunked\r\n\r\n",
        "invalid Transfer-Encoding: unsupported coding",
    );

    // 既存フレーミングエラーが CONNECT の content 禁止より優先される
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n",
        "invalid message: both Transfer-Encoding and Content-Length",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding:\r\nContent-Length: 0\r\n\r\n",
        "invalid message: both Transfer-Encoding and Content-Length",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0, 3\r\n\r\n",
        "invalid Content-Length: mismatched values in list",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\nContent-Length: 3\r\n\r\n",
        "invalid Content-Length: mismatched values",
    );
}

/// CONNECT の未対応コーディングは新しい variant を返さず既存の unsupported coding になる
///
/// HTTP/1.1 の非 CONNECT リクエストで追加する `Error::UnsupportedTransferCoding` は
/// CONNECT には適用しない。gzip + Content-Length では unsupported coding が共存
/// エラーより先に返り、混在入力では構文エラーが先に返る。
#[test]
fn test_connect_request_non_chunked_te_keeps_existing_error() {
    for te_value in ["gzip, chunked", "chunked, gzip", "gzip"] {
        let request = format!(
            "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: {te_value}\r\n\r\n"
        );
        assert_connect_request_rejected_with_message(
            &request,
            "invalid Transfer-Encoding: unsupported coding",
        );
    }

    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: gzip\r\nContent-Length: 5\r\n\r\n",
        "invalid Transfer-Encoding: unsupported coding",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: gzip, bad/token\r\n\r\n",
        "invalid Transfer-Encoding: not a valid token",
    );
    assert_connect_request_rejected_with_message(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: gzip, chunked; q=1\r\n\r\n",
        "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
    );
}

/// CONNECT の 0 以外の Content-Length は max_body_size 超過でも CONNECT の
/// content 禁止エラーになる
#[test]
fn test_connect_request_content_length_ignores_max_body_size() {
    let limits = DecoderLimits {
        max_body_size: 0,
        ..DecoderLimits::default()
    };

    // Content-Length: 3 は max_body_size 超過だが BodyTooLarge ではなく content 禁止
    let mut decoder = RequestDecoder::with_limits(limits.clone());
    let request =
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 3\r\n\r\nabc";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let err = match decoder.decode_headers() {
        Ok(result) => panic!("0 以外の Content-Length はエラーになるはず: {result:?}"),
        Err(err) => err,
    };
    match err {
        Error::InvalidData(message) => assert_eq!(
            message, "CONNECT request must not have content",
            "BodyTooLarge ではなく CONNECT の content 禁止エラーになるはず: {request:?}"
        ),
        other => panic!("InvalidData を期待したが {other:?} だった: {request:?}"),
    }
    assert!(!decoder.is_tunnel());

    // Content-Length: 0 は max_body_size 0 でもトンネルモードに遷移する
    let mut decoder = RequestDecoder::with_limits(limits);
    let request =
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("Content-Length: 0 は受理されるはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::Tunnel);
    assert!(decoder.is_tunnel());
}

/// decode() API でも content を宣言する CONNECT は拒否され、
/// 受理した CONNECT はトンネルモードのエラーになる
#[test]
fn test_connect_request_decode_api() {
    // content を宣言する CONNECT は decode() でも拒否される
    let mut decoder = RequestDecoder::new();
    let request =
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 3\r\n\r\nabc";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let err = match decoder.decode() {
        Ok(result) => panic!("content を宣言する CONNECT はエラーになるはず: {result:?}"),
        Err(err) => err,
    };
    match err {
        Error::InvalidData(message) => {
            assert_eq!(
                message, "CONNECT request must not have content",
                "decode() でも CONNECT の content 禁止エラーになるはず: {request:?}"
            );
        }
        other => panic!("InvalidData を期待したが {other:?} だった: {request:?}"),
    }

    // 受理した CONNECT は decode() でトンネルモードのエラーになる
    let mut decoder = RequestDecoder::new();
    let request = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\ntunnel-data";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let err = match decoder.decode() {
        Ok(result) => panic!("トンネルモードの CONNECT は decode() でエラーになるはず: {result:?}"),
        Err(err) => err,
    };
    match err {
        Error::InvalidData(message) => {
            assert_eq!(
                message, "decode() cannot be used in tunnel mode, use take_remaining() instead",
                "受理した CONNECT は decode() でトンネルモードのエラーになるはず"
            );
        }
        other => panic!("InvalidData を期待したが {other:?} だった"),
    }
}

/// CONNECT トンネル化後の decode_headers は明示的にエラーを返す。
/// HTTP Request Smuggling 防止のため、トンネルデータを次のリクエストとして
/// parse させないこと。
#[test]
fn test_connect_request_decode_headers_in_tunnel_returns_error() {
    let mut decoder = RequestDecoder::new();
    let request = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\nGET /admin HTTP/1.1\r\nHost: internal\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert!(decoder.is_tunnel());

    // 後続バイトに見える「GET /admin」は次のリクエストではなくトンネルデータ
    assert!(
        decoder.decode_headers().is_err(),
        "トンネルモードで decode_headers を呼ぶとエラーを返す想定"
    );

    // take_remaining で生バイトとして取り出せる
    let remaining = decoder.take_remaining();
    assert!(
        remaining.starts_with(b"GET /admin HTTP/1.1\r\n"),
        "ヘッダー終端後のバイトは next request としてではなくトンネルデータとして取得できる"
    );
}

/// reset() でトンネルモードから脱出できる (CONNECT 失敗時の復帰経路)
#[test]
fn test_connect_request_reset_clears_tunnel_mode() {
    let mut decoder = RequestDecoder::new();
    let request = "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert!(decoder.is_tunnel());
    assert!(
        decoder.take_remaining().is_empty(),
        "ヘッダー終端のみで後続データがない場合は take_remaining() が空になる"
    );

    decoder.reset();
    assert!(!decoder.is_tunnel(), "reset 後はトンネルモードから脱出する");

    // 通常リクエストを decode できる
    let next = "GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
    decoder
        .feed(next.as_bytes())
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ストリーミングのデコードは成功するはず (実装バグ)");
    assert_eq!(head.method(), "GET");
    assert_eq!(body_kind, BodyKind::None);
}
