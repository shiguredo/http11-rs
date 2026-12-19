# 空の Transfer-Encoding ヘッダーを無視するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-empty-transfer-encoding
- Polished: {YYYY-MM-DD}

## 目的

Transfer-Encoding ヘッダーが存在し、値が空または空要素だけの場合、現在の実装はヘッダーが存在しないものとして扱う。RFC 9112 Section 6.3 はヘッダーの有無を基準に Content-Length との競合やリクエストの 400 応答を要求しており、この差は HTTP Request Smuggling の足場になる。ヘッダーの存在とヘッダー値の解析結果を分けて判定するよう修正する。

## 根拠

- RFC 9112 Section 6.3 item 3
  - "If a message is received with both a Transfer-Encoding and a Content-Length header field, the Transfer-Encoding overrides the Content-Length.
    Such a message might indicate an attempt to perform request smuggling (Section 11.2) or response splitting (Section 11.1) and ought to be handled as an error."
- RFC 9112 Section 6.3 item 4
  - "If a Transfer-Encoding header field is present in a request and the chunked transfer coding is not the final encoding, the message body length cannot be determined reliably; the server MUST respond with the 400 (Bad Request) status code and then close the connection."
- RFC 9112 Section 6.1
  - "A server or client that receives an HTTP/1.0 message containing a Transfer-Encoding header field MUST treat the message as if the framing is faulty, even if a Content-Length is present, and close the connection after processing the message."
- RFC 9110 Section 5.6.1.2 は受信者が空 list 要素を無視することを求めるが、これはフィールド値の要素に関する要件であり、Transfer-Encoding ヘッダー自体が存在しないことにはならない。

## 現状

- `src/decoder/body.rs` の `parse_transfer_encoding_for_request` と `parse_transfer_encoding_for_response` は空トークンを `continue` で読み飛ばし、有効なトークンが 0 個なら「Transfer-Encoding なし」を表す値を返す。
- `src/decoder/body.rs` の `resolve_body_headers_for_request` は `parse_transfer_encoding_for_request` の返す bool だけを見て、Content-Length との競合を判定している。`resolve_body_headers_for_response` も `TransferEncodingResult::None` を「ヘッダーなし」として扱う。
- このため次の入力がエラーにならない。

```text
POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: \r\nContent-Length: 5\r\n\r\nhello
```

`RequestDecoder::decode_headers` は `BodyKind::ContentLength(5)` を返す。RFC 9112 Section 6.3 item 3 では TE と CL の共存はエラーとして扱うべきである。

```text
POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding:\r\n\r\n
```

`RequestDecoder::decode_headers` は `BodyKind::None` を返す。RFC 9112 Section 6.3 item 4 では TE が存在して chunked が最終エンコーディングでないリクエストは 400 と close が必要である。

```text
HTTP/1.1 200 OK\r\nTransfer-Encoding: \r\nContent-Length: 5\r\n\r\nhello
```

`ResponseDecoder::decode_headers` は `BodyKind::ContentLength(5)` を返す。TE ヘッダーが存在する以上、Content-Length を採用してはならない。

- `Transfer-Encoding: ,` や `Transfer-Encoding:` の後に空白だけを入れた値も同様に「TE なし」となる。
- `tests/test_decoder/decode_body.rs` の `test_transfer_encoding_invalid_token` など既存テストは空の Transfer-Encoding を検証していない。

## 設計方針

- Transfer-Encoding ヘッダーの存在確認を、トークン解析の結果から分離する。
- リクエストで Transfer-Encoding ヘッダーが存在する場合は、空の値でも「TE あり」として扱う。Content-Length があればエラー、chunked が最終エンコーディングでなければエラーにする。
- レスポンスで Transfer-Encoding ヘッダーが存在する場合は、Content-Length があればエラーにする。chunked が最終エンコーディングでなければ close-delimited として扱う。
- HTTP/1.0 のメッセージで Transfer-Encoding ヘッダーがある場合の扱いは [0133-fix-http10-transfer-encoding.md](0133-fix-http10-transfer-encoding.md) と整合させる。
- 空のリスト要素を無視する RFC 9110 Section 5.6.1.2 の要件は、トークン列の解析部分に残す。存在判定には使わない。

## 完了条件

- `Transfer-Encoding:` (空値)、`Transfer-Encoding: ,`、`Transfer-Encoding:` の後に空白だけを入れた値をリクエストとレスポンスの両方で検証するテストがある
- 空の Transfer-Encoding と Content-Length の共存がエラーになる
- 空の Transfer-Encoding だけのリクエストがエラーになる
- 空の Transfer-Encoding だけのレスポンスが close-delimited になる
- 既存の chunked / 非 chunked の Transfer-Encoding テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
