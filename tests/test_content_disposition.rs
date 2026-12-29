//! Content-Disposition のユニットテスト

use shiguredo_http11::content_disposition::{
    ContentDisposition, ContentDispositionError, DispositionType, DispositionTypeToken,
};
use shiguredo_http11::{HeaderName, Response, StatusCode};

// ========================================
// ContentDispositionError のテスト
// ========================================

#[test]
fn test_content_disposition_error_display() {
    let errors = [
        (ContentDispositionError::Empty, "empty content-disposition"),
        (
            ContentDispositionError::InvalidFormat,
            "invalid content-disposition format",
        ),
        (
            ContentDispositionError::InvalidDispositionType,
            "invalid disposition-type",
        ),
        (
            ContentDispositionError::InvalidParameter,
            "invalid parameter",
        ),
        (
            ContentDispositionError::InvalidExtValue,
            "invalid ext-value encoding",
        ),
        (
            ContentDispositionError::DuplicateParameter("filename".to_string()),
            "duplicate parameter: filename",
        ),
    ];

    for (error, expected) in errors {
        assert_eq!(error.to_string(), expected);
    }
}

// ========================================
// DispositionType のテスト
// ========================================

#[test]
fn test_disposition_type_display() {
    assert_eq!(DispositionType::Inline.to_string(), "inline");
    assert_eq!(DispositionType::Attachment.to_string(), "attachment");
    assert_eq!(DispositionType::FormData.to_string(), "form-data");
}

#[test]
fn test_disposition_type_token_rejects_invalid_tokens() {
    let invalid_tokens = [
        "",
        "x\r\nX-Evil: 1",
        "attachment; filename=\"evil\"",
        "x custom",
        "x=y",
        "x;y",
        "x\ty",
        "x\0y",
        "日本語",
    ];

    for value in invalid_tokens {
        let result = DispositionTypeToken::new(value);
        assert!(
            matches!(
                &result,
                Err(ContentDispositionError::InvalidDispositionType)
            ),
            "{value:?} は InvalidDispositionType で拒否されるはず (実装バグ): {result:?}"
        );
    }
}

#[test]
fn test_disposition_type_token_normalizes_and_displays() {
    let token = DispositionTypeToken::new("X-Custom")
        .expect("有効なトークンの構築は成功するはず (実装バグ)");
    assert_eq!(token.as_str(), "x-custom");
    assert_eq!(token.to_string(), "x-custom");
    assert_eq!(
        DispositionType::Unknown(token.clone()).to_string(),
        "x-custom"
    );

    let cd = ContentDisposition::new(DispositionType::Unknown(token));
    assert_eq!(cd.to_string(), "x-custom");
}

// ========================================
// Response との統合テスト
// ========================================

#[test]
fn test_response_content_disposition_unknown_type_encode() {
    // 有効なカスタム disposition-type は Response::header と encode() を通過する。
    // CR/LF を含むヘッダー値の拒否は Response の既存検証で確認済み。
    let token = DispositionTypeToken::new("x-custom")
        .expect("有効なトークンの構築は成功するはず (実装バグ)");
    let cd = ContentDisposition::new(DispositionType::Unknown(token)).with_filename("report.txt");
    let response = Response::with_status(StatusCode::OK)
        .header(
            HeaderName::from_static(b"Content-Disposition"),
            cd.to_string(),
        )
        .expect("Content-Disposition の設定は成功するはず (実装バグ)")
        .body(b"ok".to_vec());
    let encoded = response
        .encode()
        .expect("レスポンスのエンコードは成功するはず (実装バグ)");
    let encoded =
        core::str::from_utf8(&encoded).expect("エンコード結果は UTF-8 であるはず (実装バグ)");
    assert_eq!(
        encoded.matches("Content-Disposition:").count(),
        1,
        "Content-Disposition は 1 行だけ出力されるはず: {encoded:?}"
    );
    assert!(
        encoded.contains("\r\nContent-Disposition: x-custom; filename=\"report.txt\"\r\n"),
        "Content-Disposition の値が期待と異なる: {encoded:?}"
    );
}

// ========================================
// filename* (RFC 8187 ext-value) のテスト
// ========================================

#[test]
fn test_content_disposition_filename_ext_non_utf8_rejected() {
    let result = ContentDisposition::parse("attachment; filename*=ISO-8859-1''test.txt");
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidExtValue)
    ));

    let result = ContentDisposition::parse("attachment; filename*=ASCII''test.txt");
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidExtValue)
    ));
}

#[test]
fn test_content_disposition_filename_ext_format_errors() {
    // シングルクォートがない
    let result = ContentDisposition::parse("attachment; filename*=UTF-8test.txt");
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidExtValue)
    ));

    // シングルクォートが1つだけ
    let result = ContentDisposition::parse("attachment; filename*=UTF-8'test.txt");
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidExtValue)
    ));
}

#[test]
fn test_content_disposition_incomplete_percent_encoding() {
    // % の後に1文字しかない
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''test%2");
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidExtValue)
    ));

    // % の後に何もない
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''test%");
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidExtValue)
    ));

    // 不正な16進数
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''test%GG");
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidExtValue)
    ));
}

#[test]
fn test_content_disposition_invalid_utf8_sequence() {
    // 無効な UTF-8 バイトシーケンス
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''%FF%FE");
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidExtValue)
    ));
}

#[test]
fn test_content_disposition_ext_value_rejects_non_hex_percent_encoding() {
    // RFC 8187 Section 3.2.1: pct-encoded は "%" HEXDIG HEXDIG のみ
    // from_str_radix が受理する先頭の "+" を拒否する
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''%+A");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidExtValue)),
        "%+A は InvalidExtValue であるべき: {:?}",
        result
    );

    // "+" や "-" を含むパーセント表記を拒否する
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''%+1");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidExtValue)),
        "%+1 は InvalidExtValue であるべき: {:?}",
        result
    );
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''%-A");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidExtValue)),
        "%-A は InvalidExtValue であるべき: {:?}",
        result
    );

    // high / low の各ニブルがそれぞれ HEXDIG であることを検証する
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''%G0");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidExtValue)),
        "%G0 は InvalidExtValue であるべき: {:?}",
        result
    );
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''%0G");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidExtValue)),
        "%0G は InvalidExtValue であるべき: {:?}",
        result
    );
}

#[test]
fn test_content_disposition_ext_value_rejects_raw_non_ascii() {
    // 生の非 ASCII 文字は attr-char ではないため拒否する
    let result = ContentDisposition::parse("attachment; filename*=UTF-8''日本語");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidExtValue)),
        "生の非 ASCII 文字は InvalidExtValue であるべき: {:?}",
        result
    );
}

#[test]
fn test_content_disposition_ext_value_accepts_lowercase_hex() {
    // RFC 3986 Section 2.1 は大文字と小文字の十六進を等価とし、
    // RFC 8187 Section 3.2.3 は受信側が双方を理解することを求める
    let cd = ContentDisposition::parse("attachment; filename*=UTF-8''%e6%97%a5.txt")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("日.txt"));
}

// ========================================
// エスケープ処理のテスト
// ========================================

#[test]
fn test_content_disposition_escape_quote_in_filename() {
    // パース時のエスケープ解除
    let cd = ContentDisposition::parse(r#"attachment; filename="file\"name.txt""#)
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("file\"name.txt"));

    // Display 時のエスケープ
    let cd = ContentDisposition::new(DispositionType::Attachment).with_filename("file\"name.txt");
    let display = cd.to_string();
    assert!(display.contains(r#"filename="file\"name.txt""#));
}

#[test]
fn test_content_disposition_escape_backslash_in_filename() {
    // パース時のエスケープ解除
    let cd = ContentDisposition::parse(r#"attachment; filename="path\\file.txt""#)
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("path\\file.txt"));

    // Display 時のエスケープ
    let cd = ContentDisposition::new(DispositionType::Attachment).with_filename("path\\file.txt");
    let display = cd.to_string();
    assert!(display.contains(r#"filename="path\\file.txt""#));
}

#[test]
fn test_content_disposition_incomplete_escape() {
    // バックスラッシュで終わる
    let result = ContentDisposition::parse(r#"attachment; filename="test\"#);
    assert!(matches!(
        result,
        Err(ContentDispositionError::InvalidParameter)
    ));
}

// ========================================
// パースエラーのテスト
// ========================================

#[test]
fn test_content_disposition_parse_errors() {
    // 空
    assert!(matches!(
        ContentDisposition::parse(""),
        Err(ContentDispositionError::Empty)
    ));
    assert!(matches!(
        ContentDisposition::parse("   "),
        Err(ContentDispositionError::Empty)
    ));

    // RFC 6266 Section 4.1: 拡張 disposition-type は有効なトークンであれば受け入れられる
    // "unknown" と "download" は有効なトークンなので Unknown バリアントとしてパースされる
    let cd = ContentDisposition::parse("unknown")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(
        cd.disposition_type(),
        DispositionType::Unknown(
            DispositionTypeToken::new("unknown")
                .expect("有効なトークンの構築は成功するはず (実装バグ)")
        )
    );

    let cd = ContentDisposition::parse("download")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(
        cd.disposition_type(),
        DispositionType::Unknown(
            DispositionTypeToken::new("download")
                .expect("有効なトークンの構築は成功するはず (実装バグ)")
        )
    );

    // 不正な disposition-type: トークンとして無効な文字を含む
    assert!(matches!(
        ContentDisposition::parse("hello world"),
        Err(ContentDispositionError::InvalidDispositionType)
    ));
    assert!(matches!(
        ContentDisposition::parse("type@invalid"),
        Err(ContentDispositionError::InvalidDispositionType)
    ));
}

// ========================================
// 境界値テスト
// ========================================

#[test]
fn test_content_disposition_empty_parameter_parts() {
    // 末尾のセミコロン
    let cd = ContentDisposition::parse("attachment;")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert!(cd.is_attachment());

    // 連続したセミコロン
    let cd = ContentDisposition::parse("attachment;; filename=\"test.txt\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("test.txt"));
}

#[test]
fn test_content_disposition_parameter_without_equals() {
    let cd = ContentDisposition::parse("attachment; filename")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert!(cd.is_attachment());
    assert_eq!(cd.filename(), None);
}

// ========================================
// パラメータ名の大文字小文字テスト
// ========================================

#[test]
fn test_content_disposition_parameter_case_insensitive() {
    let cd = ContentDisposition::parse("attachment; FILENAME=\"test.txt\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("test.txt"));

    let cd = ContentDisposition::parse("form-data; NAME=\"field\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.name(), Some("field"));
}

// ========================================
// パラメータ名の token 検証 (RFC 6266 Section 4.1 / RFC 9110 Section 5.6.2)
// ========================================

#[test]
fn test_content_disposition_parameter_name_rejects_cr_lf() {
    // パラメータ名に CR / LF が含まれると Display でヘッダー注入に使われ得るため拒否する
    for c in ['\r', '\n'] {
        let input = format!("attachment; a{}b=1", c);
        let result = ContentDisposition::parse(&input);
        assert!(
            matches!(result, Err(ContentDispositionError::InvalidParameter)),
            "char {:?} を含むパラメータ名は InvalidParameter であるべき: {:?}",
            c,
            result
        );
    }

    // ヘッダー注入の再現例そのものも拒否する
    let result = ContentDisposition::parse("attachment; a\r\nX-Injected: 1=2");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidParameter)),
        "CR/LF を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );
}

#[test]
fn test_content_disposition_parameter_name_rejects_dquote_and_htab() {
    // DQUOTE は tchar に含まれないためパラメータ名として不正
    let result = ContentDisposition::parse("attachment; a\"b=1");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidParameter)),
        "DQUOTE を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );

    // HTAB は前後の OWS としてのみ許され、パラメータ名の途中では不正
    let result = ContentDisposition::parse("attachment; a\tb=1");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidParameter)),
        "HTAB を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );
}

#[test]
fn test_content_disposition_parameter_name_rejects_non_tchar_chars() {
    // tchar 以外の ASCII 文字の代表例
    for c in [
        '\0', '\x1f', ':', '@', '/', '(', ')', ',', '<', '>', '?', '[', ']', '{', '}', '\\', ' ',
        '\x7f',
    ] {
        let input = format!("attachment; a{}b=1", c);
        let result = ContentDisposition::parse(&input);
        assert!(
            matches!(result, Err(ContentDispositionError::InvalidParameter)),
            "char {:?} を含むパラメータ名は InvalidParameter であるべき: {:?}",
            c,
            result
        );
    }

    // 非 ASCII 文字も tchar ではない
    let result = ContentDisposition::parse("attachment; 名前=1");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidParameter)),
        "非 ASCII 文字を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );
}

#[test]
fn test_content_disposition_parameter_name_rejects_empty() {
    // token = 1*tchar のため、空のパラメータ名は不正
    let result = ContentDisposition::parse("attachment; =value");
    assert!(
        matches!(result, Err(ContentDispositionError::InvalidParameter)),
        "空のパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );
}

#[test]
fn test_content_disposition_parameter_name_allows_surrounding_ows() {
    // RFC 6266 Section 4.1 は単語と区切り文字の間の OWS (SP / HTAB) を許容する
    let cd = ContentDisposition::parse("attachment; \tfilename\t = \t\"example.txt\"\t")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("example.txt"));
}

#[test]
fn test_content_disposition_parameter_name_accepts_valid_tokens() {
    // filename / filename* / name は既知パラメータの後方互換、x-custom は "-" を
    // 含む未知トークンの受理を確認する。x-symbol は tchar の記号をすべて含む。
    let cd = ContentDisposition::parse(
        "attachment; filename=\"fallback.txt\"; filename*=UTF-8''preferred.txt; \
         name=\"field\"; x-custom=\"value\"; x-symbol!#$%&'*+-.^_`|~=\"value\"",
    )
    .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename_ascii(), Some("fallback.txt"));
    assert_eq!(cd.filename_ext(), Some("preferred.txt"));
    assert_eq!(cd.name(), Some("field"));
    assert_eq!(cd.parameter("x-custom"), Some("value"));
    assert_eq!(cd.parameter("x-symbol!#$%&'*+-.^_`|~"), Some("value"));

    // 有効なパラメータ名だけを含むパース結果の Display 出力に改行は含まれない
    let display = cd.to_string();
    assert!(
        !display.contains('\n') && !display.contains('\r'),
        "Display 出力に改行を含めない: {display}"
    );
    // Display を再 parse しても有効なパラメータ名が保持される
    let reparsed = ContentDisposition::parse(&display)
        .expect("Display 出力の再パースは成功するはず (実装バグ)");
    assert_eq!(reparsed.parameter("x-symbol!#$%&'*+-.^_`|~"), Some("value"));
}

// ========================================
// quoted-string / quoted-pair の CTL 拒否 (RFC 9110 Section 5.6.4)
// ========================================

/// RFC 9110 §5.6.4: quoted-pair = "\" ( HTAB / SP / VCHAR / obs-text )
/// CR / LF / NUL 等の CTL は escape の対象として許容しない
#[test]
fn test_content_disposition_quoted_pair_rejects_crlf() {
    // `\<CR>` を含む quoted-pair は reject される
    let input = "attachment; filename=\"a\\\rb\"";
    let result = ContentDisposition::parse(input);
    assert!(
        result.is_err(),
        "quoted-pair で CR を escape したものは reject されるべき"
    );

    let input = "attachment; filename=\"a\\\nb\"";
    let result = ContentDisposition::parse(input);
    assert!(
        result.is_err(),
        "quoted-pair で LF を escape したものは reject されるべき"
    );

    let input = "attachment; filename=\"a\\\0b\"";
    let result = ContentDisposition::parse(input);
    assert!(
        result.is_err(),
        "quoted-pair で NUL を escape したものは reject されるべき"
    );
}

/// RFC 9110 §5.6.4: qdtext は HTAB / SP / %x21 / %x23-5B / %x5D-7E / obs-text
/// CR / LF / NUL は qdtext として許容しない (escape されていない場合も同じ)
#[test]
fn test_content_disposition_qdtext_rejects_crlf() {
    // 生 CR を含む値は reject される (escape なし)
    let input = "attachment; filename=\"a\rb\"";
    let result = ContentDisposition::parse(input);
    assert!(result.is_err(), "qdtext に CR を含むものは reject される");

    let input = "attachment; filename=\"a\nb\"";
    let result = ContentDisposition::parse(input);
    assert!(result.is_err(), "qdtext に LF を含むものは reject される");
}

// Latin-1 mojibake 入力のリグレッション防止。`\xeb\xa3\xa3` と `\xe9\xa3\xa3` は
// それぞれ UTF-8 として valid な 3 バイトシーケンス (`U+B8E3` / `U+98E3`)。
#[test]
fn test_content_disposition_obs_text_filename_no_mojibake() {
    let input =
        b"inlnie;filename=\"aDDDDDDdttach]ment;}\\/\\\\\\\\;\\\\\\\xeb\xa3\xa3\xe9\xa3\xa3\\;\"";
    let s = core::str::from_utf8(input).expect("valid UTF-8");
    let cd = ContentDisposition::parse(s).expect("parse should succeed");

    let expected = "aDDDDDDdttach]ment;}/\\\\;\\\u{B8E3}\u{98E3};";
    assert_eq!(cd.filename(), Some(expected));

    // ラウンドトリップで mojibake しないこと
    let displayed = cd.to_string();
    let reparsed = ContentDisposition::parse(&displayed).expect("reparse should succeed");
    assert_eq!(reparsed.filename(), Some(expected));
}

// CR / LF / NUL は引き続き reject される (リグレッション防止)
#[test]
fn test_content_disposition_filename_rejects_cr_lf_nul() {
    for c in ['\r', '\n', '\0'] {
        let input = format!("attachment; filename=\"a{}b\"", c);
        let result = ContentDisposition::parse(&input);
        assert!(
            matches!(result, Err(ContentDispositionError::InvalidParameter)),
            "char {:?} は reject される想定: {:?}",
            c,
            result
        );
    }
}

// quoted-pair (`\` + char) でも CR / LF / NUL は reject される
#[test]
fn test_content_disposition_filename_quoted_pair_rejects_cr_lf_nul() {
    for c in ['\r', '\n', '\0'] {
        let input = format!("attachment; filename=\"a\\{}b\"", c);
        let result = ContentDisposition::parse(&input);
        assert!(
            matches!(result, Err(ContentDispositionError::InvalidParameter)),
            "quoted-pair char {:?} は reject される想定: {:?}",
            c,
            result
        );
    }
}

// ========================================
// NBSP は OWS ではないことの検証 (RFC 9110 Section 5.6.3)
// ========================================

#[test]
fn test_content_disposition_nbsp_not_stripped_as_ows() {
    // NBSP は OWS ではないため除去されず、disposition type の検証で失敗する
    let result = ContentDisposition::parse("\u{00A0}attachment");
    assert!(result.is_err());
}

#[test]
fn test_content_disposition_trailing_nbsp_not_stripped() {
    // 末尾の NBSP も OWS として除去されない
    let result = ContentDisposition::parse("attachment\u{00A0}");
    assert!(result.is_err());
}

#[test]
fn test_content_disposition_sp_htab_stripped_as_ows() {
    // SP と HTAB は OWS として正しく除去される
    let cd = ContentDisposition::parse(" \tattachment\t ")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.disposition_type(), DispositionType::Attachment);
}

// ========================================
// src/content_disposition.rs のインラインテストを移動
// ========================================

#[test]
fn test_parse_inline() {
    let cd = ContentDisposition::parse("inline")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.disposition_type(), DispositionType::Inline);
    assert!(cd.is_inline());
    assert!(!cd.is_attachment());
}

#[test]
fn test_parse_attachment() {
    let cd = ContentDisposition::parse("attachment")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.disposition_type(), DispositionType::Attachment);
    assert!(cd.is_attachment());
}

#[test]
fn test_parse_attachment_with_filename() {
    let cd = ContentDisposition::parse("attachment; filename=\"example.txt\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert!(cd.is_attachment());
    assert_eq!(cd.filename(), Some("example.txt"));
}

#[test]
fn test_parse_filename_without_quotes() {
    let cd = ContentDisposition::parse("attachment; filename=example.txt")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("example.txt"));
}

#[test]
fn test_parse_filename_with_escape() {
    let cd = ContentDisposition::parse(r#"attachment; filename="file\"name.txt""#)
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("file\"name.txt"));
}

#[test]
fn test_parse_filename_ext() {
    let cd =
        ContentDisposition::parse("attachment; filename*=UTF-8''%E6%97%A5%E6%9C%AC%E8%AA%9E.txt")
            .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("日本語.txt"));
    assert_eq!(cd.filename_ext(), Some("日本語.txt"));
}

#[test]
fn test_filename_ext_priority() {
    let cd = ContentDisposition::parse(
        "attachment; filename=\"fallback.txt\"; filename*=UTF-8''preferred.txt",
    )
    .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("preferred.txt"));
    assert_eq!(cd.filename_ascii(), Some("fallback.txt"));
}

#[test]
fn test_parse_form_data() {
    let cd = ContentDisposition::parse("form-data; name=\"field1\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert!(cd.is_form_data());
    assert_eq!(cd.name(), Some("field1"));
}

#[test]
fn test_parse_form_data_with_filename() {
    let cd = ContentDisposition::parse("form-data; name=\"file\"; filename=\"image.png\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert!(cd.is_form_data());
    assert_eq!(cd.name(), Some("file"));
    assert_eq!(cd.filename(), Some("image.png"));
}

#[test]
fn test_parse_case_insensitive() {
    let cd = ContentDisposition::parse("ATTACHMENT; FILENAME=\"test.txt\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert!(cd.is_attachment());
    assert_eq!(cd.filename(), Some("test.txt"));
}

#[test]
fn test_parse_empty() {
    assert!(ContentDisposition::parse("").is_err());
}

#[test]
fn test_parse_invalid_type() {
    assert!(ContentDisposition::parse("hello world").is_err());
    assert!(ContentDisposition::parse("type@invalid").is_err());
}

#[test]
fn test_display() {
    let cd = ContentDisposition::new(DispositionType::Attachment).with_filename("test.txt");
    assert_eq!(cd.to_string(), "attachment; filename=\"test.txt\"");
}

#[test]
fn test_display_with_filename_ext() {
    let cd = ContentDisposition::new(DispositionType::Attachment)
        .with_filename("fallback.txt")
        .with_filename_ext("日本語.txt");
    let s = cd.to_string();
    assert!(s.contains("attachment"));
    assert!(s.contains("filename=\"fallback.txt\""));
    assert!(s.contains("filename*=UTF-8''"));
}

#[test]
fn test_display_form_data() {
    let cd = ContentDisposition::new(DispositionType::FormData)
        .with_name("field")
        .with_filename("file.txt");
    let s = cd.to_string();
    assert!(s.contains("form-data"));
    assert!(s.contains("name=\"field\""));
    assert!(s.contains("filename=\"file.txt\""));
}

#[test]
fn test_builder() {
    let cd = ContentDisposition::new(DispositionType::Attachment)
        .with_filename("example.txt")
        .with_filename_ext("例.txt");

    assert!(cd.is_attachment());
    assert_eq!(cd.filename_ascii(), Some("example.txt"));
    assert_eq!(cd.filename_ext(), Some("例.txt"));
    assert_eq!(cd.filename(), Some("例.txt"));
}

#[test]
fn test_ext_value_invalid_char() {
    assert!(ContentDisposition::parse("attachment; filename*=UTF-8''hello world.txt").is_err());
    assert!(ContentDisposition::parse("attachment; filename*=UTF-8''test@file.txt").is_err());
}

#[test]
fn test_ext_value_valid_chars() {
    let cd = ContentDisposition::parse("attachment; filename*=UTF-8''test-file_v1.0.txt")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("test-file_v1.0.txt"));
}

#[test]
fn test_unknown_disposition_type() {
    let cd = ContentDisposition::parse("signal")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(
        cd.disposition_type(),
        DispositionType::Unknown(
            DispositionTypeToken::new("signal")
                .expect("有効なトークンの構築は成功するはず (実装バグ)")
        )
    );

    let cd = ContentDisposition::parse("x-custom")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(
        cd.disposition_type(),
        DispositionType::Unknown(
            DispositionTypeToken::new("x-custom")
                .expect("有効なトークンの構築は成功するはず (実装バグ)")
        )
    );
}

#[test]
fn test_unknown_disposition_type_with_params() {
    let cd = ContentDisposition::parse("notification; id=123")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(
        cd.disposition_type(),
        DispositionType::Unknown(
            DispositionTypeToken::new("notification")
                .expect("有効なトークンの構築は成功するはず (実装バグ)")
        )
    );
    assert_eq!(cd.parameter("id"), Some("123"));
}

#[test]
fn test_unknown_disposition_type_case_insensitive() {
    let cd = ContentDisposition::parse("CUSTOM-TYPE")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(
        cd.disposition_type(),
        DispositionType::Unknown(
            DispositionTypeToken::new("custom-type")
                .expect("有効なトークンの構築は成功するはず (実装バグ)")
        )
    );
}

#[test]
fn test_invalid_disposition_type() {
    assert!(ContentDisposition::parse("hello world").is_err());
}

#[test]
fn test_invalid_disposition_type_special_char() {
    assert!(ContentDisposition::parse("type@invalid").is_err());
}

#[test]
fn test_unknown_disposition_display() {
    let cd = ContentDisposition::parse("custom-type; name=\"test\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    let s = cd.to_string();
    assert!(s.starts_with("custom-type"));
}

#[test]
fn test_invalid_token_parameter_value() {
    assert!(ContentDisposition::parse("attachment; filename=hello@world.txt").is_err());
}

#[test]
fn test_invalid_token_parameter_value_space() {
    assert!(ContentDisposition::parse("attachment; filename=hello world.txt").is_err());
}

#[test]
fn test_valid_token_parameter_value() {
    let cd = ContentDisposition::parse("attachment; filename=valid-token_v1.0")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("valid-token_v1.0"));
}

#[test]
fn test_quoted_special_chars() {
    let cd = ContentDisposition::parse("attachment; filename=\"hello@world.txt\"")
        .expect("Content-Disposition のパースは成功するはず (実装バグ)");
    assert_eq!(cd.filename(), Some("hello@world.txt"));
}
