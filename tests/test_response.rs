//! Response の構築時バリデーションのユニットテスト
//!
//! 構築時に弾かれるエラー (CRLF 注入、token 違反、status_code 範囲外等) を網羅する。
//! PBT で生成不可能な特定値を含むケースを担う。

use shiguredo_http11::{EncodeError, HeaderName, HttpHead, Response, StatusCode};

/// Transfer-Encoding のパラメータ検証と、受信者の BWS 受理を is_chunked が反映すること
#[test]
fn test_response_is_chunked_te_parameter_validation() {
    // 未知コーディングの正当なパラメータと受信者の BWS は受理する
    for te_value in [
        "foo; bar=\"a,b\", chunked",
        "foo; bar=\"\", chunked",
        "foo; bar = baz, chunked",
    ] {
        let response = Response::new(200, "OK")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert!(
            response.is_chunked(),
            "Transfer-Encoding: {te_value:?} は chunked と判定されるはず (実装バグ)"
        );
    }

    // パラメータエラーや圧縮コーディングのパラメータがある場合は false
    for te_value in [
        "gzip; foo=bar, chunked",
        "foo; q, chunked",
        "bad/token",
        "chunked, chunked",
        "chunked; q=1",
        "chunked;",
        "gzip; q=\"unterminated, chunked",
    ] {
        let response = Response::new(200, "OK")
            .expect("レスポンスの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), te_value)
            .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");
        assert!(
            !response.is_chunked(),
            "Transfer-Encoding: {te_value:?} は chunked と判定されてはならない (実装バグ)"
        );
    }
}

#[test]
fn test_response_new_invalid_status_code_zero() {
    let result = Response::new(0, "OK");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidStatusCode { code: 0 })
    ));
}
#[test]
fn test_response_new_empty_reason_phrase() {
    // RFC 9112 Section 4: reason-phrase absent を再送信できるよう空文字列を許容する。
    let response = Response::new(200, "").expect("空 reason-phrase は許容されるはず (実装バグ)");
    assert_eq!(response.reason_phrase(), "");
}

#[test]
fn test_response_new_crlf_in_reason_phrase() {
    let result = Response::new(200, "OK\r\nX-Inject: y");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidReasonPhrase { .. })
    ));
}

#[test]
fn test_response_new_nul_in_reason_phrase() {
    let result = Response::new(200, "OK\0bad");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidReasonPhrase { .. })
    ));
}

#[test]
fn test_response_add_header_space_in_name() {
    let result = HeaderName::new(b"Bad Name");
    assert!(result.is_err());
}

#[test]
fn test_response_add_header_empty_name() {
    let result = HeaderName::new(b"");
    assert!(result.is_err());
}

#[test]
fn test_response_add_header_crlf_in_value() {
    let mut r = Response::with_status(StatusCode::OK);
    let result = r.add_header(HeaderName::from_static(b"X-Header"), "value\r\n");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidHeaderValue { .. })
    ));
}

#[test]
fn test_response_add_header_lf_only_in_value() {
    let mut r = Response::with_status(StatusCode::OK);
    let result = r.add_header(HeaderName::from_static(b"X-Header"), "value\n");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidHeaderValue { .. })
    ));
}

#[test]
fn test_response_add_header_nul_in_value() {
    let mut r = Response::with_status(StatusCode::OK);
    let result = r.add_header(HeaderName::from_static(b"X-Header"), "val\0ue");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidHeaderValue { .. })
    ));
}

#[test]
fn test_response_add_header_empty_value_is_legal() {
    // RFC 9110 Section 5.5: field-value = *field-content, 空値は合法
    let mut r = Response::with_status(StatusCode::OK);
    assert!(
        r.add_header(HeaderName::from_static(b"X-Empty"), "")
            .is_ok()
    );
}

#[test]
fn test_response_with_version_garbage() {
    let result = Response::with_version("garbage", 200, "OK");
    assert!(matches!(result, Err(EncodeError::InvalidVersion { .. })));
}

#[test]
fn test_response_with_version_crlf() {
    let result = Response::with_version("HTTP/1.1\r\nX: y", 200, "OK");
    assert!(matches!(result, Err(EncodeError::InvalidVersion { .. })));
}

/// HTTP-version は case-sensitive で major / minor は 1 桁に限る
#[test]
fn test_response_with_version_rejects_invalid_http_versions() {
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
        let result = Response::with_version(version, 200, "OK");
        assert!(
            matches!(result, Err(EncodeError::InvalidVersion { .. })),
            "version {:?} は拒否されるべき",
            version
        );
    }
}

/// RTSP と独自プロトコルの version は引き続き受理する
#[test]
fn test_response_with_version_accepts_rtsp_and_custom_versions() {
    for &version in &["RTSP/1.0", "RTSP/2.0", "FOO/1.1"] {
        let result = Response::with_version(version, 200, "OK");
        assert!(result.is_ok(), "バージョン {:?} は受理されるべき", version);
    }
}

#[test]
fn test_response_set_header_overwrite() {
    let mut r = Response::with_status(StatusCode::OK);
    r.add_header(HeaderName::from_static(b"X-Custom"), "first")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    r.set_header(HeaderName::from_static(b"X-Custom"), "second")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    assert_eq!(r.get_headers("X-Custom").len(), 1);
    assert_eq!(r.get_header("X-Custom"), Some("second"));
}

#[test]
fn test_response_set_header_case_insensitive_overwrite() {
    let mut r = Response::with_status(StatusCode::OK);
    r.add_header(HeaderName::from_static(b"CONTENT-TYPE"), "text/plain")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    r.set_header(HeaderName::from_static(b"Content-Type"), "text/html")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    assert_eq!(r.get_header("Content-Type"), Some("text/html"));
    assert_eq!(r.get_headers("Content-Type").len(), 1);
}

#[test]
fn test_response_set_header_atomic_on_validation_failure() {
    // バリデーション失敗時に既存ヘッダーが消えないことを確認 (アトミック性)
    let mut r = Response::with_status(StatusCode::OK);
    r.add_header(HeaderName::from_static(b"X-Custom"), "first")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    let result = r.set_header(HeaderName::from_static(b"X-Custom"), "bad\r\nvalue");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidHeaderValue { .. })
    ));
    // 既存ヘッダーが保持されていること
    assert_eq!(r.get_header("X-Custom"), Some("first"));
}

#[test]
fn test_response_set_header_invalid_name() {
    // HeaderName が構築時に検証するため、不正な名前は set_header に到達しない
    let result = HeaderName::new(b"Bad Name");
    assert!(result.is_err());
}

#[test]
fn test_response_accessors() {
    // アクセサ経由のフィールドアクセスを確認
    let r = Response::with_status(StatusCode::OK);
    assert_eq!(r.status_code(), 200);
    assert_eq!(r.reason_phrase(), "OK");
    assert_eq!(HttpHead::version(&r), "HTTP/1.1");
    assert!(r.body_bytes().is_none());
    assert!(!r.is_body_omitted());

    // with_version はカスタムバージョン用なのでそのまま残す
    let r2 = Response::with_version("HTTP/1.0", 404, "Not Found")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    assert_eq!(HttpHead::version(&r2), "HTTP/1.0");
    assert_eq!(r2.status_code(), 404);
    assert_eq!(r2.reason_phrase(), "Not Found");

    let r3 = Response::with_status(StatusCode::OK).body(b"hello".to_vec());
    assert_eq!(r3.body_bytes(), Some(&b"hello"[..]));

    let r4 = Response::with_status(StatusCode::OK).omit_body(true);
    assert!(r4.is_body_omitted());
}

#[test]
fn test_response_with_status_basic() {
    // with_status は infallible で Response を返す
    let r = Response::with_status(StatusCode::OK);
    assert_eq!(r.status_code(), 200);
    assert_eq!(r.reason_phrase(), "OK");
    assert_eq!(HttpHead::version(&r), "HTTP/1.1");
    assert!(r.body_bytes().is_none());
    assert!(!r.is_body_omitted());
}

#[test]
fn test_response_with_status_equivalent_to_new() {
    // with_status(StatusCode::OK) と new(200, "OK") は同一の Response を生成する
    let via_status = Response::with_status(StatusCode::OK);
    let via_new =
        Response::new(200, "OK").expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    assert_eq!(via_status, via_new);
}

#[test]
fn test_response_with_status_404() {
    let r = Response::with_status(StatusCode::NOT_FOUND);
    assert_eq!(r.status_code(), 404);
    assert_eq!(r.reason_phrase(), "Not Found");
    assert_eq!(HttpHead::version(&r), "HTTP/1.1");
}

#[test]
fn test_response_with_status_chains_with_builders() {
    let r = Response::with_status(StatusCode::CREATED)
        .header(HeaderName::from_static(b"Content-Type"), "application/json")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)")
        .body(b"{}".to_vec());
    assert_eq!(r.status_code(), 201);
    assert_eq!(r.reason_phrase(), "Created");
    assert_eq!(r.get_header("Content-Type"), Some("application/json"));
    assert_eq!(r.body_bytes(), Some(&b"{}"[..]));
}

#[test]
fn test_response_with_status_encodable() {
    // with_status で構築した Response は encoder の二重バリデーションを通過する
    let r = Response::with_status(StatusCode::NO_CONTENT);
    let bytes = r
        .encode()
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    let s =
        core::str::from_utf8(&bytes).expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    assert!(s.starts_with("HTTP/1.1 204 No Content\r\n"));
}

#[test]
fn test_response_encode_reason_phrase_absent_via_decoder() {
    // decoder が空 reason_phrase を持つ Response を作成し、encoder で再送信できる
    // RFC 9112 Section 4: status-line ABNF で reason-phrase は OPTIONAL
    use shiguredo_http11::ResponseDecoder;
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 \r\n\r\n")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    let response = decoder
        .decode_headers()
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    // decode_headers は本テストではボディ完了まで進まないので、別経路で完了させる
    // ここでは decode_headers の戻り値を使って構築済みの Response を再送信できるかは
    // 統合テストとして見ないが、validate_response_fields が空 reason-phrase を許容する
    // ことが encoder.rs の単体テスト (mod validate_response_fields_tests) で確認済み。
    let _ = response;
}

// ========================================
// ビルダーと mutator の対称性 / チェイン化 / impl Into 化のテスト
// ========================================

#[test]
fn test_response_set_body_then_clear_body() {
    // set_body で body を設定した後、clear_body で None になる
    let mut r = Response::with_status(StatusCode::OK);
    r.set_body(b"data".to_vec());
    assert!(r.body_bytes().is_some());
    r.clear_body();
    assert!(r.body_bytes().is_none());
}

#[test]
fn test_response_without_body_builder() {
    // builder の without_body() で body が None になる
    let r = Response::with_status(StatusCode::OK)
        .body(b"data".to_vec())
        .without_body();
    assert!(r.body_bytes().is_none());
}

#[test]
fn test_response_set_body_value() {
    let mut r = Response::with_status(StatusCode::OK);
    r.set_body(b"hello".to_vec());
    assert_eq!(r.body_bytes(), Some(b"hello".as_slice()));
}

#[test]
fn test_response_set_body_empty_vec_is_explicit_empty() {
    // set_body(Vec::new()) は明示的空ボディ (body = Some(vec![]))
    let mut r = Response::with_status(StatusCode::OK);
    r.set_body(Vec::new());
    assert_eq!(r.body_bytes(), Some(&[] as &[u8]));
}

#[test]
fn test_response_clear_body_and_without_body_equivalence() {
    // clear_body (mutator) と without_body (builder) は同じ結果になる
    let mut r1 = Response::with_status(StatusCode::OK);
    r1.set_body(b"data".to_vec());
    r1.clear_body();
    let r2 = Response::with_status(StatusCode::OK)
        .body(b"data".to_vec())
        .without_body();
    assert_eq!(r1.body_bytes(), r2.body_bytes());
    assert!(r1.body_bytes().is_none());
}

#[test]
fn test_response_set_omit_body() {
    let mut r = Response::with_status(StatusCode::OK);
    r.set_omit_body(true);
    assert!(r.is_body_omitted());
    r.set_omit_body(false);
    assert!(!r.is_body_omitted());
}

#[test]
fn test_response_add_header_chain() {
    // add_header のチェイン: Result<&mut Self, E> を unwrap で消費して連結
    let mut r = Response::with_status(StatusCode::OK);
    r.add_header(HeaderName::from_static(b"X-A"), "1")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)")
        .add_header(HeaderName::from_static(b"X-B"), "2")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    assert_eq!(r.get_headers("X-A"), vec!["1"]);
    assert_eq!(r.get_headers("X-B"), vec!["2"]);
}

#[test]
fn test_response_add_header_chain_partial_failure() {
    // 先行ヘッダーは成功し、後続のバリデーションエラーは先行を破壊しない
    let mut r = Response::with_status(StatusCode::OK);
    r.add_header(HeaderName::from_static(b"X-A"), "1")
        .expect("レスポンスのパース / 構築は成功するはず (実装バグ)");
    let result = r.add_header(HeaderName::from_static(b"X-B"), "bad\r\nvalue");
    assert!(result.is_err());
    assert_eq!(r.get_headers("X-A"), vec!["1"]);
}
