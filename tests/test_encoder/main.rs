//! エンコーダーのユニットテスト
//!
//! PBT でカバーできないエラーパス・境界値・エッジケースのみ記載する。
//! CONNECT リクエストのテストは `connect`、Transfer-Encoding の version 制約のテストは
//! `transfer_encoding` サブモジュールに分割している。

use shiguredo_http11::{
    EncodeError, HeaderName, Method, Request, RequestDecoder, Response, ResponseDecoder,
    StatusCode, encode_chunk, encode_chunks, encode_request, encode_request_headers,
    encode_response, encode_response_headers,
};

mod connect;
mod transfer_encoding;

// ========================================
// encode_request のバリデーションエラーテスト
// ========================================

#[test]
fn test_encode_request_invalid_version() {
    // 空文字列は構築時に拒否
    let result = Request::with_version(Method::GET, "/", "");
    assert!(matches!(result, Err(EncodeError::InvalidVersion { .. })));

    // スペースを含むバージョンは構築時に拒否 (SP は HTTP-version の構文に含まれない)
    let result = Request::with_version(Method::GET, "/", "HTTP /1.1");
    assert!(matches!(result, Err(EncodeError::InvalidVersion { .. })));

    // 制御文字を含むバージョンは構築時に拒否
    let result = Request::with_version(Method::GET, "/", "HTTP\x00/1.1");
    assert!(matches!(result, Err(EncodeError::InvalidVersion { .. })));
}

#[test]
fn test_encode_response_invalid_version() {
    // 空文字列は構築時に拒否
    let result = Response::with_version("", 200, "OK");
    assert!(matches!(result, Err(EncodeError::InvalidVersion { .. })));

    // スペースを含むバージョンは構築時に拒否
    let result = Response::with_version("HTTP /1.1", 200, "OK");
    assert!(matches!(result, Err(EncodeError::InvalidVersion { .. })));

    // 制御文字を含むバージョンは構築時に拒否
    let result = Response::with_version("HTTP\x01/1.1", 200, "OK");
    assert!(matches!(result, Err(EncodeError::InvalidVersion { .. })));
}

/// RTSP と独自プロトコルの version はレスポンスのエンコードでも受理する
#[test]
fn test_encode_response_accepts_rtsp_and_custom_versions() {
    for &version in &["RTSP/1.0", "RTSP/2.0", "FOO/1.1"] {
        let res = Response::with_version(version, 200, "OK")
            .expect("レスポンスの構築は成功するはず (実装バグ)");
        assert!(
            encode_response(&res).is_ok(),
            "encode_response は version {:?} を受理するはず",
            version
        );
        assert!(
            encode_response_headers(&res).is_ok(),
            "encode_response_headers は version {:?} を受理するはず",
            version
        );
    }
}

#[test]
fn test_encode_response_invalid_status_code() {
    // 100 未満のステータスコードは構築時に拒否
    let result = Response::with_version("HTTP/1.1", 99, "Invalid");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidStatusCode { code: 99 })
    ));

    // 600 以上のステータスコードは構築時に拒否
    let result = Response::with_version("HTTP/1.1", 600, "Invalid");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidStatusCode { code: 600 })
    ));

    // 0 も構築時に拒否
    let result = Response::with_version("HTTP/1.1", 0, "Invalid");
    assert!(matches!(
        result,
        Err(EncodeError::InvalidStatusCode { code: 0 })
    ));
}

// ========================================
// encode_request のエッジケーステスト
// ========================================

#[test]
fn test_encode_request_with_existing_content_length() {
    // Content-Length が既に設定されている場合は追加しない
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    // Content-Length が 1 回だけ出現
    let count = encoded_str.matches("Content-Length").count();
    assert_eq!(count, 1);
}

// body == None と body == Some(vec![]) の挙動差分

#[test]
fn test_encode_post_with_explicit_empty_body_emits_content_length_zero() {
    // POST + body=Some(vec![]) なら Content-Length: 0 を自動付与する
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(Vec::new());
    let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    assert!(
        encoded_str.contains("Content-Length: 0\r\n"),
        "expected Content-Length: 0, got: {encoded_str}"
    );
}

#[test]
fn test_encode_post_without_body_emits_no_content_length() {
    // POST + body=None なら Content-Length は自動付与しない
    // (RFC 9110 8.6 はメソッド意味論で content が想定されるかは呼び出し側の判断とする)
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    assert!(req.body_bytes().is_none());
    let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    assert!(
        !encoded_str.contains("Content-Length"),
        "expected no Content-Length, got: {encoded_str}"
    );
}

#[test]
fn test_encode_get_without_body_emits_no_content_length() {
    // GET + body=None (デフォルト) は Content-Length を自動付与しない
    let req = Request::new(Method::GET, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    assert!(
        !encoded_str.contains("Content-Length"),
        "expected no Content-Length, got: {encoded_str}"
    );
}

// ========================================
// encode_response のエッジケーステスト
// ========================================

#[test]
fn test_encode_response_no_content_length_with_transfer_encoding() {
    // Transfer-Encoding がある場合は Content-Length を追加しない
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    assert!(!encoded_str.contains("Content-Length"));
}

// ========================================
// encode_chunk のテスト
// ========================================

#[test]
fn test_encode_chunk_empty() {
    // 空データは終端チャンク
    let encoded = encode_chunk(&[]);
    assert_eq!(encoded, b"0\r\n\r\n");
}

// ========================================
// encode_chunks のテスト
// ========================================

#[test]
fn test_encode_chunks_empty_list() {
    // 空リストでも終端チャンクは出力
    let encoded = encode_chunks(&[]);
    assert_eq!(encoded, b"0\r\n\r\n");
}

#[test]
fn test_encode_chunks_various_sizes() {
    let chunks: Vec<&[u8]> = vec![b"a", b"bb", b"ccc", b"dddd"];
    let encoded = encode_chunks(&chunks);
    let encoded_str = String::from_utf8_lossy(&encoded);

    assert!(encoded_str.contains("1\r\na\r\n"));
    assert!(encoded_str.contains("2\r\nbb\r\n"));
    assert!(encoded_str.contains("3\r\nccc\r\n"));
    assert!(encoded_str.contains("4\r\ndddd\r\n"));
    assert!(encoded_str.ends_with("0\r\n\r\n"));
}

// ========================================
// encode_request_headers / encode_response_headers のテスト
// ========================================

#[test]
fn test_encode_request_headers_ignores_body() {
    let req = Request::with_version(Method::POST, "/", "HTTP/1.0")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello world".to_vec());
    let encoded = encode_request_headers(&req).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    // ボディは含まれない
    assert!(!encoded_str.contains("hello world"));
    // Content-Length も自動追加されない
    assert!(!encoded_str.contains("Content-Length"));
}

#[test]
fn test_encode_response_headers_ignores_body() {
    let res = Response::with_status(StatusCode::OK).body(b"hello world".to_vec());
    let encoded = encode_response_headers(&res).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    // ボディは含まれない
    assert!(!encoded_str.contains("hello world"));
}

/// encode_response_headers / Response::encode_headers は 200 body=None で Content-Length を自動付与しない
#[test]
fn test_encode_response_headers_body_none_does_not_add_content_length() {
    // encode_response_headers は Content-Length を自動付与しない点が
    // encode_response の body=None 自動 Content-Length: 0 付与と異なる
    let res = Response::with_status(StatusCode::OK);
    for (label, encoded) in [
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
        let encoded_str = String::from_utf8_lossy(&encoded);
        assert!(
            !encoded_str.contains("Content-Length"),
            "{label}: body=None 200 で Content-Length を自動付与しないはず: {encoded_str}"
        );
        assert!(
            encoded_str.ends_with("\r\n\r\n"),
            "{label}: ヘッダー終端で終わるはず: {encoded_str}"
        );
    }
}

/// encode_request_headers で Content-Length が 1*DIGIT でない場合はエラー
#[test]
fn test_encode_request_headers_content_length_not_digit() {
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request_headers(&req);
    assert!(result.is_err());
}

/// encode_request_headers で Content-Length と body 長が不一致の場合はエラー
#[test]
fn test_encode_request_headers_content_length_mismatch() {
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "999")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_request_headers(&req);
    assert!(result.is_err());
}

/// encode_response_headers で Content-Length が 1*DIGIT でない場合はエラー
#[test]
fn test_encode_response_headers_content_length_not_digit() {
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_response_headers(&res);
    assert!(result.is_err());
}

/// encode_response_headers で Content-Length と body 長が不一致の場合はエラー
#[test]
fn test_encode_response_headers_content_length_mismatch() {
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "999")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_response_headers(&res);
    assert!(result.is_err());
}

/// encode_response_headers で omit_body(true) + Content-Length + body なしは許可
///
/// HEAD レスポンスやプロキシのヘッダー先行送信で、ボディを保持せずに
/// Content-Length だけを転送するケース (encode_response 側と同じ条件)。
#[test]
fn test_encode_response_headers_omit_body_with_content_length() {
    let mut res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "999")
        .expect("エンコードは成功するはず (実装バグ)");
    res.set_omit_body(true);
    let encoded = encode_response_headers(&res).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);
    assert!(encoded_str.contains("Content-Length: 999"));
    assert!(encoded_str.contains("HTTP/1.1 200 OK"));
}

/// encode_response_headers で omit_body(true) でもボディが空でなければ検証は通す
#[test]
fn test_encode_response_headers_omit_body_with_body_mismatch() {
    let mut res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "999")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    res.set_omit_body(true);
    // body が空でないため不一致は検出される (encode_response 側と同じ条件)
    let result = encode_response_headers(&res);
    assert!(result.is_err());
}

// ========================================
// 正常ケース: Transfer-Encoding のみ、または Content-Length のみは許可
// ========================================

#[test]
fn test_encode_request_te_only_ok() {
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

#[test]
fn test_encode_request_cl_only_ok() {
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "100")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(vec![0u8; 100]);
    let result = encode_request(&req);
    assert!(result.is_ok());
}

#[test]
fn test_encode_response_te_only_ok() {
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_response(&res);
    assert!(result.is_ok());
}

#[test]
fn test_encode_response_cl_only_ok() {
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "100")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(vec![0u8; 100]);
    let result = encode_response(&res);
    assert!(result.is_ok());
}

// ========================================
// 205 Reset Content の正常ケーステスト
// ========================================

#[test]
fn test_encode_response_205_empty_body_ok() {
    let res = Response::with_status(StatusCode::RESET_CONTENT);
    let result = encode_response(&res);
    assert!(result.is_ok());
}

/// 205 body=None + omit_body(true) では Content-Length を自動付与しない
#[test]
fn test_encode_response_205_body_none_omit_body_does_not_add_content_length() {
    // 205 は RFC 9110 Section 15.3.6 の content 禁止と既存の Content-Length 0 制限に従うが、
    // omit_body(true) かつ body=None の場合は Content-Length の自動付与を抑止する
    let res = Response::with_status(StatusCode::RESET_CONTENT).omit_body(true);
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
        let encoded_str = String::from_utf8_lossy(&encoded);
        assert!(
            !encoded_str.contains("Content-Length"),
            "{label}: 205 body=None + omit_body(true) で Content-Length を自動付与しないはず: {encoded_str}"
        );
        assert!(
            encoded_str.ends_with("\r\n\r\n"),
            "{label}: ヘッダー終端で終わるはず: {encoded_str}"
        );
    }
}

#[test]
fn test_encode_response_205_with_cl_zero_ok() {
    // 205 で Content-Length: 0 は許可
    let res = Response::with_status(StatusCode::RESET_CONTENT)
        .header(HeaderName::from_static(b"Content-Length"), "0")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_response(&res);
    assert!(result.is_ok());
}

// ========================================
// 205 Content-Length の OWS 厳格化
// ========================================
// RFC 9110 Section 5.6.3 の OWS は `*( SP / HTAB )` のみ。
// 旧実装は `str::trim()` を使っており NBSP (U+00A0) 等の Unicode 空白も除去していた。
// 防御層の一貫性のため `trim_ows` に統一し、encode_response / encode_response_headers
// の両経路で同じ判定を行う。

#[test]
fn test_encode_response_205_with_cl_nbsp_zero_error() {
    // Content-Length: \u{00A0}0 (NBSP 前置) は trim_ows で除去されないため非 "0"
    let res = Response::with_status(StatusCode::RESET_CONTENT)
        .header(HeaderName::from_static(b"Content-Length"), "\u{00A0}0")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_response(&res);
    assert!(matches!(
        result,
        Err(EncodeError::ForbiddenContentLength { status_code: 205 })
    ));
}

#[test]
fn test_encode_response_headers_205_with_cl_nbsp_zero_error() {
    // encode_response_headers 経路でも同様に reject されること
    let res = Response::with_status(StatusCode::RESET_CONTENT)
        .header(HeaderName::from_static(b"Content-Length"), "\u{00A0}0")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_response_headers(&res);
    assert!(matches!(
        result,
        Err(EncodeError::ForbiddenContentLength { status_code: 205 })
    ));
}

#[test]
fn test_encode_response_205_with_cl_htab_zero_ok() {
    // HTAB 前置は OWS として正しく除去される (リグレッション防止)
    let res = Response::with_status(StatusCode::RESET_CONTENT)
        .header(HeaderName::from_static(b"Content-Length"), "\t0")
        .expect("エンコードは成功するはず (実装バグ)");
    assert!(encode_response(&res).is_ok());
    assert!(encode_response_headers(&res).is_ok());
}

#[test]
fn test_encode_response_205_with_cl_sp_zero_ok() {
    // SP 前置 / 後置は OWS として正しく除去される (リグレッション防止)
    let res = Response::with_status(StatusCode::RESET_CONTENT)
        .header(HeaderName::from_static(b"Content-Length"), " 0 ")
        .expect("エンコードは成功するはず (実装バグ)");
    assert!(encode_response(&res).is_ok());
    assert!(encode_response_headers(&res).is_ok());
}

// ========================================
// Host ヘッダーバリデーションテスト
// ========================================

#[test]
fn test_encode_request_invalid_host_error() {
    // 不正な Host ヘッダー値はエラー
    let req = Request::new(Method::GET, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "exam ple.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(result, Err(EncodeError::InvalidHostHeader { .. })));
}

#[test]
fn test_encode_request_host_authority_mismatch_error() {
    // Host と URI authority の不一致はエラー
    let req = Request::new(Method::GET, "http://example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "other.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::HostAuthorityMismatch { .. })
    ));
}

#[test]
fn test_encode_request_host_authority_match_ok() {
    // Host と URI authority の一致は OK
    let req = Request::new(Method::GET, "http://example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

#[test]
fn test_encode_request_origin_form_query_containing_scheme_separator_ok() {
    // origin-form の query に "://" を含んでも absolute-form と誤判定しない
    let req = Request::new(Method::GET, "/path?next=https://example.org/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.starts_with(b"GET /path?next=https://example.org/ HTTP/1.1\r\n"),
        "request-target が origin-form として出力されていない: {:?}",
        String::from_utf8_lossy(&encoded)
    );
}

#[test]
fn test_encode_request_origin_form_path_containing_scheme_separator_ok() {
    // origin-form の path に "://" を含んでも absolute-form と誤判定しない
    let req = Request::new(Method::GET, "/path/https://example.org/next")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.starts_with(b"GET /path/https://example.org/next HTTP/1.1\r\n"),
        "request-target が origin-form として出力されていない: {:?}",
        String::from_utf8_lossy(&encoded)
    );
}

#[test]
fn test_encode_request_absolute_form_query_containing_scheme_separator_ok() {
    // absolute-form の query に "://" を含む場合も Host と authority が一致すれば受理する
    let req = Request::new(
        Method::GET,
        "http://example.com/path?next=https://example.org/",
    )
    .expect("エンコードは成功するはず (実装バグ)")
    .header(HeaderName::from_static(b"Host"), "example.com")
    .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(
        result.is_ok(),
        "absolute-form の query に :// を含むリクエストが受理されない: {:?}",
        result
    );
}

#[test]
fn test_encode_request_empty_host_ok() {
    // 空の Host ヘッダーは許可 (RFC 9112 Section 3.2)
    let req = Request::new(Method::GET, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

// ========================================
// CRLF/NUL インジェクション拒否テスト
// ========================================

#[test]
fn test_encode_request_crlf_in_method() {
    // 不正な method は Method::new で拒否される
    for &method in &["GET\r\nEvil: header", "POST\r\n", "GET\nEvil", "GET\rEvil"] {
        let result = Method::new(method.as_bytes());
        assert!(
            result.is_err(),
            "CRLF in method should be rejected: {:?}",
            method
        );
    }
}

#[test]
fn test_encode_request_crlf_in_uri() {
    // 不正な URI は構築時に拒否される
    for &uri in &["/path\r\nEvil: header", "/\r\n", "/test\nEvil"] {
        let result = Request::new(Method::GET, uri);
        assert!(
            matches!(result, Err(EncodeError::InvalidRequestTarget { .. })),
            "CRLF in URI should be rejected at construction: {:?}",
            uri
        );
    }
}

#[test]
fn test_encode_request_crlf_in_header_name() {
    // 不正なヘッダー名は HeaderName::new で拒否される
    for &name in &["Evil\r\nHeader", "Evil\nHeader", "Evil\rHeader"] {
        let result = HeaderName::new(name.as_bytes());
        assert!(
            result.is_err(),
            "CRLF in header name should be rejected: {:?}",
            name
        );
    }
}

#[test]
fn test_encode_request_crlf_in_header_value() {
    // 不正なヘッダー値は構築時に拒否される
    for &value in &["evil\r\nEvil: injected", "evil\ninjected", "evil\rinjected"] {
        let req = Request::new(Method::GET, "/")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)");
        let result = req.header(HeaderName::from_static(b"X-Test"), value);
        assert!(
            matches!(result, Err(EncodeError::InvalidHeaderValue { .. })),
            "CRLF in header value should be rejected at construction: {:?}",
            value
        );
    }
}

#[test]
fn test_encode_request_nul_in_header_value() {
    // NUL を含むヘッダー値は構築時に拒否される
    let req = Request::new(Method::GET, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = req.header(HeaderName::from_static(b"X-Test"), "evil\0value");
    assert!(
        matches!(result, Err(EncodeError::InvalidHeaderValue { .. })),
        "NUL in header value should be rejected at construction"
    );
}

#[test]
fn test_encode_response_crlf_in_reason_phrase() {
    // 不正な reason_phrase は構築時に拒否される
    for phrase in &["OK\r\nEvil: header", "OK\n", "OK\r"] {
        let result = Response::new(200, *phrase);
        assert!(
            matches!(result, Err(EncodeError::InvalidReasonPhrase { .. })),
            "CRLF in reason-phrase should be rejected at construction: {:?}",
            phrase
        );
    }
}

#[test]
fn test_encode_response_crlf_in_header_name() {
    // 不正なヘッダー名は HeaderName::new で拒否される
    for &name in &["Evil\r\nHeader", "Evil\nHeader"] {
        let result = HeaderName::new(name.as_bytes());
        assert!(
            result.is_err(),
            "CRLF in response header name should be rejected: {:?}",
            name
        );
    }
}

#[test]
fn test_encode_response_crlf_in_header_value() {
    // 不正なヘッダー値は構築時に拒否される
    for &value in &["evil\r\nEvil: injected", "evil\ninjected"] {
        let res = Response::with_status(StatusCode::OK);
        let result = res.header(HeaderName::from_static(b"X-Test"), value);
        assert!(
            matches!(result, Err(EncodeError::InvalidHeaderValue { .. })),
            "CRLF in response header value should be rejected at construction: {:?}",
            value
        );
    }
}

// ========================================
// userinfo テスト (RFC 9110 Section 4.2.4)
// ========================================

#[test]
fn test_encode_request_http_userinfo_rejected() {
    // RFC 9110 Section 4.2.4: http URI の userinfo は MUST NOT
    let req = Request::new(Method::GET, "http://user:pass@example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::UserinfoInHttpUri { .. })
    ));
}

#[test]
fn test_encode_request_https_userinfo_rejected() {
    // RFC 9110 Section 4.2.4: https URI の userinfo は MUST NOT
    let req = Request::new(Method::GET, "https://user@example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::UserinfoInHttpUri { .. })
    ));
}

#[test]
fn test_encode_request_http_userinfo_with_port_rejected() {
    let req = Request::new(Method::GET, "http://user@example.com:8080/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com:8080")
        .expect("エンコードは成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::UserinfoInHttpUri { .. })
    ));
}

#[test]
fn test_encode_request_non_http_scheme_userinfo_allowed() {
    // http/https 以外のスキームでは userinfo は許可
    let req = Request::new(Method::GET, "ftp://user@example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    assert!(encode_request(&req).is_ok());
}

// ========================================
// Content-Length と body.len() の整合性検証テスト
// ========================================

#[test]
fn test_encode_response_content_length_mismatch() {
    // Content-Length と body.len() が不一致 → ContentLengthMismatch エラー
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "10")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_response(&res);
    assert!(matches!(
        result,
        Err(EncodeError::ContentLengthMismatch {
            header_value: 10,
            body_length: 5,
        })
    ));
}

#[test]
fn test_encode_request_content_length_mismatch() {
    // Content-Length と body.len() が不一致 → ContentLengthMismatch エラー
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "10")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::ContentLengthMismatch {
            header_value: 10,
            body_length: 5,
        })
    ));
}

#[test]
fn test_encode_response_omit_body_without_content_length_does_not_add_header() {
    // omit_body: true かつ body が空の場合、自動で Content-Length を追加しない
    // エンコーダーはリクエストメソッドを持たないため、CONNECT 2xx 相当の
    // Response::with_status(StatusCode::OK).omit_body(true) の経路も本テストでカバーする。
    // ResponseDecoder は CONNECT 2xx を BodyKind::Tunnel にし decode() がエラーになるため、
    // デコード済みの CONNECT 2xx Response を公開 API から再エンコードするテストは作れない。
    let res = Response::with_status(StatusCode::OK).omit_body(true);
    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);
    assert!(!encoded_str.contains("Content-Length"));
}

/// Content-Length 付き HEAD 応答のデコード再エンコード
#[test]
fn test_encode_response_head_with_content_length_requires_omit_body() {
    // HEAD 応答の Content-Length は GET 相当の表現長 (RFC 9110 Section 8.6)。
    // デコーダーは HEAD 応答のボディを受信しないため Response.body は None になる。
    let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n";
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("HEAD");
    decoder
        .feed(raw)
        .expect("デコードは成功するはず (実装バグ)");
    let res = decoder
        .decode()
        .expect("デコードは成功するはず (実装バグ)")
        .expect("レスポンスが完了しているはず (実装バグ)");
    assert!(
        res.body_bytes().is_none(),
        "HEAD 応答の body は None のはず"
    );
    assert_eq!(res.get_header("Content-Length"), Some("100"));

    // omit_body(true) で再エンコードすると表現長 100 を保持し、ボディを出力しない
    let res_omitted = res.clone().omit_body(true);
    let encoded = res_omitted
        .encode()
        .expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);
    assert!(encoded_str.contains("Content-Length: 100\r\n"));
    assert!(encoded.ends_with(b"\r\n\r\n"));

    // omit_body(false) のまま再エンコードすると body=None の長さ 0 と Content-Length 100 の
    // 一致検証で ContentLengthMismatch になる
    let result = encode_response(&res);
    assert!(
        matches!(
            result,
            Err(EncodeError::ContentLengthMismatch {
                header_value: 100,
                body_length: 0,
            })
        ),
        "HEAD 応答を omit_body なしで再エンコードすると ContentLengthMismatch になるはず: {result:?}"
    );
}

#[test]
fn test_encode_response_omit_body_allows_content_length_without_body() {
    // HEAD レスポンス相当: body を送信しないが Content-Length で表現長を返す
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "100")
        .expect("エンコードは成功するはず (実装バグ)")
        .omit_body(true);
    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    assert!(encoded_str.contains("Content-Length: 100\r\n"));
    assert!(encoded_str.ends_with("\r\n\r\n"));
}

#[test]
fn test_encode_response_omit_body_does_not_encode_body() {
    // omit_body: true の場合、status がボディ許可でも実ボディは送信しない
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec())
        .omit_body(true);
    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    let encoded_str = String::from_utf8_lossy(&encoded);

    assert!(encoded_str.contains("Content-Length: 5\r\n"));
    assert!(encoded_str.ends_with("\r\n\r\n"));
    assert!(!encoded_str.ends_with("hello"));
}

#[test]
fn test_encode_response_omit_body_with_non_empty_body_auto_content_length() {
    // omit_body(true) でも body が非空なら body 長から Content-Length を自動付与する。
    // ボディ実体は送信しない。
    let res = Response::with_status(StatusCode::OK)
        .body(b"hello".to_vec())
        .omit_body(true);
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
        let encoded_str = String::from_utf8_lossy(&encoded);
        assert!(
            encoded_str.contains("Content-Length: 5\r\n"),
            "{label}: omit_body(true) でも非空 body 長から Content-Length を自動付与するはず: {encoded_str}"
        );
        assert!(
            encoded.ends_with(b"\r\n\r\n"),
            "{label}: ボディを出力せずヘッダー終端で終わるはず: {encoded_str}"
        );
    }
}

#[test]
fn test_encode_response_omit_body_with_non_empty_body_still_validates_content_length() {
    // omit_body: true でも body を持っている場合は Content-Length 整合性を検証する
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "10")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec())
        .omit_body(true);
    let result = encode_response(&res);
    assert!(matches!(
        result,
        Err(EncodeError::ContentLengthMismatch {
            header_value: 10,
            body_length: 5,
        })
    ));
}

#[test]
fn test_encode_response_304_content_length_representation_size_ok() {
    // RFC 9110 Section 8.6: 304 の Content-Length は表現長を示せる
    let res = Response::with_status(StatusCode::NOT_MODIFIED)
        .header(HeaderName::from_static(b"Content-Length"), "100")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_response", encode_response(&res)),
        ("encode_response_headers", encode_response_headers(&res)),
        ("Response::encode", res.encode()),
        ("Response::encode_headers", res.encode_headers()),
    ] {
        let encoded = result.expect("エンコードは成功するはず (実装バグ)");
        let encoded_str = String::from_utf8_lossy(&encoded);
        assert!(
            encoded_str.contains("Content-Length: 100\r\n"),
            "{label}: Content-Length が維持されるはず: {encoded_str:?}"
        );
        assert!(
            encoded.ends_with(b"\r\n\r\n"),
            "{label}: 304 はヘッダー終端で終わるはず: {encoded_str:?}"
        );
    }
}

/// 304 の Content-Length が 1*DIGIT 違反なら 4 経路すべてで拒否される
#[test]
fn test_encode_response_304_invalid_content_length_rejected() {
    // RFC 9110 Section 8.6: Content-Length = 1*DIGIT
    let res = Response::with_status(StatusCode::NOT_MODIFIED)
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_response", encode_response(&res)),
        ("encode_response_headers", encode_response_headers(&res)),
        ("Response::encode", res.encode()),
        ("Response::encode_headers", res.encode_headers()),
    ] {
        match result {
            Err(EncodeError::InvalidContentLengthValue { value }) => {
                assert_eq!(value, "abc", "{label}: 不正な Content-Length 値が異なる");
            }
            other => {
                panic!("{label}: InvalidContentLengthValue を期待したが {other:?} だった");
            }
        }
    }
}

/// 304 の重複 Content-Length は同じ値でも異なる値でも 4 経路すべてで拒否される
#[test]
fn test_encode_response_304_duplicate_content_length_rejected() {
    // RFC 9110 Section 8.6 / Section 5.3: 304 でも重複ヘッダー行を拒否する
    for (first, second) in [("5", "5"), ("5", "10")] {
        let res = Response::with_status(StatusCode::NOT_MODIFIED)
            .header(HeaderName::from_static(b"Content-Length"), first)
            .expect("Content-Length の設定は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Content-Length"), second)
            .expect("Content-Length の設定は成功するはず (実装バグ)");
        for (label, result) in [
            ("encode_response", encode_response(&res)),
            ("encode_response_headers", encode_response_headers(&res)),
            ("Response::encode", res.encode()),
            ("Response::encode_headers", res.encode_headers()),
        ] {
            assert!(
                matches!(result, Err(EncodeError::DuplicateContentLength)),
                "{label}: 304 の Content-Length {first} と {second} の重複は DuplicateContentLength になるはず: {result:?}"
            );
        }
    }
}

/// 304 では非空ボディと一致しない Content-Length でも一致検証を行わない
#[test]
fn test_encode_response_304_body_length_mismatch_is_not_checked() {
    // RFC 9112 Section 6.3 item 1: 304 はメッセージボディを持たない
    let res = Response::with_status(StatusCode::NOT_MODIFIED)
        .header(HeaderName::from_static(b"Content-Length"), "10")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    for (label, result) in [
        ("encode_response", encode_response(&res)),
        ("encode_response_headers", encode_response_headers(&res)),
        ("Response::encode", res.encode()),
        ("Response::encode_headers", res.encode_headers()),
    ] {
        let encoded =
            result.expect("304 はボディ長と一致しない Content-Length でも成功するはず (実装バグ)");
        let encoded_str = String::from_utf8_lossy(&encoded);
        assert!(
            encoded_str.contains("Content-Length: 10\r\n"),
            "{label}: Content-Length が維持されるはず: {encoded_str:?}"
        );
        assert!(
            encoded.ends_with(b"\r\n\r\n"),
            "{label}: 304 はボディを出力しないはず: {encoded_str:?}"
        );
        assert!(
            !encoded_str.contains("hello"),
            "{label}: 304 のボディは出力されないはず: {encoded_str:?}"
        );
    }
}

/// 304 の Transfer-Encoding と Content-Length の共存は Content-Length 検証より先に拒否される
#[test]
fn test_encode_response_304_transfer_encoding_and_content_length_conflict() {
    // RFC 9112 Section 6.2: Transfer-Encoding と Content-Length の同時送信は禁止
    let res = Response::with_status(StatusCode::NOT_MODIFIED)
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "abc")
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
            "{label}: 304 の TE と CL の共存は ConflictingTransferEncodingAndContentLength になるはず: {result:?}"
        );
    }
}

#[test]
fn test_encode_response_content_length_with_nbsp_is_rejected() {
    // RFC 9110 Section 5.6.3: OWS = *( SP / HTAB ) のみ。
    // Unicode 空白 (NBSP = U+00A0) は obs-text 経由でヘッダー値に通り得るが、
    // OWS としては扱わず Content-Length 値の DIGIT 検査で拒否する必要がある。
    // HTTP Request Smuggling (CWE-444) の経路を塞ぐ意図のテスト。
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "\u{A0}5")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_response(&res);
    assert!(
        matches!(result, Err(EncodeError::InvalidContentLengthValue { .. })),
        "NBSP を含む Content-Length は拒否される想定だが {result:?} だった"
    );
}

#[test]
fn test_encode_request_content_length_with_ideographic_space_is_rejected() {
    // U+3000 (全角空白) も str::trim で除去される Unicode 空白だが OWS ではない
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "\u{3000}5")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_request(&req);
    assert!(
        matches!(result, Err(EncodeError::InvalidContentLengthValue { .. })),
        "全角空白を含む Content-Length は拒否される想定だが {result:?} だった"
    );
}

#[test]
fn test_encode_response_content_length_with_sp_htab_is_accepted() {
    // OWS = *( SP / HTAB ) は引き続き正しく trim される
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), " \t5\t ")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let encoded = encode_response(&res).expect("SP/HTAB のみの OWS は受理される想定");
    let encoded_str = String::from_utf8_lossy(&encoded);
    assert!(encoded_str.contains("Content-Length:  \t5\t \r\n"));
}

#[test]
fn test_encode_response_204_no_auto_content_length_with_no_body() {
    // 204: status_has_body=false なので Content-Length 自動付与なし (body=None)
    let res = Response::with_status(StatusCode::NO_CONTENT);
    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    let s = String::from_utf8_lossy(&encoded);
    assert!(!s.contains("Content-Length"));
    assert!(s.ends_with("\r\n\r\n"));
}

#[test]
fn test_encode_response_204_no_auto_content_length_with_empty_body() {
    // 204: body=Some(vec![]) でも Content-Length は自動付与しない
    let res = Response::with_status(StatusCode::NO_CONTENT).body(Vec::new());
    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    let s = String::from_utf8_lossy(&encoded);
    assert!(!s.contains("Content-Length"));
    assert!(s.ends_with("\r\n\r\n"));
}

#[test]
fn test_encode_response_205_with_non_empty_body_error() {
    // RFC 9110 Section 15.3.6: 205 はボディを生成してはならない (MUST NOT)
    let res = Response::with_status(StatusCode::RESET_CONTENT).body(b"hello".to_vec());
    let result = encode_response(&res);
    assert!(matches!(result, Err(EncodeError::ForbiddenBodyFor205)));
}

#[test]
fn test_encode_response_omit_body_with_explicit_empty_body_does_not_add_content_length() {
    // omit_body=true かつ body=Some(vec![]) のケースで Content-Length を自動付与しない
    // (encoder の omit_body=true かつ空ボディの判定を固定)
    let res = Response::with_status(StatusCode::OK)
        .body(Vec::new())
        .omit_body(true);
    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    let s = String::from_utf8_lossy(&encoded);
    assert!(!s.contains("Content-Length"));
    assert!(s.ends_with("\r\n\r\n"));
}

#[test]
fn test_encode_error_205_display() {
    // 205 の Transfer-Encoding / Content-Length 拒否は RFC 9110 Section 15.3.6 に基づく
    let te = EncodeError::ForbiddenTransferEncoding { status_code: 205 }.to_string();
    assert!(
        te.contains("RFC 9110 Section 15.3.6"),
        "205 の Transfer-Encoding エラー表示が想定外: {te}"
    );
    let cl = EncodeError::ForbiddenContentLength { status_code: 205 }.to_string();
    assert!(
        cl.contains("RFC 9110 Section 15.3.6"),
        "205 の Content-Length エラー表示が想定外: {cl}"
    );
    assert!(
        !te.contains("RFC 9112 Section 6.1"),
        "205 の Transfer-Encoding エラー表示に旧帰属が残っている: {te}"
    );
    assert!(
        !cl.contains("RFC 9110 Section 8.6"),
        "205 の Content-Length エラー表示に旧帰属が残っている: {cl}"
    );

    // 1xx / 204 の既存の帰属は維持する
    let te_204 = EncodeError::ForbiddenTransferEncoding { status_code: 204 }.to_string();
    assert!(
        te_204.contains("RFC 9112 Section 6.1"),
        "204 の Transfer-Encoding エラー表示が想定外: {te_204}"
    );
    let cl_204 = EncodeError::ForbiddenContentLength { status_code: 204 }.to_string();
    assert!(
        cl_204.contains("RFC 9110 Section 8.6"),
        "204 の Content-Length エラー表示が想定外: {cl_204}"
    );
}

#[test]
fn test_encode_request_absolute_form_at_in_userinfo() {
    // RFC 9110 Section 4.2.4: userinfo の "@" は http URI で禁止
    let req = Request::new(Method::GET, "http://user%40name@example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::UserinfoInHttpUri { .. })
    ));
}

// ========================================
// method/request-target form 整合性テスト (RFC 9112 Section 3.2)
// ========================================

#[test]
fn test_encode_request_connect_authority_form_ok() {
    // CONNECT は authority-form (host:port) のみ許可
    let req = Request::new(Method::CONNECT, "example.com:443")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com:443")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

#[test]
fn test_encode_request_connect_origin_form_error() {
    // CONNECT で origin-form は不正
    let req = Request::new(Method::CONNECT, "/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidRequestTargetForm { .. })
    ));
}

#[test]
fn test_encode_request_connect_absolute_form_error() {
    // CONNECT で absolute-form は不正
    let req = Request::new(Method::CONNECT, "http://example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidRequestTargetForm { .. })
    ));
}

#[test]
fn test_encode_request_connect_asterisk_form_error() {
    // CONNECT で asterisk-form は不正
    let req = Request::new(Method::CONNECT, "*")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidRequestTargetForm { .. })
    ));
}

#[test]
fn test_encode_request_options_asterisk_form_ok() {
    // OPTIONS * は asterisk-form 許可
    let req = Request::new(Method::OPTIONS, "*")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

#[test]
fn test_encode_request_get_asterisk_form_error() {
    // GET で asterisk-form は不正
    let req = Request::new(Method::GET, "*")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidRequestTargetForm { .. })
    ));
}

#[test]
fn test_encode_request_get_authority_form_error() {
    // GET で authority-form は不正
    let req = Request::new(Method::GET, "example.com:80")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidRequestTargetForm { .. })
    ));
}

// ========================================
// absolute-form 判定テスト ("://" なし absolute-URI)
// ========================================

#[test]
fn test_encode_request_absolute_form_without_double_slash_ok() {
    // "://" を含まない absolute-URI (urn:isbn:...) は absolute-form
    let req = Request::with_version(Method::GET, "urn:isbn:0451450523", "HTTP/1.0")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

#[test]
fn test_encode_request_absolute_form_urn_nid_nss() {
    // urn:nid:nss 形式の absolute-URI
    let req = Request::with_version(Method::GET, "urn:example:animal:ferret:nose", "HTTP/1.0")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

// ========================================
// authority なし URI の Host 検証テスト (RFC 9112 Section 3.2)
// ========================================

#[test]
fn test_encode_request_authority_less_uri_non_empty_host_error() {
    // authority がない absolute-form で Host が非空はエラー
    let req = Request::new(Method::GET, "urn:isbn:0451450523")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::NonEmptyHostWithoutAuthority { .. })
    ));
}

#[test]
fn test_encode_request_authority_less_uri_empty_host_ok() {
    // authority がない absolute-form で Host が空は OK
    let req = Request::new(Method::GET, "urn:isbn:0451450523")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

#[test]
fn test_encode_request_authority_less_uri_with_scheme_separator_in_path_error() {
    // authority を持たない absolute-URI の path 内の "://" は authority ではない
    let req = Request::new(Method::GET, "urn:example://foo")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(
        matches!(
            result,
            Err(EncodeError::NonEmptyHostWithoutAuthority { .. })
        ),
        "authority がない absolute-URI に非空 Host が受理された: {:?}",
        result
    );
}

#[test]
fn test_encode_request_authority_less_uri_with_scheme_separator_in_path_empty_host_ok() {
    // authority を持たない absolute-URI の path 内の "://" は authority ではない
    let req = Request::new(Method::GET, "urn:example://foo")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(
        result.is_ok(),
        "authority がない absolute-URI に空 Host が受理されない: {:?}",
        result
    );
}

#[test]
fn test_encode_request_empty_authority_uri_non_empty_host_error() {
    // scheme 直後が "//" でも authority が空なら Host は空でなければならない
    let req = Request::new(Method::GET, "foo:///path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(
        matches!(
            result,
            Err(EncodeError::NonEmptyHostWithoutAuthority { .. })
        ),
        "空 authority の absolute-URI に非空 Host が受理された: {:?}",
        result
    );
}

#[test]
fn test_encode_request_scheme_less_double_slash_error() {
    // scheme を持たない "://" を含む request-target は absolute-form ではない
    let req = Request::new(Method::GET, "foo/bar://baz")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(
        matches!(
            result,
            Err(EncodeError::InvalidRequestTarget { .. })
                | Err(EncodeError::InvalidRequestTargetForm { .. })
        ),
        "scheme を持たない :// 付き request-target が受理された: {:?}",
        result
    );
}

#[test]
fn test_encode_request_userinfo_only_authority_non_empty_host_error() {
    // userinfo のみの authority では Host は空でなければならない
    let req = Request::new(Method::GET, "foo://user@/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(
        matches!(result, Err(EncodeError::HostAuthorityMismatch { .. })),
        "userinfo のみの authority に非空 Host が受理された: {:?}",
        result
    );
}

#[test]
fn test_encode_request_userinfo_only_authority_empty_host_ok() {
    // userinfo のみの authority では Host が空なら受理する
    let req = Request::new(Method::GET, "foo://user@/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(
        result.is_ok(),
        "userinfo のみの authority に空 Host が受理されない: {:?}",
        result
    );
}

// ========================================
// http/https 空 host 拒否テスト (RFC 9110 Section 4.2)
// ========================================

#[test]
fn test_encode_request_http_empty_host_error() {
    // http:///path は空 host で不正
    let req = Request::new(Method::GET, "http:///path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::EmptyHostInHttpUri { .. })
    ));
}

#[test]
fn test_encode_request_https_port_only_host_error() {
    // https://:443/path は空 host で不正
    let req = Request::new(Method::GET, "https://:443/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::EmptyHostInHttpUri { .. })
    ));
}

#[test]
fn test_encode_request_authority_form_still_works() {
    // 通常の authority-form (host:port) は引き続き authority-form と判定
    let req = Request::new(Method::CONNECT, "example.com:443")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com:443")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

// ========================================
// http/https URI の :// 必須検証 (RFC 9110 Section 4.2)
// ========================================

#[test]
fn test_encode_request_http_without_double_slash_error() {
    // http:foo は "://" がないので不正
    let req = Request::new(Method::GET, "http:foo")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidRequestTarget { .. })
    ));
}

#[test]
fn test_encode_request_https_without_double_slash_error() {
    // https:path は "://" がないので不正
    let req = Request::new(Method::GET, "https:path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidRequestTarget { .. })
    ));
}

#[test]
fn test_encode_request_non_http_scheme_without_double_slash_ok() {
    // urn:isbn:xxx は http/https ではないので OK
    let req = Request::new(Method::GET, "urn:isbn:0451450523")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

// ========================================
// CONNECT authority-form のホスト検証 (RFC 9112 Section 3.2.3)
// ========================================

#[test]
fn test_encode_request_connect_userinfo_error() {
    // user@example.com:443 は authority-form として不正 (userinfo を含む)
    let req = Request::new(Method::CONNECT, "user@example.com:443")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com:443")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidRequestTargetForm { .. })
            | Err(EncodeError::InvalidRequestTarget { .. })
    ));
}

#[test]
fn test_encode_request_connect_empty_host_error() {
    // :443 は authority-form として不正 (ホストが空)
    let req = Request::new(Method::CONNECT, ":443")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_err());
}

// ========================================
// authority 付き URI で空 Host の拒否 (RFC 9112 Section 3.2)
// ========================================

#[test]
fn test_encode_request_empty_host_with_authority_uri_error() {
    // URI に authority があるのに Host が空は不正
    let req = Request::new(Method::GET, "http://example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::HostAuthorityMismatch { .. })
    ));
}

#[test]
fn test_encode_request_matching_host_with_authority_uri_ok() {
    // URI の authority と Host が一致する場合は OK
    let req = Request::new(Method::GET, "http://example.com/path")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)");
    let result = encode_request(&req);
    assert!(result.is_ok());
}

// ========================================
// Content-Length ABNF 検証テスト (RFC 9110 Section 8.6)
// ========================================

#[test]
fn test_encode_request_non_numeric_content_length() {
    // 非数値の Content-Length はエラー
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_request(&req);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidContentLengthValue { .. })
    ));
}

#[test]
fn test_encode_response_non_numeric_content_length() {
    // 非数値の Content-Length はエラー
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_response(&res);
    assert!(matches!(
        result,
        Err(EncodeError::InvalidContentLengthValue { .. })
    ));
}

#[test]
fn test_encode_request_duplicate_content_length_mismatch() {
    // 重複 Content-Length で値が不一致はエラー
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "10")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_request(&req);
    assert!(matches!(result, Err(EncodeError::DuplicateContentLength)));
}

#[test]
fn test_encode_response_duplicate_content_length_mismatch() {
    // 重複 Content-Length で値が不一致はエラー
    let res = Response::with_status(StatusCode::OK)
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "10")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    let result = encode_response(&res);
    assert!(matches!(result, Err(EncodeError::DuplicateContentLength)));
}

#[test]
fn test_encode_request_duplicate_content_length_same_value_rejected() {
    // 同一値の重複 Content-Length も送信側では拒否する
    let req = Request::new(Method::POST, "/")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("エンコードは成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("エンコードは成功するはず (実装バグ)")
        .body(b"hello".to_vec());
    for (label, result) in [
        ("encode_request", encode_request(&req)),
        ("encode_request_headers", encode_request_headers(&req)),
        ("Request::encode", req.encode()),
        ("Request::encode_headers", req.encode_headers()),
    ] {
        assert!(
            matches!(result, Err(EncodeError::DuplicateContentLength)),
            "{label}: 同一値の重複 Content-Length は DuplicateContentLength になるはず: {result:?}"
        );
    }
}

/// 同一値の重複 Content-Length は Response でも 4 経路すべてで拒否される
#[test]
fn test_encode_response_duplicate_content_length_same_value_rejected() {
    // RFC 9110 Section 5.3: 送信者は同名フィールド行を重複生成してはならない
    let cases: [(StatusCode, &str, Option<&[u8]>); 2] = [
        (StatusCode::OK, "5", Some(&b"hello"[..])),
        (StatusCode::RESET_CONTENT, "0", None),
    ];
    for (status, cl_value, body) in cases {
        let mut res = Response::with_status(status)
            .header(HeaderName::from_static(b"Content-Length"), cl_value)
            .expect("Content-Length の設定は成功するはず (実装バグ)");
        if let Some(body) = body {
            res = res.body(body.to_vec());
        }
        let res = res
            .header(HeaderName::from_static(b"Content-Length"), cl_value)
            .expect("Content-Length の設定は成功するはず (実装バグ)");
        for (label, result) in [
            ("encode_response", encode_response(&res)),
            ("encode_response_headers", encode_response_headers(&res)),
            ("Response::encode", res.encode()),
            ("Response::encode_headers", res.encode_headers()),
        ] {
            assert!(
                matches!(result, Err(EncodeError::DuplicateContentLength)),
                "{label}: ステータス {} の同一値の重複 Content-Length は DuplicateContentLength になるはず: {result:?}",
                status.code()
            );
        }
    }
}

/// Content-Length の重複と文法違反が混在する場合の優先順位
#[test]
fn test_encode_duplicate_content_length_syntax_error_priority() {
    // 2 行目の文法違反は重複より先に InvalidContentLengthValue になる
    let req = Request::new(Method::POST, "/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("Host の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_request", encode_request(&req)),
        ("encode_request_headers", encode_request_headers(&req)),
        ("Request::encode", req.encode()),
        ("Request::encode_headers", req.encode_headers()),
    ] {
        match result {
            Err(EncodeError::InvalidContentLengthValue { value }) => {
                assert_eq!(
                    value, "abc",
                    "{label}: 2 行目の不正値が InvalidContentLengthValue の value になるはず"
                );
            }
            other => {
                panic!("{label}: InvalidContentLengthValue を期待したが {other:?} だった");
            }
        }
    }

    // u64 オーバーフローも重複より先に InvalidContentLengthValue になる
    let res = Response::new(200, "OK")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(
            HeaderName::from_static(b"Content-Length"),
            "18446744073709551616",
        )
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_response", encode_response(&res)),
        ("encode_response_headers", encode_response_headers(&res)),
        ("Response::encode", res.encode()),
        ("Response::encode_headers", res.encode_headers()),
    ] {
        match result {
            Err(EncodeError::InvalidContentLengthValue { value }) => {
                assert_eq!(
                    value, "18446744073709551616",
                    "{label}: オーバーフローした値が InvalidContentLengthValue の value になるはず"
                );
            }
            other => {
                panic!("{label}: InvalidContentLengthValue を期待したが {other:?} だった");
            }
        }
    }

    // 3 行で 2 行目に有効な重複がある場合、3 行目の不正値より重複が先に検出される
    let req = Request::new(Method::POST, "/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("Host の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_request", encode_request(&req)),
        ("encode_request_headers", encode_request_headers(&req)),
        ("Request::encode", req.encode()),
        ("Request::encode_headers", req.encode_headers()),
    ] {
        assert!(
            matches!(result, Err(EncodeError::DuplicateContentLength)),
            "{label}: 2 行目の有効な重複が 3 行目の不正値より先に DuplicateContentLength になるはず: {result:?}"
        );
    }

    // 3 行で 2 行目が不正なら重複より先に InvalidContentLengthValue になる
    let res = Response::new(200, "OK")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "abc")
        .expect("Content-Length の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Content-Length"), "5")
        .expect("Content-Length の設定は成功するはず (実装バグ)");
    for (label, result) in [
        ("encode_response", encode_response(&res)),
        ("encode_response_headers", encode_response_headers(&res)),
        ("Response::encode", res.encode()),
        ("Response::encode_headers", res.encode_headers()),
    ] {
        match result {
            Err(EncodeError::InvalidContentLengthValue { value }) => {
                assert_eq!(
                    value, "abc",
                    "{label}: 2 行目の不正値が InvalidContentLengthValue の value になるはず"
                );
            }
            other => {
                panic!("{label}: InvalidContentLengthValue を期待したが {other:?} だった");
            }
        }
    }
}

/// InvalidContentLengthValue の Display は ABNF と u64 上限の両方を説明する
#[test]
fn test_encode_error_invalid_content_length_value_display() {
    assert_eq!(
        EncodeError::InvalidContentLengthValue {
            value: "18446744073709551616".to_string(),
        }
        .to_string(),
        "invalid Content-Length value \"18446744073709551616\": must be 1*DIGIT (RFC 9110 Section 8.6) and fit in u64"
    );
}

// `write_hex_usize` / `write_usize_decimal` の桁繰り上がり境界値テスト
// (ヘルパーは encoder.rs のプライベート関数なので公開 API 経由で検証する)

#[test]
fn test_encode_chunk_hex_boundaries() {
    // 桁の境界を跨ぐ data.len() で先頭の hex が format!("{:x}") と一致する
    for &len in &[0usize, 1, 15, 16, 255, 256] {
        let data = vec![b'a'; len];
        let encoded = encode_chunk(&data);
        if len == 0 {
            assert_eq!(encoded, b"0\r\n\r\n");
        } else {
            let expected_hex = format!("{:x}\r\n", len);
            assert!(
                encoded.starts_with(expected_hex.as_bytes()),
                "len={len}: encoded does not start with {expected_hex:?}",
            );
            assert!(encoded.ends_with(b"\r\n"));
            let data_start = expected_hex.len();
            let data_end = encoded.len() - 2;
            assert_eq!(&encoded[data_start..data_end], data.as_slice());
        }
    }
}

#[test]
fn test_encode_response_status_code_decimal_boundaries() {
    // status_code 100 / 200 / 999 のステータスラインが format!("{}") と一致する
    for &code in &[100u16, 200, 599] {
        let res = Response::new(code, "Reason")
            .expect("エンコードは成功するはず (実装バグ)")
            .body(Vec::new());
        let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
        let expected_status_line = format!("HTTP/1.1 {code} Reason\r\n");
        assert!(
            encoded.starts_with(expected_status_line.as_bytes()),
            "code={code}: encoded does not start with {expected_status_line:?}",
        );
    }
}

#[test]
fn test_encode_response_content_length_decimal_boundaries() {
    // body.len() の桁の境界 (0, 9, 10, 99, 100) で Content-Length が format!("{}") と一致する
    for &len in &[0usize, 9, 10, 99, 100] {
        let body = vec![b'x'; len];
        let res = Response::with_status(StatusCode::OK).body(body.clone());
        let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
        let encoded_str =
            core::str::from_utf8(&encoded).expect("エンコードは成功するはず (実装バグ)");
        let expected_header = format!("Content-Length: {len}\r\n");
        assert!(
            encoded_str.contains(&expected_header),
            "len={len}: encoded does not contain {expected_header:?}",
        );
    }
}

#[test]
fn test_encode_request_content_length_decimal_boundaries() {
    // body.len() の桁の境界 (0, 9, 10, 99, 100) で Content-Length が format!("{}") と一致する
    for &len in &[0usize, 9, 10, 99, 100] {
        let body = vec![b'x'; len];
        let req = Request::new(Method::POST, "/")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)")
            .body(body.clone());
        let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
        let encoded_str =
            core::str::from_utf8(&encoded).expect("エンコードは成功するはず (実装バグ)");
        let expected_header = format!("Content-Length: {len}\r\n");
        assert!(
            encoded_str.contains(&expected_header),
            "len={len}: encoded does not contain {expected_header:?}",
        );
    }
}

#[test]
fn test_encode_response_headers_status_code_decimal_boundaries() {
    // encode_response_headers 経路でも status_code が format!("{}") と一致する
    for &code in &[100u16, 200, 599] {
        let res = Response::new(code, "Reason").expect("エンコードは成功するはず (実装バグ)");
        let encoded = encode_response_headers(&res).expect("エンコードは成功するはず (実装バグ)");
        let expected_status_line = format!("HTTP/1.1 {code} Reason\r\n");
        assert!(
            encoded.starts_with(expected_status_line.as_bytes()),
            "code={code}: encoded does not start with {expected_status_line:?}",
        );
    }
}

// ========================================
// Transfer-Encoding のフレーミング
// ========================================

/// TE: chunked + body ありのリクエストが chunked 形式でエンコードされ、
/// デコーダーでラウンドトリップできる
#[test]
fn test_encode_request_transfer_encoding_chunked_with_body() {
    let req = Request::new(Method::POST, "/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("Host の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .body(b"hello".to_vec());

    let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.ends_with(b"5\r\nhello\r\n0\r\n\r\n"),
        "chunked の終端チャンクまで含むはず: {:?}",
        core::str::from_utf8(&encoded)
    );

    let mut decoder = RequestDecoder::new();
    decoder
        .feed(&encoded)
        .expect("デコードは成功するはず (実装バグ)");
    let decoded = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("デコードは成功するはず (実装バグ)");
    assert_eq!(decoded.body_bytes(), Some(&b"hello"[..]));
}

/// TE: chunked + body なしのリクエストでも終端チャンクを送る
#[test]
fn test_encode_request_transfer_encoding_chunked_without_body() {
    let req = Request::new(Method::POST, "/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("Host の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");

    let encoded = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.ends_with(b"0\r\n\r\n"),
        "body なしでも終端チャンクが必要: {:?}",
        core::str::from_utf8(&encoded)
    );

    let mut decoder = RequestDecoder::new();
    decoder
        .feed(&encoded)
        .expect("デコードは成功するはず (実装バグ)");
    let decoded = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("デコードは成功するはず (実装バグ)");
    assert_eq!(decoded.body_bytes(), Some(&b""[..]));
}

/// TE: chunked のレスポンスが chunked 形式でエンコードされ、
/// デコーダーでラウンドトリップできる
#[test]
fn test_encode_response_transfer_encoding_chunked_with_body() {
    let res = Response::new(200, "OK")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .body(b"hello".to_vec());

    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.ends_with(b"5\r\nhello\r\n0\r\n\r\n"),
        "chunked の終端チャンクまで含むはず: {:?}",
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
    assert_eq!(decoded.body_bytes(), Some(&b"hello"[..]));
}

/// TE: chunked + body なしのレスポンスでも終端チャンクを送る
#[test]
fn test_encode_response_transfer_encoding_chunked_without_body() {
    let res = Response::new(200, "OK")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");

    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.ends_with(b"0\r\n\r\n"),
        "body なしでも終端チャンクが必要: {:?}",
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
    assert_eq!(decoded.body_bytes(), Some(&b""[..]));
}

/// リクエストで chunked 以外の Transfer-Encoding は拒否する
#[test]
fn test_encode_request_transfer_encoding_non_chunked_rejected() {
    let req = Request::new(Method::POST, "/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("Host の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Transfer-Encoding"), "gzip")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)");

    let result = encode_request(&req);
    assert!(
        matches!(result, Err(EncodeError::InvalidHeaderValue { .. })),
        "chunked 以外の TE は拒否するはず: {result:?}"
    );
}

/// 空の reason-phrase は status-line の SP を維持してエンコードされる
#[test]
fn test_encode_response_empty_reason_phrase() {
    let res = Response::new(200, "").expect("空 reason-phrase は許容されるはず (実装バグ)");
    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.starts_with(b"HTTP/1.1 200 \r\n"),
        "reason-phrase absent でも status-code の後の SP が必要: {:?}",
        core::str::from_utf8(&encoded)
    );
}

// ========================================
// Host ヘッダーの検証
// ========================================

/// HTTP/1.0 でも重複 Host はエンコード時に拒否する
#[test]
fn test_encode_http10_duplicate_host_error() {
    let req = Request::with_version(Method::GET, "/", "HTTP/1.0")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "a.example")
        .expect("Host の設定は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "b.example")
        .expect("Host の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::DuplicateHostHeader)
    ));
}

/// HTTP/1.0 でも不正な Host はエンコード時に拒否する
#[test]
fn test_encode_http10_invalid_host_error() {
    let req = Request::with_version(Method::GET, "/", "HTTP/1.0")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "a:b:c")
        .expect("Host の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::InvalidHostHeader { .. })
    ));
}

/// HTTP/1.0 では Host 欠落を許可する
#[test]
fn test_encode_http10_missing_host_ok() {
    let req = Request::with_version(Method::GET, "/", "HTTP/1.0")
        .expect("リクエストの構築は成功するはず (実装バグ)");
    assert!(encode_request(&req).is_ok());
    assert!(encode_request_headers(&req).is_ok());
}

/// RTSP/1.0 では Host 欠落を許可する
#[test]
fn test_encode_rtsp_missing_host_ok() {
    let req = Request::with_version(Method::OPTIONS, "*", "RTSP/1.0")
        .expect("リクエストの構築は成功するはず (実装バグ)");
    assert!(encode_request(&req).is_ok());
    assert!(encode_request_headers(&req).is_ok());
}

/// chunked 以外の TE は close-delimited として生の body を送る
#[test]
fn test_encode_response_transfer_encoding_non_chunked_raw_body() {
    let res = Response::new(200, "OK")
        .expect("レスポンスの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Transfer-Encoding"), "gzip")
        .expect("Transfer-Encoding の設定は成功するはず (実装バグ)")
        .body(b"hello".to_vec());

    let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
    assert!(
        encoded.ends_with(b"\r\n\r\nhello"),
        "chunked 以外は生の body を連結するはず: {:?}",
        core::str::from_utf8(&encoded)
    );

    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(&encoded)
        .expect("デコードは成功するはず (実装バグ)");
    // close-delimited は EOF 通知後に完了する
    assert!(
        decoder
            .decode()
            .expect("デコードは成功するはず (実装バグ)")
            .is_none()
    );
    decoder.mark_eof();
    let decoded = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("デコードは成功するはず (実装バグ)");
    assert_eq!(decoded.body_bytes(), Some(&b"hello"[..]));
}

/// absolute-form の path / query に不正な文字があるとエンコード時に拒否する
#[test]
fn test_encode_request_absolute_form_invalid_path_bracket() {
    let req = Request::new(Method::GET, "http://example.com/[x]")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("Host の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::InvalidRequestTarget { .. })
    ));
}

/// absolute-form の authority に不正な port があるとエンコード時に拒否する
#[test]
fn test_encode_request_absolute_form_invalid_port() {
    let req = Request::new(Method::GET, "http://example.com:abc/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header(HeaderName::from_static(b"Host"), "example.com")
        .expect("Host の設定は成功するはず (実装バグ)");
    assert!(matches!(
        encode_request(&req),
        Err(EncodeError::InvalidRequestTarget { .. })
    ));
}
