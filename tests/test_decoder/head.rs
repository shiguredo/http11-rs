//! Decoder の start-line / ヘッダーパース関連テスト
//!
//! - リクエスト行 / ステータス行のバリデーション (メソッド / target / status-code)
//! - Host ヘッダーの存在 / 重複 / 形式検証 (RFC 9112 Section 3.2)
//! - http / https URI の "://" 必須検証 (RFC 9110 Section 4.2)
//! - ヘッダー値の制御文字拒否
//! - エラーメッセージの制御文字エスケープと印字可能文字の保持
//! - Content-Length パース (Unicode 空白拒否、`HttpHead::content_length` 厳格パース)
//! - `RequestDecoder::default()` / `ResponseDecoder::default()` の挙動

use shiguredo_http11::{BodyKind, DecoderLimits, Error, HttpHead, RequestDecoder, ResponseDecoder};

// ========================================
// ヘッダー値の制御文字エラーのテスト
// ========================================

/// ヘッダー値に制御文字 (NUL) を含むとエラー
#[test]
fn test_header_value_control_char_nul_error() {
    let data = b"GET / HTTP/1.1\r\nHost: localhost\r\nX-Bad: hello\x00world\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(data)
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

/// ヘッダー値に制御文字 (BEL) を含むとエラー
#[test]
fn test_header_value_control_char_bel_error() {
    let data = b"GET / HTTP/1.1\r\nHost: localhost\r\nX-Bad: hello\x07world\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(data)
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

// ========================================
// Host ヘッダー検証のテスト (RFC 9112 Section 3.2)
// ========================================

/// HTTP/1.1 リクエストで Host ヘッダーがないとエラー
#[test]
fn test_request_http11_missing_host_error() {
    let mut decoder = RequestDecoder::new();
    let request = "GET / HTTP/1.1\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

/// HTTP/1.1 リクエストで Host ヘッダーが複数あるとエラー
#[test]
fn test_request_http11_multiple_host_error() {
    let mut decoder = RequestDecoder::new();
    let request = "GET / HTTP/1.1\r\nHost: a.com\r\nHost: b.com\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

/// HTTP/1.1 リクエストで空の Host ヘッダーは許可
#[test]
fn test_request_http11_empty_host_ok() {
    let mut decoder = RequestDecoder::new();
    let request = "GET / HTTP/1.1\r\nHost: \r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(result.is_some());
}

/// HTTP/1.1 リクエストで不正な Host ヘッダー値はエラー
#[test]
fn test_request_http11_invalid_host_value_error() {
    let mut decoder = RequestDecoder::new();
    let request = "GET / HTTP/1.1\r\nHost: :invalid:host:\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

// ========================================
// Default トレイト実装のテスト
// ========================================

/// RequestDecoder::default() は new() と同等
#[test]
fn test_request_decoder_default() {
    let mut decoder = RequestDecoder::default();
    let request = "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    let result = decoder
        .decode_headers()
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(result.is_some());
}

/// ResponseDecoder::default() は new() と同等
#[test]
fn test_response_decoder_default() {
    let mut decoder = ResponseDecoder::default();
    let response = "HTTP/1.1 200 OK\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    let result = decoder
        .decode_headers()
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(result.is_some());
}

// ========================================
// リクエスト行バリデーションのテスト
// ========================================

/// 不正なメソッド名 (スペースを含む)
#[test]
fn test_request_invalid_method_error() {
    // メソッドに不正な文字を含む (トークン文字でない)
    let data = b"G\x01T / HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(data)
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

/// 不正な request-target (制御文字を含む)
#[test]
fn test_request_invalid_request_target_error() {
    let data = b"GET /path\x01invalid HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(data)
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

// ========================================
// レスポンス行バリデーションのテスト
// ========================================

/// Content-Length に Unicode 空白 (NBSP / 全角空白) を含むレスポンスは拒否される
///
/// RFC 9110 Section 5.6.3: OWS = *( SP / HTAB )
/// `is_valid_field_value` は obs-text (0x80-0xFF) を許容するため NBSP の UTF-8 表現
/// `0xC2 0xA0` がヘッダー値に通り得るが、Content-Length のパースで OWS として扱うのは
/// SP / HTAB のみ。NBSP / 全角空白を含む値は DIGIT 検査で拒否されることを担保する
/// (HTTP Request Smuggling 経路の遮断)。
#[test]
fn test_response_content_length_with_nbsp_is_rejected() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: \u{A0}5\r\n\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(
        decoder.decode_headers().is_err(),
        "NBSP を含む Content-Length は拒否される想定"
    );
}

#[test]
fn test_request_content_length_with_ideographic_space_is_rejected() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: \u{3000}5\r\n\r\nhello";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(
        decoder.decode_headers().is_err(),
        "全角空白を含む Content-Length は拒否される想定"
    );
}

/// 範囲外ステータスコード (600)
#[test]
fn test_response_status_code_out_of_range_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 600 Error\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

/// 範囲外ステータスコード (99)
#[test]
fn test_response_status_code_too_low_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 099 Error\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

// ========================================
// http/https 空 host 拒否テスト (RFC 9110 Section 4.2)
// ========================================

#[test]
fn test_request_http_empty_host_error() {
    // http:///path は空 host で不正
    let mut decoder = RequestDecoder::new();
    let request = "GET http:///path HTTP/1.1\r\nHost: \r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

#[test]
fn test_request_https_port_only_host_error() {
    // https://:443/path は空 host で不正
    let mut decoder = RequestDecoder::new();
    let request = "GET https://:443/path HTTP/1.1\r\nHost: \r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

// ========================================
// http/https URI の :// 必須検証 (RFC 9110 Section 4.2)
// ========================================

#[test]
fn test_request_http_without_double_slash_error() {
    // http:foo は "://" がないので不正
    let mut decoder = RequestDecoder::new();
    let request = "GET http:foo HTTP/1.1\r\nHost: \r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

#[test]
fn test_request_https_without_double_slash_error() {
    // https:path は "://" がないので不正
    let mut decoder = RequestDecoder::new();
    let request = "GET https:path HTTP/1.1\r\nHost: \r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

#[test]
fn test_request_http_with_double_slash_ok() {
    // http://example.com/path は正常
    let mut decoder = RequestDecoder::new();
    let request = "GET http://example.com/path HTTP/1.1\r\nHost: example.com\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_ok());
}

// ========================================
// HttpHead::content_length の差分検証
//
// decoder/body の parse_content_length と完全に整合した厳格パースを行うことを検証する。
// 旧実装の `.parse::<u64>().ok()` で漏れていた smuggling 経路を遮断する。
// ========================================

mod http_head_content_length {
    use shiguredo_http11::{Error, HeaderName, Method, Request, Response};

    fn make_request_with_cl(values: &[&str]) -> Request {
        let mut req =
            Request::new(Method::POST, "/").expect("ヘッダーのデコードは成功するはず (実装バグ)");
        req = req
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        for v in values {
            req = req
                .header(HeaderName::from_static(b"Content-Length"), *v)
                .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        }
        req
    }

    fn make_response_with_cl(values: &[&str]) -> Response {
        let mut res =
            Response::new(200, "OK").expect("ヘッダーのデコードは成功するはず (実装バグ)");
        for v in values {
            res = res
                .header(HeaderName::from_static(b"Content-Length"), *v)
                .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        }
        res
    }

    #[test]
    fn test_request_content_length_single_value() {
        let req = make_request_with_cl(&["100"]);
        assert_eq!(
            req.content_length()
                .expect("ヘッダーのデコードは成功するはず (実装バグ)"),
            Some(100)
        );
    }

    #[test]
    fn test_request_content_length_plus_sign_rejected() {
        let req = make_request_with_cl(&["+100"]);
        assert!(matches!(req.content_length(), Err(Error::InvalidData(_))));
    }

    #[test]
    fn test_request_content_length_leading_zero_accepted() {
        let req = make_request_with_cl(&["0100"]);
        assert_eq!(
            req.content_length()
                .expect("ヘッダーのデコードは成功するはず (実装バグ)"),
            Some(100)
        );
    }

    #[test]
    fn test_request_content_length_ows_trimmed() {
        // ASCII OWS は trim 対象 (旧実装は None を返していた)
        let req = make_request_with_cl(&[" 100 "]);
        assert_eq!(
            req.content_length()
                .expect("ヘッダーのデコードは成功するはず (実装バグ)"),
            Some(100)
        );
    }

    #[test]
    fn test_request_content_length_comma_same_value_merged() {
        let req = make_request_with_cl(&["100, 100"]);
        assert_eq!(
            req.content_length()
                .expect("ヘッダーのデコードは成功するはず (実装バグ)"),
            Some(100)
        );
    }

    #[test]
    fn test_request_content_length_comma_mismatched_rejected() {
        // 旧実装は None、新実装は smuggling 検知で Err
        let req = make_request_with_cl(&["100, 101"]);
        assert!(matches!(req.content_length(), Err(Error::InvalidData(_))));
    }

    #[test]
    fn test_request_content_length_multi_line_same_value() {
        let req = make_request_with_cl(&["100", "100"]);
        assert_eq!(
            req.content_length()
                .expect("ヘッダーのデコードは成功するはず (実装バグ)"),
            Some(100)
        );
    }

    #[test]
    fn test_request_content_length_multi_line_mismatched_rejected() {
        // 旧実装は最初の値 (Some(100)) を黙って返していた smuggling 経路
        let req = make_request_with_cl(&["100", "101"]);
        assert!(matches!(req.content_length(), Err(Error::InvalidData(_))));
    }

    #[test]
    fn test_request_content_length_absent() {
        let req = Request::new(Method::GET, "/")
            .expect("ヘッダーのデコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        assert_eq!(
            req.content_length()
                .expect("ヘッダーのデコードは成功するはず (実装バグ)"),
            None
        );
    }

    #[test]
    fn test_response_content_length_mismatched_rejected() {
        let res = make_response_with_cl(&["100", "101"]);
        assert!(matches!(res.content_length(), Err(Error::InvalidData(_))));
    }

    #[test]
    fn test_response_content_length_ows_trimmed() {
        let res = make_response_with_cl(&[" 100 "]);
        assert_eq!(
            res.content_length()
                .expect("ヘッダーのデコードは成功するはず (実装バグ)"),
            Some(100)
        );
    }
}

// ========================================
// RequestHead / ResponseHead 消費メソッドのテスト
// ========================================

/// obs-text (0x80-0xFF) を含む URI を into_parts() で取り出して
/// Request::with_version() に渡すと Err が返ることを検証する
#[test]
fn test_request_head_into_parts_obs_text_uri_error() {
    use shiguredo_http11::{EncodeError, Method, Request, RequestHead};

    // is_valid_request_target は obs-text を許容するため
    // RequestHead::with_version は U+0080 を含む URI を受理する
    let head = RequestHead::with_version(Method::GET, "/path\u{0080}", "HTTP/1.1")
        .expect("obs-text URI は RequestHead 構築時に許容される");

    let (method, uri, _version, _headers) = head.into_parts();

    // Request::with_version は送信側ポリシーとして obs-text を拒否する
    let result = Request::with_version(method, uri, "HTTP/1.1");
    match result {
        Err(EncodeError::InvalidRequestTarget { .. }) => {}
        other => panic!("InvalidRequestTarget を期待したが {:?} が返った", other),
    }
}

/// 空 reason-phrase を into_parts() で取り出して
/// Response::new() に渡しても受理されることを検証する
#[test]
fn test_response_head_into_parts_empty_reason_phrase_ok() {
    use shiguredo_http11::{Response, ResponseHead};

    // ResponseHead::new は空 reason-phrase を許容する (RFC 9112 Section 4 の absent 扱い)
    let head =
        ResponseHead::new(200, "").expect("空 reason-phrase は ResponseHead 構築時に許容される");

    let (_version, status_code, reason_phrase, _headers) = head.into_parts();

    // Response::new も reason-phrase absent を再送信できるよう空文字列を許容する
    let response = Response::new(status_code, reason_phrase)
        .expect("空 reason-phrase は Response 構築時に許容される");
    assert_eq!(response.reason_phrase(), "");
}

// ========================================
// Host ヘッダーの検証
// ========================================

/// HTTP/1.0 でも重複 Host は拒否する
#[test]
fn test_http10_duplicate_host_error() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET / HTTP/1.0\r\nHost: a.example\r\nHost: b.example\r\n\r\n")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());
}

/// HTTP/1.0 でも不正な Host は拒否する
#[test]
fn test_http10_invalid_host_error() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET / HTTP/1.0\r\nHost: a:b:c\r\n\r\n")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());
}

/// HTTP/1.0 では Host 欠落を許可する
#[test]
fn test_http10_missing_host_ok() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET / HTTP/1.0\r\n\r\n")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert_eq!(head.version(), "HTTP/1.0");
    assert_eq!(body_kind, BodyKind::None);
}

/// HTTP/1.1 でも空ポート付き Host は RFC 3986 に従い受理する
#[test]
fn test_http11_empty_port_host_ok() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET / HTTP/1.1\r\nHost: example.com:\r\n\r\n")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert_eq!(head.get_header("Host"), Some("example.com:"));
    assert_eq!(body_kind, BodyKind::None);
}

// ========================================
// status-code / request-target の追加検証
// ========================================

/// status-code は 3DIGIT のみ受理する
#[test]
fn test_response_status_code_not_three_digits_error() {
    for line in ["HTTP/1.1 +200 OK", "HTTP/1.1 0200 OK", "HTTP/1.1 2000 OK"] {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(format!("{line}\r\n\r\n").as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        assert!(
            decoder.decode_headers().is_err(),
            "3 桁の ASCII 数字以外は拒否するはず: {line}"
        );
    }
}

/// absolute-form の authority に不正な port があると拒否する
#[test]
fn test_absolute_form_invalid_authority_port_error() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET http://example.com:abc/ HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());
}

/// absolute-form の入れ子 IPv6 ブラケットを拒否する
#[test]
fn test_absolute_form_nested_ipv6_brackets_error() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET http://[[::1]]/ HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());
}

/// start-line が上限を超えるとエラー
#[test]
fn test_start_line_too_long_error() {
    let limits = DecoderLimits {
        max_start_line_size: 16,
        ..DecoderLimits::default()
    };
    let mut decoder = RequestDecoder::with_limits(limits);
    decoder
        .feed(b"GET /this/is/a/long/path HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ヘッダーのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        matches!(result, Err(Error::StartLineTooLong { .. })),
        "start-line 長超過を検出するはず: {result:?}"
    );
}

// ========================================
// エラーメッセージの制御文字エスケープ
// ========================================

/// request line に制御文字が含まれても `Error` の `Display` に生の制御文字が出ない
///
/// request line が 3 要素でない経路 (`invalid request line: {}`) へ制御文字を
/// 到達させる。ESC、NUL、C1 制御文字、DEL がエスケープ表記に変換されることを
/// 確認する。
#[test]
fn test_request_line_error_display_escapes_control_chars() {
    for (input, expected) in [
        (
            "GET /\x1b[31m",
            "invalid data: invalid request line: GET /\\u{1b}[31m",
        ),
        (
            "GET /a\0b",
            "invalid data: invalid request line: GET /a\\0b",
        ),
        (
            "GET /a\u{80}b",
            "invalid data: invalid request line: GET /a\\u{80}b",
        ),
        (
            "GET /a\u{7f}b",
            "invalid data: invalid request line: GET /a\\u{7f}b",
        ),
    ] {
        let mut decoder = RequestDecoder::new();
        let data = format!("{input}\r\nHost: example.com\r\n\r\n");
        decoder
            .feed(data.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("request line の形式不正はエラーになるはず (実装バグ)");
        let display = err.to_string();
        assert_eq!(
            display, expected,
            "制御文字はエスケープ表記で表示されるはず: input={input:?} (実装バグ)"
        );
        assert!(
            !display.chars().any(|c| c.is_control()),
            "Error の Display に生の制御文字が含まれてはならない: input={input:?} (実装バグ)"
        );
    }
}

/// request line の印字可能な文字はエスケープせずに残す
///
/// 引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) はそのまま
/// 表示されることを確認する。
#[test]
fn test_request_line_error_display_keeps_printable_chars() {
    for (input, expected) in [
        (
            "GET /日本語",
            "invalid data: invalid request line: GET /日本語",
        ),
        (
            "GET /abc?x=1",
            "invalid data: invalid request line: GET /abc?x=1",
        ),
        (
            "GET /a\"b",
            "invalid data: invalid request line: GET /a\\\"b",
        ),
        (
            "GET /a\\b",
            "invalid data: invalid request line: GET /a\\\\b",
        ),
    ] {
        let mut decoder = RequestDecoder::new();
        let data = format!("{input}\r\nHost: example.com\r\n\r\n");
        decoder
            .feed(data.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("request line の形式不正はエラーになるはず (実装バグ)");
        assert_eq!(
            err.to_string(),
            expected,
            "印字可能な文字の扱いが異なる: input={input:?} (実装バグ)"
        );
    }
}

/// status line に制御文字が含まれても `Error` の `Display` に生の制御文字が出ない
///
/// status line が 2 要素未満の経路 (`invalid status line: {}`) へ制御文字を
/// 到達させる。
#[test]
fn test_status_line_error_display_escapes_control_chars() {
    for (input, expected) in [
        (
            "HTTP/1.1\x1b",
            "invalid data: invalid status line: HTTP/1.1\\u{1b}",
        ),
        (
            "HTTP/1.1\0",
            "invalid data: invalid status line: HTTP/1.1\\0",
        ),
        (
            "HTTP/1.1\u{80}",
            "invalid data: invalid status line: HTTP/1.1\\u{80}",
        ),
        (
            "HTTP/1.1\u{7f}",
            "invalid data: invalid status line: HTTP/1.1\\u{7f}",
        ),
    ] {
        let mut decoder = ResponseDecoder::new();
        let data = format!("{input}\r\n\r\n");
        decoder
            .feed(data.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("status line の形式不正はエラーになるはず (実装バグ)");
        let display = err.to_string();
        assert_eq!(
            display, expected,
            "制御文字はエスケープ表記で表示されるはず: input={input:?} (実装バグ)"
        );
        assert!(
            !display.chars().any(|c| c.is_control()),
            "Error の Display に生の制御文字が含まれてはならない: input={input:?} (実装バグ)"
        );
    }
}

/// status code に制御文字が含まれても `Error` の `Display` に生の制御文字が出ない
///
/// status code が 3 桁数字でない経路 (`invalid status line: invalid status code: {}`)
/// へ制御文字を到達させる。
#[test]
fn test_status_code_error_display_escapes_control_chars() {
    for (input, expected) in [
        (
            "HTTP/1.1 \x1b[31m OK",
            "invalid data: invalid status line: invalid status code: \\u{1b}[31m",
        ),
        (
            "HTTP/1.1 a\0b OK",
            "invalid data: invalid status line: invalid status code: a\\0b",
        ),
        (
            "HTTP/1.1 a\u{80}b OK",
            "invalid data: invalid status line: invalid status code: a\\u{80}b",
        ),
        (
            "HTTP/1.1 a\u{7f}b OK",
            "invalid data: invalid status line: invalid status code: a\\u{7f}b",
        ),
    ] {
        let mut decoder = ResponseDecoder::new();
        let data = format!("{input}\r\n\r\n");
        decoder
            .feed(data.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("status code の形式不正はエラーになるはず (実装バグ)");
        let display = err.to_string();
        assert_eq!(
            display, expected,
            "制御文字はエスケープ表記で表示されるはず: input={input:?} (実装バグ)"
        );
        assert!(
            !display.chars().any(|c| c.is_control()),
            "Error の Display に生の制御文字が含まれてはならない: input={input:?} (実装バグ)"
        );
    }
}

/// status line の印字可能な文字はエスケープせずに残す
#[test]
fn test_status_line_error_display_keeps_printable_chars() {
    for (input, expected) in [
        (
            "HTTP/1.1日本語",
            "invalid data: invalid status line: HTTP/1.1日本語",
        ),
        (
            "HTTP/1.1abc",
            "invalid data: invalid status line: HTTP/1.1abc",
        ),
        (
            "HTTP/1.1\"b",
            "invalid data: invalid status line: HTTP/1.1\\\"b",
        ),
    ] {
        let mut decoder = ResponseDecoder::new();
        let data = format!("{input}\r\n\r\n");
        decoder
            .feed(data.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("status line の形式不正はエラーになるはず (実装バグ)");
        assert_eq!(
            err.to_string(),
            expected,
            "印字可能な文字の扱いが異なる: input={input:?} (実装バグ)"
        );
    }
}

/// status code の印字可能な文字はエスケープせずに残す
#[test]
fn test_status_code_error_display_keeps_printable_chars() {
    for (input, expected) in [
        (
            "HTTP/1.1 abc OK",
            "invalid data: invalid status line: invalid status code: abc",
        ),
        (
            "HTTP/1.1 日本語 OK",
            "invalid data: invalid status line: invalid status code: 日本語",
        ),
        (
            "HTTP/1.1 a\"b OK",
            "invalid data: invalid status line: invalid status code: a\\\"b",
        ),
    ] {
        let mut decoder = ResponseDecoder::new();
        let data = format!("{input}\r\n\r\n");
        decoder
            .feed(data.as_bytes())
            .expect("ヘッダーのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("status code の形式不正はエラーになるはず (実装バグ)");
        assert_eq!(
            err.to_string(),
            expected,
            "印字可能な文字の扱いが異なる: input={input:?} (実装バグ)"
        );
    }
}
