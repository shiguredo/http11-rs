//! Content-Encoding のユニットテスト

use shiguredo_http11::content_encoding::{
    ContentCoding, ContentCodingToken, ContentEncoding, ContentEncodingError,
};

// ========================================
// ContentEncodingError のテスト
// ========================================

#[test]
fn test_content_encoding_error_display() {
    let errors = [
        (ContentEncodingError::Empty, "empty Content-Encoding"),
        (
            ContentEncodingError::InvalidFormat,
            "invalid Content-Encoding format",
        ),
        (
            ContentEncodingError::InvalidEncoding,
            "invalid Content-Encoding token",
        ),
    ];

    for (error, expected) in errors {
        assert_eq!(error.to_string(), expected);
    }
}

// ========================================
// ContentCoding のテスト
// ========================================

#[test]
fn test_content_coding_as_str() {
    assert_eq!(ContentCoding::Gzip.as_str(), "gzip");
    assert_eq!(ContentCoding::Deflate.as_str(), "deflate");
    assert_eq!(ContentCoding::Compress.as_str(), "compress");
    assert_eq!(ContentCoding::Identity.as_str(), "identity");
    let token =
        ContentCodingToken::new("br").expect("有効なトークンの構築は成功するはず (実装バグ)");
    assert_eq!(ContentCoding::Other(token).as_str(), "br");
}

// ========================================
// パースエラーのテスト
// ========================================

// RFC 9110 Section 5.6.1.2: 空の値は空リストとして受理する
#[test]
fn test_content_encoding_parse_empty() {
    let ce =
        ContentEncoding::parse("").expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert!(ce.encodings().is_empty());

    let ce =
        ContentEncoding::parse("   ").expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert!(ce.encodings().is_empty());

    let ce =
        ContentEncoding::parse(",,,").expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert!(ce.encodings().is_empty());
}

#[test]
fn test_content_encoding_parse_errors() {
    // 不正なトークン（空白を含む）
    assert!(matches!(
        ContentEncoding::parse("g zip"),
        Err(ContentEncodingError::InvalidEncoding)
    ));

    // 不正なトークン（特殊文字）
    assert!(matches!(
        ContentEncoding::parse("gzip<script>"),
        Err(ContentEncodingError::InvalidEncoding)
    ));
}

// ========================================
// 境界値テスト
// ========================================

#[test]
fn test_content_encoding_trailing_comma() {
    let ce = ContentEncoding::parse("gzip,")
        .expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.encodings().len(), 1);
    assert!(ce.has_gzip());

    let ce = ContentEncoding::parse("gzip, deflate,")
        .expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.encodings().len(), 2);
}

#[test]
fn test_content_encoding_empty_tokens() {
    let ce = ContentEncoding::parse("gzip,, deflate")
        .expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.encodings().len(), 2);
    assert!(ce.has_gzip());
    assert!(ce.has_deflate());
}

// ========================================
// src/content_encoding.rs のインラインテストを移動
// ========================================

#[test]
fn parse_single() {
    let ce =
        ContentEncoding::parse("gzip").expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.encodings().len(), 1);
    assert!(ce.has_gzip());
}

#[test]
fn parse_multiple() {
    let ce = ContentEncoding::parse("gzip, deflate, identity")
        .expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.encodings().len(), 3);
    assert!(ce.has_deflate());
    assert!(ce.has_identity());
}

#[test]
fn parse_unknown() {
    let ce =
        ContentEncoding::parse("br").expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.encodings().len(), 1);
    let token =
        ContentCodingToken::new("br").expect("有効なトークンの構築は成功するはず (実装バグ)");
    assert_eq!(ce.encodings()[0], ContentCoding::Other(token));
}

#[test]
fn parse_empty() {
    // RFC 9110 Section 5.6.1.2: 空の値は空リストとして受理する
    let ce =
        ContentEncoding::parse("").expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert!(ce.encodings().is_empty());
}

#[test]
fn parse_invalid() {
    assert!(ContentEncoding::parse("gzip,").is_ok());
    assert!(ContentEncoding::parse("g zip").is_err());
}

#[test]
fn display() {
    let ce = ContentEncoding::parse("GZIP, Deflate")
        .expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.to_string(), "gzip, deflate");
}

// ========================================
// 検証済みトークンのテスト
// ========================================

/// 空文字列や tchar 以外の文字を含むトークンは拒否される
///
/// RFC 9110 Section 5.6.2 の `token = 1*tchar` を満たさない値は
/// `ContentEncodingError::InvalidEncoding` で拒否される。
#[test]
fn test_content_coding_token_new_rejects_invalid_token() {
    for input in [
        "",
        "gzip\r\nX-Evil: 1",
        "gzip\n",
        "gzip\r",
        "a\0b",
        "g zip",
        "g\tzip",
        "g,zip",
        "g;zip",
        "g=zip",
        "gzip; q=1",
        "日本語",
    ] {
        let result = ContentCodingToken::new(input);
        assert!(
            matches!(result, Err(ContentEncodingError::InvalidEncoding)),
            "空文字列や tchar 以外を含む値は InvalidEncoding で拒否されるはず (実装バグ): input={input:?}"
        );
    }
}

/// 有効なトークンは受理され、ASCII 小文字に正規化される
#[test]
fn test_content_coding_token_new_normalizes_to_lowercase() {
    for (input, expected) in [
        ("gzip", "gzip"),
        ("X-Custom", "x-custom"),
        ("BR", "br"),
        ("v1.2", "v1.2"),
        ("x_custom", "x_custom"),
        ("x*!~^`|", "x*!~^`|"),
    ] {
        let token =
            ContentCodingToken::new(input).expect("有効なトークンの構築は成功するはず (実装バグ)");
        assert_eq!(
            token.as_str(),
            expected,
            "ASCII 小文字に正規化されるはず (実装バグ): input={input:?}"
        );
        assert_eq!(
            token.to_string(),
            expected,
            "Display は正規化済みトークンを返すはず (実装バグ): input={input:?}"
        );
    }
}

/// 有効なトークンだけが `ContentCoding::as_str` と `ContentEncoding::Display` から出力される
///
/// 公開バリアント `ContentCoding::Other` は `ContentCodingToken` だけを保持する。
/// トークン構築境界で拒否されるため、CR/LF、空白、`;`、`=` を含む値は
/// `as_str` や `ContentEncoding::Display` のトークン部分に現れない。
#[test]
fn test_content_coding_other_outputs_only_valid_token() {
    let token =
        ContentCodingToken::new("X-Custom").expect("有効なトークンの構築は成功するはず (実装バグ)");
    let coding = ContentCoding::Other(token);
    assert_eq!(coding.as_str(), "x-custom");
    for forbidden in ['\r', '\n', '\0', ' ', '\t', ',', ';', '='] {
        assert!(
            !coding.as_str().contains(forbidden),
            "as_str に {forbidden:?} が含まれてはならない (実装バグ)"
        );
    }

    let ce = ContentEncoding::parse("GZIP, X-CUSTOM")
        .expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.encodings().len(), 2);
    assert!(ce.has_gzip());
    assert_eq!(ce.encodings()[1].as_str(), "x-custom");
    assert_eq!(ce.to_string(), "gzip, x-custom");
    for coding in ce.encodings() {
        for forbidden in ['\r', '\n', '\0', ' ', '\t', ',', ';', '='] {
            assert!(
                !coding.as_str().contains(forbidden),
                "トークン部分に {forbidden:?} が含まれてはならない (実装バグ): {:?}",
                coding.as_str()
            );
        }
    }
}

/// `ContentEncoding::parse("x-custom")` の受理と小文字化の既存挙動が維持される
#[test]
fn test_content_encoding_parse_accepts_custom_coding() {
    let ce = ContentEncoding::parse("x-custom")
        .expect("Content-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ce.encodings().len(), 1);
    assert_eq!(ce.encodings()[0].as_str(), "x-custom");
    assert_eq!(ce.to_string(), "x-custom");
}
