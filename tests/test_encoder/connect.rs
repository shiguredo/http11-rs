//! CONNECT リクエストのエンコーダーテスト
//!
//! - ヘッダーのみ、単一の Content-Length: 0、空ボディの受理
//! - 空でないボディ、0 以外の Content-Length、Transfer-Encoding の拒否
//! - 既存エラー種別の優先順位と Display の検証
//! - authority-form の host と port の構造検証 (HTTP/1.0 の Host なし経路を含む)

use shiguredo_http11::{
    EncodeError, HeaderName, Method, Request, encode_request, encode_request_headers,
};

// ========================================
// CONNECT リクエストの content 禁止テスト
// (RFC 9110 Section 5.3 / 8.6 / 9.3.6, RFC 9112 Section 6 / 6.3)
//
// RFC 9110 Section 9.3.6: "A CONNECT request message does not have content."
// CONNECT は content を持たないため、ヘッダーのみ、単一の Content-Length: 0、
// 空ボディだけを受理する。Transfer-Encoding、0 以外の Content-Length、
// 空でないボディ、複数の Content-Length ヘッダー行は拒否する。
// デコーダーは RFC 9112 Section 6.3 item 5 の受信者向け例外として同一値の複数
// Content-Length ヘッダー行とカンマ区切り 0, 0 を受理するが、エンコーダーは
// RFC 9110 Section 5.3 の送信者規則に従い、これらを拒否する。
// ========================================

/// CONNECT リクエストの基本形 (Host 付き、ボディなし) を作る
fn connect_request() -> Request {
    Request::new(Method::CONNECT, "example.com:443")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com:443")
        .expect("Host の設定は成功するはず (実装バグ)")
}

/// CONNECT リクエストはヘッダーのみ、単一の Content-Length: 0、空ボディを受理する
#[test]
fn test_encode_request_connect_accepts_without_content() {
    // ヘッダーのみ
    let req = connect_request();
    assert_eq!(
        encode_request(&req).expect("ヘッダーのみの CONNECT はエンコードできるはず (実装バグ)"),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n".as_slice()
    );
    assert_eq!(
        encode_request_headers(&req)
            .expect("ヘッダーのみの CONNECT ヘッダーはエンコードできるはず (実装バグ)"),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n".as_slice()
    );

    // 単一の Content-Length: 0
    let req = connect_request()
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    assert_eq!(
        encode_request(&req)
            .expect("Content-Length: 0 の CONNECT はエンコードできるはず (実装バグ)"),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\n\r\n"
            .as_slice()
    );
    assert_eq!(
        encode_request_headers(&req)
            .expect("Content-Length: 0 の CONNECT ヘッダーはエンコードできるはず (実装バグ)"),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\n\r\n"
            .as_slice()
    );

    // 空ボディ
    let req = connect_request().body(Vec::new());
    assert_eq!(
        encode_request(&req).expect("空ボディの CONNECT はエンコードできるはず (実装バグ)"),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\n\r\n"
            .as_slice()
    );
    assert_eq!(
        encode_request_headers(&req)
            .expect("空ボディの CONNECT ヘッダーはエンコードできるはず (実装バグ)"),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n".as_slice()
    );

    // 単一の Content-Length: 0 と空ボディの組み合わせ
    let req = connect_request()
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .body(Vec::new());
    assert_eq!(
        encode_request(&req)
            .expect("Content-Length: 0 と空ボディの CONNECT はエンコードできるはず (実装バグ)"),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\n\r\n"
            .as_slice()
    );
    assert_eq!(
        encode_request_headers(&req).expect(
            "Content-Length: 0 と空ボディの CONNECT ヘッダーはエンコードできるはず (実装バグ)"
        ),
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 0\r\n\r\n"
            .as_slice()
    );
}

/// CONNECT リクエストは content を含むとエンコードできない
#[test]
fn test_encode_request_connect_rejects_content() {
    // body + Content-Length
    let req = connect_request()
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));

    // Content-Length: 0 + 空でないボディ
    let req = connect_request()
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));

    // body のみ
    let req = connect_request().body(b"hello".to_vec());
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));

    // 0 以外の Content-Length (body なし)
    let req = connect_request()
        .header(HeaderName::from_static(b"Content-Length"), "10")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));

    // Transfer-Encoding: chunked
    let req = connect_request()
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::ConnectRequestWithContent)
    ));

    // HTTP/1.0 / RTSP/1.0 + Transfer-Encoding (CONNECT では version に関係なく拒否する)
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        let req = Request::with_version(Method::CONNECT, "example.com:443", version)
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com:443")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert!(
            matches!(
                encode_request(&req),
                Err(EncodeError::ConnectRequestWithContent)
            ),
            "{version} の CONNECT + TE は encode_request で ConnectRequestWithContent になるはず"
        );
        assert!(
            matches!(
                encode_request_headers(&req),
                Err(EncodeError::ConnectRequestWithContent)
            ),
            "{version} の CONNECT + TE は encode_request_headers で ConnectRequestWithContent になるはず"
        );
        assert!(
            matches!(req.encode(), Err(EncodeError::ConnectRequestWithContent)),
            "{version} の CONNECT + TE は Request::encode で ConnectRequestWithContent になるはず"
        );
        assert!(
            matches!(
                req.encode_headers(),
                Err(EncodeError::ConnectRequestWithContent)
            ),
            "{version} の CONNECT + TE は Request::encode_headers で ConnectRequestWithContent になるはず"
        );
    }
}

/// CONNECT リクエストの Content-Length / Transfer-Encoding 検証は既存のエラー種別を返す
#[test]
fn test_encode_request_connect_framing_header_errors() {
    // Content-Length の ABNF 違反とカンマ区切り
    for value in ["abc", "0, 0", "", "18446744073709551616"] {
        let req = connect_request()
            .header(HeaderName::from_static(b"Content-Length"), value)
            .expect("Content-Length の設定は成功するはず (実装バグ)");
        assert!(
            matches!(
                encode_request(&req),
                Err(EncodeError::InvalidContentLengthValue { .. })
            ),
            "encode_request: Content-Length {value:?} は InvalidContentLengthValue になるはず"
        );
        assert!(
            matches!(
                encode_request_headers(&req),
                Err(EncodeError::InvalidContentLengthValue { .. })
            ),
            "encode_request_headers: Content-Length {value:?} は InvalidContentLengthValue になるはず"
        );
    }

    // 同一値の重複 Content-Length ヘッダー行
    let req = connect_request()
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::DuplicateContentLength)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::DuplicateContentLength)
    ));

    // 重複行の片方が文法違反なら InvalidContentLengthValue が優先される
    let req = connect_request()
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::InvalidContentLengthValue { .. })
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::InvalidContentLengthValue { .. })
    ));

    // 値の不一致
    let req = connect_request()
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::DuplicateContentLength)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::DuplicateContentLength)
    ));

    // Transfer-Encoding の構文違反と未対応 coding
    // CONNECT では分類結果を区別せず、既存の unsupported coding
    // メッセージに揃える。
    for (value, expected_value) in [
        (
            "gzip",
            "invalid data: invalid Transfer-Encoding: unsupported coding",
        ),
        (
            "gzip, chunked",
            "invalid data: invalid Transfer-Encoding: unsupported coding",
        ),
        (
            "chunked, gzip",
            "invalid data: invalid Transfer-Encoding: unsupported coding",
        ),
        ("", "empty or unsupported Transfer-Encoding"),
        (
            "chu/nked",
            "invalid data: invalid Transfer-Encoding: not a valid token",
        ),
        (
            "chunked, chunked",
            "invalid data: invalid Transfer-Encoding: duplicate chunked",
        ),
        (
            "chunked; q=1.0",
            "invalid data: invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
        ),
    ] {
        let req = connect_request()
            .header(HeaderName::from_static(b"Transfer-Encoding"), value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        for (label, result) in [
            ("encode_request", encode_request(&req)),
            ("encode_request_headers", encode_request_headers(&req)),
            ("Request::encode", req.encode()),
            ("Request::encode_headers", req.encode_headers()),
        ] {
            match result {
                Err(EncodeError::InvalidHeaderValue {
                    name,
                    value: error_value,
                }) => {
                    assert_eq!(
                        name, "Transfer-Encoding",
                        "{label}: CONNECT TE={value:?} のヘッダー名が異なる"
                    );
                    assert_eq!(
                        error_value.as_str(),
                        expected_value,
                        "{label}: CONNECT TE={value:?} のエラー value が異なる"
                    );
                }
                other => {
                    panic!(
                        "{label}: CONNECT TE={value:?} は InvalidHeaderValue になるはず: {other:?}"
                    );
                }
            }
        }
    }

    // CONNECT の未対応 coding は Content-Length の共存より先に分類エラーになる
    let req = connect_request()
        .header(HeaderName::from_static(b"Transfer-Encoding"), "gzip")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_request", encode_request(&req)),
        ("encode_request_headers", encode_request_headers(&req)),
        ("Request::encode", req.encode()),
        ("Request::encode_headers", req.encode_headers()),
    ] {
        match result {
            Err(EncodeError::InvalidHeaderValue {
                name,
                value: error_value,
            }) => {
                assert_eq!(
                    name, "Transfer-Encoding",
                    "{label}: CONNECT の TE + CL のヘッダー名が異なる"
                );
                assert_eq!(
                    error_value.as_str(),
                    "invalid data: invalid Transfer-Encoding: unsupported coding",
                    "{label}: CONNECT の TE + CL のエラー value が異なる"
                );
            }
            other => {
                panic!("{label}: CONNECT の TE + CL は InvalidHeaderValue になるはず: {other:?}");
            }
        }
    }

    // TE + CL 共存
    let req = connect_request()
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::ConflictingTransferEncodingAndContentLength)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::ConflictingTransferEncodingAndContentLength)
    ));

    // TE + 0 以外の CL 共存でも競合エラーが優先される
    let req = connect_request()
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "3")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::ConflictingTransferEncodingAndContentLength)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::ConflictingTransferEncodingAndContentLength)
    ));

    // Host 欠落は CONNECT の content 禁止より先に検証される
    let req = Request::new(Method::CONNECT, "example.com:443")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "3")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::MissingHostHeader)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::MissingHostHeader)
    ));

    let req = Request::new(Method::CONNECT, "example.com:443")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::MissingHostHeader)
    ));
    assert!(matches!(
        encode_request_headers(&req),
        Err(EncodeError::MissingHostHeader)
    ));
}

/// CONNECT の content 禁止と Content-Length 重複のエラーメッセージは英語
#[test]
fn test_encode_error_connect_and_duplicate_content_length_display() {
    assert_eq!(
        EncodeError::ConnectRequestWithContent.to_string(),
        "CONNECT request must not have content (RFC 9110 Section 9.3.6)"
    );
    assert_eq!(
        EncodeError::DuplicateContentLength.to_string(),
        "duplicate Content-Length headers (RFC 9110 Section 5.3 / 8.6)"
    );
}

// ========================================
// CONNECT authority-form の検証 (RFC 9112 Section 3.2.3)
// ========================================

/// HTTP/1.0 の CONNECT でも余分なコロンを含む target を拒否する
#[test]
fn test_encode_request_connect_rejects_extra_colons_without_host_http10() {
    // HTTP/1.0 は Host ヘッダーを省略できるが、authority-form の host と port の
    // 構造検証は省略しない
    let req = Request::with_version(Method::CONNECT, "example.com:443:80", "HTTP/1.0")
        .expect("リクエストの構築は成功するはず (実装バグ)");
    assert!(
        matches!(
            encode_request(&req),
            Err(EncodeError::InvalidRequestTarget { .. })
        ),
        "HTTP/1.0 の CONNECT でも余分なコロンは拒否されるはず"
    );
    assert!(
        matches!(
            encode_request_headers(&req),
            Err(EncodeError::InvalidRequestTarget { .. })
        ),
        "HTTP/1.0 の CONNECT ヘッダーでも余分なコロンは拒否されるはず"
    );
}
