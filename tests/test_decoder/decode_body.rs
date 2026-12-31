//! ボディデコードの詳細テスト
//!
//! 元は `tests/test_decode_body.rs` に置かれていたテスト群を統合した。
//! - 不完全 / 完全な Content-Length / chunked ボディの挙動 (Complete に到達するか)
//! - close-delimited の `mark_eof` 経路
//! - 不正な HTTP-version は start-line で拒否し、HTTP/1.1 完全一致以外で Transfer-Encoding を拒否すること
//! - Transfer-Encoding 値の OWS 解釈で Unicode 空白 (NBSP / U+2028 / 全角空白) を許容しないこと
//!   (smuggling 対策)
//! - request-target のパーセントエンコーディング検証 (`%00`、不完全、無効 16 進など)
//! - chunk-extension の obs-text / BWS / 前置空白 / 後置空白の許否 (RFC 9112 Section 7.1.1)
//! - absolute-form の IPv6 ブラケット整合性検証
//! - Transfer-Encoding token の RFC 9110 token 規則検証
//! - chunk-ext の ABNF 検証 (chunk-ext-name / chunk-ext-val / quoted-string)
//! - chunked 完了後のパイプライン処理
//!
//! ## なぜ PBT (Property-Based Testing) ではテストできないのか
//!
//! ここに集められたテストは「不完全なデータが与えられた場合のデコーダーの状態」や
//! 「意図的なエラーパス」を検証する。
//! - PBT は「有効な HTTP メッセージ」を生成して正しさ (ラウンドトリップ等) を検証する
//! - 接続切断シナリオや特定の `Err` パスは PBT の生成器では自然に出ない
//! - fuzz はパニック耐性を検証するが、エラーメッセージ内容や状態遷移は検証しない
//!
//! 単体テストはこの空白を埋めるために用意している。

use shiguredo_http11::{BodyKind, BodyProgress, Error, RequestDecoder, ResponseDecoder};

/// 不完全な Content-Length リクエストボディのテスト
///
/// クライアントが途中で切断した場合、Complete に到達しないことを確認する。
#[test]
fn incomplete_content_length_body() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 100\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .feed(&[0u8; 50])
        .expect("ボディのデコードは成功するはず (実装バグ)"); // 100 バイト中 50 バイトのみ

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::ContentLength(100)));

    // ボディを読み取っても Complete にならない
    let mut body = Vec::new();
    // peek_body() で 50 バイトを取得 → consume_body(50) は Advanced を返す
    let data = decoder
        .peek_body()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    body.extend_from_slice(data);
    let len = data.len();
    assert_eq!(
        decoder
            .consume_body(len)
            .expect("ボディのデコードは成功するはず (実装バグ)"),
        BodyProgress::Advanced
    );

    // 次の peek_body() は None (バッファが空) → progress() は NeedData を返す
    assert!(decoder.peek_body().is_none());
    assert_eq!(
        decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)"),
        BodyProgress::NeedData
    );

    assert_eq!(body.len(), 50); // 50 バイトのみ読み取れた
}

/// 不完全な Chunked レスポンスボディのテスト
///
/// upstream が途中で切断した場合（終端チャンクがない）、Complete に到達しないことを確認する。
#[test]
fn incomplete_chunked_body() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .feed(b"5\r\nhello\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)"); // 終端チャンク "0\r\n\r\n" がない

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    // ボディを読み取っても Complete にならない
    let mut body = Vec::new();
    loop {
        if let Some(data) = decoder.peek_body() {
            body.extend_from_slice(data);
            let len = data.len();
            match decoder
                .consume_body(len)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => {
                    panic!("終端チャンク無しで Complete になってはならない")
                }
                BodyProgress::Advanced | BodyProgress::NeedData => continue,
            }
        }
        // peek_body() が None → progress() で状態遷移を試みる
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => {
                panic!("should not complete without terminating chunk")
            }
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => break,
        }
    }
    assert_eq!(body, b"hello");
}

/// 完全な Content-Length リクエストボディのテスト（正常系）
#[test]
fn complete_content_length_body() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\n\r\nhello")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::ContentLength(5)));

    // peek_body() で 5 バイトを取得 → consume_body(5) で Complete に到達
    let mut body = Vec::new();
    let data = decoder
        .peek_body()
        .expect("ボディのデコードは成功するはず (実装バグ)");
    body.extend_from_slice(data);
    let len = data.len();
    assert!(matches!(
        decoder
            .consume_body(len)
            .expect("ボディのデコードは成功するはず (実装バグ)"),
        BodyProgress::Complete { .. }
    ));
    assert_eq!(body, b"hello");
}

/// 完全な Chunked レスポンスボディのテスト（正常系）
#[test]
fn complete_chunked_body() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    let mut body = Vec::new();
    let mut completed = false;
    loop {
        if let Some(data) = decoder.peek_body() {
            body.extend_from_slice(data);
            let len = data.len();
            match decoder
                .consume_body(len)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => {
                    completed = true;
                    break;
                }
                BodyProgress::Advanced | BodyProgress::NeedData => continue,
            }
        }
        // peek_body() が None → progress() で状態遷移を試みる
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => {
                completed = true;
                break;
            }
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => break,
        }
    }
    assert!(completed);
    assert_eq!(body, b"hello");
}

/// close-delimited レスポンスの mark_eof テスト
///
/// upstream が接続を閉じた場合、mark_eof() を呼んで Complete に遷移することを確認する。
#[test]
fn close_delimited_mark_eof() {
    let mut decoder = ResponseDecoder::new();
    // Content-Length も Transfer-Encoding もない = close-delimited
    decoder
        .feed(b"HTTP/1.1 200 OK\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .feed(b"hello world")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::CloseDelimited));

    // ボディを読み取る
    let mut body = Vec::new();
    while let Some(data) = decoder.peek_body() {
        body.extend_from_slice(data);
        let len = data.len();
        decoder
            .consume_body(len)
            .expect("ボディのデコードは成功するはず (実装バグ)");
    }

    // まだ Complete ではない (is_close_delimited() で確認)
    assert!(decoder.is_close_delimited());

    // EOF を通知
    decoder.mark_eof();

    // Complete に遷移 (is_close_delimited() が false になる)
    assert!(!decoder.is_close_delimited());
    assert_eq!(body, b"hello world");

    // 完了後に EOF がクリアされ、次の close-delimited 応答へ漏れない
    decoder
        .feed(b"HTTP/1.1 200 OK\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(body_kind, BodyKind::CloseDelimited);
    assert!(decoder.is_close_delimited());
}

/// close-delimited の decode() メソッドでの mark_eof テスト
#[test]
fn close_delimited_decode_with_mark_eof() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\n\r\nbody data")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // decode() はデータ不足で None を返す (close-delimited は mark_eof() が必要)
    assert!(
        decoder
            .decode()
            .expect("ボディのデコードは成功するはず (実装バグ)")
            .is_none()
    );
    assert!(decoder.is_close_delimited());

    // EOF を通知
    decoder.mark_eof();

    // 再度 decode() を呼ぶと Response が返る
    let response = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(response.body_bytes(), Some(&b"body data"[..]));
}

mod close_delimited {
    use shiguredo_http11::{BodyKind, BodyProgress, ResponseDecoder};

    /// close-delimited で mark_eof() 後にバッファのボディデータを取得できること
    #[test]
    fn close_delimited_mark_eof_keeps_buffered_body_for_streaming() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);

        // EOF 通知後も未消費データが残る間は BodyCloseDelimited を維持する
        decoder.mark_eof();
        assert!(decoder.is_close_delimited());
        let data = decoder
            .peek_body()
            .expect("EOF 後もバッファのボディデータを取得できるはず (実装バグ)")
            .to_vec();
        assert_eq!(data, b"hello");

        // 部分消費ではまだ Complete にならず、残りデータを取得できる
        let progress = decoder
            .consume_body(2)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(progress, BodyProgress::Advanced);
        assert!(
            decoder.is_close_delimited(),
            "未消費データが残る間は close-delimited のままのはず"
        );
        let rest = decoder
            .peek_body()
            .expect("残りのボディデータを取得できるはず (実装バグ)")
            .to_vec();
        assert_eq!(rest, b"llo");

        // 最後のデータを消費すると Complete を返し、close-delimited が終了する
        let progress = decoder
            .consume_body(rest.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );
        assert!(!decoder.is_close_delimited());
        assert!(decoder.peek_body().is_none());
    }

    /// close-delimited でヘッダー完了前に mark_eof() を呼んでも decode() で取得できること
    #[test]
    fn close_delimited_mark_eof_before_decode() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();

        let response = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(response.status_code(), 200);
        assert_eq!(response.body_bytes(), Some(&b"hello"[..]));
    }

    /// ヘッダーのみの close-delimited 応答で mark_eof() 後に空ボディの Response を返すこと
    #[test]
    fn close_delimited_headers_only_with_mark_eof() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();

        let response = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(response.body_bytes(), Some(&b""[..]));
    }

    /// ヘッダーのみの close-delimited 応答で mark_eof() 後の progress() が Complete を返すこと
    #[test]
    fn close_delimited_progress_after_mark_eof() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());

        decoder.mark_eof();
        assert!(!decoder.is_close_delimited());
        let progress = decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );
    }

    /// 1xx の完了を挟んでもヘッダー完了前の mark_eof() が最終応答へ引き継がれること
    #[test]
    fn close_delimited_mark_eof_preserved_across_1xx_streaming() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();

        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(head.status_code(), 100);
        assert_eq!(body_kind, BodyKind::None);

        let (head, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(head.status_code(), 200);
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());

        let data = decoder
            .peek_body()
            .expect("未消費のボディデータがあるはず (実装バグ)")
            .to_vec();
        assert_eq!(data, b"hello");
        let progress = decoder
            .consume_body(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );
        assert!(!decoder.is_close_delimited());

        // 最終応答の完了後に EOF がクリアされている
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());
    }

    /// 1xx の完了を挟んでもヘッダー完了前の mark_eof() が decode() の最終応答へ引き継がれること
    #[test]
    fn close_delimited_mark_eof_preserved_across_1xx_with_decode() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();

        let first = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(first.status_code(), 100);

        let second = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(second.status_code(), 200);
        assert_eq!(second.body_bytes(), Some(&b"hello"[..]));

        // 最終応答の完了後に EOF がクリアされている
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder
                .decode()
                .expect("ボディのデコードは成功するはず (実装バグ)")
                .is_none()
        );
    }

    /// 最終応答の完了後に EOF がクリアされ、次の close-delimited に影響しないこと
    #[test]
    fn close_delimited_completion_clears_eof() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();
        let response = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(response.body_bytes(), Some(&b"hello"[..]));

        // 次のヘッダーのみ応答は、EOF が残っていないので mark_eof() まで完了しない
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder
                .decode()
                .expect("ボディのデコードは成功するはず (実装バグ)")
                .is_none()
        );
        decoder.mark_eof();
        let response = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(response.body_bytes(), Some(&b""[..]));
    }

    /// streaming API で最終応答の完了後に EOF がクリアされること
    #[test]
    fn close_delimited_streaming_completion_clears_eof() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        decoder.mark_eof();
        let data = decoder
            .peek_body()
            .expect("未消費のボディデータがあるはず (実装バグ)")
            .to_vec();
        let progress = decoder
            .consume_body(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );

        // 次のヘッダーのみ応答は EOF が残っていないので close-delimited のまま
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());
    }

    /// Content-Length 応答に続く close-delimited 応答を EOF 通知 1 回で decode() できること
    #[test]
    fn mark_eof_decodes_content_length_then_close_delimited_with_decode() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfirstHTTP/1.1 200 OK\r\n\r\nsecond")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();

        let first = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(first.body_bytes(), Some(&b"first"[..]));

        let second = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(second.body_bytes(), Some(&b"second"[..]));

        // 最終応答完了後は EOF がクリアされる
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder
                .decode()
                .expect("ボディのデコードは成功するはず (実装バグ)")
                .is_none()
        );
    }

    /// Content-Length 応答に続く close-delimited 応答を streaming API と EOF 通知で処理できること
    #[test]
    fn mark_eof_decodes_content_length_then_close_delimited_streaming() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfirstHTTP/1.1 200 OK\r\n\r\nsecond")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();

        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::ContentLength(5));
        let data = decoder
            .peek_body()
            .expect("Content-Length のボディデータがあるはず (実装バグ)")
            .to_vec();
        assert_eq!(data, b"first");
        let progress = decoder
            .consume_body(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );

        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());
        let data = decoder
            .peek_body()
            .expect("close-delimited のボディデータがあるはず (実装バグ)")
            .to_vec();
        assert_eq!(data, b"second");
        let progress = decoder
            .consume_body(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );
        assert!(!decoder.is_close_delimited());
    }

    /// close-delimited で EOF 通知後の take_remaining() が完了状態へ遷移すること
    #[test]
    fn close_delimited_take_remaining_after_mark_eof_completes() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        decoder.mark_eof();
        assert!(decoder.is_close_delimited());

        assert_eq!(decoder.take_remaining(), b"hello");
        assert!(!decoder.is_close_delimited());

        // 完了後に EOF がクリアされ、次の close-delimited 応答へ漏れない
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());
    }

    /// close-delimited で EOF 未通知の take_remaining() は完了状態にしないこと
    #[test]
    fn close_delimited_take_remaining_without_mark_eof_keeps_state() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);

        assert_eq!(decoder.take_remaining(), b"hello");
        assert!(
            decoder.is_close_delimited(),
            "EOF 通知前は close-delimited のままのはず"
        );
        decoder.mark_eof();
        assert!(!decoder.is_close_delimited());
    }

    /// ヘッダーのみの close-delimited 応答で mark_eof() が完了させ、EOF をクリアすること
    #[test]
    fn close_delimited_headers_only_mark_eof_completion_clears_eof() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());

        decoder.mark_eof();
        assert!(!decoder.is_close_delimited());

        // 完了後に EOF がクリアされ、次の close-delimited 応答へ漏れない
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());
    }

    /// 非 1xx 応答の完了後に decode() 経路で mark_eof() しても次の応答へ漏れないこと
    #[test]
    fn mark_eof_after_decode_completion_does_not_leak_to_next_response() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 204 No Content\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder
                .decode()
                .expect("ボディのデコードは成功するはず (実装バグ)")
                .is_some()
        );

        decoder.mark_eof();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder
                .decode()
                .expect("ボディのデコードは成功するはず (実装バグ)")
                .is_none(),
            "完了済み応答の後の mark_eof は次の応答へ漏れないはず"
        );
    }

    /// 1xx 応答の完了後に mark_eof() を呼んでも最終応答へ引き継がれること
    #[test]
    fn close_delimited_mark_eof_after_1xx_completion_is_preserved() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 100 Continue\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::None);

        decoder.mark_eof();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);

        let data = decoder
            .peek_body()
            .expect("未消費のボディデータがあるはず (実装バグ)")
            .to_vec();
        assert_eq!(data, b"hello");
        let progress = decoder
            .consume_body(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );
        assert!(!decoder.is_close_delimited());
    }

    /// decode() で 1xx を完了した直後に mark_eof() しても最終応答へ引き継がれること
    #[test]
    fn close_delimited_mark_eof_after_1xx_decode_completion_is_preserved() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 100 Continue\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let first = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(first.status_code(), 100);

        decoder.mark_eof();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let second = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(second.status_code(), 200);
        assert_eq!(second.body_bytes(), Some(&b"hello"[..]));
    }

    /// 応答完了後に次の応答のヘッダー解析中に mark_eof() しても保持されること
    #[test]
    fn mark_eof_during_headers_after_completion_is_preserved() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 204 No Content\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::None);

        // ステータス行だけを解析して Headers フェーズに入る
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder
                .decode_headers()
                .expect("ボディのデコードは成功するはず (実装バグ)")
                .is_none()
        );

        decoder.mark_eof();
        decoder
            .feed(b"\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);

        let data = decoder
            .peek_body()
            .expect("未消費のボディデータがあるはず (実装バグ)")
            .to_vec();
        assert_eq!(data, b"hello");
        let progress = decoder
            .consume_body(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );
    }

    /// decode() 完了後に take_remaining() で残留バッファを破棄した場合に EOF がクリアされること
    #[test]
    fn take_remaining_after_decode_completion_clears_eof() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\nHTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();
        let response = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(response.status_code(), 200);

        assert_eq!(decoder.take_remaining(), b"HTTP/1.1 200 OK\r\n\r\nhello");

        // 完了済み応答に紐づく EOF は take_remaining でバッファを空にした時点でクリアされる
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder
                .decode()
                .expect("ボディのデコードは成功するはず (実装バグ)")
                .is_none()
        );
    }

    /// 完了状態で後続応答がバッファに残っているときは mark_eof() の EOF が保持されること
    #[test]
    fn mark_eof_after_completion_with_buffered_next_response_is_preserved() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 204 No Content\r\n\r\nHTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::None);

        decoder.mark_eof();
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());

        let data = decoder
            .peek_body()
            .expect("未消費のボディデータがあるはず (実装バグ)")
            .to_vec();
        assert_eq!(data, b"hello");
        let progress = decoder
            .consume_body(data.len())
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: Vec::new()
            }
        );
    }

    /// reset() で EOF がクリアされること
    #[test]
    fn close_delimited_reset_clears_eof() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\nhello")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder.mark_eof();
        decoder.reset();

        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder
                .decode()
                .expect("ボディのデコードは成功するはず (実装バグ)")
                .is_none(),
            "reset 後は EOF が残っていないはず"
        );
    }

    /// Chunked ボディに mark_eof() を呼んでも既存の挙動が壊れないこと
    #[test]
    fn mark_eof_does_not_affect_chunked_body() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::Chunked);

        // Chunked フェーズで mark_eof() を呼んでも完了判定に影響しない
        decoder.mark_eof();
        assert!(!decoder.is_close_delimited());

        let mut body = Vec::new();
        loop {
            if let Some(data) = decoder.peek_body() {
                body.extend_from_slice(data);
                let len = data.len();
                match decoder
                    .consume_body(len)
                    .expect("ボディのデコードは成功するはず (実装バグ)")
                {
                    BodyProgress::Complete { .. } => break,
                    _ => continue,
                }
            }
            match decoder
                .progress()
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => break,
                BodyProgress::Advanced => continue,
                BodyProgress::NeedData => break,
            }
        }
        assert_eq!(body, b"hello");

        // 次のヘッダーのみ close-delimited 応答に EOF が漏れない
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());
    }

    /// ボディなし応答に mark_eof() を呼んでも既存の挙動が壊れないこと
    #[test]
    fn mark_eof_does_not_affect_no_body_response() {
        let mut decoder = ResponseDecoder::new();
        decoder
            .feed(b"HTTP/1.1 204 No Content\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::None);

        // None の完了状態で mark_eof() を呼んでも close-delimited 判定は変わらない
        decoder.mark_eof();
        assert!(!decoder.is_close_delimited());

        // 次の応答は EOF がクリアされているため close-delimited のまま
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::CloseDelimited);
        assert!(decoder.is_close_delimited());
    }

    /// CONNECT トンネルモードに mark_eof() を呼んでも既存の挙動が壊れないこと
    #[test]
    fn mark_eof_does_not_affect_tunnel_mode() {
        let mut decoder = ResponseDecoder::new();
        decoder.set_request_method("CONNECT");
        decoder
            .feed(b"HTTP/1.1 200 OK\r\n\r\ntunnel-data")
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let (_, body_kind) = decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(body_kind, BodyKind::Tunnel);
        assert!(decoder.is_tunnel());

        // Tunnel フェーズで mark_eof() を呼んでもトンネルデータは取得できる
        decoder.mark_eof();
        assert!(!decoder.is_close_delimited());
        assert!(decoder.is_tunnel());
        assert_eq!(decoder.take_remaining(), b"tunnel-data");
    }
}

/// HTTP/1.0 リクエストで Transfer-Encoding が指定された場合のエラーテスト
///
/// RFC 9112 Section 6.1 / RFC 2326 Section 5: Transfer-Encoding は HTTP/1.1 でのみ定義され、
/// HTTP/1.1 完全一致以外で出現した場合はエラーとする。
#[test]
fn http10_with_transfer_encoding_should_fail() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"POST / HTTP/1.0\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        err.to_string()
            .contains("Transfer-Encoding is only defined for HTTP/1.1"),
        "unexpected error message: {}",
        err
    );
}

/// HTTP/1.1 リクエストで Transfer-Encoding が指定された場合は正常（対照テスト）
#[test]
fn http11_with_transfer_encoding_should_succeed() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_ok());
    let (_, body_kind) = result
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));
}

/// HTTP/1.1 以外の version (HTTP/0.9 / 2.0 / 3.0 / RTSP/x / FOO/1.0) で
/// `Transfer-Encoding: chunked` が来たリクエストは reject する
fn assert_request_te_rejected(version: &str) {
    let mut decoder = RequestDecoder::new();
    let line = format!(
        "POST / {}\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n",
        version
    );
    decoder
        .feed(line.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        result.is_err(),
        "version={:?} で Err を期待したが Ok を返した",
        version
    );
    let err = result.unwrap_err();
    assert!(
        err.to_string()
            .contains("Transfer-Encoding is only defined for HTTP/1.1"),
        "version={:?}: unexpected error message: {}",
        version,
        err
    );
}

#[test]
fn http09_request_with_transfer_encoding_should_fail() {
    assert_request_te_rejected("HTTP/0.9");
}

#[test]
fn http20_request_with_transfer_encoding_should_fail() {
    assert_request_te_rejected("HTTP/2.0");
}

#[test]
fn http30_request_with_transfer_encoding_should_fail() {
    assert_request_te_rejected("HTTP/3.0");
}

#[test]
fn rtsp10_request_with_transfer_encoding_should_fail() {
    assert_request_te_rejected("RTSP/1.0");
}

#[test]
fn rtsp20_request_with_transfer_encoding_should_fail() {
    assert_request_te_rejected("RTSP/2.0");
}

#[test]
fn foo10_request_with_transfer_encoding_should_fail() {
    assert_request_te_rejected("FOO/1.0");
}

/// リクエストの Transfer-Encoding エラーが InvalidData の指定メッセージになることを確認する
fn assert_request_te_invalid_data(request: &str, expected: &str) {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(request.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    match decoder.decode_headers() {
        Err(Error::InvalidData(message)) => {
            assert_eq!(
                message, expected,
                "リクエスト {request:?} のエラーメッセージが異なる (実装バグ)"
            );
        }
        other => {
            panic!("リクエスト {request:?}: InvalidData を期待したが {other:?} だった (実装バグ)");
        }
    }
}

/// HTTP/1.1 以外のリクエストでは chunked 以外の Transfer-Encoding も既存の
/// unsupported coding エラーになる
///
/// 新しい `Error::UnsupportedTransferCoding` は HTTP/1.1 の非 CONNECT リクエスト
/// に限定し、version 検査より先に返る既存の挙動を維持する。
#[test]
fn non_http11_request_non_chunked_transfer_encoding_keeps_unsupported_coding() {
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        for te_value in [
            "gzip, chunked",
            "chunked, gzip",
            "gzip",
            "foo; bar=baz, chunked",
            "foo; bar=\"a,b\", chunked",
            "foo; bar = baz, chunked",
        ] {
            let request = format!(
                "POST / {version}\r\nHost: example.com\r\nTransfer-Encoding: {te_value}\r\n\r\n"
            );
            assert_request_te_invalid_data(
                &request,
                "invalid Transfer-Encoding: unsupported coding",
            );
        }
    }
}

/// HTTP/1.1 以外でも Transfer-Encoding と Content-Length の共存は version エラーより先に返る
#[test]
fn non_http11_request_te_with_content_length_reports_conflict_before_version() {
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        for te_value in ["chunked", ""] {
            let request = format!(
                "POST / {version}\r\nHost: example.com\r\nTransfer-Encoding: {te_value}\r\nContent-Length: 5\r\n\r\n"
            );
            assert_request_te_invalid_data(
                &request,
                "invalid message: both Transfer-Encoding and Content-Length",
            );
        }
    }
}

/// HTTP/1.1 以外でも Transfer-Encoding の構文エラーは分類より先に返る
#[test]
fn non_http11_request_transfer_encoding_syntax_errors_precede_classification() {
    for version in ["HTTP/1.0", "RTSP/1.0"] {
        for (te_value, expected) in [
            (
                "gzip, bad/token",
                "invalid Transfer-Encoding: not a valid token",
            ),
            (
                "gzip, chunked; q=1",
                "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)",
            ),
            (
                "gzip; q",
                "invalid Transfer-Encoding: invalid transfer-coding parameter",
            ),
            (
                "gzip; foo=bar",
                "invalid Transfer-Encoding: compression coding does not accept parameters (RFC 9112 Section 7.2)",
            ),
        ] {
            let request = format!(
                "POST / {version}\r\nHost: example.com\r\nTransfer-Encoding: {te_value}\r\n\r\n"
            );
            assert_request_te_invalid_data(&request, expected);
        }
    }
}

/// HTTP の version 文字列は case-sensitive (`HTTP-name = %s"HTTP"` のみ受理)
#[test]
fn lower_case_http11_request_with_transfer_encoding_should_fail() {
    // "http/1.1" は is_valid_protocol_version で reject されるため start-line パース時点で
    // エラーになる。TE の version 判定まで到達しないことを確認する。
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"POST / http/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let err = decoder
        .decode_headers()
        .expect_err("小文字の HTTP-version は start-line で拒否されるはず (実装バグ)");
    assert!(
        matches!(&err, Error::InvalidData(msg) if msg.contains("invalid protocol version")),
        "start-line の version 検証エラーを期待したが {:?} だった",
        err
    );
}

/// ResponseDecoder 側でも同じく HTTP/1.1 完全一致以外で reject する
fn assert_response_te_rejected(version: &str) {
    let mut decoder = ResponseDecoder::new();
    let line = format!("{} 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n", version);
    decoder
        .feed(line.as_bytes())
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        result.is_err(),
        "version={:?} で Err を期待したが Ok を返した",
        version
    );
    let err = result.unwrap_err();
    assert!(
        err.to_string()
            .contains("Transfer-Encoding is only defined for HTTP/1.1"),
        "version={:?}: unexpected error message: {}",
        version,
        err
    );
}

#[test]
fn http10_response_with_transfer_encoding_should_fail() {
    assert_response_te_rejected("HTTP/1.0");
}

#[test]
fn http09_response_with_transfer_encoding_should_fail() {
    assert_response_te_rejected("HTTP/0.9");
}

#[test]
fn http20_response_with_transfer_encoding_should_fail() {
    assert_response_te_rejected("HTTP/2.0");
}

#[test]
fn http30_response_with_transfer_encoding_should_fail() {
    assert_response_te_rejected("HTTP/3.0");
}

#[test]
fn rtsp10_response_with_transfer_encoding_should_fail() {
    assert_response_te_rejected("RTSP/1.0");
}

#[test]
fn rtsp20_response_with_transfer_encoding_should_fail() {
    assert_response_te_rejected("RTSP/2.0");
}

#[test]
fn foo10_response_with_transfer_encoding_should_fail() {
    assert_response_te_rejected("FOO/1.0");
}

/// Transfer-Encoding 値の OWS 解釈で Unicode 空白を許容してしまうと前段プロキシ
/// (ASCII OWS のみ) との解釈不一致で HTTP Request Smuggling (CWE-444) の足場
/// となる。RFC 9110 Section 5.6.3 (OWS = *( SP / HTAB )) に準拠して SP / HTAB
/// のみ許容することを確認する。
fn assert_request_te_rejected_with_unicode_whitespace(payload: &[u8]) {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(payload)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        result.is_err(),
        "Unicode 空白を含む Transfer-Encoding は Err を期待したが Ok を返した"
    );
    let err = result.unwrap_err();
    assert!(
        err.to_string()
            .contains("invalid Transfer-Encoding: not a valid token"),
        "想定外のエラーメッセージ: {}",
        err
    );
}

#[test]
fn request_te_with_leading_nbsp_should_fail() {
    // NBSP (U+00A0) は UTF-8 で 0xC2 0xA0。先頭に置くと str::trim() なら除去されるが
    // trim_ows では除去されない (token として不正と判定される)。
    assert_request_te_rejected_with_unicode_whitespace(
        b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: \xC2\xA0chunked\r\n\r\n",
    );
}

#[test]
fn request_te_with_trailing_nbsp_should_fail() {
    assert_request_te_rejected_with_unicode_whitespace(
        b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\xC2\xA0\r\n\r\n",
    );
}

#[test]
fn request_te_with_line_separator_should_fail() {
    // U+2028 (LINE SEPARATOR) は UTF-8 で 0xE2 0x80 0xA8。
    assert_request_te_rejected_with_unicode_whitespace(
        b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: \xE2\x80\xA8chunked\r\n\r\n",
    );
}

#[test]
fn request_te_with_htab_should_succeed() {
    // HTAB (0x09) は OWS として許可される (リグレッション防止)。
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: \tchunked\t\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(result.1, BodyKind::Chunked));
}

#[test]
fn request_te_with_empty_list_element_should_succeed() {
    // 空リスト要素 (RFC 9110 Section 5.6.1.2) は無視されるべき (リグレッション防止)。
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding:  ,chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(result.1, BodyKind::Chunked));
}

fn assert_response_te_rejected_with_unicode_whitespace(payload: &[u8]) {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(payload)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        result.is_err(),
        "Unicode 空白を含む Transfer-Encoding は Err を期待したが Ok を返した"
    );
    let err = result.unwrap_err();
    assert!(
        err.to_string()
            .contains("invalid Transfer-Encoding: not a valid token"),
        "想定外のエラーメッセージ: {}",
        err
    );
}

#[test]
fn response_te_with_leading_nbsp_should_fail() {
    assert_response_te_rejected_with_unicode_whitespace(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: \xC2\xA0chunked\r\n\r\n",
    );
}

#[test]
fn response_te_with_trailing_nbsp_should_fail() {
    assert_response_te_rejected_with_unicode_whitespace(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\xC2\xA0\r\n\r\n",
    );
}

#[test]
fn response_te_with_htab_should_succeed() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: \tchunked\t\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(result.1, BodyKind::Chunked));
}

/// Trailer 申告の OWS 解釈で Unicode 空白を除去してしまうと、申告名と
/// trailer-section の照合が前段プロキシと食い違い、認証フィールド等が
/// trailer-section 経由で素通りする経路の足場になる。
#[test]
fn trailer_declared_with_nbsp_should_not_match_section_name() {
    // Trailer: \xC2\xA0X-Test を申告すると、trim_ows では NBSP が除去されず
    // declared には NBSP 込みの名前が入る。後続 trailer-section の `X-Test:` は
    // undeclared と判定されて reject される (Trailer ホワイトリストの挙動)。
    let mut decoder = ResponseDecoder::new();
    let response =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: \xC2\xA0X-Test\r\n\r\n\
                     0\r\nX-Test: value\r\n\r\n";
    decoder
        .feed(response)
        .expect("ボディのデコードは成功するはず (実装バグ)");
    decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(
        decoder.progress().is_err(),
        "NBSP 込み申告と trailer-section の照合は Err を期待したが Ok を返した"
    );
}

/// リクエストターゲットにパーセントエンコーディングされた null バイト (%00) が含まれる場合のエラーテスト
///
/// セキュリティ上の理由から、%00 (null バイト注入) は拒否する。
#[test]
fn request_target_with_percent_encoded_null_should_fail() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET /path%00file HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("invalid request-target"),
        "unexpected error message: {}",
        err
    );
}

/// リクエストターゲットに %00 が含まれない場合は正常（対照テスト）
#[test]
fn request_target_without_percent_encoded_null_should_succeed() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET /path%20file HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_ok());
}

/// RFC 3986 除外文字を含むリクエストターゲットは拒否される
///
/// RFC 3986 Section 2.2: 以下の文字は URI で許可されない
/// " < > \ ^ ` { | }
#[test]
fn request_target_with_rfc3986_excluded_chars_should_fail() {
    let excluded_chars = ['"', '<', '>', '\\', '^', '`', '{', '|', '}'];

    for ch in excluded_chars {
        let mut decoder = RequestDecoder::new();
        let request = format!("GET /path{}file HTTP/1.1\r\nHost: example.com\r\n\r\n", ch);
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let result = decoder.decode_headers();
        assert!(
            result.is_err(),
            "expected error for excluded char '{}', got {:?}",
            ch,
            result
        );
    }
}

/// 不完全なパーセントエンコーディングは拒否される
///
/// % の後に 2 桁の 16 進数が必要
#[test]
fn request_target_with_incomplete_percent_encoding_should_fail() {
    // % のみ (末尾)
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET /path% HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());

    // %X のみ (1 桁)
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET /path%2 HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(decoder.decode_headers().is_err());
}

/// 不正な 16 進数を含むパーセントエンコーディングは拒否される
#[test]
fn request_target_with_invalid_hex_percent_encoding_should_fail() {
    let invalid_cases = ["%GG", "%ZZ", "%0G", "%G0", "%-0", "%0-"];

    for case in invalid_cases {
        let mut decoder = RequestDecoder::new();
        let request = format!(
            "GET /path{}file HTTP/1.1\r\nHost: example.com\r\n\r\n",
            case
        );
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let result = decoder.decode_headers();
        assert!(
            result.is_err(),
            "expected error for invalid hex '{}', got {:?}",
            case,
            result
        );
    }
}

/// 有効なパーセントエンコーディングは許可される
#[test]
fn request_target_with_valid_percent_encoding_should_succeed() {
    let valid_cases = ["%20", "%2F", "%3A", "%7E", "%41", "%61", "%Aa", "%aA"];

    for case in valid_cases {
        let mut decoder = RequestDecoder::new();
        let request = format!(
            "GET /path{}file HTTP/1.1\r\nHost: example.com\r\n\r\n",
            case
        );
        decoder
            .feed(request.as_bytes())
            .expect("ボディのデコードは成功するはず (実装バグ)");

        let result = decoder.decode_headers();
        assert!(
            result.is_ok(),
            "expected success for valid encoding '{}', got {:?}",
            case,
            result
        );
    }
}

/// chunk-extension に obs-text (非 UTF-8 バイト) が含まれるケースのテスト
///
/// RFC 9112 Section 7.1.1: chunk-ext-val は quoted-string を許容し、
/// quoted-string は obs-text (0x80-0xFF) を含むことができる。
/// UTF-8 変換せずにバイト列として処理することで、正当なメッセージを受理する。
#[test]
fn chunked_with_obs_text_in_extension_should_succeed() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // chunk-extension に obs-text (0x80) を含む: 5;ext="\x80"\r\nhello\r\n0\r\n\r\n
    let chunk_with_obs_text: &[u8] = b"5;ext=\"\x80\"\r\nhello\r\n0\r\n\r\n";
    decoder
        .feed(chunk_with_obs_text)
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    // ボディを正常に読み取れることを確認
    let mut body = Vec::new();
    let mut completed = false;
    loop {
        if let Some(data) = decoder.peek_body() {
            body.extend_from_slice(data);
            let len = data.len();
            match decoder
                .consume_body(len)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => {
                    completed = true;
                    break;
                }
                BodyProgress::Advanced | BodyProgress::NeedData => continue,
            }
        }
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => {
                completed = true;
                break;
            }
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => break,
        }
    }
    assert!(completed);
    assert_eq!(body, b"hello");
}

/// chunk-size の前後に空白がある場合のテスト (BWS)
///
/// RFC 9112 Section 7.1.1: chunk-ext の前には BWS (SP / HTAB) が許容される
/// chunk-ext = *( BWS ";" BWS chunk-ext-name ... )
#[test]
fn chunked_with_bws_before_extension_should_succeed() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // chunk-size と ";" の間に BWS: "5 ;ext\r\n"
    decoder
        .feed(b"5 ;ext\r\nhello\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    let mut body = Vec::new();
    let mut completed = false;
    loop {
        if let Some(data) = decoder.peek_body() {
            body.extend_from_slice(data);
            let len = data.len();
            match decoder
                .consume_body(len)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => {
                    completed = true;
                    break;
                }
                BodyProgress::Advanced | BodyProgress::NeedData => continue,
            }
        }
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => {
                completed = true;
                break;
            }
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => break,
        }
    }
    assert!(completed);
    assert_eq!(body, b"hello");
}

/// RFC 9112 Section 7.1: chunk-size = 1*HEXDIG
/// chunk-size の前に空白があるのは不正
#[test]
fn chunked_with_leading_whitespace_should_fail() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // chunk-size の前に空白: " 5;ext\r\n"
    decoder
        .feed(b" 5;ext\r\nhello\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    // chunk-size の先頭空白はエラーになる
    let result = decoder.progress();
    assert!(result.is_err());
}

/// RFC 9112 Section 7.1: chunk-size の後に空白があり、chunk-ext がない場合は不正
#[test]
fn chunked_with_trailing_whitespace_without_extension_should_fail() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    // chunk-ext なしで chunk-size の後に空白: "5 \r\n"
    decoder
        .feed(b"5 \r\nhello\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    let result = decoder.progress();
    assert!(result.is_err());
}

/// absolute-form で IPv6 括弧が不整合な場合のエラーテスト
///
/// RFC 3986 Section 3.2.2: IP-literal = "[" ( IPv6address / IPvFuture ) "]"
/// "[" があれば対応する "]" が必要
#[test]
fn absolute_form_with_unmatched_ipv6_brackets_should_fail() {
    // "[" のみで "]" がない
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET http://[::1/path HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err(), "対応していない '[' でエラーになるべき");
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("unmatched IPv6 brackets")
    );

    // "]" が先に来る
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET http://]::1[/path HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err(), "'[' より先に ']' があるとエラーになるべき");
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("unmatched IPv6 brackets")
    );

    // 括弧の数が合わない
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET http://[[::1]/path HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(
        result.is_err(),
        "角括弧の対応数が不一致のときはエラーになるべき"
    );
}

/// absolute-form で IPv6 括弧が正しく対応している場合は成功
#[test]
fn absolute_form_with_valid_ipv6_should_succeed() {
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"GET http://[::1]:8080/path HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let result = decoder.decode_headers();
    assert!(result.is_ok(), "正常な IPv6 リテラルは成功すべき");
}

// ========================================
// Transfer-Encoding token 検証テスト (RFC 9110 Section 10.1.4)
// ========================================

/// 不正な token を含む Transfer-Encoding はエラー
#[test]
fn test_transfer_encoding_invalid_token() {
    // リクエスト: "/" は VCHAR だが tchar ではないため token として不正
    let mut decoder = RequestDecoder::new();
    decoder
        .feed(b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chu/nked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("not a valid token")
    );

    // レスポンス: スペースを含む coding 名
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chu nked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    let result = decoder.decode_headers();
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("not a valid token")
    );
}

// ========================================
// chunk-ext ABNF 検証テスト (RFC 9112 Section 7.1.1)
// ========================================

/// chunk-ext-name が非 token の場合はエラー
#[test]
fn test_chunk_ext_invalid_name() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    // chunk-ext-name にスペースを含む: "5;bad name\r\n"
    decoder
        .feed(b"5;bad name\r\nhello\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    let result = decoder.progress();
    assert!(result.is_err());
    assert!(
        result.unwrap_err().to_string().contains("chunk-ext"),
        "expected chunk-ext error"
    );
}

/// 有効な chunk-ext (name=value) を受理する
#[test]
fn test_chunk_ext_valid_with_value() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    // 有効な chunk-ext: "5;name=value\r\nhello\r\n0\r\n\r\n"
    decoder
        .feed(b"5;name=value\r\nhello\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    let mut body = Vec::new();
    let mut completed = false;
    loop {
        if let Some(data) = decoder.peek_body() {
            body.extend_from_slice(data);
            let len = data.len();
            match decoder
                .consume_body(len)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => {
                    completed = true;
                    break;
                }
                BodyProgress::Advanced | BodyProgress::NeedData => continue,
            }
        }
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => {
                completed = true;
                break;
            }
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => break,
        }
    }
    assert!(completed);
    assert_eq!(body, b"hello");
}

/// quoted-string 値の chunk-ext を受理する
#[test]
fn test_chunk_ext_valid_quoted_string() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    // 有効な quoted-string: 5;name="quoted value"\r\nhello\r\n0\r\n\r\n
    decoder
        .feed(b"5;name=\"quoted value\"\r\nhello\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    let mut body = Vec::new();
    let mut completed = false;
    loop {
        if let Some(data) = decoder.peek_body() {
            body.extend_from_slice(data);
            let len = data.len();
            match decoder
                .consume_body(len)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => {
                    completed = true;
                    break;
                }
                BodyProgress::Advanced | BodyProgress::NeedData => continue,
            }
        }
        match decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)")
        {
            BodyProgress::Complete { .. } => {
                completed = true;
                break;
            }
            BodyProgress::Advanced => continue,
            BodyProgress::NeedData => break,
        }
    }
    assert!(completed);
    assert_eq!(body, b"hello");
}

/// 未終端の quoted-string を含む chunk-ext はエラー
#[test]
fn test_chunk_ext_unterminated_quoted_string() {
    let mut decoder = ResponseDecoder::new();
    decoder
        .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    // 未終端の quoted-string: 5;name="unterminated\r\nhello\r\n0\r\n\r\n
    decoder
        .feed(b"5;name=\"unterminated\r\nhello\r\n0\r\n\r\n")
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let (_, body_kind) = decoder
        .decode_headers()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert!(matches!(body_kind, BodyKind::Chunked));

    let result = decoder.progress();
    assert!(result.is_err());
    assert!(
        result.unwrap_err().to_string().contains("chunk-ext"),
        "expected chunk-ext error"
    );
}

// ========================================
// chunked 完了後のパイプライン処理
// ========================================

/// chunked レスポンスの完了後にパイプラインされた次のレスポンスを decode() で読める
#[test]
fn test_chunked_response_pipeline_decode_next() {
    let mut decoder = ResponseDecoder::new();
    let data = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n\
                 HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nworld";
    decoder
        .feed(data)
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let first = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        first.body_bytes(),
        Some(b"hello".as_slice()),
        "1 件目の chunked ボディが一致しない (実装バグ)"
    );

    let second = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        second.body_bytes(),
        Some(b"world".as_slice()),
        "2 件目のボディが一致しない (実装バグ)"
    );
}

/// chunked リクエストの完了後にパイプラインされた次のリクエストを decode() で読める
#[test]
fn test_chunked_request_pipeline_decode_next() {
    let mut decoder = RequestDecoder::new();
    let data = b"POST /1 HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n\
                 5\r\nhello\r\n0\r\n\r\n\
                 POST /2 HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\n\r\nworld";
    decoder
        .feed(data)
        .expect("ボディのデコードは成功するはず (実装バグ)");

    let first = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        first.method(),
        "POST",
        "1 件目のリクエストのメソッドが一致しない (実装バグ)"
    );
    assert_eq!(
        first.body_bytes(),
        Some(b"hello".as_slice()),
        "1 件目の chunked ボディが一致しない (実装バグ)"
    );

    let second = decoder
        .decode()
        .expect("結果は存在するはず (実装バグ)")
        .expect("ボディのデコードは成功するはず (実装バグ)");
    assert_eq!(
        second.method(),
        "POST",
        "2 件目のリクエストのメソッドが一致しない (実装バグ)"
    );
    assert_eq!(
        second.body_bytes(),
        Some(b"world".as_slice()),
        "2 件目のボディが一致しない (実装バグ)"
    );
}
