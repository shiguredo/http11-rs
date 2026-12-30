//! multipart のユニットテスト

use shiguredo_http11::multipart::{MultipartBuilder, MultipartError, MultipartParser, Part};

/// 一括 feed で multipart をパースし、取得した Part と完了状態を返す
fn parse_bulk_parts(boundary: &str, body: &[u8]) -> (Vec<Part>, bool) {
    let mut parser =
        MultipartParser::new(boundary).expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let mut parts = Vec::new();
    while let Some(part) = parser
        .next_part()
        .expect("マルチパートのパースは成功するはず (実装バグ)")
    {
        parts.push(part);
    }
    (parts, parser.is_finished())
}

/// 1 バイトずつ feed して各 feed 後に next_part を呼び、取得した Part と完了状態を返す
fn parse_byte_by_byte_parts(boundary: &str, body: &[u8]) -> (Vec<Part>, bool) {
    let mut parser =
        MultipartParser::new(boundary).expect("マルチパートのパースは成功するはず (実装バグ)");
    let mut parts = Vec::new();
    for &b in body {
        parser
            .feed(&[b])
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        // 取れるところまで next_part を消費する
        loop {
            match parser.next_part() {
                Ok(Some(part)) => parts.push(part),
                Ok(None) => break,
                Err(MultipartError::Incomplete) => break,
                Err(e) => panic!("予期しないエラー: {:?}", e),
            }
        }
    }
    (parts, parser.is_finished())
}

/// パートヘッダーが InvalidHeader で拒否されることを確認する
fn assert_invalid_part_header(label: &str, body: &[u8]) {
    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let result = parser.next_part();
    assert!(
        matches!(&result, Err(MultipartError::InvalidHeader)),
        "{label}: パートヘッダーは InvalidHeader で拒否されるはず (実装バグ): {result:?}"
    );
}

// ========================================
// MultipartError のテスト
// ========================================

#[test]
fn test_multipart_error_display() {
    let errors = [
        (MultipartError::Empty, "empty multipart body"),
        (MultipartError::InvalidBoundary, "invalid boundary"),
        (MultipartError::InvalidHeader, "invalid part header"),
        (MultipartError::InvalidPart, "invalid part"),
        (MultipartError::Incomplete, "incomplete multipart data"),
        (
            MultipartError::MissingContentDisposition,
            "missing Content-Disposition header (RFC 7578 Section 4.2)",
        ),
        (
            MultipartError::InvalidContentDisposition,
            "Content-Disposition type must be form-data (RFC 7578 Section 4.2)",
        ),
        (
            MultipartError::MissingName,
            "Content-Disposition must contain name parameter (RFC 7578 Section 4.2)",
        ),
        (
            MultipartError::BufferOverflow {
                size: 11,
                limit: 10,
            },
            "buffer overflow: size=11, limit=10",
        ),
    ];

    for (error, expected) in errors {
        assert_eq!(error.to_string(), expected);
    }
}

// ========================================
// Part 構造体のテスト
// ========================================

// Part::headers のテスト
#[test]
fn test_multipart_part_headers() {
    // Part を直接作成するのは難しいので、パース経由でテスト
    let body = b"--boundary\r\n\
        Content-Disposition: form-data; name=\"field\"\r\n\
        X-Custom-Header: custom-value\r\n\r\n\
        value\r\n\
        --boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("field"));
    assert_eq!(part.headers().len(), 1);
    assert_eq!(&part.headers()[0].0, "X-Custom-Header");
    assert_eq!(&part.headers()[0].1, "custom-value");
}

// Part::body_str が非 UTF-8 で None を返す
#[test]
fn test_multipart_part_body_str_non_utf8() {
    let body = b"--boundary\r\n\
        Content-Disposition: form-data; name=\"field\"\r\n\r\n\
        \xff\xfe\r\n\
        --boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(part.body_str().is_none());
    assert!(!part.body().is_empty());
}

// ========================================
// MultipartParser のテスト
// ========================================

// パーサーが完了後に None を返す
#[test]
fn test_multipart_parser_finished_returns_none() {
    let body = MultipartBuilder::with_boundary("boundary")
        .expect("マルチパートのパースは成功するはず (実装バグ)")
        .text_field("field", "value")
        .build();

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(&body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let _ = parser
        .next_part()
        .expect("マルチパートのパースは成功するはず (実装バグ)"); // part を取得
    let _ = parser
        .next_part()
        .expect("マルチパートのパースは成功するはず (実装バグ)"); // None で完了

    // 完了後も None を返す
    assert!(
        parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .is_none()
    );
    assert!(
        parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .is_none()
    );
}

// 空のパーサー
#[test]
fn test_multipart_parser_empty() {
    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");

    // データを feed しないと Incomplete
    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::Incomplete)
    ));
}

// 不正なヘッダー (非 UTF-8)
#[test]
fn test_multipart_parser_invalid_header() {
    let body = b"--boundary\r\n\xff\xfe: value\r\n\r\ntest\r\n--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::InvalidHeader)
    ));
}

// 単一値として公開する Content-Disposition / Content-Type の重複行を拒否する
#[test]
fn test_multipart_parser_rejects_duplicate_single_value_headers() {
    let cases: &[(&str, &[u8])] = &[
        (
            "Content-Disposition の同じ値の重複",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"first\"\r\n",
                "Content-Disposition: form-data; name=\"first\"\r\n",
                "Content-Type: text/plain\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "Content-Disposition の異なる値の重複",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"first\"\r\n",
                "Content-Disposition: form-data; name=\"last\"\r\n",
                "Content-Type: text/plain\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "Content-Type の同じ値の重複",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "Content-Type: text/plain\r\n",
                "Content-Type: text/plain\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "Content-Type の異なる値の重複",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "Content-Type: text/plain\r\n",
                "Content-Type: text/html\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "Content-Disposition の大文字小文字混在の重複",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"first\"\r\n",
                "content-disposition: form-data; name=\"last\"\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "Content-Type の大文字小文字混在の重複",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "Content-Type: text/plain\r\n",
                "CONTENT-TYPE: text/html\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "Content-Disposition の非隣接重複",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"first\"\r\n",
                "X-Other: value\r\n",
                "Content-Disposition: form-data; name=\"last\"\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "Content-Disposition なしで Content-Type が重複",
            concat!(
                "--boundary\r\n",
                "Content-Type: text/plain\r\n",
                "Content-Type: text/html\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "不正な disposition type の Content-Disposition が重複",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: attachment; name=\"first\"\r\n",
                "Content-Disposition: attachment; name=\"last\"\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
    ];

    for &(label, body) in cases {
        assert_invalid_part_header(label, body);
    }
}

// 行頭の SP / HTAB、folding 継続行、field-name と colon の間の空白、
// field-name 内部の SP を拒否する。folding の展開を実装した場合は受理される
// 入力を含めて、unfolding を行わない方針を固定する。
#[test]
fn test_multipart_parser_rejects_invalid_part_header_whitespace() {
    let cases: &[(&str, &[u8])] = &[
        (
            "パートヘッダー先頭の SP",
            concat!(
                "--boundary\r\n",
                " Content-Disposition: form-data; name=\"x\"\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "パートヘッダー先頭の HTAB",
            concat!(
                "--boundary\r\n",
                "\tContent-Disposition: form-data; name=\"x\"\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "先頭 SP の folding 継続行",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                " Content-Type: text/plain\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "先頭 HTAB の folding 継続行",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "\tContent-Type: text/plain\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "colon 前の SP",
            concat!(
                "--boundary\r\n",
                "Content-Disposition : form-data; name=\"x\"\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "colon 前の HTAB",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "Content-Type\t: text/plain\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "field-name 内部の SP",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "X-Custom Header: value\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "unfold されると Content-Type として受理される folding 継続行",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "Content-Type: text/plain;\r\n",
                " charset=utf-8\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
    ];

    for &(label, body) in cases {
        assert_invalid_part_header(label, body);
    }
}

// field-name は RFC 9110 Section 5.6.2 の token として検証する。
// RFC 5322 Section 3.6.8 の ftext では許可される文字も、token では拒否される。
#[test]
fn test_multipart_parser_rejects_non_token_part_header_name() {
    let cases: &[(&str, &[u8])] = &[
        (
            "field-name に `(` を含む行",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "X(Foo): value\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
        (
            "field-name に `@` を含む行",
            concat!(
                "--boundary\r\n",
                "Content-Disposition: form-data; name=\"field\"\r\n",
                "X@Custom: value\r\n",
                "\r\nhello\r\n--boundary--\r\n",
            )
            .as_bytes(),
        ),
    ];

    for &(label, body) in cases {
        assert_invalid_part_header(label, body);
    }
}

// その他のパートヘッダーは同じ名前の重複も出現順に保持し、値の前後 OWS は除去する
#[test]
fn test_multipart_parser_preserves_duplicate_other_headers() {
    let body = b"--boundary\r\n\
        Content-Disposition: form-data; name=\"field\"\r\n\
        X-Custom:  one  \r\n\
        X-Custom: two\r\n\
        \r\n\
        hello\r\n\
        --boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert_eq!(
        part.name(),
        Some("field"),
        "パート名が取得できるはず (実装バグ)"
    );
    assert_eq!(
        part.headers().len(),
        2,
        "その他のヘッダーは重複も含めて 2 件取得できるはず (実装バグ)"
    );
    assert_eq!(
        part.headers()[0].0,
        "X-Custom",
        "1 件目のヘッダー名が取得できるはず (実装バグ)"
    );
    assert_eq!(
        part.headers()[0].1,
        "one",
        "1 件目のヘッダー値の前後 OWS が除去されるはず (実装バグ)"
    );
    assert_eq!(
        part.headers()[1].0,
        "X-Custom",
        "2 件目のヘッダー名が取得できるはず (実装バグ)"
    );
    assert_eq!(
        part.headers()[1].1,
        "two",
        "2 件目のヘッダー値が取得できるはず (実装バグ)"
    );
    assert_eq!(
        part.body(),
        b"hello",
        "その他のヘッダーに続くボディが取得できるはず (実装バグ)"
    );
}

// 終了境界のみ
#[test]
fn test_multipart_parser_end_boundary_only() {
    let body = b"--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(
        parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .is_none()
    );
    assert!(parser.is_finished());
}

// 終了境界 `--boundary--` がバッファ末尾ピッタリ (CRLF terminator なし) で止まったケース
//
// RFC 2046 §5.1.1 では終端 boundary 後の CRLF は OPTIONAL (epilogue 不在時)。
// 旧実装 (Initial 分岐 `self.buffer.len() > after_delim + 2`) では
// `after_delim + 2 == buffer.len()` で偽になり Incomplete を返す off-by-one バグがあった。
// 修正後は `>=` で等値ケースも拾い、正しく終端を検出する。
#[test]
fn test_multipart_parser_end_boundary_at_buffer_tail_without_crlf() {
    let body = b"--boundary--";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(
        parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .is_none(),
        "終端境界がバッファ末尾ピッタリの場合も None を返す想定"
    );
    assert!(parser.is_finished());
}

// preamble なし + 通常パート + 終端境界 (CRLF terminator なし、バッファ末尾ピッタリ)
#[test]
fn test_multipart_parser_part_then_end_boundary_at_tail() {
    let body =
        b"--boundary\r\nContent-Disposition: form-data; name=\"f\"\r\n\r\nval\r\n--boundary--";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("マルチパートのパースは成功するはず (実装バグ)")
        .expect("最初のパートが取れる想定");
    assert_eq!(part.body(), b"val");

    assert!(
        parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .is_none(),
        "終端境界後の None 判定が成立する想定"
    );
    assert!(parser.is_finished());
}

// 空 preamble と preamble 後の行頭境界を受理する
#[test]
fn test_multipart_parser_initial_boundary_accepts_preamble() {
    let cases: &[(&str, &[u8])] = &[
        (
            "空 preamble",
            b"\r\n--boundary\r\nContent-Disposition: form-data; name=\"field\"\r\n\r\nhello\r\n--boundary--\r\n",
        ),
        (
            "preamble あり",
            b"preamble\r\n--boundary\r\nContent-Disposition: form-data; name=\"field\"\r\n\r\nhello\r\n--boundary--\r\n",
        ),
    ];

    for &(label, body) in cases {
        let (parts, finished) = parse_bulk_parts("boundary", body);
        assert_eq!(
            parts.len(),
            1,
            "{label}: パートが 1 件取得できるはず (実装バグ)"
        );
        assert_eq!(
            parts[0].name(),
            Some("field"),
            "{label}: パート名が取得できるはず (実装バグ)"
        );
        assert_eq!(
            parts[0].body(),
            b"hello",
            "{label}: ボディが取得できるはず (実装バグ)"
        );
        assert!(
            finished,
            "{label}: 終端まで処理した後は is_finished() == true になるはず (実装バグ)"
        );
    }
}

// 空 preamble と preamble 後の行頭終端境界のみの入力を受理して終了する
#[test]
fn test_multipart_parser_initial_boundary_accepts_close_delimiter_after_preamble() {
    let cases: &[(&str, &[u8])] = &[
        ("空 preamble", b"\r\n--boundary--\r\n"),
        ("preamble あり", b"preamble\r\n--boundary--\r\n"),
    ];

    for &(label, body) in cases {
        let (parts, finished) = parse_bulk_parts("boundary", body);
        assert!(
            parts.is_empty(),
            "{label}: 終端境界のみの場合はパートを返さないはず (実装バグ)"
        );
        assert!(
            finished,
            "{label}: 終端境界のみの場合も is_finished() == true になるはず (実装バグ)"
        );
    }
}

// 行頭でない最初の境界候補はプリアンブルとして無視し、後続の行頭境界を受理する。
// 1 バイトのプリアンブル (`x`) は、候補位置が 1 になる境界値ケースでもある。
#[test]
fn test_multipart_parser_initial_boundary_skips_non_line_start_candidate() {
    let body = b"x--boundary\r\n\
        still preamble\r\n\
        --boundary\r\n\
        Content-Disposition: form-data; name=\"field\"\r\n\
        \r\n\
        hello\r\n\
        --boundary--\r\n";

    let (bulk_parts, bulk_finished) = parse_bulk_parts("boundary", body);
    let (bb_parts, bb_finished) = parse_byte_by_byte_parts("boundary", body);

    assert_eq!(
        bulk_parts.len(),
        1,
        "行頭でない候補を無視した後に 1 パート取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].name(),
        Some("field"),
        "後続の行頭境界からパート名が取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].body(),
        b"hello",
        "後続の行頭境界からボディが取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts, bb_parts,
        "1 バイトずつ feed しても一括 feed と同じ Part を取得できるはず (実装バグ)"
    );
    assert!(
        bulk_finished,
        "一括 feed 経路で終端境界まで処理した後は is_finished() == true になるはず (実装バグ)"
    );
    assert!(
        bb_finished,
        "byte-by-byte 経路でも終端境界まで feed すれば is_finished() == true になるはず (実装バグ)"
    );
}

// 行頭でない候補を無視した後、行頭の境界候補の直後が未到着でも同じ候補から再開する。
#[test]
fn test_multipart_parser_initial_boundary_resumes_after_false_candidate() {
    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(b"preamble--boundary\r\n--boundary")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(
        matches!(parser.next_part(), Err(MultipartError::Incomplete)),
        "行頭候補の直後が未到着なら Incomplete を返すはず (実装バグ)"
    );

    parser
        .feed(
            b"\r\nContent-Disposition: form-data; name=\"field\"\r\n\r\nhello\r\n--boundary--\r\n",
        )
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("同じ行頭候補から再開してパートを取得できるはず (実装バグ)");
    assert_eq!(
        part.name(),
        Some("field"),
        "パート名が取得できるはず (実装バグ)"
    );
    assert_eq!(
        part.body(),
        b"hello",
        "パートのボディが取得できるはず (実装バグ)"
    );
}

// 行頭でない候補だけが含まれ有効な境界がまだない間は Incomplete を返す。
// 行頭の終端境界が届いた後はパートを返さず None で終了する。
#[test]
fn test_multipart_parser_initial_boundary_ignores_false_candidate() {
    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(
            b"preamble--boundary\r\n\
            Content-Disposition: form-data; name=\"x\"\r\n\
            \r\n\
            hi\r\n",
        )
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(
        matches!(parser.next_part(), Err(MultipartError::Incomplete)),
        "有効な行頭境界がまだなければ Incomplete を返すはず (実装バグ)"
    );

    parser
        .feed(b"--boundary--\r\n")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(
        parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .is_none(),
        "行頭でない候補の後に終端境界だけがある場合は None を返すはず (実装バグ)"
    );
    assert!(
        parser.is_finished(),
        "終端境界まで feed した後は is_finished() == true になるはず (実装バグ)"
    );
}

// 1 バイトずつ feed しても一括 feed と同じ結果を得る (Sans I/O 断片入力対応)
//
// この PBT 寄りのシナリオは `boundary_scan_offset` による再走査抑止が
// 動作することを確認する。失敗時は `next_part` が Incomplete を返し、
// feed 後に再開できることを保証する。body だけでなく Part の全フィールドを
// 比較し、パートヘッダーのキャッシュが次パートへ漏れないことも確認する。
#[test]
fn test_multipart_parser_byte_by_byte_feed_matches_bulk_feed() {
    let body = b"--boundary\r\n\
        Content-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\
        Content-Type: text/plain; charset=utf-8\r\n\
        X-Custom-Header: custom-value\r\n\
        \r\n\
        line1\r\n\r\nline2\r\n\
        --boundary\r\n\
        Content-Disposition: form-data; name=\"field2\"\r\n\
        Content-Type: application/json\r\n\
        \r\n\
        {\"key\":\"value\"}\r\n\
        --boundary--\r\n";

    let (bulk_parts, bulk_finished) = parse_bulk_parts("boundary", body);
    let (bb_parts, bb_finished) = parse_byte_by_byte_parts("boundary", body);

    assert_eq!(bulk_parts.len(), 2, "2 パートが取得できるはず (実装バグ)");
    assert_eq!(
        bulk_parts[0].name(),
        Some("file"),
        "1 パート目の name はキャッシュ対象の Content-Disposition から取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].filename(),
        Some("a.txt"),
        "1 パート目の filename は Content-Disposition から取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0]
            .content_type()
            .and_then(|content_type| content_type.charset()),
        Some("utf-8"),
        "1 パート目の Content-Type の charset が取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].headers().len(),
        1,
        "1 パート目のその他のヘッダーが 1 件取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].headers()[0].0,
        "X-Custom-Header",
        "その他のヘッダー名が取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].headers()[0].1,
        "custom-value",
        "その他のヘッダー値が取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].body(),
        b"line1\r\n\r\nline2",
        "body に含まれる CRLF CRLF がボディとして保持されるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[1].name(),
        Some("field2"),
        "2 パート目の name は 1 パート目のキャッシュから漏れずに取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[1].filename(),
        None,
        "2 パート目に 1 パート目の filename が漏れないはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[1]
            .content_type()
            .map(ToString::to_string)
            .as_deref(),
        Some("application/json"),
        "2 パート目の Content-Type は 1 パート目のキャッシュから漏れずに取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[1].headers().len(),
        0,
        "2 パート目に 1 パート目のその他のヘッダーが漏れないはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[1].body(),
        b"{\"key\":\"value\"}",
        "2 パート目の body が取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts, bb_parts,
        "1 バイトずつ feed しても一括 feed と同じ Part 全体のパース結果を得るはず (実装バグ)"
    );
    assert!(
        bulk_finished,
        "一括 feed 経路で終端境界まで処理した後は is_finished() == true になるはず (実装バグ)"
    );
    assert!(
        bb_finished,
        "byte-by-byte 経路でも close-delimiter 末尾まで feed すれば is_finished() == true になるはず (実装バグ)"
    );
}

// 大きなパートヘッダーを 1 バイトずつ feed しても、一括 feed と同じ Part を
// 取得できることを確認する。ヘッダー終端の検出後、ボディ境界が揃うまで
// 何度も next_part() を呼ぶため、パース済みヘッダーを保持しない実装では
// 同じヘッダーを繰り返しパースすることになる。再パース回避の直接検証は
// src/multipart.rs のモジュール内テストが担う。
#[test]
fn test_multipart_parser_fragmented_large_part_headers_match_bulk_feed() {
    let boundary = "boundary";
    let header_count: usize = 1000;
    let mut body = Vec::new();
    body.extend_from_slice(b"--boundary\r\n");
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"large\"\r\n");
    for index in 0..header_count {
        body.extend_from_slice(format!("X-Custom-{index}: value-{index}\r\n").as_bytes());
    }
    body.extend_from_slice(b"\r\nlarge-body\r\n--boundary--\r\n");

    let (bulk_parts, bulk_finished) = parse_bulk_parts(boundary, &body);
    let (bb_parts, bb_finished) = parse_byte_by_byte_parts(boundary, &body);

    assert_eq!(
        bulk_parts.len(),
        1,
        "パートは 1 件取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].name(),
        Some("large"),
        "大きなヘッダーのパート名が取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].headers().len(),
        header_count,
        "すべての追加ヘッダーが取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts[0].body(),
        b"large-body",
        "大きなヘッダーに続くボディが取得できるはず (実装バグ)"
    );
    assert_eq!(
        bulk_parts, bb_parts,
        "大きなヘッダーを 1 バイトずつ feed しても一括 feed と同じ Part を得るはず (実装バグ)"
    );
    assert!(
        bulk_finished,
        "一括 feed 経路で終端境界まで処理した後は is_finished() == true になるはず (実装バグ)"
    );
    assert!(
        bb_finished,
        "byte-by-byte 経路でも close-delimiter 末尾まで feed すれば is_finished() == true になるはず (実装バグ)"
    );
}

// ========================================
// inner_delimiter 直後の chunk-split 経路
// ========================================

// close-delimiter (`--`) の手前で chunk が切れた後に `--\r\n` を補給すると
// パートを取り出した上で is_finished() == true に遷移する
#[test]
fn test_multipart_parser_close_delimiter_split_after_inner_delimiter() {
    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    // inner_delimiter (\r\n--boundary) の直後まで送る。残り 2 バイト (`--`) は別 chunk。
    parser
        .feed(
            b"--boundary\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--boundary",
        )
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("inner_delimiter まで揃っていればパートが返る想定")
        .expect("Some(Part) が返る想定");
    assert_eq!(part.name(), Some("a"));
    assert_eq!(part.body(), b"hello");

    parser
        .feed(b"--\r\n")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(
        matches!(parser.next_part(), Ok(None)),
        "close-delimiter (`--`) を補給したら Ok(None) を返す想定"
    );
    assert!(
        parser.is_finished(),
        "close-delimiter を読み終えたら is_finished() == true"
    );
}

// 次パート区切り (`\r\n`) の手前で chunk が切れた後に補給すると次パートが正しく取り出せる
#[test]
fn test_multipart_parser_next_part_split_after_inner_delimiter() {
    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(
            b"--boundary\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--boundary",
        )
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part1 = parser
        .next_part()
        .expect("1 つ目のパートが返る想定")
        .expect("Some(Part) が返る想定");
    assert_eq!(part1.name(), Some("a"));
    assert_eq!(part1.body(), b"hello");

    parser
        .feed(b"\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\nworld\r\n--boundary--\r\n")
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part2 = parser
        .next_part()
        .expect("2 つ目のパートが返る想定")
        .expect("Some(Part) が返る想定");
    assert_eq!(part2.name(), Some("b"));
    assert_eq!(part2.body(), b"world");

    assert!(matches!(parser.next_part(), Ok(None)));
    assert!(parser.is_finished());
}

// close-delimiter 末尾 1 バイト (`-`) だけ補給した段階では Incomplete を返し続け、
// もう 1 バイト補給すると終端と判定する
#[test]
fn test_multipart_parser_close_delimiter_split_one_byte_at_a_time() {
    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(
            b"--boundary\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--boundary",
        )
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let _ = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    parser
        .feed(b"-")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::Incomplete)
    ));
    assert!(!parser.is_finished());

    parser
        .feed(b"-\r\n")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(matches!(parser.next_part(), Ok(None)));
    assert!(parser.is_finished());
}

// inner_delimiter 直後の 2 バイトが close-delimiter / 次パート区切りのどちらでもない場合は
// InvalidPart を返す
#[test]
fn test_multipart_parser_invalid_bytes_after_inner_delimiter() {
    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(
            b"--boundary\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--boundary",
        )
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let _ = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    // 不正な 2 バイト (`xy`) を補給
    parser
        .feed(b"xy")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::InvalidPart)
    ));
}

// ========================================
// dash-boundary 直後の transport-padding 検証 (RFC 2046 Section 5.1.1)
// ========================================

// `--<boundary>X` で X が CRLF / `--` / SP / HTAB のいずれでもない場合は InvalidPart
fn assert_invalid_after_dash_boundary(extra: &[u8]) {
    let mut parser =
        MultipartParser::new("b").expect("マルチパートのパースは成功するはず (実装バグ)");
    let mut input: Vec<u8> = b"--b".to_vec();
    input.extend_from_slice(extra);
    input
        .extend_from_slice(b"Content-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--b--\r\n");
    parser
        .feed(&input)
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let result = parser.next_part();
    assert!(
        matches!(result, Err(MultipartError::InvalidPart)),
        "extra={:?}: 期待 Err(InvalidPart) / 実際 {:?}",
        extra,
        result
    );
}

#[test]
fn test_multipart_parser_dash_boundary_followed_by_cr_alone_is_rejected() {
    assert_invalid_after_dash_boundary(b"\rContent");
}

#[test]
fn test_multipart_parser_dash_boundary_followed_by_hyphen_alone_is_rejected() {
    assert_invalid_after_dash_boundary(b"-X");
}

#[test]
fn test_multipart_parser_dash_boundary_followed_by_nul_is_rejected() {
    assert_invalid_after_dash_boundary(b"\0X");
}

#[test]
fn test_multipart_parser_dash_boundary_followed_by_vchar_is_rejected() {
    assert_invalid_after_dash_boundary(b"AX");
}

#[test]
fn test_multipart_parser_dash_boundary_followed_by_digit_is_rejected() {
    assert_invalid_after_dash_boundary(b"9X");
}

#[test]
fn test_multipart_parser_dash_boundary_followed_by_ctl_is_rejected() {
    assert_invalid_after_dash_boundary(b"\x01X");
}

#[test]
fn test_multipart_parser_dash_boundary_followed_by_non_ascii_is_rejected() {
    assert_invalid_after_dash_boundary(b"\x80X");
}

// SP / HTAB の transport-padding を伴う dash-boundary は寛容受理する
#[test]
fn test_multipart_parser_dash_boundary_with_space_padding_is_accepted() {
    let mut parser =
        MultipartParser::new("b").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(b"--b \t\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--b--\r\n")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("a"));
    assert_eq!(part.body(), b"hello");
    assert!(matches!(parser.next_part(), Ok(None)));
    assert!(parser.is_finished());
}

#[test]
fn test_multipart_parser_dash_boundary_with_tab_padding_is_accepted() {
    let mut parser =
        MultipartParser::new("b").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(b"--b\t\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--b--\r\n")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("a"));
    assert_eq!(part.body(), b"hello");
}

// transport-padding 中で buffer が尽きたケースは Incomplete を返し、追加 feed 後に再開できる
#[test]
fn test_multipart_parser_dash_boundary_incomplete_during_transport_padding() {
    let mut parser =
        MultipartParser::new("b").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(b"--b  ")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::Incomplete)
    ));

    parser
        .feed(b"\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--b--\r\n")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("a"));
    assert_eq!(part.body(), b"hello");
}

/// 長い transport-padding を 1 バイトずつ feed しても正しく境界を受理する
#[test]
fn test_multipart_parser_dash_boundary_long_padding_byte_by_byte() {
    let mut body = Vec::new();
    body.extend_from_slice(b"--b");
    body.extend_from_slice(&b" ".repeat(1024));
    body.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--b--\r\n",
    );

    let (parts, finished) = parse_byte_by_byte_parts("b", &body);

    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].name(), Some("a"));
    assert_eq!(parts[0].body(), b"hello");
    assert!(
        finished,
        "終端境界まで feed した後は is_finished() == true になるはず (実装バグ)"
    );
}

// ========================================
// Content-Disposition 必須チェックのテスト (RFC 7578 Section 4.2)
// ========================================

#[test]
fn test_multipart_missing_content_disposition() {
    // Content-Disposition ヘッダーがないパートはエラー
    let body = b"--boundary\r\n\
        Content-Type: text/plain\r\n\r\n\
        value\r\n\
        --boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::MissingContentDisposition)
    ));
}

#[test]
fn test_multipart_empty_headers_missing_content_disposition() {
    // ヘッダーなしのパートはエラー
    // 境界行の直後の空行 (CRLF) がヘッダー部の終端になる。
    // この入力ではヘッダー部が空で、ボディは CRLF で始まる。
    let body = b"--boundary\r\n\r\n\r\nvalue\r\n--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::MissingContentDisposition)
    ));
}

// 先頭の空行の後に Content-Disposition が続いてもヘッダーとして受理しない
#[test]
fn test_multipart_leading_blank_line_before_content_disposition_is_rejected() {
    let body = b"--boundary\r\n\r\n\
                 Content-Disposition: form-data; name=\"x\"\r\n\r\n\
                 value\r\n--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(
        matches!(
            parser.next_part(),
            Err(MultipartError::MissingContentDisposition)
        ),
        "先頭の空行の後の Content-Disposition をヘッダーとして受理してはならない (実装バグ)"
    );
}

// 先頭の空行の後に不正な Content-Type だけがある入力は MissingContentDisposition になる
//
// 先頭の空行を読み飛ばして Content-Type をパースする実装では InvalidHeader になる。
// 修正後は Content-Type をパースせず MissingContentDisposition になる。
#[test]
fn test_multipart_leading_blank_line_before_other_header_is_rejected() {
    let body = b"--boundary\r\n\r\n\
                 Content-Type: invalid\r\n\r\n\
                 value\r\n--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(
        matches!(
            parser.next_part(),
            Err(MultipartError::MissingContentDisposition)
        ),
        "先頭の空行の後に Content-Type だけがある入力は MissingContentDisposition になるはず (実装バグ)"
    );
}

// 境界行の直後に空行が 1 つだけ続くパートは空のヘッダー部として拒否する
//
// 従来は Incomplete だったが、RFC 2046 Section 5.1.1 によりヘッダー部なしと解釈し、
// RFC 7578 Section 4.2 の Content-Disposition ヘッダーの MUST 要件により MissingContentDisposition に
// する意図的な挙動変更である。
#[test]
fn test_multipart_empty_headers_with_single_crlf_is_rejected() {
    let body = b"--boundary\r\n\r\nvalue\r\n--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(
        matches!(
            parser.next_part(),
            Err(MultipartError::MissingContentDisposition)
        ),
        "空のヘッダー部は MissingContentDisposition になるはず (実装バグ)"
    );
}

// ヘッダー部が非空でボディが CRLF で始まるパートは正常に受理する
#[test]
fn test_multipart_body_starting_with_crlf_is_accepted() {
    let body = b"--boundary\r\n\
                 Content-Disposition: form-data; name=\"x\"\r\n\r\n\
                 \r\nvalue\r\n--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("マルチパートのパースは成功するはず (実装バグ)")
        .expect("パートが取得できるはず (実装バグ)");
    assert_eq!(part.name(), Some("x"));
    assert_eq!(
        part.body(),
        b"\r\nvalue",
        "ボディ先頭の CRLF が保持されるはず (実装バグ)"
    );
}

// 先頭が空行のパートは 1 バイトずつ feed しても MissingContentDisposition になる
#[test]
fn test_multipart_leading_blank_line_byte_by_byte_is_rejected() {
    let body = b"--boundary\r\n\r\n\
                 Content-Disposition: form-data; name=\"x\"\r\n\r\n\
                 value\r\n--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    let mut error = None;
    // 既存の `parse_byte_by_byte_parts` は `Incomplete` 以外のエラーで panic するため、
    // `MissingContentDisposition` を捕まえる専用のループで検証する。
    for byte in body {
        parser
            .feed(core::slice::from_ref(byte))
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        match parser.next_part() {
            Ok(Some(_)) => panic!("先頭が空行のパートが受理されてはならない (実装バグ)"),
            Ok(None) => {}
            Err(MultipartError::Incomplete) => continue,
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }

    assert!(
        matches!(error, Some(MultipartError::MissingContentDisposition)),
        "1 バイトずつ feed しても MissingContentDisposition になるはず (実装バグ)"
    );
}

// 2 つ目のパートの先頭が空行の場合も MissingContentDisposition になる
#[test]
fn test_multipart_second_part_leading_blank_line_is_rejected() {
    let body = b"--boundary\r\n\
                 Content-Disposition: form-data; name=\"a\"\r\n\r\n\
                 value1\r\n--boundary\r\n\r\n\
                 Content-Disposition: form-data; name=\"b\"\r\n\r\n\
                 value2\r\n--boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let first = parser
        .next_part()
        .expect("マルチパートのパースは成功するはず (実装バグ)")
        .expect("1 つ目のパートが取得できるはず (実装バグ)");
    assert_eq!(first.name(), Some("a"));
    assert_eq!(first.body(), b"value1");
    assert!(
        matches!(
            parser.next_part(),
            Err(MultipartError::MissingContentDisposition)
        ),
        "2 つ目のパートの先頭の空行の後の Content-Disposition をヘッダーとして受理してはならない (実装バグ)"
    );
}

// RFC 7578 Section 4.2: disposition type は "form-data" でなければならない
#[test]
fn test_multipart_invalid_content_disposition_type() {
    let body = b"--boundary\r\n\
        Content-Disposition: attachment; name=\"field\"\r\n\r\n\
        value\r\n\
        --boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::InvalidContentDisposition)
    ));
}

// バッファ上限超過で BufferOverflow を返す
#[test]
fn test_multipart_parser_buffer_overflow() {
    let mut parser = MultipartParser::new("boundary")
        .expect("マルチパートのパースは成功するはず (実装バグ)")
        .with_max_buffer_size(10);

    let result = parser.feed(b"12345678901"); // 11 バイト > 10 バイト上限
    assert!(matches!(
        result,
        Err(MultipartError::BufferOverflow {
            size: 11,
            limit: 10
        })
    ));
}

// バッファ上限以下では feed が成功する
#[test]
fn test_multipart_parser_buffer_within_limit() {
    let mut parser = MultipartParser::new("boundary")
        .expect("マルチパートのパースは成功するはず (実装バグ)")
        .with_max_buffer_size(100);
    assert!(parser.feed(b"hello").is_ok());
}

// RFC 7578 Section 4.2: "name" パラメータを含まなければならない
#[test]
fn test_multipart_missing_name_parameter() {
    let body = b"--boundary\r\n\
        Content-Disposition: form-data\r\n\r\n\
        value\r\n\
        --boundary--\r\n";

    let mut parser =
        MultipartParser::new("boundary").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(body)
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::MissingName)
    ));
}

// ========================================
// inner delimiter 直後の transport-padding 検証 (RFC 2046 Section 5.1.1)
// ========================================

/// 内部デリミタ + transport-padding + CRLF が正しく処理されること
#[test]
fn test_multipart_parser_inner_delimiter_transport_padding_crlf() {
    let mut parser =
        MultipartParser::new("b").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(
            b"--b\r\n\
              Content-Disposition: form-data; name=\"a\"\r\n\r\n\
              hello\r\n\
              --b \t\r\n\
              Content-Disposition: form-data; name=\"b\"\r\n\r\n\
              world\r\n\
              --b--\r\n",
        )
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("a"));
    assert_eq!(part.body(), b"hello");

    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("b"));
    assert_eq!(part.body(), b"world");

    assert!(matches!(parser.next_part(), Ok(None)));
    assert!(parser.is_finished());
}

/// 内部デリミタ + transport-padding + close-delimiter が正しく処理されること
#[test]
fn test_multipart_parser_inner_delimiter_transport_padding_close() {
    let mut parser =
        MultipartParser::new("b").expect("マルチパートのパースは成功するはず (実装バグ)");
    parser
        .feed(
            b"--b\r\n\
              Content-Disposition: form-data; name=\"a\"\r\n\r\n\
              hello\r\n\
              --b \t--\r\n",
        )
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("a"));
    assert_eq!(part.body(), b"hello");

    assert!(matches!(parser.next_part(), Ok(None)));
    assert!(parser.is_finished());
}

/// transport-padding 途中で feed が切れた場合も正常に継続できること
#[test]
fn test_multipart_parser_inner_delimiter_transport_padding_incomplete() {
    let mut parser =
        MultipartParser::new("b").expect("マルチパートのパースは成功するはず (実装バグ)");
    // 最初のパート + inner delimiter + transport-padding 途中で feed を切る
    parser
        .feed(b"--b\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhello\r\n--b ")
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("a"));
    assert_eq!(part.body(), b"hello");

    // Incomplete になる (transport-padding の途中)
    assert!(matches!(
        parser.next_part(),
        Err(MultipartError::Incomplete)
    ));

    // 残りの transport-padding + CRLF + 次のパートを feed
    parser
        .feed(b"\t\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\nworld\r\n--b--\r\n")
        .expect("マルチパートのパースは成功するはず (実装バグ)");

    let part = parser
        .next_part()
        .expect("結果は存在するはず (実装バグ)")
        .expect("マルチパートのパースは成功するはず (実装バグ)");
    assert_eq!(part.name(), Some("b"));
    assert_eq!(part.body(), b"world");

    assert!(matches!(parser.next_part(), Ok(None)));
    assert!(parser.is_finished());
}

// ========================================
// boundary バリデーションのテスト
// ========================================

#[test]
fn test_multipart_parser_new_empty_boundary_rejected() {
    // 空 boundary は無効
    assert!(MultipartParser::new("").is_err());
}

#[test]
fn test_multipart_parser_new_too_long_boundary_rejected() {
    // 71 文字以上は無効
    let long = "a".repeat(71);
    assert!(MultipartParser::new(&long).is_err());
}

#[test]
fn test_multipart_parser_new_invalid_char_rejected() {
    // 禁止文字を含む boundary は無効
    assert!(MultipartParser::new("abc\x00def").is_err());
}

#[test]
fn test_multipart_parser_new_valid_boundary_accepted() {
    // 有効な boundary は成功
    assert!(MultipartParser::new("----boundary123").is_ok());
}

#[test]
fn test_multipart_builder_with_boundary_invalid_rejected() {
    // MultipartBuilder でも同様に検証される
    assert!(MultipartBuilder::with_boundary("").is_err());
    assert!(MultipartBuilder::with_boundary(&"a".repeat(71)).is_err());
}

#[test]
fn test_multipart_builder_with_boundary_valid_accepted() {
    assert!(MultipartBuilder::with_boundary("valid-boundary").is_ok());
}

/// 不正な Content-Type は Part::file / file_field で拒否する
#[test]
fn test_part_file_invalid_content_type() {
    assert!(matches!(
        Part::file("upload", "file.txt", "not-a-media-type"),
        Err(MultipartError::InvalidContentType)
    ));

    let result = MultipartBuilder::with_boundary("boundary")
        .expect("boundary の検証は成功するはず (実装バグ)")
        .file_field("upload", "file.txt", "not-a-media-type", b"data");
    assert!(matches!(result, Err(MultipartError::InvalidContentType)));
}
