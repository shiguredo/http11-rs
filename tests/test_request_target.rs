//! request-target のユニットテスト (RFC 9112 Section 3.2)
//!
//! ## なぜ PBT ではテストできないのか
//!
//! これらのテストは固定入力に対する具体的な振る舞いを検証するものであり、
//! ランダム生成による性質テストの対象ではない。
//! asterisk-form ("*") は入力が一意であり、不正文字やパーセントエンコーディングの
//! テストも特定のエッジケースを網羅的に確認する目的で書かれている。

use shiguredo_http11::{
    BodyKind, EncodeError, Error, HeaderName, Method, Request, RequestDecoder, encode_request,
};

// ========================================
// asterisk-form テスト
// ========================================

#[test]
fn test_asterisk_form_with_options_succeeds() {
    let request_line = "OPTIONS * HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_ok(), "OPTIONS + asterisk-form は成功すべき");
    assert!(
        result
            .expect("リクエストターゲットのパースは成功するはず (実装バグ)")
            .is_some()
    );
}

#[test]
fn test_asterisk_form_with_get_fails() {
    let request_line = "GET * HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err(), "GET + asterisk-form は失敗すべき");
}

#[test]
fn test_asterisk_form_with_post_fails() {
    let request_line = "POST * HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err(), "POST + asterisk-form は失敗すべき");
}

// ========================================
// 不正な文字テスト (RFC 3986)
// ========================================

#[test]
fn test_invalid_path_character_space() {
    let request_line = "GET /path with space HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err(), "空白を含むパスは失敗すべき");
}

#[test]
fn test_invalid_path_character_backslash() {
    let request_line = "GET /path\\file HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err(), "バックスラッシュを含むパスは失敗すべき");
}

#[test]
fn test_invalid_path_character_angle_bracket() {
    let request_line = "GET /path<file HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err(), "山括弧を含むパスは失敗すべき");
}

// ========================================
// パーセントエンコーディングテスト
// ========================================

#[test]
fn test_valid_percent_encoding() {
    let request_line = "GET /path%20with%20space HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        result.is_ok(),
        "正常なパーセントエンコーディングは成功すべき"
    );
    assert!(
        result
            .expect("リクエストターゲットのパースは成功するはず (実装バグ)")
            .is_some()
    );
}

#[test]
fn test_invalid_percent_encoding_incomplete() {
    let request_line = "GET /path%2 HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        result.is_err(),
        "不完全なパーセントエンコーディングは失敗すべき"
    );
}

#[test]
fn test_invalid_percent_encoding_non_hex() {
    let request_line = "GET /path%GG HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request_line.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        result.is_err(),
        "16 進でないパーセントエンコーディングは失敗すべき"
    );
}

// ========================================
// "://" なしの absolute-form テスト
// ========================================

#[test]
fn test_mailto_absolute_form() {
    let raw = "GET mailto:user@example.com HTTP/1.1\r\nHost: \r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(raw.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let (head, _) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    assert_eq!(head.uri(), "mailto:user@example.com");
}

#[test]
fn test_tel_absolute_form() {
    let raw = "GET tel:+1-201-555-0123 HTTP/1.1\r\nHost: \r\n\r\n";
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(raw.as_bytes())
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    let (head, _) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("リクエストターゲットのパースは成功するはず (実装バグ)");
    assert_eq!(head.uri(), "tel:+1-201-555-0123");
}

// ========================================
// CONNECT の authority-form テスト (RFC 9112 Section 3.2.3 / RFC 9110 Section 9.3.6)
// ========================================

/// CONNECT の authority-form は decoder と encoder で同じ受理範囲になる
#[test]
fn test_connect_authority_form_decoder_encoder_agreement() {
    // ホストとポートが 1 つずつで、余分なコロンや userinfo を含まない target
    let valid_targets = [
        "example.com:443",
        "[::1]:443",
        "example.com:80",
        "127.0.0.1:443",
    ];

    for target in valid_targets {
        let raw = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
        let mut decoder = RequestDecoder::new();
        decoder
            .feed(raw.as_bytes())
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");
        let (head, body_kind) = decoder
            .decode_headers()
            .expect("デコードは成功するはず (実装バグ)")
            .expect("結果は存在するはず (実装バグ)");
        assert_eq!(head.method(), "CONNECT");
        assert_eq!(head.uri(), target);
        assert_eq!(body_kind, BodyKind::Tunnel);
        assert!(
            decoder.is_tunnel(),
            "受理した CONNECT はトンネルモードに遷移するはず: {target}"
        );

        let req = Request::new(Method::CONNECT, target)
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), target)
            .expect("Host の設定は成功するはず (実装バグ)");
        encode_request(&req).expect("encoder でも受理されるはず (実装バグ)");
    }

    // 余分なコロン (`example.com:443:80` / `[::1]:443:80` / `example.com::443` /
    // `[::1]::443`)、空 port (`example.com:`)、userinfo (`user@host:443`) を含む target
    let invalid_targets = [
        "example.com:443:80",
        "[::1]:443:80",
        "example.com::443",
        "[::1]::443",
        "example.com:",
        "user@host:443",
    ];

    for target in invalid_targets {
        let raw = format!("CONNECT {target} HTTP/1.1\r\nHost: example.com\r\n\r\n");
        let mut decoder = RequestDecoder::new();
        decoder
            .feed(raw.as_bytes())
            .expect("ストリーミングのデコードは成功するはず (実装バグ)");
        let result = decoder.decode_headers();
        assert!(
            matches!(&result, Err(Error::InvalidData(_))),
            "{target} は decoder で InvalidData になるはず: {result:?}"
        );
        assert!(
            !decoder.is_tunnel(),
            "拒否した CONNECT はトンネルモードに遷移してはならない: {target}"
        );

        let req = Request::new(Method::CONNECT, target)
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("Host の設定は成功するはず (実装バグ)");
        let result = encode_request(&req);
        // 形式判定の変更で InvalidRequestTargetForm になる経路もあり得るため、
        // どちらのエラーでも拒否として扱う
        assert!(
            matches!(
                &result,
                Err(EncodeError::InvalidRequestTarget { .. })
                    | Err(EncodeError::InvalidRequestTargetForm { .. })
            ),
            "{target} は encoder でも拒否されるはず: {result:?}"
        );
    }
}
