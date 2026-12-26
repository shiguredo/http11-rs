//! プロトコルバージョン検証のテスト
//!
//! - リクエスト行 / レスポンス行の version 検証 (RFC 9112 Section 2.3)
//! - HTTP と RTSP / 独自プロトコルの振り分け
//! - RequestDecoder / ResponseDecoder と RequestHead / ResponseHead の受理範囲

use shiguredo_http11::{
    BodyKind, EncodeError, Error, Method, RequestDecoder, RequestHead, ResponseDecoder,
    ResponseHead,
};

// ========================================
// リクエスト行・レスポンス行の version 検証
// ========================================

/// 不正なプロトコルバージョン (HTTP-version などの構文に一致しない形式)
#[test]
fn test_request_invalid_protocol_version_error() {
    // "/" がない
    let mut decoder = RequestDecoder::new();
    let request = "GET / INVALID\r\nHost: localhost\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());

    // "/" の後にドットがない
    let mut decoder = RequestDecoder::new();
    let request = "GET / HTTP/11\r\nHost: localhost\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());

    // ドットの後に数字がない
    let mut decoder = RequestDecoder::new();
    let request = "GET / HTTP/1.\r\nHost: localhost\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());

    // バージョン部分に 3 つのドット区切り
    let mut decoder = RequestDecoder::new();
    let request = "GET / HTTP/1.1.1\r\nHost: localhost\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());
}

/// HTTP-version は case-sensitive で major / minor は 1 桁に限る
#[test]
fn test_request_invalid_http_version_error() {
    for &version in &[
        "http/1.1",
        "Http/1.1",
        "HTTP/1.10",
        "HTTP/01.1",
        "HTTP/1.01",
        "HTTP/a.1",
        "HTTP/1x1",
        "HTTP/1.a",
    ] {
        let request = format!("GET / {}\r\n\r\n", version);
        let mut decoder = RequestDecoder::new();
        decoder
            .feed(request.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("不正な HTTP-version は start-line で拒否されるはず (実装バグ)");
        assert!(
            matches!(&err, Error::InvalidData(msg) if msg.contains("invalid protocol version")),
            "version={:?}: start-line の version 検証エラーを期待したが {:?} だった",
            version,
            err
        );
    }
}

/// RequestDecoder は RTSP と独自プロトコルの version を受理する
#[test]
fn test_request_decoder_accepts_rtsp_and_custom_versions() {
    for &version in &["RTSP/1.0", "RTSP/2.0", "FOO/1.1"] {
        let request = format!("GET / {}\r\n\r\n", version);
        let mut decoder = RequestDecoder::new();
        decoder
            .feed(request.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("リクエストのデコードは成功するはず (実装バグ)");
        assert_eq!(head.version(), version);
        assert_eq!(body_kind, BodyKind::None);
    }
}

/// 不正なプロトコルバージョン (レスポンス)
#[test]
fn test_response_invalid_protocol_version_error() {
    // "/" がない
    let mut decoder = ResponseDecoder::new();
    let response = "INVALID 200 OK\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());

    // "/" の後にドットがない
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/11 200 OK\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());

    // ドットの後に数字がない
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1. 200 OK\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());
}

/// HTTP-version は case-sensitive で major / minor は 1 桁に限る
#[test]
fn test_response_invalid_http_version_error() {
    for &version in &[
        "http/1.1",
        "Http/1.1",
        "HTTP/1.10",
        "HTTP/01.1",
        "HTTP/1.01",
        "HTTP/a.1",
        "HTTP/1x1",
        "HTTP/1.a",
    ] {
        let response = format!("{} 200 OK\r\n\r\n", version);
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(response.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("不正な HTTP-version は start-line で拒否されるはず (実装バグ)");
        assert!(
            matches!(&err, Error::InvalidData(msg) if msg.contains("invalid protocol version")),
            "version={:?}: start-line の version 検証エラーを期待したが {:?} だった",
            version,
            err
        );
    }
}

/// ResponseDecoder は RTSP と独自プロトコルの version を受理する
#[test]
fn test_response_decoder_accepts_rtsp_and_custom_versions() {
    for &version in &["RTSP/1.0", "RTSP/2.0", "FOO/1.1"] {
        let response = format!("{} 200 OK\r\nContent-Length: 0\r\n\r\n", version);
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(response.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("レスポンスのデコードは成功するはず (実装バグ)");
        assert_eq!(head.version(), version);
        assert_eq!(body_kind, BodyKind::ContentLength(0));
    }
}

// ========================================
// RequestHead / ResponseHead の version 検証
// ========================================

/// RequestHead::with_version は不正な HTTP-version を拒否する
#[test]
fn test_request_head_with_version_rejects_invalid_http_versions() {
    for &version in &[
        "http/1.1",
        "Http/1.1",
        "HTTP/1.10",
        "HTTP/01.1",
        "HTTP/1.01",
        "HTTP/a.1",
        "HTTP/1x1",
        "HTTP/1.a",
    ] {
        let result = RequestHead::with_version(Method::GET, "/", version);
        assert!(
            matches!(result, Err(EncodeError::InvalidVersion { .. })),
            "version {:?} は拒否されるべき",
            version
        );
    }
}

/// RequestHead::with_version は RTSP と独自プロトコルの version を受理する
#[test]
fn test_request_head_with_version_accepts_non_http_versions() {
    for &version in &["RTSP/1.0", "RTSP/2.0", "FOO/1.1"] {
        let result = RequestHead::with_version(Method::GET, "/", version);
        assert!(result.is_ok(), "バージョン {:?} は受理されるべき", version);
    }
}

/// ResponseHead::with_version は不正な HTTP-version を拒否する
#[test]
fn test_response_head_with_version_rejects_invalid_http_versions() {
    for &version in &[
        "http/1.1",
        "Http/1.1",
        "HTTP/1.10",
        "HTTP/01.1",
        "HTTP/1.01",
        "HTTP/a.1",
        "HTTP/1x1",
        "HTTP/1.a",
    ] {
        let result = ResponseHead::with_version(version, 200, "OK");
        assert!(
            matches!(result, Err(EncodeError::InvalidVersion { .. })),
            "version {:?} は拒否されるべき",
            version
        );
    }
}

/// ResponseHead::with_version は RTSP と独自プロトコルの version を受理する
#[test]
fn test_response_head_with_version_accepts_non_http_versions() {
    for &version in &["RTSP/1.0", "RTSP/2.0", "FOO/1.1"] {
        let result = ResponseHead::with_version(version, 200, "OK");
        assert!(result.is_ok(), "バージョン {:?} は受理されるべき", version);
    }
}
