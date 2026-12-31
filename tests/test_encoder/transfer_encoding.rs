//! Transfer-Encoding の version 制約、分類エラー、既存エラー優先順位のテスト
//!
//! RFC 9112 Section 6.1 と RFC 2326 Section 5 の HTTP/1.1 完全一致制約を
//! 送信側 4 関数で固定し、既存の検証・エラーが version 検査より先に返ることを
//! 確認する。HTTP/1.1 非 CONNECT リクエストの 400 / 501 分類メッセージと、
//! レスポンスの gzip, chunked の chunked フレーミングも検証する。
//! Transfer-Encoding のパラメータ ABNF、quoted-string を考慮した分割、
//! 圧縮コーディングのパラメータ拒否、送信者の BWS 拒否、未知コーディングの
//! 正当なパラメータ保持も検証する。

use shiguredo_http11::{
    EncodeError, HeaderName, Method, Request, Response, ResponseDecoder, StatusCode,
    encode_request, encode_request_headers, encode_response, encode_response_headers,
};

/// パラメータ ABNF 違反の `InvalidHeaderValue.value`
const INVALID_TRANSFER_PARAMETER_VALUE: &str =
    "invalid data: invalid Transfer-Encoding: invalid transfer-coding parameter";

/// 圧縮コーディングのパラメータ拒否の `InvalidHeaderValue.value`
const COMPRESSION_PARAMETER_VALUE: &str = "invalid data: invalid Transfer-Encoding: compression coding does not accept parameters (RFC 9112 Section 7.2)";

/// 送信者として禁止された BWS の `InvalidHeaderValue.value`
const BWS_VALUE: &str = "invalid data: invalid Transfer-Encoding: BWS is not allowed in transfer-coding parameter (RFC 9110 Section 5.6.3)";

/// chunked のパラメータ拒否の `InvalidHeaderValue.value`
const CHUNKED_PARAMETER_VALUE: &str = "invalid data: invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)";

/// Transfer-Encoding の InvalidHeaderValue と value を検証する
fn assert_transfer_encoding_error_value(
    result: Result<Vec<u8>, EncodeError>,
    expected_value: &str,
    label: &str,
) {
    match result {
        Err(EncodeError::InvalidHeaderValue { name, value }) => {
            assert_eq!(
                name, "Transfer-Encoding",
                "{label}: ヘッダー名が異なる (実装バグ)"
            );
            assert_eq!(
                value, expected_value,
                "{label}: エラーの value が異なる (実装バグ)"
            );
        }
        other => {
            panic!("{label}: InvalidHeaderValue を期待したが {other:?} だった (実装バグ)");
        }
    }
}

/// Transfer-Encoding の version 制約エラーを検証する
fn assert_transfer_encoding_version_error(result: Result<Vec<u8>, EncodeError>, label: &str) {
    assert_transfer_encoding_error_value(
        result,
        "Transfer-Encoding is only defined for HTTP/1.1",
        label,
    );
}

/// リクエストの 4 エンコード経路で Transfer-Encoding の InvalidHeaderValue と value を検証する
fn assert_request_transfer_encoding_error_value(
    request: &Request,
    expected_value: &str,
    label: &str,
) {
    for (path, result) in [
        ("encode_request", encode_request(request)),
        ("encode_request_headers", encode_request_headers(request)),
        ("Request::encode", request.encode()),
        ("Request::encode_headers", request.encode_headers()),
    ] {
        assert_transfer_encoding_error_value(result, expected_value, &format!("{label} ({path})"));
    }
}

/// レスポンスの 4 エンコード経路で Transfer-Encoding の InvalidHeaderValue と value を検証する
fn assert_response_transfer_encoding_error_value(
    response: &Response,
    expected_value: &str,
    label: &str,
) {
    for (path, result) in [
        ("encode_response", encode_response(response)),
        ("encode_response_headers", encode_response_headers(response)),
        ("Response::encode", response.encode()),
        ("Response::encode_headers", response.encode_headers()),
    ] {
        assert_transfer_encoding_error_value(result, expected_value, &format!("{label} ({path})"));
    }
}

/// HTTP/1.1 以外のリクエストで Transfer-Encoding は拒否される (4 経路)
#[test]
fn test_encode_request_transfer_encoding_requires_http11() {
    for version in [
        "HTTP/1.0", "HTTP/0.9", "RTSP/1.0", "RTSP/2.0", "FOO/1.1", "HTTP/1.2",
    ] {
        let req = Request::with_version(Method::POST, "/", version)
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");

        for (label, result) in [
            ("encode_request", encode_request(&req)),
            ("encode_request_headers", encode_request_headers(&req)),
            ("Request::encode", req.encode()),
            ("Request::encode_headers", req.encode_headers()),
        ] {
            assert_transfer_encoding_version_error(result, &format!("{label} {version}"));
        }
    }
}

/// HTTP/1.1 以外のレスポンスで Transfer-Encoding は拒否される (4 経路)
#[test]
fn test_encode_response_transfer_encoding_requires_http11() {
    for version in [
        "HTTP/1.0", "HTTP/0.9", "RTSP/1.0", "RTSP/2.0", "FOO/1.1", "HTTP/1.2",
    ] {
        for (status, reason) in [(200, "OK"), (304, "Not Modified")] {
            for te_value in ["chunked", "gzip"] {
                let res = Response::with_version(version, status, reason)
                    .expect("レスポンスの構築は成功するはず (実装バグ)")
                    .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
                    .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");

                for (label, result) in [
                    ("encode_response", encode_response(&res)),
                    ("encode_response_headers", encode_response_headers(&res)),
                    ("Response::encode", res.encode()),
                    ("Response::encode_headers", res.encode_headers()),
                ] {
                    assert_transfer_encoding_version_error(
                        result,
                        &format!("{label} {version} {status} TE={te_value}"),
                    );
                }
            }
        }
    }
}

/// 空の Transfer-Encoding の version 制約と既存の空 TE エラー
#[test]
fn test_encode_transfer_encoding_empty_value_version_constraint() {
    // HTTP/1.1 以外の空の Transfer-Encoding レスポンスは version エラー
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        for (status, reason) in [(200, "OK"), (304, "Not Modified")] {
            let res = Response::with_version(version, status, reason)
                .expect("レスポンスの構築は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Transfer-Encoding"), "")
                .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");

            for (label, result) in [
                ("encode_response", encode_response(&res)),
                ("encode_response_headers", encode_response_headers(&res)),
                ("Response::encode", res.encode()),
                ("Response::encode_headers", res.encode_headers()),
            ] {
                assert_transfer_encoding_version_error(
                    result,
                    &format!("{label} empty TE {version} {status}"),
                );
            }
        }
    }

    // HTTP/1.1 の通常レスポンスの空の Transfer-Encoding は既存どおり受理
    let res = Response::new(200, "OK")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Transfer-Encoding"), "")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_response", encode_response(&res)),
        ("encode_response_headers", encode_response_headers(&res)),
        ("Response::encode", res.encode()),
        ("Response::encode_headers", res.encode_headers()),
    ] {
        assert!(
            result.is_ok(),
            "HTTP/1.1 の空 TE 通常レスポンスは {label} で受理されるはず: {result:?}"
        );
    }

    // HTTP/1.1 の 304 は Transfer-Encoding の存在を許可するが、構文とパラメータは検証する
    // (RFC 9112 Section 6.1 は 304 の Transfer-Encoding を許容する。ボディ抑止は
    // 既存の 304 テストと PBT で確認している)
    for te_value in ["chunked", ""] {
        let res = Response::new(304, "Not Modified")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        for (label, result) in [
            ("encode_response", encode_response(&res)),
            ("encode_response_headers", encode_response_headers(&res)),
            ("Response::encode", res.encode()),
            ("Response::encode_headers", res.encode_headers()),
        ] {
            assert!(
                result.is_ok(),
                "HTTP/1.1 の 304 + TE={te_value:?} は {label} で受理されるはず: {result:?}"
            );
        }
    }

    // HTTP/1.1 の 1xx / 204 / 空ボディ 205 の空の Transfer-Encoding は
    // 既存どおり ForbiddenTransferEncoding
    for (status, reason) in [
        (100, "Continue"),
        (101, "Switching Protocols"),
        (204, "No Content"),
        (205, "Reset Content"),
    ] {
        let res = Response::new(status, reason)
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");

        for (label, result) in [
            ("encode_response", encode_response(&res)),
            ("encode_response_headers", encode_response_headers(&res)),
            ("Response::encode", res.encode()),
            ("Response::encode_headers", res.encode_headers()),
        ] {
            match result {
                Err(EncodeError::ForbiddenTransferEncoding { status_code }) => {
                    assert_eq!(
                        status_code, status,
                        "{label} {status} の空 TE: ステータスコードが異なる"
                    );
                }
                other => {
                    panic!(
                        "{label} {status} の空 TE: ForbiddenTransferEncoding を期待したが {other:?} だった"
                    );
                }
            }
        }
    }

    // HTTP/1.1 の非空ボディ 205 の空の Transfer-Encoding は
    // encode_response が ForbiddenBodyFor205、encode_response_headers が
    // ForbiddenTransferEncoding (ボディを見ないため)
    let res = Response::with_status(StatusCode::RESET_CONTENT)
        .header(HeaderName::from_static(b"Transfer-Encoding"), "")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .body(b"x".to_vec());
    assert!(
        matches!(encode_response(&res), Err(EncodeError::ForbiddenBodyFor205)),
        "HTTP/1.1 の非空ボディ 205 + 空 TE は encode_response で ForbiddenBodyFor205 になるはず"
    );
    assert!(
        matches!(res.encode(), Err(EncodeError::ForbiddenBodyFor205)),
        "HTTP/1.1 の非空ボディ 205 + 空 TE は Response::encode で ForbiddenBodyFor205 になるはず"
    );
    assert!(
        matches!(
            encode_response_headers(&res),
            Err(EncodeError::ForbiddenTransferEncoding { status_code: 205 })
        ),
        "HTTP/1.1 の非空ボディ 205 + 空 TE は encode_response_headers で ForbiddenTransferEncoding になるはず"
    );
    assert!(
        matches!(
            res.encode_headers(),
            Err(EncodeError::ForbiddenTransferEncoding { status_code: 205 })
        ),
        "HTTP/1.1 の非空ボディ 205 + 空 TE は Response::encode_headers で ForbiddenTransferEncoding になるはず"
    );

    // リクエストの空の Transfer-Encoding は version に関係なく既存の空 TE エラー
    for version in ["HTTP/1.1", "HTTP/1.0", "RTSP/1.0"] {
        let req = Request::with_version(Method::POST, "/", version)
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");

        for (label, result) in [
            ("encode_request", encode_request(&req)),
            ("encode_request_headers", encode_request_headers(&req)),
            ("Request::encode", req.encode()),
            ("Request::encode_headers", req.encode_headers()),
        ] {
            assert_transfer_encoding_error_value(
                result,
                "empty or unsupported Transfer-Encoding",
                &format!("{label} ({version}) の空 TE"),
            );
        }
    }
}

/// HTTP/1.1 以外の HEAD 相当レスポンス (omit_body) でも Transfer-Encoding は拒否される
#[test]
fn test_encode_response_omit_body_transfer_encoding_requires_http11() {
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        let res = Response::with_version(version, 200, "OK")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
            .omit_body(true);
        for (label, result) in [
            ("encode_response", encode_response(&res)),
            ("encode_response_headers", encode_response_headers(&res)),
            ("Response::encode", res.encode()),
            ("Response::encode_headers", res.encode_headers()),
        ] {
            assert_transfer_encoding_version_error(result, &format!("{label} omit_body {version}"));
        }
    }
}

/// Transfer-Encoding の version 検査は既存のエラー優先順位を壊さない
#[test]
fn test_transfer_encoding_version_preserves_existing_errors() {
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        // 1xx / 204 + 有効な TE は ForbiddenTransferEncoding
        for status in [100, 101, 204] {
            let res = Response::with_version(version, status, "Info")
                .expect("レスポンスの構築は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
                .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
            for (label, result) in [
                ("encode_response", encode_response(&res)),
                ("encode_response_headers", encode_response_headers(&res)),
                ("Response::encode", res.encode()),
                ("Response::encode_headers", res.encode_headers()),
            ] {
                match result {
                    Err(EncodeError::ForbiddenTransferEncoding { status_code }) => {
                        assert_eq!(
                            status_code, status,
                            "{label} {version} {status}: ステータスコードが異なる"
                        );
                    }
                    other => {
                        panic!(
                            "{label} {version} {status}: ForbiddenTransferEncoding を期待したが {other:?} だった"
                        );
                    }
                }
            }
        }

        // 205 + 空ボディ + TE は ForbiddenTransferEncoding
        let res = Response::with_version(version, 205, "Reset Content")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        for (label, result) in [
            ("encode_response", encode_response(&res)),
            ("encode_response_headers", encode_response_headers(&res)),
            ("Response::encode", res.encode()),
            ("Response::encode_headers", res.encode_headers()),
        ] {
            match result {
                Err(EncodeError::ForbiddenTransferEncoding { status_code }) => {
                    assert_eq!(
                        status_code, 205,
                        "{version} の空ボディ 205 + TE ({label}): ステータスコードが異なる"
                    );
                }
                other => {
                    panic!(
                        "{version} の空ボディ 205 + TE ({label}): ForbiddenTransferEncoding を期待したが {other:?} だった"
                    );
                }
            }
        }

        // 205 + 非空ボディ + TE は encode_response で ForbiddenBodyFor205、
        // encode_response_headers はボディを見ないため ForbiddenTransferEncoding
        let res = Response::with_version(version, 205, "Reset Content")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
            .body(b"x".to_vec());
        assert!(
            matches!(encode_response(&res), Err(EncodeError::ForbiddenBodyFor205)),
            "{version} の非空ボディ 205 + TE は encode_response で ForbiddenBodyFor205 になるはず"
        );
        assert!(
            matches!(res.encode(), Err(EncodeError::ForbiddenBodyFor205)),
            "{version} の非空ボディ 205 + TE は Response::encode で ForbiddenBodyFor205 になるはず"
        );
        assert!(
            matches!(
                encode_response_headers(&res),
                Err(EncodeError::ForbiddenTransferEncoding { status_code: 205 })
            ),
            "{version} の非空ボディ 205 + TE は encode_response_headers で ForbiddenTransferEncoding になるはず"
        );
        assert!(
            matches!(
                res.encode_headers(),
                Err(EncodeError::ForbiddenTransferEncoding { status_code: 205 })
            ),
            "{version} の非空ボディ 205 + TE は Response::encode_headers で ForbiddenTransferEncoding になるはず"
        );

        // TE + CL 共存は ConflictingTransferEncodingAndContentLength
        let req = Request::with_version(Method::POST, "/", version)
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Content-Length"), "0")
            .expect("Content-Length の設定は成功するはず (実装バグ)");
        for (label, result) in [
            ("encode_request", encode_request(&req)),
            ("encode_request_headers", encode_request_headers(&req)),
            ("Request::encode", req.encode()),
            ("Request::encode_headers", req.encode_headers()),
        ] {
            assert!(
                matches!(
                    result,
                    Err(EncodeError::ConflictingTransferEncodingAndContentLength)
                ),
                "{version} のリクエスト TE + CL ({label}) は ConflictingTransferEncodingAndContentLength になるはず"
            );
        }

        let res = Response::with_version(version, 200, "OK")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Content-Length"), "0")
            .expect("Content-Length の設定は成功するはず (実装バグ)");
        for (label, result) in [
            ("encode_response", encode_response(&res)),
            ("encode_response_headers", encode_response_headers(&res)),
            ("Response::encode", res.encode()),
            ("Response::encode_headers", res.encode_headers()),
        ] {
            assert!(
                matches!(
                    result,
                    Err(EncodeError::ConflictingTransferEncodingAndContentLength)
                ),
                "{version} のレスポンス TE + CL ({label}) は ConflictingTransferEncodingAndContentLength になるはず"
            );
        }

        // Transfer-Encoding の構文違反は version 検査より先に既存のエラーを返す
        for (te_value, expected_value) in [
            (
                "gzip",
                "invalid data: invalid Transfer-Encoding: unsupported coding",
            ),
            (
                "chunked; q=1",
                "invalid data: invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
            ),
        ] {
            let req = Request::with_version(Method::POST, "/", version)
                .expect("リクエストの構築は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Host"), "example.com")
                .expect("Host の設定は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
                .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
            for (label, result) in [
                ("encode_request", encode_request(&req)),
                ("encode_request_headers", encode_request_headers(&req)),
                ("Request::encode", req.encode()),
                ("Request::encode_headers", req.encode_headers()),
            ] {
                assert_transfer_encoding_error_value(
                    result,
                    expected_value,
                    &format!("{version} リクエスト TE={te_value:?} ({label})"),
                );
            }
        }

        // レスポンスの Transfer-Encoding 構文違反も version 検査より先に返す
        for (te_value, expected_value) in [
            (
                "chunked; q=1",
                "invalid data: invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
            ),
            (
                "chunked, chunked",
                "invalid data: invalid Transfer-Encoding: duplicate chunked",
            ),
            (
                "gchu/nked",
                "invalid data: invalid Transfer-Encoding: not a valid token",
            ),
            ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
            ("gzip; foo=bar", COMPRESSION_PARAMETER_VALUE),
            ("gzip; foo = bar", BWS_VALUE),
            ("gzip; foo= bar", BWS_VALUE),
            ("gzip; foo =bar", BWS_VALUE),
            ("foo; bar=baz; qux = 1, chunked", BWS_VALUE),
            ("foo; bar=baz, qux; c = d", BWS_VALUE),
        ] {
            let res = Response::with_version(version, 200, "OK")
                .expect("レスポンスの構築は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
                .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
            for (label, result) in [
                ("encode_response", encode_response(&res)),
                ("encode_response_headers", encode_response_headers(&res)),
                ("Response::encode", res.encode()),
                ("Response::encode_headers", res.encode_headers()),
            ] {
                assert_transfer_encoding_error_value(
                    result,
                    expected_value,
                    &format!("{version} レスポンス TE={te_value:?} ({label})"),
                );
            }
        }
    }
}

/// HTTP/1.1 の非 CONNECT リクエストでは chunked 以外のコーディングを分類する
#[test]
fn test_encode_request_http11_non_chunked_te_messages() {
    for (te_value, expected) in [
        (
            "gzip, chunked",
            "unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)",
        ),
        (
            "chunked, gzip",
            "invalid data: invalid Transfer-Encoding: chunked must be the final coding",
        ),
        (
            "gzip",
            "invalid data: invalid Transfer-Encoding: chunked must be the final coding",
        ),
        (
            "foo; bar=\"a,b\", chunked",
            "unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)",
        ),
        (
            "foo; bar=baz, chunked",
            "unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)",
        ),
    ] {
        let req = Request::new(Method::POST, "/")
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert_request_transfer_encoding_error_value(
            &req,
            expected,
            &format!("HTTP/1.1 リクエスト TE={te_value:?}"),
        );
    }
}

/// HTTP/1.1 以外と CONNECT のリクエストは既存の unsupported coding メッセージを維持する
#[test]
fn test_encode_request_non_http11_and_connect_keep_unsupported_coding_message() {
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        for te_value in [
            "gzip, chunked",
            "chunked, gzip",
            "gzip",
            "foo; bar=\"a,b\", chunked",
        ] {
            let req = Request::with_version(Method::POST, "/", version)
                .expect("リクエストの構築は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Host"), "example.com")
                .expect("Host の設定は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
                .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
            assert_request_transfer_encoding_error_value(
                &req,
                "invalid data: invalid Transfer-Encoding: unsupported coding",
                &format!("{version} リクエスト TE={te_value:?}"),
            );
        }
    }

    for te_value in [
        "gzip, chunked",
        "chunked, gzip",
        "gzip",
        "foo; bar=\"a,b\", chunked",
    ] {
        let req = Request::new(Method::CONNECT, "example.com:443")
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com:443")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert_request_transfer_encoding_error_value(
            &req,
            "invalid data: invalid Transfer-Encoding: unsupported coding",
            &format!("CONNECT リクエスト TE={te_value:?}"),
        );
    }
}

/// リクエストの Transfer-Encoding 構文エラーは分類より先に返る
#[test]
fn test_encode_request_transfer_encoding_syntax_errors_precede_classification() {
    for version in ["HTTP/1.1", "HTTP/1.0", "RTSP/1.0"] {
        for (te_value, expected) in [
            (
                "gzip, bad/token",
                "invalid data: invalid Transfer-Encoding: not a valid token",
            ),
            (
                "gzip, chunked; q=1",
                "invalid data: invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
            ),
            ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
            ("gzip; foo = bar; baz", INVALID_TRANSFER_PARAMETER_VALUE),
            ("gzip; q = bad/value", INVALID_TRANSFER_PARAMETER_VALUE),
            ("gzip; q=\"ok\"x", INVALID_TRANSFER_PARAMETER_VALUE),
            ("foo; bar\u{00A0}=baz", INVALID_TRANSFER_PARAMETER_VALUE),
            ("foo; \u{00A0}bar=baz", INVALID_TRANSFER_PARAMETER_VALUE),
            ("gzip; q=\u{00A0}1", INVALID_TRANSFER_PARAMETER_VALUE),
            ("gzip; foo=bar", COMPRESSION_PARAMETER_VALUE),
            ("gzip; foo=bar, chunked", COMPRESSION_PARAMETER_VALUE),
            ("gzip; foo = bar", BWS_VALUE),
            ("gzip; foo= bar", BWS_VALUE),
            ("gzip; foo =bar", BWS_VALUE),
            ("foo; bar=baz; qux = 1, chunked", BWS_VALUE),
            ("foo; bar=baz, qux; c = d", BWS_VALUE),
            ("foo; bar = baz, chunked", BWS_VALUE),
            ("foo; bar\t=\tbaz, chunked", BWS_VALUE),
            ("foo; bar = baz, gzip; q", BWS_VALUE),
            ("foo; bar = baz, chunked; q=1", BWS_VALUE),
            ("foo; bar = baz, bad/token", BWS_VALUE),
            ("chunked; foo = bar", CHUNKED_PARAMETER_VALUE),
            ("chunked; =x", CHUNKED_PARAMETER_VALUE),
            ("chunked; q", CHUNKED_PARAMETER_VALUE),
        ] {
            let req = Request::with_version(Method::POST, "/", version)
                .expect("リクエストの構築は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Host"), "example.com")
                .expect("Host の設定は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
                .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
            assert_request_transfer_encoding_error_value(
                &req,
                expected,
                &format!("{version} リクエスト TE={te_value:?}"),
            );
        }
    }
}

/// 非空 TE の分類エラーは Content-Length の共存エラーより先に返る
#[test]
fn test_encode_request_classification_error_precedes_content_length_conflict() {
    for (te_value, expected) in [
        (
            "gzip",
            "invalid data: invalid Transfer-Encoding: chunked must be the final coding",
        ),
        (
            "chunked, gzip",
            "invalid data: invalid Transfer-Encoding: chunked must be the final coding",
        ),
        (
            "gzip, chunked",
            "unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)",
        ),
        ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; foo=bar", COMPRESSION_PARAMETER_VALUE),
        ("gzip; foo = bar", BWS_VALUE),
        ("gzip; foo= bar", BWS_VALUE),
        ("gzip; foo =bar", BWS_VALUE),
        ("foo; bar=baz; qux = 1, chunked", BWS_VALUE),
        ("foo; bar=baz, qux; c = d", BWS_VALUE),
    ] {
        let req = Request::new(Method::POST, "/")
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Content-Length"), "0")
            .expect("Content-Length の設定は成功するはず (実装バグ)");
        assert_request_transfer_encoding_error_value(
            &req,
            expected,
            &format!("HTTP/1.1 リクエスト TE={te_value:?} + Content-Length"),
        );
    }
}

/// CONNECT リクエストでもパラメータエラーが unsupported coding の分類より先に返る
#[test]
fn test_encode_connect_request_transfer_encoding_parameter_errors() {
    for (te_value, expected) in [
        ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; foo=bar", COMPRESSION_PARAMETER_VALUE),
        ("gzip; foo = bar", BWS_VALUE),
        ("gzip; foo= bar", BWS_VALUE),
        ("gzip; foo =bar", BWS_VALUE),
        ("foo; bar=baz; qux = 1, chunked", BWS_VALUE),
        ("foo; bar=baz, qux; c = d", BWS_VALUE),
        ("foo; bar = baz, chunked", BWS_VALUE),
        ("foo; bar = baz, gzip; q", BWS_VALUE),
        ("foo; bar = baz, chunked; q=1", BWS_VALUE),
        ("foo; bar = baz, bad/token", BWS_VALUE),
        ("chunked; foo = bar", CHUNKED_PARAMETER_VALUE),
        ("chunked; =x", CHUNKED_PARAMETER_VALUE),
        ("chunked; q", CHUNKED_PARAMETER_VALUE),
    ] {
        let req = Request::new(Method::CONNECT, "example.com:443")
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com:443")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert_request_transfer_encoding_error_value(
            &req,
            expected,
            &format!("CONNECT リクエスト TE={te_value:?}"),
        );
    }

    // quoted-string 内のカンマは受理され、CONNECT の unsupported coding になる
    for te_value in ["foo; bar=\"a,b\", chunked", "foo; bar=baz, chunked"] {
        let req = Request::new(Method::CONNECT, "example.com:443")
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com:443")
            .expect("Host の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert_request_transfer_encoding_error_value(
            &req,
            "invalid data: invalid Transfer-Encoding: unsupported coding",
            &format!("CONNECT リクエスト TE={te_value:?}"),
        );
    }
}

/// レスポンスのパラメータ ABNF 違反、圧縮コーディングのパラメータ、BWS は拒否される
#[test]
fn test_encode_response_transfer_encoding_parameter_and_bws_errors() {
    for (te_value, expected) in [
        ("gzip;", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; foo = bar; baz", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; q = bad/value", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; q=\"ok\"x", INVALID_TRANSFER_PARAMETER_VALUE),
        ("foo; bar\u{00A0}=baz", INVALID_TRANSFER_PARAMETER_VALUE),
        ("foo; \u{00A0}bar=baz", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; q=\u{00A0}1", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; foo=bar", COMPRESSION_PARAMETER_VALUE),
        ("gzip; foo=bar, chunked", COMPRESSION_PARAMETER_VALUE),
        ("gzip; foo = bar", BWS_VALUE),
        ("gzip; foo= bar", BWS_VALUE),
        ("gzip; foo =bar", BWS_VALUE),
        ("foo; bar=baz; qux = 1, chunked", BWS_VALUE),
        ("foo; bar=baz, qux; c = d", BWS_VALUE),
        ("foo; bar = baz, chunked", BWS_VALUE),
        ("foo; bar\t=\tbaz, chunked", BWS_VALUE),
        ("foo; bar = baz, gzip; q", BWS_VALUE),
        ("foo; bar = baz, chunked; q=1", BWS_VALUE),
        ("foo; bar = baz, bad/token", BWS_VALUE),
        ("chunked; foo = bar", CHUNKED_PARAMETER_VALUE),
        ("chunked; =x", CHUNKED_PARAMETER_VALUE),
        ("chunked; q", CHUNKED_PARAMETER_VALUE),
    ] {
        let res = Response::new(200, "OK")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert_response_transfer_encoding_error_value(
            &res,
            expected,
            &format!("HTTP/1.1 レスポンス TE={te_value:?}"),
        );
    }
}

/// レスポンスのパラメータエラーは TE と Content-Length の共存エラーより先に返る
#[test]
fn test_encode_response_te_parameter_error_precedes_content_length_conflict() {
    for (te_value, expected) in [
        ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; foo=bar", COMPRESSION_PARAMETER_VALUE),
        ("gzip; foo = bar", BWS_VALUE),
        ("gzip; foo= bar", BWS_VALUE),
        ("gzip; foo =bar", BWS_VALUE),
        ("foo; bar=baz; qux = 1, chunked", BWS_VALUE),
        ("foo; bar=baz, qux; c = d", BWS_VALUE),
    ] {
        let res = Response::new(200, "OK")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Content-Length"), "5")
            .expect("Content-Length の設定は成功するはず (実装バグ)");
        assert_response_transfer_encoding_error_value(
            &res,
            expected,
            &format!("HTTP/1.1 レスポンス TE={te_value:?} + Content-Length"),
        );
    }
}

/// 304 レスポンスでも Transfer-Encoding のパラメータエラーは拒否される
#[test]
fn test_encode_304_response_transfer_encoding_parameter_errors() {
    for (te_value, expected) in [
        ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; foo=bar", COMPRESSION_PARAMETER_VALUE),
        ("gzip; foo = bar", BWS_VALUE),
        ("gzip; foo= bar", BWS_VALUE),
        ("gzip; foo =bar", BWS_VALUE),
        ("foo; bar=baz; qux = 1, chunked", BWS_VALUE),
        ("foo; bar=baz, qux; c = d", BWS_VALUE),
    ] {
        let res = Response::new(304, "Not Modified")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert_response_transfer_encoding_error_value(
            &res,
            expected,
            &format!("HTTP/1.1 304 レスポンス TE={te_value:?}"),
        );
    }
}

/// 1xx / 204 / 205 でも TE の構文検証が Forbidden 系エラーより先に返る
#[test]
fn test_encode_special_status_transfer_encoding_syntax_precedes_forbidden() {
    for status in [100, 204, 205] {
        for (te_value, expected) in [
            ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
            ("gzip; foo = bar", BWS_VALUE),
            ("foo; bar = baz, chunked", BWS_VALUE),
        ] {
            let res = Response::new(status, "Info")
                .expect("レスポンスの構築は成功するはず (実装バグ)")
                .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
                .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
            assert_response_transfer_encoding_error_value(
                &res,
                expected,
                &format!("{status} レスポンス TE={te_value:?}"),
            );
        }
    }

    // 205 の非空ボディでも TE 構文エラーが ForbiddenBodyFor205 より先
    for (te_value, expected) in [
        ("gzip; q", INVALID_TRANSFER_PARAMETER_VALUE),
        ("gzip; foo = bar", BWS_VALUE),
        ("gzip; foo=bar", COMPRESSION_PARAMETER_VALUE),
        ("foo; bar = baz, chunked", BWS_VALUE),
    ] {
        let res = Response::new(205, "Reset Content")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
            .body(b"x".to_vec());
        assert_response_transfer_encoding_error_value(
            &res,
            expected,
            &format!("205 非空ボディ TE={te_value:?}"),
        );
    }

    // 100 / 204 は構文検証が通れば ForbiddenTransferEncoding
    for status in [100, 204] {
        let res = Response::new(status, "Info")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(
                HeaderName::from_static(b"Transfer-Encoding"),
                "foo; bar=\"a,b\", chunked",
            )
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        for (label, result) in [
            ("encode_response", encode_response(&res)),
            ("encode_response_headers", encode_response_headers(&res)),
            ("Response::encode", res.encode()),
            ("Response::encode_headers", res.encode_headers()),
        ] {
            match result {
                Err(EncodeError::ForbiddenTransferEncoding { status_code }) => {
                    assert_eq!(
                        status_code, status,
                        "{label} {status}: status_code が異なる (実装バグ)"
                    );
                }
                other => {
                    panic!(
                        "{label} {status}: ForbiddenTransferEncoding を期待したが {other:?} だった (実装バグ)"
                    );
                }
            }
        }
    }

    // 205 の空ボディは構文検証が通れば全経路 ForbiddenTransferEncoding
    let res = Response::new(205, "Reset Content")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(
            HeaderName::from_static(b"Transfer-Encoding"),
            "foo; bar=\"a,b\", chunked",
        )
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_response", encode_response(&res)),
        ("encode_response_headers", encode_response_headers(&res)),
        ("Response::encode", res.encode()),
        ("Response::encode_headers", res.encode_headers()),
    ] {
        match result {
            Err(EncodeError::ForbiddenTransferEncoding { status_code }) => {
                assert_eq!(
                    status_code, 205,
                    "{label} 205: status_code が異なる (実装バグ)"
                );
            }
            other => {
                panic!(
                    "{label} 205: ForbiddenTransferEncoding を期待したが {other:?} だった (実装バグ)"
                );
            }
        }
    }

    // 205 の非空ボディは encode_response 系が ForbiddenBodyFor205、ヘッダー系が
    // ForbiddenTransferEncoding
    let res = Response::new(205, "Reset Content")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(
            HeaderName::from_static(b"Transfer-Encoding"),
            "foo; bar=\"a,b\", chunked",
        )
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .body(b"x".to_vec());
    for (label, result) in [
        ("encode_response", encode_response(&res)),
        ("Response::encode", res.encode()),
    ] {
        assert!(
            matches!(result, Err(EncodeError::ForbiddenBodyFor205)),
            "{label} 205 非空ボディ: ForbiddenBodyFor205 を期待したが {result:?} だった (実装バグ)"
        );
    }
    for (label, result) in [
        ("encode_response_headers", encode_response_headers(&res)),
        ("Response::encode_headers", res.encode_headers()),
    ] {
        match result {
            Err(EncodeError::ForbiddenTransferEncoding { status_code }) => {
                assert_eq!(
                    status_code, 205,
                    "{label} 205 非空ボディ: status_code が異なる (実装バグ)"
                );
            }
            other => {
                panic!(
                    "{label} 205 非空ボディ: ForbiddenTransferEncoding を期待したが {other:?} だった (実装バグ)"
                );
            }
        }
    }
}

/// レスポンスエンコーダーは未知コーディングの正当なパラメータを保持して chunked 出力する
#[test]
fn test_encode_response_transfer_encoding_unknown_parameters_preserved() {
    for te_value in [
        "foo; bar=baz, chunked",
        "foo; bar=\"a,b\", chunked",
        "foo; bar=\"a;b\", chunked",
        "foo; bar=\"a,\\\"b\\\"\", chunked",
        "foo; bar=\"a = b\", chunked",
        "foo; bar=baz ; q=1, chunked",
        "foo ; bar=baz, chunked",
    ] {
        let res = Response::new(200, "OK")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
            .body(b"hello".to_vec());
        let header_line = format!("Transfer-Encoding: {te_value}\r\n");

        for (label, encoded) in [
            (
                "encode_response",
                encode_response(&res).expect("エンコードは成功するはず (実装バグ)"),
            ),
            (
                "Response::encode",
                res.encode().expect("エンコードは成功するはず (実装バグ)"),
            ),
        ] {
            assert!(
                encoded
                    .windows(header_line.len())
                    .any(|window| window == header_line.as_bytes()),
                "{label} TE={te_value:?}: Transfer-Encoding のヘッダー値が保持されるはず (実装バグ)"
            );
            assert!(
                encoded.ends_with(b"5\r\nhello\r\n0\r\n\r\n"),
                "{label} TE={te_value:?}: chunked フレーミングで出力するはず (実装バグ)"
            );
        }

        for (label, headers) in [
            (
                "encode_response_headers",
                encode_response_headers(&res).expect("エンコードは成功するはず (実装バグ)"),
            ),
            (
                "Response::encode_headers",
                res.encode_headers()
                    .expect("エンコードは成功するはず (実装バグ)"),
            ),
        ] {
            assert!(
                headers
                    .windows(header_line.len())
                    .any(|window| window == header_line.as_bytes()),
                "{label} TE={te_value:?}: Transfer-Encoding のヘッダー値が保持されるはず (実装バグ)"
            );
        }
    }
}

/// レスポンスの gzip, chunked は chunked フレーミングで出力する
#[test]
fn test_encode_response_gzip_chunked_uses_chunked_framing() {
    let res = Response::new(200, "OK")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(
            HeaderName::from_static(b"Transfer-Encoding"),
            "gzip, chunked",
        )
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .body(b"hello".to_vec());

    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.ends_with(b"5\r\nhello\r\n0\r\n\r\n"),
        "gzip, chunked は chunked フレーミングで出力するはず: {:?}",
        core::str::from_utf8(&encoded)
    );

    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(&encoded)
        .expect("デコードは成功するはず (実装バグ)");
    let decoded = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("デコードは成功するはず (実装バグ)");
    assert_eq!(
        decoded.get_header("Transfer-Encoding"),
        Some("gzip, chunked")
    );
    assert_eq!(decoded.body_bytes(), Some(&b"hello"[..]));
}
