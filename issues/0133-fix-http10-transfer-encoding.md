# HTTP/1.0 の Transfer-Encoding の送受信チェックを揃える

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-http10-transfer-encoding
- Polished: {YYYY-MM-DD}

## 目的

RFC 9112 Section 6.1 は、Transfer-Encoding を含む HTTP/1.0 メッセージを framing fault として扱い、Content-Length があっても接続を閉じることを求めている。
現在、デコーダはボディのあるメッセージでは HTTP/1.0 の Transfer-Encoding を拒否するが、エンコーダは HTTP/1.0 / RTSP/1.0 のメッセージに Transfer-Encoding を生成できる。
また、レスポンスデコーダは HEAD 応答や 1xx / 204 / 304 を先に処理するため、それらに付いた HTTP/1.0 の Transfer-Encoding を検出しない。
レスポンスデコーダは CONNECT 2xx 判定も HTTP/1.0 の Transfer-Encoding 検査より先に行うため、CONNECT 2xx に付いた HTTP/1.0 の Transfer-Encoding も検出しない。
送信側と受信側で判定を揃える。

## 根拠

- RFC 9112 Section 6.1
  - "A client MUST NOT send a request containing Transfer-Encoding unless it knows the server will handle HTTP/1.1 requests (or later minor revisions)"
  - "A server MUST NOT send a response containing Transfer-Encoding unless the corresponding request indicates HTTP/1.1 (or later minor revisions)."
  - "A server or client that receives an HTTP/1.0 message containing a Transfer-Encoding header field MUST treat the message as if the framing is faulty, even if a Content-Length is present, and close the connection after processing the message."
- RFC 2326 Section 5 は RTSP/1.x で Transfer-Encoding を定義していない。本ライブラリは RTSP 対応を意図しているため、RTSP に Transfer-Encoding を生成・受理しない方針が必要である。

## 現状

- `src/decoder/request.rs` の `RequestDecoder::determine_body_kind` は `version != "HTTP/1.1"` の場合に Transfer-Encoding を拒否する。ただし、`transfer_encoding_chunked` が true の経路に限られる。空の Transfer-Encoding は [0129-fix-empty-transfer-encoding.md](0129-fix-empty-transfer-encoding.md) の対象である。
- `src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` は HEAD 応答、1xx、204、304 を先に `BodyKind::None` で返す。そのため次は成功する。

```text
HTTP/1.0 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n
HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n
```

  2 つ目は HEAD 応答として `set_request_method("HEAD")` を設定した場合に成功する。

- `src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` は CONNECT 2xx 判定も HTTP/1.0 の Transfer-Encoding 検査より先に行う。そのため HTTP/1.0 の CONNECT 2xx に Transfer-Encoding が付いていてもエラーにならない。

- `src/encoder.rs` の `encode_request` と `encode_request_headers` は Transfer-Encoding を検証するが、リクエストの version を確認していない。`Request::with_version(..., "HTTP/1.0")` や `Response::with_version("HTTP/1.0", ...)` に Transfer-Encoding を付けてエンコードできる。

```rust
let req = Request::with_version(Method::POST, "/", "HTTP/1.0")?
    .header("Host", "example.com")?
    .header("Transfer-Encoding", "chunked")?;
req.encode()?;
```

`Response` でも同様に `Response::with_version("HTTP/1.0", 200, "OK")` に `Transfer-Encoding: chunked` を付けてエンコードできる。デコーダは同じメッセージを拒否するため、送受信で非対称になっている。

- `tests/test_encoder/main.rs` の `test_encode_request_transfer_encoding_chunked_with_body` などは HTTP/1.1 のみを対象にしており、HTTP/1.0 と RTSP の送信側を検証していない。

## 設計方針

- Transfer-Encoding ヘッダーが存在するメッセージについて、version が HTTP/1.1 (将来の HTTP/1.2 などの扱いは別途決定する) 以外ならエンコードを拒否する。リクエストとレスポンスの両方で行う。
- 受信側では、メッセージボディがないステータス (HEAD 応答、1xx、204、304) と CONNECT 2xx 応答でも version と Transfer-Encoding の整合を検査する。CONNECT 2xx 判定と bodyless 早期リターンの両方より前にヘッダーの version 検査を行う。
- CONNECT 2xx 応答でも HTTP/1.0 の Transfer-Encoding は framing fault としてエラーにする。HTTP/1.1 の CONNECT 2xx の Content-Length / Transfer-Encoding 無視とトンネル遷移は [0132-fix-connect-204-tunnel.md](0132-fix-connect-204-tunnel.md) の範囲である。
- RTSP/1.0 など HTTP 以外の version に Transfer-Encoding を生成しない。既存の RTSP 向けテストを維持する。
- HTTP/1.0 で Transfer-Encoding を受信した場合の「framing fault として扱う」挙動は、エラーとして呼び出し側に返す。接続を閉じる処理はライブラリの範囲外とする。
- [0129-fix-empty-transfer-encoding.md](0129-fix-empty-transfer-encoding.md) のヘッダー存在判定と組み合わせる。

## 完了条件

- HTTP/1.0 のリクエストとレスポンスに Transfer-Encoding を付けてエンコードするとエラーになる
- RTSP/1.0 のリクエストとレスポンスに Transfer-Encoding を付けてエンコードするとエラーになる
- HTTP/1.0 の HEAD 応答、1xx、204、304 に Transfer-Encoding が付いていてもデコードがエラーになる
- HTTP/1.0 の CONNECT 2xx 応答に Transfer-Encoding が付いている場合もデコードがエラーになる (CONNECT 2xx 判定より前に version 検査を実行する)
- HTTP/1.1 の既存の Transfer-Encoding のテストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
