//! Accept 系ヘッダーのユニットテスト

use shiguredo_http11::accept::{
    Accept, AcceptCharset, AcceptEncoding, AcceptError, AcceptLanguage, QValue,
};

// ========================================
// AcceptError のテスト
// ========================================

#[test]
fn test_accept_error_display() {
    let errors = [
        (AcceptError::Empty, "empty Accept header"),
        (AcceptError::InvalidFormat, "invalid Accept header format"),
        (AcceptError::InvalidMediaRange, "invalid media range"),
        (AcceptError::InvalidToken, "invalid token"),
        (AcceptError::InvalidParameter, "invalid parameter"),
        (AcceptError::UnterminatedQuote, "unterminated quoted-string"),
        (AcceptError::InvalidQValue, "invalid qvalue"),
        (AcceptError::InvalidLanguageTag, "invalid language tag"),
    ];

    for (error, expected) in errors {
        assert_eq!(error.to_string(), expected);
    }
}

// ========================================
// QValue のテスト
// ========================================

// QValue デフォルト
#[test]
fn test_qvalue_default() {
    let q = QValue::default();
    assert_eq!(q.value(), 1000);
}

// QValue エラーケース
#[test]
fn test_qvalue_parse_errors() {
    // 空
    assert!(QValue::parse("").is_err());

    // 範囲外
    assert!(QValue::parse("1.5").is_err());
    // dot のみで後続数字なし (RFC 9110 Section 12.4.2 違反)
    assert!(QValue::parse("0.").is_err());
    assert!(QValue::parse("1.").is_err());
    assert!(QValue::parse("2").is_err());

    // 不正な形式
    assert!(QValue::parse("abc").is_err());
    assert!(QValue::parse("-0.5").is_err());

    // 桁数オーバー
    assert!(QValue::parse("0.1234").is_err());
    assert!(QValue::parse("1.0001").is_err());
}

// QValue の比較
#[test]
fn test_qvalue_ordering() {
    let q0 =
        QValue::parse("0").expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    let q5 =
        QValue::parse("0.5").expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    let q1 =
        QValue::parse("1").expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");

    assert!(q0 < q5);
    assert!(q5 < q1);
    assert!(q0 < q1);
}

// QValue 1.000, 1.00, 1.0 形式
#[test]
fn test_qvalue_one_variants() {
    assert_eq!(
        QValue::parse("1")
            .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)")
            .value(),
        1000
    );
    assert!(QValue::parse("1.").is_err());
    assert_eq!(
        QValue::parse("1.0")
            .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)")
            .value(),
        1000
    );
    assert_eq!(
        QValue::parse("1.00")
            .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)")
            .value(),
        1000
    );
    assert_eq!(
        QValue::parse("1.000")
            .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)")
            .value(),
        1000
    );
}

// Accept 空値テスト
#[test]
fn test_accept_parse_empty() {
    // RFC 9110 Section 5.6.1.2: 空の値は空リストとして受理する
    let accept =
        Accept::parse("").expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert!(accept.items().is_empty());
    let accept =
        Accept::parse("   ").expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert!(accept.items().is_empty());
}

// Accept エラーケース
#[test]
fn test_accept_parse_errors() {
    // 不正なメディアレンジ
    assert!(Accept::parse("text").is_err());
    assert!(Accept::parse("*/html").is_err());

    // 重複 q 値
    assert!(Accept::parse("text/html; q=0.5; q=0.8").is_err());
}

// Accept エッジケース
#[test]
fn test_accept_edge_cases() {
    // 空のパートは無視
    let accept = Accept::parse("text/html, , text/plain")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(accept.items().len(), 2);

    // ワイルドカード
    let accept =
        Accept::parse("*/*").expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(accept.items()[0].media_type(), "*");
    assert_eq!(accept.items()[0].subtype(), "*");

    // サブタイプワイルドカード
    let accept = Accept::parse("text/*")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(accept.items()[0].media_type(), "text");
    assert_eq!(accept.items()[0].subtype(), "*");
}

// Accept 引用符付きパラメータ
#[test]
fn test_accept_quoted_param() {
    // 引用符付きパラメータ
    let accept = Accept::parse("text/html; charset=\"utf-8\"")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    let item = &accept.items()[0];
    assert_eq!(item.parameters()[0].1, "utf-8");

    // スペースを含む引用符付きパラメータ
    let accept = Accept::parse("text/html; name=\"hello world\"")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    let item = &accept.items()[0];
    assert_eq!(item.parameters()[0].1, "hello world");
}

// ========================================
// AcceptCharset のテスト
// ========================================

// AcceptCharset 空値テスト
#[test]
fn test_accept_charset_parse_empty() {
    // RFC 9110 Section 5.6.1.2: 空の値は空リストとして受理する
    let ac = AcceptCharset::parse("")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert!(ac.items().is_empty());
}

// AcceptCharset エラーケース
#[test]
fn test_accept_charset_errors() {
    // 不正なパラメータ
    assert!(AcceptCharset::parse("utf-8; invalid").is_err());
}

// ========================================
// AcceptEncoding のテスト
// ========================================

// AcceptEncoding 空値テスト
#[test]
fn test_accept_encoding_parse_empty() {
    // RFC 9110 Section 12.5.3: 空の Accept-Encoding はコンテントコーディング不要を意味する
    let ae = AcceptEncoding::parse("")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert!(ae.items().is_empty());
}

// ========================================
// AcceptLanguage のテスト
// ========================================

// AcceptLanguage 空値テスト
#[test]
fn test_accept_language_parse_empty() {
    // RFC 9110 Section 5.6.1.2: 空の値は空リストとして受理する
    let al = AcceptLanguage::parse("")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert!(al.items().is_empty());
}

// AcceptLanguage エラーケース
#[test]
fn test_accept_language_errors() {
    // ワイルドカード単独は許可される
    assert!(AcceptLanguage::parse("*").is_ok());
}

// AcceptLanguage タグバリエーション
#[test]
fn test_accept_language_tag_variants() {
    // 基本言語タグ
    assert!(AcceptLanguage::parse("en").is_ok());

    // 言語-地域
    assert!(AcceptLanguage::parse("en-US").is_ok());

    // 言語-スクリプト-地域
    assert!(AcceptLanguage::parse("zh-Hans-CN").is_ok());

    // 不正なタグ (空のサブタグ)
    assert!(AcceptLanguage::parse("en-").is_err());
    assert!(AcceptLanguage::parse("-US").is_err());
}

mod helpers;

// ========================================
// quoted-string 文字種検証 (RFC 9110 Section 5.6.4 / 5.5)
// ========================================

// CR / LF / NUL / 他の CTL を含む quoted-string / quoted-pair が reject される
#[test]
fn test_accept_quoted_string_rejects_ctl() {
    for &code in helpers::quoted_string::ALL_CTLS_EXCEPT_HTAB {
        let c = char::from_u32(code)
            .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
        // qdtext 経路
        assert_eq!(
            Accept::parse(&format!("text/html; charset=\"{c}\"")),
            Err(AcceptError::InvalidParameter),
            "qdtext で CTL U+{code:04X} が reject されない",
        );
        // quoted-pair 経路
        assert_eq!(
            Accept::parse(&format!("text/html; charset=\"\\{c}\"")),
            Err(AcceptError::InvalidParameter),
            "quoted-pair で CTL U+{code:04X} が reject されない",
        );
    }

    // 中間に CTL を置いた `"\rabc"` 形式でも文字種エラーになる
    // (上流の trim() が `parse_quoted_string` への到達を消さないことを確認)
    assert_eq!(
        Accept::parse("text/html; charset=\"\rabc\""),
        Err(AcceptError::InvalidParameter),
    );
}

// 空 quoted-string `""` が受理され、Display ラウンドトリップも破綻しない
// (`needs_quoting("")` を `true` に修正したリグレッション防止)
#[test]
fn test_accept_empty_quoted_string() {
    let accept = Accept::parse("text/html; ext=\"\"")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    let params = accept.items()[0].parameters();
    assert_eq!(params, &[("ext".to_string(), "".to_string())]);

    let displayed = accept.to_string();
    assert!(displayed.contains("ext=\"\""), "Display 出力 {displayed:?}");
    let reparsed = Accept::parse(&displayed)
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(accept, reparsed);
}

// 終端引用符が無いと UnterminatedQuote が返る
#[test]
fn test_accept_unterminated_quote() {
    assert_eq!(
        Accept::parse("text/html; ext=\"abc"),
        Err(AcceptError::UnterminatedQuote),
    );
}

// ========================================
// パラメータ名の token 検証 (RFC 9110 Section 12.5.1 / 5.6.6 / 5.6.2)
// ========================================

#[test]
fn test_accept_parameter_name_rejects_cr_lf() {
    // ヘッダー注入の再現例そのものも拒否する
    let result = Accept::parse("text/html; a\r\nX-Injected: 1=2");
    assert!(
        matches!(result, Err(AcceptError::InvalidParameter)),
        "CR/LF を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );

    // q に CR を付けた名前は q として扱われず、token 検証で拒否される
    let result = Accept::parse("text/html; q\r=0.5");
    assert!(
        matches!(result, Err(AcceptError::InvalidParameter)),
        "q に CR を付けたパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );

    // q の後ろに置かれた不正な名前も検証対象から漏れない
    let result = Accept::parse("text/html; q=0.5; a\r\nX-Injected=1");
    assert!(
        matches!(result, Err(AcceptError::InvalidParameter)),
        "q の後ろの CR/LF を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );
}

#[test]
fn test_accept_parameter_name_rejects_dquote_and_htab() {
    // DQUOTE は tchar に含まれないためパラメータ名として不正
    let result = Accept::parse("text/html; a\"b=1");
    assert!(
        matches!(result, Err(AcceptError::InvalidParameter)),
        "DQUOTE を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );

    // HTAB は tchar に含まれないためパラメータ名として不正
    let result = Accept::parse("text/html; a\tb=1");
    assert!(
        matches!(result, Err(AcceptError::InvalidParameter)),
        "HTAB を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );
}

#[test]
fn test_accept_parameter_name_rejects_ctl() {
    // HTAB を除く CTL は tchar に含まれない
    for &code in helpers::quoted_string::ALL_CTLS_EXCEPT_HTAB {
        let c = char::from_u32(code)
            .expect("CTL のコードポイントから char への変換は成功するはず (実装バグ)");
        let result = Accept::parse(&format!("text/html; a{c}b=1"));
        assert!(
            matches!(result, Err(AcceptError::InvalidParameter)),
            "CTL U+{code:04X} を含むパラメータ名は InvalidParameter であるべき: {:?}",
            result
        );
    }
}

#[test]
fn test_accept_parameter_name_rejects_non_tchar_chars() {
    // tchar 以外の ASCII 文字の代表例
    for c in [
        ':', '@', '/', '(', ')', '<', '>', '?', '[', ']', '{', '}', '\\', ' ',
    ] {
        let input = format!("text/html; a{}b=1", c);
        let result = Accept::parse(&input);
        assert!(
            matches!(result, Err(AcceptError::InvalidParameter)),
            "char {:?} を含むパラメータ名は InvalidParameter であるべき: {:?}",
            c,
            result
        );
    }

    // 非 ASCII 文字も tchar ではない
    let result = Accept::parse("text/html; 名前=1");
    assert!(
        matches!(result, Err(AcceptError::InvalidParameter)),
        "非 ASCII 文字を含むパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );
}

#[test]
fn test_accept_parameter_name_rejects_empty() {
    // token = 1*tchar のため、空のパラメータ名は不正
    let result = Accept::parse("text/html; =value");
    assert!(
        matches!(result, Err(AcceptError::InvalidParameter)),
        "空のパラメータ名は InvalidParameter であるべき: {:?}",
        result
    );
}

#[test]
fn test_accept_parameter_name_accepts_valid_tokens() {
    // charset と q は既知、x-custom は未知の有効なパラメータ名として受理する。
    // x-symbol は tchar の記号をすべて含む。
    let accept = Accept::parse(
        "text/html; charset=utf-8; q=0.5; x-custom=\"value\"; \
         x-symbol!#$%&'*+-.^_`|~=value",
    )
    .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    let item = &accept.items()[0];
    assert_eq!(
        item.parameters(),
        &[
            ("charset".to_string(), "utf-8".to_string()),
            ("x-custom".to_string(), "value".to_string()),
            ("x-symbol!#$%&'*+-.^_`|~".to_string(), "value".to_string()),
        ]
    );
    assert_eq!(item.qvalue().value(), 500);

    // 有効なパラメータ名だけを含むパース結果の Display 出力に改行は含まれない
    let display = accept.to_string();
    assert!(
        !display.contains('\n') && !display.contains('\r'),
        "Display 出力に改行を含めない: {display}"
    );
    let reparsed =
        Accept::parse(&display).expect("Display 出力の再パースは成功するはず (実装バグ)");
    assert_eq!(accept, reparsed);
}

// ========================================
// src/accept.rs のインラインテストを移動
// ========================================

#[test]
fn parse_accept_simple() {
    let accept = Accept::parse("text/html")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(accept.items().len(), 1);
    let item = &accept.items()[0];
    assert_eq!(item.media_type(), "text");
    assert_eq!(item.subtype(), "html");
    assert_eq!(item.qvalue().value(), 1000);
}

#[test]
fn parse_accept_wildcard() {
    let accept = Accept::parse("text/*; q=0.5")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    let item = &accept.items()[0];
    assert_eq!(item.subtype(), "*");
    assert_eq!(item.qvalue().value(), 500);
}

#[test]
fn parse_accept_with_params() {
    let accept = Accept::parse("text/html; level=1; q=0.7")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    let item = &accept.items()[0];
    assert_eq!(item.parameters()[0].0, "level");
    assert_eq!(item.parameters()[0].1, "1");
    assert_eq!(item.qvalue().value(), 700);
}

#[test]
fn parse_accept_invalid_q() {
    assert!(Accept::parse("text/html;q=1.5").is_err());
}

#[test]
fn parse_accept_charset() {
    let ac = AcceptCharset::parse("utf-8, iso-8859-1;q=0.5")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ac.items().len(), 2);
    assert_eq!(ac.items()[1].qvalue().value(), 500);
}

#[test]
fn parse_accept_encoding() {
    let ae = AcceptEncoding::parse("gzip, identity;q=0.2")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(ae.items()[0].coding(), "gzip");
    assert_eq!(ae.items()[1].qvalue().value(), 200);
}

#[test]
fn parse_accept_language() {
    let al = AcceptLanguage::parse("en-US, ja;q=0.8")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(al.items()[0].language(), "en-US");
    assert_eq!(al.items()[1].qvalue().value(), 800);
}

#[test]
fn display_accept() {
    let accept = Accept::parse("text/html; q=0.5")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(accept.to_string(), "text/html; q=0.5");
}

#[test]
fn parse_accept_language_primary_subtag_alpha_only() {
    // BCP 47/RFC 5646: 先頭サブタグは ALPHA のみ
    // 数字で始まる言語タグは不正
    assert!(AcceptLanguage::parse("123").is_err());
    assert!(AcceptLanguage::parse("1ab").is_err());
    // 後続サブタグは ALPHA / DIGIT OK
    let al = AcceptLanguage::parse("en-123")
        .expect("Accept / Accept-Encoding のパースは成功するはず (実装バグ)");
    assert_eq!(al.items()[0].language(), "en-123");
}
