# 不完全メッセージの EOF を API で示す

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-incomplete-message-eof
- Polished: {YYYY-MM-DD}

## 目的

`ResponseDecoder::mark_eof` は close-delimited ボディの完了判定にだけ使われ、Content-Length 不足や chunked の 0 チャンク未受信のまま EOF になっても、エラーも incomplete 状態も返さない。
RFC 9112 Section 8 は、クライアントが不完全なレスポンスを incomplete として記録することを MUST とし、Section 6.3 item 6 も Content-Length に届かないまま接続が閉じた場合に不完全として扱うことを MUST としている。
ライブラリ利用者が不完全を検出できる API を追加する。

## 根拠

- RFC 9112 Section 8
  - "A client that receives an incomplete response message, which can occur when a connection is closed prematurely or when decoding a supposedly chunked transfer coding fails, MUST record the message as incomplete."
  - "A message body that uses the chunked transfer coding is incomplete if the zero-sized chunk that terminates the encoding has not been received.
    A message that uses a valid Content-Length is incomplete if the size of the message body received (in octets) is less than the value given by Content-Length."
- RFC 9112 Section 6.3 item 6
  - "If the sender closes the connection or the recipient times out before the indicated number of octets are received, the recipient MUST consider the message to be incomplete and close the connection."

## 現状

- `src/decoder/response.rs` の `ResponseDecoder::mark_eof` は `self.eof = true` を設定し、close-delimited の完了判定と、完了済み応答に紐づかない EOF のクリアだけを行う。
- `ResponseDecoder::decode` と `progress` は、Content-Length が残っている状態や chunked の途中で EOF を通知されても `None` / `BodyProgress::NeedData` を返し続ける。incomplete を表すエラー型や状態はない。
- `src/decoder/request.rs` の `RequestDecoder` には `mark_eof` がない。
- 再現:

```text
HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc
```

を `ResponseDecoder` に feed し、`mark_eof()` を呼んだあと `decode()` を呼ぶと `Ok(None)` になる。`progress()` は `BodyProgress::NeedData` を返す。

```text
HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab
```

でも同様に、0 チャンク未受信のまま EOF を通知しても `NeedData` のままになる。

- `tests/test_decoder/decode_body.rs` の close-delimited EOF テストは `mark_eof` の正常系を検証しているが、Content-Length / chunked の不完全 EOF を検証するテストはない。

## 設計方針

- `ResponseDecoder::mark_eof` 後に Content-Length の残りがある場合、ヘッダー途中で EOF になった場合、chunked の終端チャンク未受信の場合は、不完全メッセージとして検出できるようにする。
- `Error` に不完全メッセージ用のバリアントを追加するか、`is_incomplete()` 相当の状態を公開するかを決める。既存の `Error` は `#[non_exhaustive]` なので、バリアント追加は利用側の `match` に影響しない。
- `RequestDecoder` にも EOF 通知 API が必要か検討する。サーバーはリクエストが不完全な場合に 400 を返す MAY があるが、ライブラリが EOF を受け取れるだけで検出を支援できる。
- close-delimited の既存の完了挙動は変えない。EOF が close-delimited の終端として正当な場合と、Content-Length / chunked 途中の不完全 EOF を区別する。
- `tests/test_decoder/decode_body.rs` と `tests/test_decoder/streaming.rs` に不完全 EOF のテストを追加する。

## 完了条件

- Content-Length 不足のまま `mark_eof` すると不完全として検出できる
- chunked の 0 チャンク未受信のまま `mark_eof` すると不完全として検出できる
- ヘッダー途中で `mark_eof` した場合の挙動が定義され、テストされている
- close-delimited の EOF 完了の既存テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
