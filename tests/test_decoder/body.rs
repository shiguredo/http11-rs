//! ボディデコード基本のテスト
//!
//! - 1xx / 204 / 304 / HEAD のボディなし扱いとフレーミングヘッダーの検証 (RFC 9112 Section 6.3)
//! - Transfer-Encoding の組み合わせ (gzip, chunked / deflate, chunked / etc.) の BodyKind 判定
//! - 空の Transfer-Encoding の存在判定 (RFC 9112 Section 6.3)
//! - Content-Length のカンマ区切り表記の整合性
//! - HTTP/1.1 以外と HTTP/1.1 の Transfer-Encoding 受理可否
//! - chunked パラメータ (`chunked; q=...`) 拒否 (RFC 9112 Section 7.1)
//! - Transfer-Encoding のパラメータ ABNF、quoted-string 内のカンマ / セミコロン、圧縮コーディングのパラメータ拒否、受信者の BWS 受理
//! - `HttpHead::is_chunked()` と `BodyKind` の一致 (200 応答) と不一致 (HEAD / 304)
//! - chunked トレーラー (禁止フィールド、ホワイトリスト、サイズ / 行長制限)
//! - chunked データ後の CRLF 分割到着
//! - `peek_body_decompressed` の挙動
//! - chunk size エラーメッセージの制御文字エスケープと印字可能文字の保持
//! - ボディ消費位置 (buf_offset) の回帰テスト (1 バイトチャンク多数、小分け消費、断片 feed)

use shiguredo_http11::{
    BodyKind, BodyProgress, DecoderLimits, Error, HttpHead, RequestDecoder, ResponseDecoder,
};

// ========================================
// RFC 9112 Section 6.3 準拠テスト
// ========================================

// --- 1xx/204/304/HEAD のフレーミングヘッダー検証 ---

/// InvalidData のメッセージを確認する
fn assert_invalid_data_message<T>(result: Result<T, Error>, expected: &str, label: &str) {
    match result {
        Err(Error::InvalidData(message)) => {
            assert_eq!(
                message, expected,
                "{label}: エラーメッセージが異なる (実装バグ)"
            );
        }
        Err(other) => panic!("{label}: InvalidData を期待したが {other:?} だった (実装バグ)"),
        Ok(_) => panic!("{label}: エラーを期待したが Ok だった (実装バグ)"),
    }
}

/// UnsupportedTransferCoding を確認する
fn assert_unsupported_transfer_coding<T>(result: Result<T, Error>, label: &str) {
    match result {
        Err(Error::UnsupportedTransferCoding) => {}
        Err(other) => {
            panic!("{label}: UnsupportedTransferCoding を期待したが {other:?} だった (実装バグ)")
        }
        Ok(_) => panic!("{label}: エラーを期待したが Ok だった (実装バグ)"),
    }
}

/// パラメータ ABNF 違反のエラーメッセージ
const INVALID_TRANSFER_PARAMETER: &str =
    "invalid Transfer-Encoding: invalid transfer-coding parameter";

/// 圧縮コーディングのパラメータ拒否のエラーメッセージ
const COMPRESSION_PARAMETER: &str = "invalid Transfer-Encoding: compression coding does not accept parameters (RFC 9112 Section 7.2)";

/// chunked のパラメータ拒否のエラーメッセージ
const CHUNKED_PARAMETER: &str =
    "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)";

/// リクエストの Transfer-Encoding 値が InvalidData になることを確認する
fn assert_request_te_invalid(te_value: &str, expected: &str) {
    let mut decoder = RequestDecoder::new();
    let request =
        format!("POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: {te_value}\r\n\r\n");
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_invalid_data_message(
        decoder.decode_headers(),
        expected,
        &format!("リクエスト Transfer-Encoding: {te_value:?}"),
    );
}

/// レスポンスの Transfer-Encoding 値が InvalidData になることを確認する
fn assert_response_te_invalid(te_value: &str, expected: &str) {
    let mut decoder = ResponseDecoder::new();
    let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {te_value}\r\n\r\n");
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_invalid_data_message(
        decoder.decode_headers(),
        expected,
        &format!("レスポンス Transfer-Encoding: {te_value:?}"),
    );
}

/// UnsupportedTransferCoding の Display は RFC 9112 Section 6.1 を示す
#[test]
fn test_unsupported_transfer_coding_display() {
    assert_eq!(
        Error::UnsupportedTransferCoding.to_string(),
        "unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)"
    );
}

/// 304 Not Modified で構文上有効な Transfer-Encoding は受理される
///
/// RFC 9112 Section 6.1: 304 では GET に適用されたであろう転送コーディングを
/// 示すために Transfer-Encoding を送ってもよい。
#[test]
fn test_304_accepts_valid_transfer_encoding() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 304 Not Modified\r\nTransfer-Encoding: gzip\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::None);
}

/// HEAD レスポンスで構文上有効な Transfer-Encoding は受理される
///
/// RFC 9112 Section 6.1: HEAD 応答では GET に適用されたであろう転送コーディングを
/// 示すために Transfer-Encoding を送ってもよい。
#[test]
fn test_head_accepts_valid_transfer_encoding() {
    let mut decoder = ResponseDecoder::new();
    decoder.set_request_method("HEAD");
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::None);
}

/// HEAD / 304 は BodyKind::None でも chunked ヘッダーなら is_chunked が true になる
#[test]
fn test_head_and_304_chunked_header_is_chunked_with_body_kind_none() {
    for (method, status, reason) in [(Some("HEAD"), 200, "OK"), (None, 304, "Not Modified")] {
        let mut decoder = ResponseDecoder::new();
        if let Some(method) = method {
            decoder.set_request_method(method);
        }
        let response = format!("HTTP/1.1 {status} {reason}\r\nTransfer-Encoding: chunked\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            body_kind,
            BodyKind::None,
            "HEAD / 304 は Transfer-Encoding: chunked でも BodyKind::None になるはず (実装バグ)"
        );
        assert!(
            head.is_chunked(),
            "HEAD / 304 の chunked ヘッダーは is_chunked が true になるはず (実装バグ)"
        );
    }
}

/// 1xx / 204 で Transfer-Encoding と Content-Length の両方があればエラー
///
/// RFC 9112 Section 6.1 の Transfer-Encoding 禁止を Content-Length 禁止より先に返す。
#[test]
fn test_1xx_204_rejects_transfer_encoding_and_content_length() {
    for (status, reason) in [
        (100, "Continue"),
        (101, "Switching Protocols"),
        (204, "No Content"),
    ] {
        let mut decoder = ResponseDecoder::new();
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nTransfer-Encoding: chunked\r\nContent-Length: 100\r\n\r\n"
        );
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        assert_invalid_data_message(
            decoder.decode_headers(),
            &format!("Transfer-Encoding not allowed for {status} response (RFC 9112 Section 6.1)"),
            &format!("{status} + Transfer-Encoding + Content-Length"),
        );
    }
}

/// 1xx / 204 に Content-Length があるとエラー
///
/// RFC 9110 Section 8.6: 1xx / 204 に Content-Length を送ってはならない。
/// `Content-Length: 0` もヘッダーの存在として拒否する。
#[test]
fn test_1xx_204_reject_content_length() {
    for (status, reason) in [
        (100, "Continue"),
        (101, "Switching Protocols"),
        (204, "No Content"),
    ] {
        for value in ["0", "5", "abc"] {
            let mut decoder = ResponseDecoder::new();
            let response = format!("HTTP/1.1 {status} {reason}\r\nContent-Length: {value}\r\n\r\n");
            decoder
                .feed(response.as_bytes())
                .expect("ボディのデコードは成功するはず (実装バグ)");

            assert_invalid_data_message(
                decoder.decode_headers(),
                &format!("Content-Length not allowed for {status} response (RFC 9110 Section 8.6)"),
                &format!("{status} + Content-Length: {value}"),
            );
        }
    }
}

/// 1xx / 204 に Transfer-Encoding があるとエラー
///
/// RFC 9112 Section 6.1: 1xx / 204 に Transfer-Encoding を送ってはならない。
/// 空の Transfer-Encoding もヘッダーの存在として拒否する。
#[test]
fn test_1xx_204_reject_transfer_encoding() {
    for (status, reason) in [
        (100, "Continue"),
        (101, "Switching Protocols"),
        (204, "No Content"),
    ] {
        for value in [
            "gzip",
            "chunked",
            "",
            "bad/token",
            "chunked, chunked",
            "chunked; q=1",
        ] {
            let mut decoder = ResponseDecoder::new();
            let response =
                format!("HTTP/1.1 {status} {reason}\r\nTransfer-Encoding: {value}\r\n\r\n");
            decoder
                .feed(response.as_bytes())
                .expect("ボディのデコードは成功するはず (実装バグ)");

            assert_invalid_data_message(
                decoder.decode_headers(),
                &format!(
                    "Transfer-Encoding not allowed for {status} response (RFC 9112 Section 6.1)"
                ),
                &format!("{status} + Transfer-Encoding: {value:?}"),
            );
        }
    }
}

/// HEAD リクエストへの 1xx / 204 応答でも禁止ヘッダーは拒否される
///
/// 1xx / 204 の禁止は HEAD 応答の Content-Length / Transfer-Encoding 許可より優先する。
#[test]
fn test_head_with_1xx_204_rejects_forbidden_headers() {
    for status in [100u16, 101, 204] {
        for (header, expected) in [
            (
                "Content-Length: 5\r\n",
                format!("Content-Length not allowed for {status} response (RFC 9110 Section 8.6)"),
            ),
            (
                "Transfer-Encoding: chunked\r\n",
                format!(
                    "Transfer-Encoding not allowed for {status} response (RFC 9112 Section 6.1)"
                ),
            ),
            (
                "Transfer-Encoding: bad/token\r\n",
                format!(
                    "Transfer-Encoding not allowed for {status} response (RFC 9112 Section 6.1)"
                ),
            ),
        ] {
            let mut decoder = ResponseDecoder::new();
            decoder.set_request_method("HEAD");
            let response = format!("HTTP/1.1 {status} OK\r\n{header}\r\n");
            decoder
                .feed(response.as_bytes())
                .expect("ボディのデコードは成功するはず (実装バグ)");

            assert_invalid_data_message(
                decoder.decode_headers(),
                &expected,
                &format!("HEAD + {status} + {header:?}"),
            );
        }
    }
}

/// 304 / HEAD で不正な Content-Length はエラー
#[test]
fn test_304_head_reject_invalid_content_length() {
    for (label, method, status, reason) in [
        ("304", None, 304, "Not Modified"),
        ("HEAD", Some("HEAD"), 200, "OK"),
    ] {
        let mut decoder = ResponseDecoder::new();
        if let Some(method) = method {
            decoder.set_request_method(method);
        }
        let response = format!("HTTP/1.1 {status} {reason}\r\nContent-Length: abc\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        assert_invalid_data_message(
            decoder.decode_headers(),
            "invalid Content-Length: not a number",
            &format!("{label} + Content-Length: abc"),
        );
    }
}

/// 304 / HEAD で値の異なるカンマ区切り Content-Length と重複ヘッダー行はエラー
///
/// RFC 9112 Section 6.3 item 5: 値の異なる Content-Length は回復不能エラーとして扱う。
#[test]
fn test_304_head_reject_mismatched_content_length() {
    for (label, method, status, reason) in [
        ("304", None, 304, "Not Modified"),
        ("HEAD", Some("HEAD"), 200, "OK"),
    ] {
        for (headers, expected) in [
            (
                "Content-Length: 5, 10\r\n",
                "invalid Content-Length: mismatched values in list",
            ),
            (
                "Content-Length: 5\r\nContent-Length: 10\r\n",
                "invalid Content-Length: mismatched values",
            ),
        ] {
            let mut decoder = ResponseDecoder::new();
            if let Some(method) = method {
                decoder.set_request_method(method);
            }
            let response = format!("HTTP/1.1 {status} {reason}\r\n{headers}\r\n");
            decoder
                .feed(response.as_bytes())
                .expect("ボディのデコードは成功するはず (実装バグ)");

            assert_invalid_data_message(
                decoder.decode_headers(),
                expected,
                &format!("{label} + {headers:?}"),
            );
        }
    }
}

/// 304 / HEAD で構文不正な Transfer-Encoding はエラー
#[test]
fn test_304_head_reject_invalid_transfer_encoding() {
    for (label, method, status, reason) in [
        ("304", None, 304, "Not Modified"),
        ("HEAD", Some("HEAD"), 200, "OK"),
    ] {
        for (value, expected) in [
            ("bad/token", "invalid Transfer-Encoding: not a valid token"),
            (
                "chunked, chunked",
                "invalid Transfer-Encoding: duplicate chunked",
            ),
            (
                "chunked; q=1",
                "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
            ),
            ("gzip; q", INVALID_TRANSFER_PARAMETER),
            ("gzip; foo=bar", COMPRESSION_PARAMETER),
            ("gzip; foo = bar", COMPRESSION_PARAMETER),
        ] {
            let mut decoder = ResponseDecoder::new();
            if let Some(method) = method {
                decoder.set_request_method(method);
            }
            let response =
                format!("HTTP/1.1 {status} {reason}\r\nTransfer-Encoding: {value}\r\n\r\n");
            decoder
                .feed(response.as_bytes())
                .expect("ボディのデコードは成功するはず (実装バグ)");

            assert_invalid_data_message(
                decoder.decode_headers(),
                expected,
                &format!("{label} + Transfer-Encoding: {value:?}"),
            );
        }
    }
}

/// 304 / HEAD で Transfer-Encoding と Content-Length が共存するとエラー
#[test]
fn test_304_head_reject_transfer_encoding_and_content_length() {
    for (label, method, status, reason) in [
        ("304", None, 304, "Not Modified"),
        ("HEAD", Some("HEAD"), 200, "OK"),
    ] {
        let mut decoder = ResponseDecoder::new();
        if let Some(method) = method {
            decoder.set_request_method(method);
        }
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n"
        );
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        assert_invalid_data_message(
            decoder.decode_headers(),
            "invalid message: both Transfer-Encoding and Content-Length",
            &format!("{label} + Transfer-Encoding + Content-Length"),
        );
    }
}

/// 304 / HEAD で同一値のカンマ区切り Content-Length と重複ヘッダー行は受理される
///
/// RFC 9112 Section 6.3 item 5 の例外と、デコーダーの同一値重複行の受理方針に従う。
#[test]
fn test_304_head_accept_same_value_content_length() {
    for (label, method, status, reason) in [
        ("304", None, 304, "Not Modified"),
        ("HEAD", Some("HEAD"), 200, "OK"),
    ] {
        for headers in [
            "Content-Length: 5, 5\r\n",
            "Content-Length: 5\r\nContent-Length: 5\r\n",
        ] {
            let mut decoder = ResponseDecoder::new();
            if let Some(method) = method {
                decoder.set_request_method(method);
            }
            let response = format!("HTTP/1.1 {status} {reason}\r\n{headers}\r\n");
            decoder
                .feed(response.as_bytes())
                .expect("ボディのデコードは成功するはず (実装バグ)");

            let result = decoder
                .decode_headers()
                .expect("結果は存在するはず (実装バグ)")
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                result.1,
                BodyKind::None,
                "{label}: BodyKind::None になるはず (実装バグ)"
            );
        }
    }
}

/// 304 / HEAD で空の Transfer-Encoding は受理される
#[test]
fn test_304_head_accept_empty_transfer_encoding() {
    for (label, method, status, reason) in [
        ("304", None, 304, "Not Modified"),
        ("HEAD", Some("HEAD"), 200, "OK"),
    ] {
        let mut decoder = ResponseDecoder::new();
        if let Some(method) = method {
            decoder.set_request_method(method);
        }
        let response = format!("HTTP/1.1 {status} {reason}\r\nTransfer-Encoding:\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let result = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            result.1,
            BodyKind::None,
            "{label}: BodyKind::None になるはず (実装バグ)"
        );
    }
}

/// 1xx / 204 に禁止ヘッダーがなければ BodyKind::None になる
#[test]
fn test_1xx_204_without_forbidden_headers_is_none() {
    for (status, reason) in [
        (100, "Continue"),
        (101, "Switching Protocols"),
        (204, "No Content"),
    ] {
        let mut decoder = ResponseDecoder::new();
        let response = format!("HTTP/1.1 {status} {reason}\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let result = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            result.1,
            BodyKind::None,
            "{status}: BodyKind::None になるはず (実装バグ)"
        );
    }
}

/// HTTP/1.0 と RTSP/1.0 の 1xx / 204 でも Content-Length は拒否される
///
/// RFC 9110 Section 8.6 の禁止は HTTP/1.1 に限定されない。本ライブラリは
/// エンコーダーと対称に version を問わず拒否する。
#[test]
fn test_non_http11_1xx_204_rejects_content_length() {
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        for (status, reason) in [
            (100, "Continue"),
            (101, "Switching Protocols"),
            (204, "No Content"),
        ] {
            let mut decoder = ResponseDecoder::new();
            let response = format!("{version} {status} {reason}\r\nContent-Length: 5\r\n\r\n");
            decoder
                .feed(response.as_bytes())
                .expect("ボディのデコードは成功するはず (実装バグ)");

            assert_invalid_data_message(
                decoder.decode_headers(),
                &format!("Content-Length not allowed for {status} response (RFC 9110 Section 8.6)"),
                &format!("{version} + {status} + Content-Length"),
            );
        }
    }
}

/// HEAD 応答と 304 では Content-Length に max_body_size を適用しない
///
/// ボディを持たないため、Content-Length が max_body_size を超えても
/// BodyKind::None を返す。
#[test]
fn test_304_head_do_not_apply_max_body_size() {
    let limits = DecoderLimits {
        max_body_size: 5,
        ..DecoderLimits::default()
    };
    for (label, method, status, reason) in [
        ("304", None, 304, "Not Modified"),
        ("HEAD", Some("HEAD"), 200, "OK"),
    ] {
        let mut decoder = ResponseDecoder::with_limits(limits.clone());
        if let Some(method) = method {
            decoder.set_request_method(method);
        }
        let response = format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 100\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let result = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            result.1,
            BodyKind::None,
            "{label}: max_body_size に関係なく BodyKind::None になるはず (実装バグ)"
        );
    }
}

// --- Transfer-Encoding の RFC 準拠処理 ---

/// レスポンス Transfer-Encoding: gzip, chunked → Chunked
#[test]
fn test_response_te_gzip_chunked_is_chunked() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::Chunked);
}

/// レスポンス Transfer-Encoding: gzip, chunked の chunked ボディをデコードできる
#[test]
fn test_response_te_gzip_chunked_decodes_body() {
    let mut decoder = ResponseDecoder::new();
    let response =
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // gzip は展開せず、chunked フレーミングをデコードした生の内容を返す
    let response = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        response.body_bytes(),
        Some(&b"hello"[..]),
        "gzip, chunked のレスポンスは chunked フレーミングをデコードして生の内容を返すはず"
    );
}

/// レスポンス Transfer-Encoding: gzip → CloseDelimited
#[test]
fn test_response_te_gzip_is_close_delimited() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::CloseDelimited);
}

/// レスポンス Transfer-Encoding: chunked, gzip → CloseDelimited (chunked が最後でない)
#[test]
fn test_response_te_chunked_gzip_is_close_delimited() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, gzip\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::CloseDelimited);
}

/// レスポンス Transfer-Encoding: deflate, chunked → Chunked
#[test]
fn test_response_te_deflate_chunked_is_chunked() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: deflate, chunked\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::Chunked);
}

/// レスポンスで Transfer-Encoding と Content-Length 両方ある場合はエラー
///
/// RFC 9112 Section 6.3 (3): "Such a message might indicate an attempt to
/// perform request smuggling (Section 11.2) or response splitting
/// (Section 11.1) and ought to be handled as an error."
/// RFC 9112 Section 6.1: "the server MUST close the connection after
/// responding to such a request to avoid the potential attacks."
///
/// 旧挙動では silent に TE 優先で受理していたが、smuggling / response
/// splitting (CWE-444 / CWE-113) の兆候を上位層が検知できなくなるため、
/// リクエスト経路と対称にエラー化する。
#[test]
fn test_response_te_and_cl_is_rejected() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 100\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(
        result.is_err(),
        "TE + CL の組合せは smuggling 兆候として reject される想定 (RFC 9112 Section 6.3)"
    );
}

/// リクエスト Transfer-Encoding: gzip → framing fault
#[test]
fn test_request_te_gzip_error() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: gzip\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    assert_invalid_data_message(
        decoder.decode_headers(),
        "invalid Transfer-Encoding: chunked must be the final coding",
        "リクエスト Transfer-Encoding: gzip",
    );
}

/// リクエスト Transfer-Encoding: gzip, chunked → 未対応コーディング
#[test]
fn test_request_te_gzip_chunked_error() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: gzip, chunked\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    assert_unsupported_transfer_coding(
        decoder.decode_headers(),
        "リクエスト Transfer-Encoding: gzip, chunked",
    );
}

/// リクエスト Transfer-Encoding: chunked, gzip → framing fault
#[test]
fn test_request_te_chunked_gzip_error() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked, gzip\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    assert_invalid_data_message(
        decoder.decode_headers(),
        "invalid Transfer-Encoding: chunked must be the final coding",
        "リクエスト Transfer-Encoding: chunked, gzip",
    );
}

/// 複数行の Transfer-Encoding は最後のコーディングで判定する
#[test]
fn test_request_te_multiple_headers_use_last_coding() {
    // 2 行目の最後が chunked なので未対応コーディング
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_unsupported_transfer_coding(
        decoder.decode_headers(),
        "リクエスト Transfer-Encoding: gzip + chunked",
    );

    // 2 行目の最後が gzip なので framing fault
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: gzip\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_invalid_data_message(
        decoder.decode_headers(),
        "invalid Transfer-Encoding: chunked must be the final coding",
        "リクエスト Transfer-Encoding: chunked + gzip",
    );
}

/// 空要素の混在、大文字小文字、3 コーディングでも最後の有効トークンで判定する
#[test]
fn test_request_te_empty_elements_case_and_three_codings() {
    // 空要素を無視して chunked のみになる
    for te_value in [",chunked", "chunked,,"] {
        let mut decoder = RequestDecoder::new();
        let request =
            format!("POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: {te_value}\r\n\r\n");
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            body_kind,
            BodyKind::Chunked,
            "Transfer-Encoding: {te_value:?} は chunked になるはず"
        );
    }

    // chunked が最終で他のコーディングを含む
    for te_value in ["gzip,,chunked", "GZIP, CHUNKED", "gzip, deflate, chunked"] {
        let mut decoder = RequestDecoder::new();
        let request =
            format!("POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: {te_value}\r\n\r\n");
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_unsupported_transfer_coding(
            decoder.decode_headers(),
            &format!("リクエスト Transfer-Encoding: {te_value}"),
        );
    }

    // chunked が最終でない
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: CHUNKED, gzip\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_invalid_data_message(
        decoder.decode_headers(),
        "invalid Transfer-Encoding: chunked must be the final coding",
        "リクエスト Transfer-Encoding: CHUNKED, gzip",
    );
}

/// リクエストの Transfer-Encoding 構文エラーは分類より先に返る
#[test]
fn test_request_te_syntax_errors_precede_classification() {
    for (te_value, expected) in [
        ("chu/nked", "invalid Transfer-Encoding: not a valid token"),
        (
            "chunked, chunked",
            "invalid Transfer-Encoding: duplicate chunked",
        ),
        (
            "chunked; q=1",
            "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
        ),
        (
            "gzip, bad/token",
            "invalid Transfer-Encoding: not a valid token",
        ),
        (
            "gzip, chunked; q=1",
            "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
        ),
        ("gzip;", INVALID_TRANSFER_PARAMETER),
        ("gzip; q", INVALID_TRANSFER_PARAMETER),
        ("gzip; =x", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=\"unterminated", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=\"ok\"x", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=bad/value", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=bar=baz", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=bar;", INVALID_TRANSFER_PARAMETER),
        ("gzip;;q=bar", INVALID_TRANSFER_PARAMETER),
        ("gzip; ;q=bar", INVALID_TRANSFER_PARAMETER),
        ("gzip; q = bad/value", INVALID_TRANSFER_PARAMETER),
        ("gzip; foo = bar; baz", INVALID_TRANSFER_PARAMETER),
        ("foo; bar\u{00A0}=baz", INVALID_TRANSFER_PARAMETER),
        ("foo; \u{00A0}bar=baz", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=\u{00A0}1", INVALID_TRANSFER_PARAMETER),
        ("gzip; foo=bar", COMPRESSION_PARAMETER),
        ("gzip; foo=bar, chunked", COMPRESSION_PARAMETER),
        ("gzip; foo = bar", COMPRESSION_PARAMETER),
        ("GZIP; foo=\"bar\"", COMPRESSION_PARAMETER),
        ("x-gzip; q=1", COMPRESSION_PARAMETER),
        ("deflate; q=1", COMPRESSION_PARAMETER),
        ("compress; q=1", COMPRESSION_PARAMETER),
        ("x-compress; q=1", COMPRESSION_PARAMETER),
    ] {
        let mut decoder = RequestDecoder::new();
        let request =
            format!("POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: {te_value}\r\n\r\n");
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_invalid_data_message(
            decoder.decode_headers(),
            expected,
            &format!("リクエスト Transfer-Encoding: {te_value}"),
        );
    }
}

/// リクエストの Transfer-Encoding 構文エラーは Content-Length の共存エラーより先に返る
#[test]
fn test_request_te_syntax_errors_precede_content_length_conflict() {
    for (te_value, expected) in [
        (
            "chunked, chunked",
            "invalid Transfer-Encoding: duplicate chunked",
        ),
        (
            "gzip, bad/token",
            "invalid Transfer-Encoding: not a valid token",
        ),
        (
            "gzip, chunked; q=1",
            "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
        ),
        ("gzip; q", INVALID_TRANSFER_PARAMETER),
        ("gzip; foo=bar", COMPRESSION_PARAMETER),
    ] {
        let mut decoder = RequestDecoder::new();
        let request = format!(
            "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: {te_value}\r\nContent-Length: 5\r\n\r\n"
        );
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_invalid_data_message(
            decoder.decode_headers(),
            expected,
            &format!("リクエスト Transfer-Encoding: {te_value}, Content-Length: 5"),
        );
    }
}

/// リクエストの framing fault は Content-Length のエラーより先に返る
#[test]
fn test_request_te_framing_fault_precedes_content_length_errors() {
    for (te_value, content_length) in [
        ("gzip", "5"),
        ("gzip", "abc"),
        ("chunked, gzip", "5"),
        ("chunked, gzip", "abc"),
    ] {
        let mut decoder = RequestDecoder::new();
        let request = format!(
            "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: {te_value}\r\nContent-Length: {content_length}\r\n\r\n"
        );
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_invalid_data_message(
            decoder.decode_headers(),
            "invalid Transfer-Encoding: chunked must be the final coding",
            &format!("リクエスト Transfer-Encoding: {te_value}, Content-Length: {content_length}"),
        );
    }
}

/// リクエストの未対応コーディングは Content-Length のエラーより先に返る
#[test]
fn test_request_te_unsupported_coding_precedes_content_length_errors() {
    for content_length in ["5", "abc"] {
        let mut decoder = RequestDecoder::new();
        let request = format!(
            "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: gzip, chunked\r\nContent-Length: {content_length}\r\n\r\n"
        );
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_unsupported_transfer_coding(
            decoder.decode_headers(),
            &format!(
                "リクエスト Transfer-Encoding: gzip, chunked, Content-Length: {content_length}"
            ),
        );
    }
}

/// リクエスト Transfer-Encoding: chunked → OK
#[test]
fn test_request_te_chunked_ok() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::Chunked);
}

// --- 空の Transfer-Encoding ヘッダー ---

/// Transfer-Encoding の値が空または空要素だけの 3 パターン
///
/// RFC 9110 Section 5.6.1.2 の空リスト要素の無視はフィールド値の解析規則であり、
/// Transfer-Encoding ヘッダー自体の存在を否定しない。ヘッダーの存在判定は
/// トークン解析の結果と分けて行われる必要がある。
const EMPTY_TRANSFER_ENCODING_VALUES: [&str; 3] = ["", ",", "   "];

/// 空の Transfer-Encoding だけのリクエストはエラー
///
/// RFC 9112 Section 6.3 item 4: Transfer-Encoding ヘッダーが存在し、
/// chunked が最終エンコーディングでないリクエストは 400 と接続クローズが必要。
#[test]
fn test_request_empty_te_only_error() {
    for value in EMPTY_TRANSFER_ENCODING_VALUES {
        let mut decoder = RequestDecoder::new();
        let request =
            format!("POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: {value}\r\n\r\n");
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let err = decoder
            .decode_headers()
            .expect_err("空の Transfer-Encoding だけのリクエストはエラーになるはず");
        assert!(
            matches!(err, Error::InvalidData(_)),
            "InvalidData を期待したが {err:?} だった (value={value:?})"
        );
        assert!(
            err.to_string().contains("invalid Transfer-Encoding"),
            "Transfer-Encoding のエラーを期待したが {err} だった (value={value:?})"
        );
    }
}

/// 空の Transfer-Encoding と Content-Length の共存はエラー (リクエスト)
///
/// RFC 9112 Section 6.3 item 3: Transfer-Encoding と Content-Length の
/// 共存はエラーとして扱うべき。
#[test]
fn test_request_empty_te_and_cl_error() {
    for value in EMPTY_TRANSFER_ENCODING_VALUES {
        let mut decoder = RequestDecoder::new();
        let request = format!(
            "POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: {value}\r\nContent-Length: 5\r\n\r\nhello"
        );
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let err = decoder
            .decode_headers()
            .expect_err("空の Transfer-Encoding と Content-Length の共存はエラーになるはず");
        assert!(
            matches!(err, Error::InvalidData(_)),
            "InvalidData を期待したが {err:?} だった (value={value:?})"
        );
        assert!(
            err.to_string()
                .contains("both Transfer-Encoding and Content-Length"),
            "TE と CL の共存エラーを期待したが {err} だった (value={value:?})"
        );
    }
}

/// 空の Transfer-Encoding だけのレスポンスは close-delimited
///
/// RFC 9112 Section 6.3 item 4: Transfer-Encoding ヘッダーが存在し、
/// chunked が最終エンコーディングでないレスポンスは close-delimited。
#[test]
fn test_response_empty_te_only_is_close_delimited() {
    for value in EMPTY_TRANSFER_ENCODING_VALUES {
        let mut decoder = ResponseDecoder::new();
        let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {value}\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            body_kind,
            BodyKind::CloseDelimited,
            "空の Transfer-Encoding ({value:?}) だけのレスポンスは close-delimited になるはず"
        );
        assert!(
            !head.is_chunked(),
            "空の Transfer-Encoding ({value:?}) は chunked ではないはず"
        );
        assert_eq!(
            head.content_length()
                .expect("Content-Length の解析は成功するはず (実装バグ)"),
            None,
            "空の Transfer-Encoding ({value:?}) で Content-Length を返してはならない"
        );
        let expected = value.trim_matches(|c| c == ' ' || c == '\t');
        assert_eq!(
            head.get_header("Transfer-Encoding"),
            Some(expected),
            "空の Transfer-Encoding ({value:?}) のヘッダー値が保持されるはず"
        );
    }
}

/// 空の Transfer-Encoding だけのレスポンスは EOF まで close-delimited として読み取れる
///
/// RFC 9112 Section 6.3 item 4: Transfer-Encoding ヘッダーが存在し、
/// chunked が最終エンコーディングでないレスポンスは接続が閉じるまでがボディ。
#[test]
fn test_response_empty_te_close_delimited_completes_with_eof() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: \r\n\r\nhello")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // EOF 通知前は close-delimited のボディが未完なので decode() は None
    assert!(
        decoder
            .decode()
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .is_none()
    );
    assert!(
        decoder.is_close_delimited(),
        "空の Transfer-Encoding だけのレスポンスは close-delimited のはず"
    );

    // EOF を通知するとバッファのボディをすべて取得して完了する
    decoder.mark_eof();
    let response = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(response.body_bytes(), Some(&b"hello"[..]));
}

/// 空の Transfer-Encoding と Content-Length の共存はエラー (レスポンス)
///
/// RFC 9112 Section 6.3 item 3: Transfer-Encoding と Content-Length の
/// 共存はエラーとして扱うべき。ヘッダーの値が空でもヘッダーが存在する以上
/// Content-Length を採用してはならない。
#[test]
fn test_response_empty_te_and_cl_error() {
    for value in EMPTY_TRANSFER_ENCODING_VALUES {
        let mut decoder = ResponseDecoder::new();
        let response = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: {value}\r\nContent-Length: 5\r\n\r\nhello"
        );
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let err = decoder
            .decode_headers()
            .expect_err("空の Transfer-Encoding と Content-Length の共存はエラーになるはず");
        assert!(
            matches!(err, Error::InvalidData(_)),
            "InvalidData を期待したが {err:?} だった (value={value:?})"
        );
        assert!(
            err.to_string()
                .contains("both Transfer-Encoding and Content-Length"),
            "TE と CL の共存エラーを期待したが {err} だった (value={value:?})"
        );
    }
}

/// 空要素と chunked の組み合わせは chunked として扱う (レスポンス)
///
/// RFC 9110 Section 5.6.1.2: 空リスト要素は無視される。ヘッダー自体は存在し、
/// chunked が最終エンコーディングなので chunked フレーミングになる。
#[test]
fn test_response_te_empty_list_element_and_chunked_is_chunked() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: ,chunked\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (head, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::Chunked);
    assert!(head.is_chunked(), "chunked として判定されるはず");
    assert_eq!(
        head.content_length()
            .expect("Content-Length の解析は成功するはず (実装バグ)"),
        None,
        "chunked では Content-Length を返してはならない"
    );
    assert_eq!(
        head.get_header("Transfer-Encoding"),
        Some(",chunked"),
        "Transfer-Encoding のヘッダー値が保持されるはず"
    );
}

// --- Content-Length カンマ区切り対応 ---

/// Content-Length: 42, 42 → 42 として処理
#[test]
fn test_cl_comma_same_values_ok() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 42, 42\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::ContentLength(42));
}

/// Content-Length: 42, 42, 42 → 42 として処理
#[test]
fn test_cl_comma_three_same_values_ok() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 42, 42, 42\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result.1, BodyKind::ContentLength(42));
}

/// Content-Length: 42, 43 → エラー (値が一致しない)
#[test]
fn test_cl_comma_different_values_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 42, 43\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

/// Content-Length: 42, → 受理 (RFC 9110 Section 5.6.1.2: empty list element MUST be ignored)
#[test]
fn test_cl_comma_trailing_comma_accepted() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: 42,\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::ContentLength(42));
}

/// Content-Length: ,42 → 受理 (RFC 9110 Section 5.6.1.2: empty list element MUST be ignored)
#[test]
fn test_cl_comma_leading_comma_accepted() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: ,42\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::ContentLength(42));
}

/// Content-Length: , → エラー (空要素のみ)
#[test]
fn test_cl_comma_empty_only_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nContent-Length: ,\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
}

// ========================================
// HTTP/1.1 以外 + Transfer-Encoding 拒否テスト
// (RFC 9112 Section 6.1 / RFC 2326 Section 5)
// リクエスト側は decode_body.rs の `http10_with_transfer_encoding_should_fail` で網羅する。
// ========================================

#[test]
fn test_response_http10_transfer_encoding_error() {
    // HTTP/1.0 + Transfer-Encoding は version エラーになる。パラメータエラーや
    // BWS より version 検査が先に行われることを確認する。
    for te_value in ["chunked", "gzip; q", "gzip; foo=bar", "foo; bar = baz"] {
        let mut decoder = ResponseDecoder::new();
        let response = format!("HTTP/1.0 200 OK\r\nTransfer-Encoding: {te_value}\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_invalid_data_message(
            decoder.decode_headers(),
            "Transfer-Encoding is only defined for HTTP/1.1",
            &format!("HTTP/1.0 レスポンス Transfer-Encoding: {te_value:?}"),
        );
    }
}

#[test]
fn test_response_http11_transfer_encoding_ok() {
    // HTTP/1.1 + Transfer-Encoding は正常
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_ok());
}

/// HTTP/1.1 以外の version で Transfer-Encoding が付いた bodyless 応答と
/// CONNECT 2xx 応答は version 検査で拒否される
#[test]
fn test_response_non_http11_transfer_encoding_bodyless_and_connect_error() {
    let cases = [
        (Some("HEAD"), 200, "OK"),
        (None, 100, "Continue"),
        (None, 101, "Switching Protocols"),
        (None, 204, "No Content"),
        (None, 304, "Not Modified"),
        (Some("CONNECT"), 200, "OK"),
        (Some("CONNECT"), 204, "No Content"),
    ];

    // HTTP/1.0 と RTSP/1.0 の bodyless / CONNECT 2xx 応答について、
    // chunked と空の Transfer-Encoding の全組み合わせを検証する
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        for &(method, status, reason) in &cases {
            for te_value in ["chunked", ""] {
                let te_line = if te_value.is_empty() {
                    "Transfer-Encoding:"
                } else {
                    "Transfer-Encoding: chunked"
                };
                let response = format!("{version} {status} {reason}\r\n{te_line}\r\n\r\n");
                let mut decoder = ResponseDecoder::new();
                if let Some(method) = method {
                    decoder.set_request_method(method);
                }
                decoder
                    .feed(response.as_bytes())
                    .expect("ボディのデコードは成功するはず (実装バグ)");
                let err = match decoder.decode_headers() {
                    Ok(result) => {
                        panic!(
                            "{version} {status} method={method:?} TE={te_value:?}: エラーになるはず: {result:?}"
                        );
                    }
                    Err(err) => err,
                };
                match err {
                    Error::InvalidData(message) => {
                        assert_eq!(
                            message, "Transfer-Encoding is only defined for HTTP/1.1",
                            "{version} {status} method={method:?} TE={te_value:?}: エラーメッセージが異なる"
                        );
                    }
                    other => {
                        panic!(
                            "{version} {status} method={method:?} TE={te_value:?}: InvalidData を期待したが {other:?} だった"
                        );
                    }
                }
                assert!(
                    !decoder.is_tunnel(),
                    "{version} {status} method={method:?} TE={te_value:?}: version 検査エラー後はトンネルモードにならないはず"
                );
            }
        }
    }

    // HTTP/0.9 と将来の HTTP/1.2 の HEAD 応答も version 完全一致検査で拒否する
    for version in ["HTTP/0.9", "HTTP/1.2"] {
        let response = format!("{version} 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        let mut decoder = ResponseDecoder::new();
        decoder.set_request_method("HEAD");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let err = decoder
            .decode_headers()
            .expect_err("HEAD 応答 + TE はエラーになるはず");
        match err {
            Error::InvalidData(message) => {
                assert_eq!(
                    message, "Transfer-Encoding is only defined for HTTP/1.1",
                    "{version} の HEAD 応答 + TE のエラーメッセージが異なる"
                );
            }
            other => {
                panic!("{version} の HEAD 応答 + TE: InvalidData を期待したが {other:?} だった");
            }
        }
        assert!(
            !decoder.is_tunnel(),
            "{version} の HEAD 応答 + TE: version 検査エラー後はトンネルモードにならないはず"
        );
    }
}

// ========================================
// chunked パラメータ拒否テスト (RFC 9112 Section 7.1)
// ========================================

#[test]
fn test_request_chunked_with_params_error() {
    // chunked はパラメータを定義していない (RFC 9112 Section 7.1)
    for te_value in ["chunked; q=1.0", "chunked;", "chunked; =x", "chunked; q"] {
        assert_request_te_invalid(te_value, CHUNKED_PARAMETER);
    }
}

#[test]
fn test_response_chunked_with_params_error() {
    // chunked はパラメータを定義していない (RFC 9112 Section 7.1)
    for te_value in ["chunked; q=1.0", "chunked;", "chunked; =x", "chunked; q"] {
        assert_response_te_invalid(te_value, CHUNKED_PARAMETER);
    }
}

/// レスポンスの Transfer-Encoding パラメータ ABNF と圧縮コーディングのパラメータを検証する
#[test]
fn test_response_te_parameter_abnf_validation() {
    for (te_value, expected) in [
        ("gzip;", INVALID_TRANSFER_PARAMETER),
        ("gzip; q", INVALID_TRANSFER_PARAMETER),
        ("gzip; =x", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=\"unterminated", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=\"ok\"x", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=bad/value", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=bar=baz", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=bar;", INVALID_TRANSFER_PARAMETER),
        ("gzip;;q=bar", INVALID_TRANSFER_PARAMETER),
        ("gzip; ;q=bar", INVALID_TRANSFER_PARAMETER),
        ("gzip; q = bad/value", INVALID_TRANSFER_PARAMETER),
        ("gzip; foo = bar; baz", INVALID_TRANSFER_PARAMETER),
        ("foo; bar\u{00A0}=baz", INVALID_TRANSFER_PARAMETER),
        ("foo; \u{00A0}bar=baz", INVALID_TRANSFER_PARAMETER),
        ("gzip; q=\u{00A0}1", INVALID_TRANSFER_PARAMETER),
        ("gzip; foo=bar", COMPRESSION_PARAMETER),
        ("gzip; foo=bar, chunked", COMPRESSION_PARAMETER),
        ("GZIP; foo=\"bar\"", COMPRESSION_PARAMETER),
        ("x-gzip; q=1", COMPRESSION_PARAMETER),
        ("deflate; q=1", COMPRESSION_PARAMETER),
        ("compress; q=1", COMPRESSION_PARAMETER),
        ("x-compress; q=1", COMPRESSION_PARAMETER),
        ("gzip; foo = bar", COMPRESSION_PARAMETER),
    ] {
        assert_response_te_invalid(te_value, expected);
    }
}

/// 未知コーディングの正当なパラメータ、quoted-string 内の区切り、受信者の BWS を受理する
#[test]
fn test_transfer_encoding_valid_parameters_and_bws() {
    for te_value in [
        "foo; bar=baz, chunked",
        "foo; bar=\"baz\", chunked",
        "foo; bar=\"a,b\", chunked",
        "foo; bar=\"a;b\", chunked",
        "foo; bar=\"a,\\\"b\\\"\", chunked",
        "foo ; bar = \"baz\" , chunked",
        "foo; bar = baz, chunked",
        "foo; bar= baz, chunked",
        "foo; bar =baz, chunked",
        "foo; bar\t=\tbaz, chunked",
        "foo; bar=\"a = b\", chunked",
        "foo; bar=\"baz\" ; q=1, chunked",
        "foo; bar=1; baz=\"two\", chunked",
        "foo; bar=baz; qux = 1, chunked",
        "foo; bar=baz, qux; c = d, chunked",
    ] {
        let mut decoder = ResponseDecoder::new();
        let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {te_value}\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            body_kind,
            BodyKind::Chunked,
            "Transfer-Encoding: {te_value:?} は chunked になるはず (実装バグ)"
        );
        assert!(
            head.is_chunked(),
            "Transfer-Encoding: {te_value:?} は is_chunked が true になるはず (実装バグ)"
        );
    }

    // chunked を含まない未知コーディングは Other (close-delimited)
    for te_value in ["foo; bar=\"a,b\"", "foo; bar=baz"] {
        let mut decoder = ResponseDecoder::new();
        let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: {te_value}\r\n\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            body_kind,
            BodyKind::CloseDelimited,
            "Transfer-Encoding: {te_value:?} は close-delimited になるはず (実装バグ)"
        );
        assert!(
            !head.is_chunked(),
            "Transfer-Encoding: {te_value:?} は chunked と判定されてはならない (実装バグ)"
        );
    }

    // リクエストでは quoted-string 内のカンマと BWS を受理したうえで分類する
    for te_value in [
        "foo; bar=baz, chunked",
        "foo; bar=\"a,b\", chunked",
        "foo; bar = baz, chunked",
        "foo; bar= baz, chunked",
        "foo; bar =baz, chunked",
        "foo; bar\t=\tbaz, chunked",
        "foo ; bar=baz, chunked",
        "foo; bar=\"a = b\", chunked",
        "foo; bar=1; baz=\"two\", chunked",
        "foo; bar=baz; qux = 1, chunked",
        "foo; bar=baz, qux; c = d, chunked",
    ] {
        let mut decoder = RequestDecoder::new();
        let request = format!(
            "POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: {te_value}\r\n\r\n"
        );
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_unsupported_transfer_coding(
            decoder.decode_headers(),
            &format!("リクエスト Transfer-Encoding: {te_value:?}"),
        );
    }

    // BWS を受理したうえで chunked が最終でなければ framing fault
    assert_request_te_invalid(
        "foo; bar=baz",
        "invalid Transfer-Encoding: chunked must be the final coding",
    );
    assert_request_te_invalid(
        "foo; bar = baz",
        "invalid Transfer-Encoding: chunked must be the final coding",
    );
}

/// レスポンスの TE パラメータエラーは TE と Content-Length の共存エラーより先に返る
#[test]
fn test_response_te_parameter_error_precedes_content_length_conflict() {
    for (te_value, expected) in [
        ("gzip; q", INVALID_TRANSFER_PARAMETER),
        ("gzip; foo=bar", COMPRESSION_PARAMETER),
    ] {
        let mut decoder = ResponseDecoder::new();
        let response = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: {te_value}\r\nContent-Length: 5\r\n\r\nhello"
        );
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_invalid_data_message(
            decoder.decode_headers(),
            expected,
            &format!("レスポンス Transfer-Encoding: {te_value:?} + Content-Length"),
        );
    }
}

// ========================================
// トレーラー制限のテスト
// ========================================

/// トレーラーに禁止フィールド (Content-Length) を含むとエラー
#[test]
fn test_chunked_trailer_prohibited_field_error() {
    let mut decoder = ResponseDecoder::new();
    let response =
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nContent-Length: 0\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.progress();
    assert!(result.is_err());
}

/// トレーラーに禁止フィールド (Transfer-Encoding) を含むとエラー
#[test]
fn test_chunked_trailer_prohibited_transfer_encoding_error() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nTransfer-Encoding: chunked\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.progress();
    assert!(result.is_err());
}

/// トレーラーに禁止フィールド (Cookie) を含むとエラー
#[test]
fn test_chunked_trailer_prohibited_cookie_error() {
    let mut decoder = RequestDecoder::new();
    let request = "POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\nTrailer: Cookie\r\n\r\n0\r\nCookie: a=b\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let err = decoder
        .progress()
        .expect_err("Cookie は trailer に置けないためエラーになるはず (実装バグ)");
    match err {
        Error::InvalidData(message) => {
            assert_eq!(
                message, "prohibited trailer field: Cookie",
                "Cookie は禁止 trailer フィールドとして拒否されるべき (実装バグ)"
            );
        }
        other => {
            panic!(
                "prohibited trailer field の InvalidData を期待したが {other:?} だった (実装バグ)"
            );
        }
    }
}

/// トレーラー数制限超過エラー
#[test]
fn test_chunked_trailer_too_many_error() {
    let limits = DecoderLimits {
        max_headers_count: 2,
        ..DecoderLimits::default()
    };
    let mut decoder = ResponseDecoder::with_limits(limits);
    // RFC 9110 Section 6.5.1 ホワイトリスト方式: Trailer ヘッダーで事前申告する。
    // 3 つのトレーラーで制限 2 を超える。
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-A, X-B, X-C\r\n\r\n\
                    0\r\nX-A: 1\r\nX-B: 2\r\nX-C: 3\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.progress();
    assert!(result.is_err());
}

/// トレーラー行長制限超過エラー
#[test]
fn test_chunked_trailer_line_too_long_error() {
    // ヘッダー行 ("Transfer-Encoding: chunked" = 26 文字) は通過するが
    // トレーラー行が超過するサイズに設定
    let limits = DecoderLimits {
        max_header_line_size: 30,
        ..DecoderLimits::default()
    };
    let mut decoder = ResponseDecoder::with_limits(limits);
    // トレーラー行 "X-Trailer: " + 30 文字 = 41 文字 > 30。
    // RFC 9110 Section 6.5.1 ホワイトリスト方式: Trailer ヘッダーで事前申告する。
    let long_value = "a".repeat(30);
    let response = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Trailer\r\n\r\n0\r\nX-Trailer: {}\r\n\r\n",
        long_value
    );
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.progress();
    assert!(result.is_err());
}

/// RFC 9110 Section 6.5.1 ホワイトリスト方式: `Trailer:` ヘッダーで申告されたフィールドのみ受理される
#[test]
fn test_chunked_trailer_whitelist_accepts_declared_field() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\n\
                    0\r\nX-Checksum: abc123\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    // 進める。Complete に到達するまでループする
    loop {
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { trailers } => {
                assert_eq!(trailers.len(), 1);
                assert!(trailers[0].0 == "X-Checksum");
                assert_eq!(trailers[0].1, "abc123");
                break;
            }
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => {
                panic!("追加データなしで Complete に到達するはず (実装バグ)")
            }
        }
    }
}

/// RFC 9110 Section 8.8.3: ETag は trailer に置ける
#[test]
fn test_chunked_trailer_accepts_permitted_etag() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: ETag\r\n\r\n0\r\nETag: \"abc\"\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    // 進める。Complete に到達するまでループする
    loop {
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { trailers } => {
                assert_eq!(trailers.len(), 1);
                assert_eq!(trailers[0].0, "ETag");
                assert_eq!(trailers[0].1, "\"abc\"");
                break;
            }
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => {
                panic!("追加データなしで Complete に到達するはず (実装バグ)")
            }
        }
    }
}

/// RFC 9110 Section 6.5.1 ホワイトリスト方式: 申告されていない trailer は拒否される
#[test]
fn test_chunked_trailer_whitelist_rejects_undeclared_field() {
    let mut decoder = ResponseDecoder::new();
    // X-Checksum を申告したが、実際の trailer-section には X-Other が来る
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\n\
                    0\r\nX-Other: leaked\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(
        decoder.progress().is_err(),
        "申告されていない trailer フィールドは reject されるべき"
    );
}

/// RFC 9110 Section 6.5.1 ホワイトリスト方式: 認証ヘッダー後付け注入による smuggling を遮断
#[test]
fn test_chunked_trailer_whitelist_rejects_authorization_injection() {
    let mut decoder = ResponseDecoder::new();
    // 攻撃シナリオ: X-Custom を申告して通常 trailer に見せかけつつ、
    // 実際の trailer-section に Authorization を仕込む。
    // 認証カテゴリは `is_prohibited_trailer_field` で reject される。
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Custom\r\n\r\n\
                    0\r\nAuthorization: Bearer attacker-token\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(
        decoder.progress().is_err(),
        "Authorization は trailer に置けないため reject されるべき"
    );
}

/// RFC 9110 Section 6.5.1 ホワイトリスト方式: `Trailer:` ヘッダーがない場合、trailer-section は何も受理しない
#[test]
fn test_chunked_trailer_whitelist_rejects_unannounced_trailers() {
    let mut decoder = ResponseDecoder::new();
    // Trailer ヘッダー無し → 申告なし → 任意の trailer フィールドが reject される
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                    0\r\nX-Custom: value\r\n\r\n";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(
        decoder.progress().is_err(),
        "Trailer ヘッダー無しの場合、trailer-section は何も受理してはならない"
    );
}

// ========================================
// BodyChunkedDataCrlf 分割到着のテスト
// ========================================

/// チャンクデータ後の CRLF が別フィードで到着する場合
#[test]
fn test_chunked_crlf_arrives_in_separate_feed() {
    let mut decoder = ResponseDecoder::new();
    // ヘッダーとチャンクサイズ + データを送る (CRLF なし)
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // progress でチャンクサイズを処理し、チャンクデータを利用可能にする
    let result = decoder
        .progress()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result, BodyProgress::Advanced);

    // チャンクデータを消費 → CRLF 不足のため BodyChunkedDataCrlf で停止
    let peeked = decoder
        .peek_body()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(peeked, b"hello");
    let result = decoder
        .consume_body(5)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result, BodyProgress::NeedData);

    // CRLF + 終端チャンクを別フィードで送る
    decoder
        .feed(b"\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    // 1 回目: BodyChunkedDataCrlf → BodyChunkedSize に遷移 (Advanced)
    let result = decoder
        .progress()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result, BodyProgress::Advanced);
    // 2 回目: BodyChunkedSize で 0-size 行を処理し、トレーラ終端まで読みきって Complete
    let result = decoder
        .progress()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        result,
        BodyProgress::Complete {
            trailers: Vec::new()
        }
    );
}

/// チャンクデータ後に不正な CRLF が到着
#[test]
fn test_chunked_invalid_crlf_in_separate_feed() {
    let mut decoder = ResponseDecoder::new();
    let response = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello";
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // progress でチャンクサイズを処理
    let result = decoder
        .progress()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result, BodyProgress::Advanced);

    // チャンクデータを消費 → CRLF 不足のため BodyChunkedDataCrlf で停止
    let peeked = decoder
        .peek_body()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(peeked, b"hello");
    let result = decoder
        .consume_body(5)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(result, BodyProgress::NeedData);

    // 不正な CRLF (LF LF)
    decoder
        .feed(b"\n\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.progress();
    assert!(result.is_err());
}

// ========================================
// peek_body_decompressed のテスト
// ========================================

mod peek_body_decompressed {
    use shiguredo_http11::ResponseDecoder;
    use shiguredo_http11::compression::{
        CompressionError, CompressionStatus, Decompressor, NoCompression,
    };

    /// `NoCompression` 経由でボディ受信中: ボディデータがある間は `Some` を返す
    #[test]
    fn no_compression_returns_some_during_body() {
        let mut decoder = ResponseDecoder::with_decompressor(NoCompression::new());
        let data = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        let buf = decoder
            .mut_buf(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        buf.copy_from_slice(data);
        decoder.advance_buf(data.len());

        decoder
            .decode_headers()
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .expect("ヘッダーがデコードされるべき");

        let mut output = vec![0u8; 32];
        let status = decoder
            .peek_body_decompressed(&mut output)
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .expect("ボディデータが取得できるべき");
        assert_eq!(status.consumed(), 5);
        assert_eq!(status.produced(), 5);
        assert_eq!(&output[..5], b"hello");
        decoder
            .consume_body(status.consumed())
            .expect("ボディのデコードは成功するはず (実装バグ)");
    }

    /// `NoCompression` 経由でボディ完了後: `None` に収束する
    /// (`Complete { 0, 0 }` が返るので新しい peek_body_decompressed の判定で None になる)
    #[test]
    fn no_compression_returns_none_after_body_complete() {
        let mut decoder = ResponseDecoder::with_decompressor(NoCompression::new());
        let data = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        let buf = decoder
            .mut_buf(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        buf.copy_from_slice(data);
        decoder.advance_buf(data.len());

        decoder
            .decode_headers()
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .expect("ヘッダーがデコードされるべき");

        let mut output = vec![0u8; 32];
        let status = decoder
            .peek_body_decompressed(&mut output)
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .expect("ボディデータが取得できるべき");
        decoder
            .consume_body(status.consumed())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        // ボディ完了後の呼び出しは None
        let next = decoder
            .peek_body_decompressed(&mut output)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(next.is_none());
    }

    /// 内部 buffer 蓄積型の Decompressor 実装でも、ボディ枯渇後に drain できる
    /// (peek_body_decompressed が `decompress(&[], output)` を呼ぶ振る舞いの検証)
    #[test]
    fn drain_internal_buffer_after_body_exhausted() {
        /// テスト用の実装: feed 時に `produce_per_byte` 倍の出力を内部 buffer に蓄積する
        struct BufferingDecompressor {
            buffered: Vec<u8>,
            produce_per_byte: usize,
            finished: bool,
        }

        impl Decompressor for BufferingDecompressor {
            fn decompress(
                &mut self,
                input: &[u8],
                output: &mut [u8],
            ) -> Result<CompressionStatus, CompressionError> {
                // 内部 buffer に蓄積されたバイトを優先的に drain
                if !self.buffered.is_empty() {
                    let n = self.buffered.len().min(output.len());
                    output[..n].copy_from_slice(&self.buffered[..n]);
                    self.buffered.drain(..n);

                    if !self.buffered.is_empty() {
                        return Ok(CompressionStatus::OutputFull {
                            consumed: 0,
                            produced: n,
                        });
                    }
                    if self.finished {
                        return Ok(CompressionStatus::Complete {
                            consumed: 0,
                            produced: n,
                        });
                    }
                    return Ok(CompressionStatus::Continue {
                        consumed: 0,
                        produced: n,
                    });
                }

                // 入力を全消費して内部 buffer に蓄積 (noflate 風の振る舞い)
                if !input.is_empty() {
                    for &b in input {
                        for _ in 0..self.produce_per_byte {
                            self.buffered.push(b);
                        }
                    }
                    // ストリーム終端を 'X' バイトで表現する単純な擬似プロトコル
                    if input.contains(&b'X') {
                        self.finished = true;
                    }

                    let n = self.buffered.len().min(output.len());
                    output[..n].copy_from_slice(&self.buffered[..n]);
                    self.buffered.drain(..n);

                    if !self.buffered.is_empty() {
                        return Ok(CompressionStatus::OutputFull {
                            consumed: input.len(),
                            produced: n,
                        });
                    }
                    if self.finished {
                        return Ok(CompressionStatus::Complete {
                            consumed: input.len(),
                            produced: n,
                        });
                    }
                    return Ok(CompressionStatus::Continue {
                        consumed: input.len(),
                        produced: n,
                    });
                }

                // empty input かつ buffered 空: 進展なし
                if self.finished {
                    Ok(CompressionStatus::Complete {
                        consumed: 0,
                        produced: 0,
                    })
                } else {
                    Ok(CompressionStatus::Continue {
                        consumed: 0,
                        produced: 0,
                    })
                }
            }

            fn reset(&mut self) {
                self.buffered.clear();
                self.finished = false;
            }
        }

        let mut decoder = ResponseDecoder::with_decompressor(BufferingDecompressor {
            buffered: Vec::new(),
            produce_per_byte: 4, // 1 byte 入力 → 4 bytes 出力
            finished: false,
        });

        // body は 2 bytes ('A', 'X')。X でストリーム終端。
        // 期待される展開後出力: AAAAXXXX (8 bytes)
        let data = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nAX";
        let buf = decoder
            .mut_buf(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        buf.copy_from_slice(data);
        decoder.advance_buf(data.len());

        decoder
            .decode_headers()
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .expect("ヘッダーがデコードされるべき");

        // 出力 buffer は 3 bytes (内部 buffer が複数回に分かれて drain される設定)
        let mut output = vec![0u8; 3];
        let mut decompressed = Vec::new();
        let mut total_consumed = 0;

        for _ in 0..16 {
            // 安全上限
            match decoder
                .peek_body_decompressed(&mut output)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                Some(status) => {
                    decompressed.extend_from_slice(&output[..status.produced()]);
                    if status.consumed() > 0 {
                        decoder
                            .consume_body(status.consumed())
                            .expect("ボディのデコードは成功するはず (実装バグ)");
                        total_consumed += status.consumed();
                    }
                }
                None => break,
            }
        }

        assert_eq!(total_consumed, 2, "ボディ全バイトが消費されるべき");
        assert_eq!(
            decompressed, b"AAAAXXXX",
            "解凍後の 8 バイトすべてが収集されるべき"
        );
    }

    /// 進展なしのときに None を返す (`Continue { 0, 0 }` のケース)
    #[test]
    fn returns_none_when_no_progress() {
        let mut decoder = ResponseDecoder::with_decompressor(NoCompression::new());
        let data = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n";
        let buf = decoder
            .mut_buf(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        buf.copy_from_slice(data);
        decoder.advance_buf(data.len());

        decoder
            .decode_headers()
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .expect("ヘッダーがデコードされるべき");

        // ボディがまだ届いていない → peek_body は None → decompress(&[], output) 経由で
        // NoCompression は Complete { 0, 0 } を返す → peek_body_decompressed は None を返す
        let mut output = vec![0u8; 32];
        let result = decoder
            .peek_body_decompressed(&mut output)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(result.is_none(), "進展なしのときは None になるべき");
    }
}

// ========================================
// chunked チャンクサイズ u64 統一の検証
// ========================================

#[test]
fn test_chunked_size_exceeds_u32_max() {
    // u32::MAX を超えるチャンクサイズのパースは成功し、max_body_size 超過で BodyTooLarge
    use shiguredo_http11::Error;

    let limits = DecoderLimits {
        max_body_size: 100,
        ..DecoderLimits::default()
    };
    let mut decoder = RequestDecoder::with_limits(limits);

    let request = "POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFF\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // decode() でヘッダー + チャンクサイズ処理を一括実行
    let result = decoder.decode();
    assert!(
        matches!(result, Err(Error::BodyTooLarge { .. })),
        "BodyTooLarge を期待したが {:?} だった",
        result
    );
}

#[test]
fn test_body_too_large_fields_are_u64() {
    // BodyTooLarge のフィールドが u64 であることをパターンマッチで確認
    use shiguredo_http11::Error;

    let limits = DecoderLimits {
        max_body_size: 5,
        ..DecoderLimits::default()
    };
    let mut decoder = RequestDecoder::with_limits(limits);

    let request = "POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\n\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode();
    match result {
        Err(Error::BodyTooLarge { size, limit }) => {
            let _size: u64 = size;
            let _limit: u64 = limit;
            assert_eq!(limit, 5u64);
            assert_eq!(size, 10u64);
        }
        other => panic!("BodyTooLarge を期待したが {:?} だった", other),
    }
}

#[test]
fn test_unlimited_accepts_large_chunk_size() {
    // DecoderLimits::unlimited() で u32::MAX 超のチャンクサイズが通過すること
    let mut decoder = RequestDecoder::with_limits(DecoderLimits::unlimited());

    let request = "POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFE1\r\n";
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // decode() はヘッダー処理後、チャンクサイズのパースに成功し Ok(None) (ボディデータ待ち)
    let result = decoder.decode();
    assert!(result.is_ok(), "エラーを期待しないが {:?} だった", result);
    assert!(
        result
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .is_none()
    );
}

// ========================================
// chunk size のエラーメッセージ制御文字エスケープ
// ========================================

/// chunk size 行に制御文字が含まれても `Error` の `Display` に生の制御文字が出ない
///
/// chunk size のパースエラー (`invalid chunk size: {}`) へ制御文字を到達させる。
/// 行区切りは CRLF なので、CR と LF は行内に単独で現れる形で確認する。
#[test]
fn test_chunk_size_error_display_escapes_control_chars() {
    for (input, expected) in [
        ("\x1b[31m", "invalid data: invalid chunk size: \\u{1b}[31m"),
        ("a\0b", "invalid data: invalid chunk size: a\\0b"),
        ("a\rb", "invalid data: invalid chunk size: a\\rb"),
        ("a\nb", "invalid data: invalid chunk size: a\\nb"),
        ("a\u{80}b", "invalid data: invalid chunk size: a\\u{80}b"),
        ("a\u{7f}b", "invalid data: invalid chunk size: a\\u{7f}b"),
    ] {
        let mut decoder = ResponseDecoder::new();
        let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{input}\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let err = decoder
            .progress()
            .expect_err("chunk size の形式不正はエラーになるはず (実装バグ)");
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

/// chunk size の印字可能な文字はエスケープせずに残す
#[test]
fn test_chunk_size_error_display_keeps_printable_chars() {
    for (input, expected) in [
        ("xyz", "invalid data: invalid chunk size: xyz"),
        ("5x", "invalid data: invalid chunk size: 5x"),
        ("日本語", "invalid data: invalid chunk size: 日本語"),
        ("a\"b", "invalid data: invalid chunk size: a\\\"b"),
    ] {
        let mut decoder = ResponseDecoder::new();
        let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{input}\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let err = decoder
            .progress()
            .expect_err("chunk size の形式不正はエラーになるはず (実装バグ)");
        assert_eq!(
            err.to_string(),
            expected,
            "印字可能な文字の扱いが異なる: input={input:?} (実装バグ)"
        );
    }
}

/// chunk size の chunk-ext あり経路でも制御文字をエスケープする
#[test]
fn test_chunk_size_error_display_escapes_control_chars_with_chunk_ext() {
    for (input, expected) in [
        ("a\x1b;ext", "invalid data: invalid chunk size: a\\u{1b}"),
        ("a\0;ext", "invalid data: invalid chunk size: a\\0"),
    ] {
        let mut decoder = ResponseDecoder::new();
        let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{input}\r\n");
        decoder
            .feed(response.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let err = decoder
            .progress()
            .expect_err("chunk size の形式不正はエラーになるはず (実装バグ)");
        let display = err.to_string();
        assert_eq!(
            display, expected,
            "制御文字の扱いが異なる: input={input:?} (実装バグ)"
        );
        assert!(
            !display.chars().any(|c| c.is_control()),
            "Error の Display に生の制御文字が含まれてはならない: input={input:?} (実装バグ)"
        );
    }
}

/// chunk size のオーバーフロー経路では印字可能な 16 進数字をそのまま表示する
#[test]
fn test_chunk_size_error_display_overflow_keeps_hex_digits() {
    let input = "FFFFFFFFFFFFFFFFF";
    let mut decoder = ResponseDecoder::new();
    let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{input}\r\n");
    decoder
        .feed(response.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let err = decoder
        .progress()
        .expect_err("chunk size のオーバーフローはエラーになるはず (実装バグ)");
    assert_eq!(
        err.to_string(),
        format!("invalid data: invalid chunk size: {input}"),
        "16 進数字はそのまま表示されるはず (実装バグ)"
    );
}

// ========================================
// ボディ消費位置 (buf_offset) の回帰テスト
// ========================================

/// ストリーミング API でボディをすべて読み切り、ボディを返す
fn read_response_body_streaming(decoder: &mut ResponseDecoder) -> Vec<u8> {
    let mut body = Vec::new();
    loop {
        if let Some(data) = decoder.peek_body() {
            body.extend_from_slice(data);
            let len = data.len();
            let progress = decoder
                .consume_body(len)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            if matches!(progress, BodyProgress::Complete { .. }) {
                break;
            }
            continue;
        }
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => break,
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => {
                panic!("追加データが必要になった (実装バグ)")
            }
        }
    }
    body
}

/// 1 バイトのチャンクを多数含む chunked ボディを一括 feed して消費できる
#[test]
fn test_chunked_many_one_byte_chunks_are_consumed() {
    let chunk_count = 1000usize;
    let mut response = Vec::new();
    response.extend_from_slice(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
    for _ in 0..chunk_count {
        response.extend_from_slice(b"1\r\nx\r\n");
    }
    response.extend_from_slice(b"0\r\n\r\n");

    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(&response)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let body = read_response_body_streaming(&mut decoder);
    assert_eq!(
        body,
        vec![b'x'; chunk_count],
        "1 バイトチャンクを多数含むボディが一致しない (実装バグ)"
    );
}

/// Content-Length ボディを小分けに消費しても内容が一致する
#[test]
fn test_content_length_small_consumption_keeps_body() {
    let body_data = vec![b'a'; 1024];
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .feed(&body_data)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let mut body = Vec::new();
    loop {
        if let Some(data) = decoder.peek_body() {
            let len = data.len().min(7);
            body.extend_from_slice(&data[..len]);
            let progress = decoder
                .consume_body(len)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            if matches!(progress, BodyProgress::Complete { .. }) {
                break;
            }
            continue;
        }
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => break,
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => panic!("追加データが必要になった (実装バグ)"),
        }
    }
    assert_eq!(
        body, body_data,
        "小分けに消費した Content-Length ボディが一致しない (実装バグ)"
    );
}

/// close-delimited ボディを小分けに消費しても内容が一致する
#[test]
fn test_close_delimited_small_consumption_keeps_body() {
    let body_data = vec![b'c'; 64];
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .feed(&body_data)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let mut body = Vec::new();
    while body.len() < body_data.len() {
        let data = decoder
            .peek_body()
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let len = data.len().min(5);
        body.extend_from_slice(&data[..len]);
        let progress = decoder
            .consume_body(len)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Advanced,
            "close-delimited は EOF 通知まで Advanced を返すはず (実装バグ)"
        );
    }
    assert_eq!(
        body, body_data,
        "小分けに消費した close-delimited ボディが一致しない (実装バグ)"
    );

    decoder.mark_eof();
    let progress = decoder
        .progress()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        progress,
        BodyProgress::Complete {
            trailers: Vec::new()
        },
        "EOF 通知後は Complete になるはず (実装バグ)"
    );
}

/// chunked ボディとトレーラーを 1 バイトずつ feed しても正しくデコードできる
#[test]
fn test_chunked_fragmented_feed_with_trailers() {
    let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\n\
                     5\r\nhello\r\n5\r\nworld\r\n0\r\nX-Checksum: abc\r\n\r\n";
    let mut decoder = ResponseDecoder::new();
    let mut headers_decoded = false;
    let mut body = Vec::new();
    let mut complete = false;

    for byte in response {
        decoder
            .feed(core::slice::from_ref(byte))
            .expect("ボディのデコードは成功するはず (実装バグ)");
        if !headers_decoded {
            if let Some((head, _)) = decoder
                .decode_headers()
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                assert!(head.is_chunked(), "chunked として判定されるはず (実装バグ)");
                headers_decoded = true;
            } else {
                continue;
            }
        }
        loop {
            if let Some(data) = decoder.peek_body() {
                body.extend_from_slice(data);
                let len = data.len();
                let progress = decoder
                    .consume_body(len)
                    .expect("ボディのデコードは成功するはず (実装バグ)");
                if matches!(progress, BodyProgress::Complete { .. }) {
                    complete = true;
                    break;
                }
                continue;
            }
            match decoder
                .progress()
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { trailers } => {
                    assert_eq!(
                        trailers.len(),
                        1,
                        "トレーラーが 1 件取得できるはず (実装バグ)"
                    );
                    assert_eq!(
                        trailers[0].0, "X-Checksum",
                        "トレーラー名が一致しない (実装バグ)"
                    );
                    assert_eq!(trailers[0].1, "abc", "トレーラー値が一致しない (実装バグ)");
                    complete = true;
                    break;
                }
                BodyProgress::Advanced => continue,
                BodyProgress::NeedData => break,
            }
        }
        if complete {
            break;
        }
    }

    assert!(headers_decoded, "ヘッダーがデコードされるはず (実装バグ)");
    assert!(complete, "ボディが完了するはず (実装バグ)");
    assert_eq!(
        body, b"helloworld",
        "断片 feed した chunked ボディが一致しない (実装バグ)"
    );
}

/// feed の強制前詰めが行探索の途中で起きても chunked ボディを正しく読める
#[test]
fn test_chunked_feed_force_compaction_during_line_scan() {
    let limits = DecoderLimits {
        max_buffer_size: 30,
        ..Default::default()
    };
    let mut decoder = ResponseDecoder::with_limits(limits);

    // 上限が小さいため、ヘッダーは 1 行ずつ feed して decode_headers で消費する
    decoder
        .feed(b"HTTP/1.1 200 OK\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .feed(b"Transfer-Encoding: chunked\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .feed(b"\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let (head, kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        head.status_code(),
        200,
        "ステータスコードが一致しない (実装バグ)"
    );
    assert!(
        matches!(kind, BodyKind::Chunked),
        "chunked として判定されるはず (実装バグ)"
    );

    // 1 つ目のチャンクと 2 つ目のチャンクサイズ行の先頭まで feed する
    decoder
        .feed(b"1\r\nx\r\n2;ext=abc")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .progress()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        decoder.peek_body(),
        Some(&b"x"[..]),
        "1 つ目のチャンクデータが取得できるはず (実装バグ)"
    );
    decoder
        .consume_body(1)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let progress = decoder
        .progress()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        progress,
        BodyProgress::NeedData,
        "未完成のチャンクサイズ行は NeedData を返すはず (実装バグ)"
    );

    // 残りを feed すると物理バッファ長が max_buffer_size を超えるため、
    // 行探索の途中で強制前詰めが起きる。
    decoder
        .feed(b"def\r\nhi\r\n1\r\nz\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let mut body = b"x".to_vec();
    body.extend_from_slice(&read_response_body_streaming(&mut decoder));
    assert_eq!(
        &body, b"xhiz",
        "行探索中の強制前詰め後も chunked ボディが一致しない (実装バグ)"
    );
}
