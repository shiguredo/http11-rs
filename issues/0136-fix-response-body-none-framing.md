# body=None の 200 応答が close-delimited になるのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-response-body-none-framing
- Polished: {YYYY-MM-DD}

## 目的

`Response::with_status(StatusCode::OK)` のように `body` が `None` で Content-Length も Transfer-Encoding もない応答をエンコードすると、`HTTP/1.1 200 OK\r\n\r\n` だけが出力される。受信側は RFC 9112 Section 6.3 item 8 の close-delimited ボディとして扱うため、送信側が接続を閉じない限り、後続の応答やリクエストがボディとして誤解釈される。ボディを送らない意図の応答が close-delimited にならないよう、フレーミングを明示する。

## 根拠

- RFC 9112 Section 6.3 item 8
  - "Otherwise, this is a response message without a declared message body length, so the message body length is determined by the number of octets received prior to the server closing the connection."
- RFC 9112 Section 9.3
  - "In order to remain persistent, all messages on a connection need to have a self-defined message length (i.e., one not defined by closure of the connection)"
- RFC 9110 Section 8.6
  - "Aside from the cases defined above, in the absence of Transfer-Encoding, an origin server SHOULD send a Content-Length header field when the content size is known prior to sending the complete header section."
- RFC 9110 Section 15.3.6 は 205 Reset Content で content を生成してはならないとし、205 は RFC 9112 Section 6.3 item 1 のボディなしステータス一覧に含まれない。

## 現状

- `src/response.rs` の `Response` のドキュメントは、`body` が `None` の場合を「ボディを送る意図がない (`Content-Length` を自動付与しない)」と定義している。
- `src/encoder.rs` の `should_auto_emit_content_length_for_response` は `body_bytes()` が `None` なら false を返す。このため `Response::with_status(StatusCode::OK)` は Content-Length も Transfer-Encoding も付かず、Connection も付かない。

```rust
let res = Response::with_status(StatusCode::OK);
let bytes = encode_response(&res)?;
```

出力は `HTTP/1.1 200 OK\r\n\r\n` になる。同じライブラリの `ResponseDecoder` でこの出力をデコードすると `BodyKind::CloseDelimited` になる。

- 205 でも `Response::with_status(StatusCode::RESET_CONTENT)` が同じく close-delimited になる。
- `tests/test_encoder/main.rs` の `test_encode_response_204_no_auto_content_length_with_no_body` は 204 で自動付与しないことを検証しているが、200 や 205 の `body=None` を検証するテストはない。
- `tests/test_encoder/main.rs` の `test_encode_post_without_body_emits_no_content_length` はリクエストの `body=None` を対象にしており、リクエストでは RFC 9112 Section 6.3 item 7 により Content-Length がなくてもボディ長 0 になるため問題ない。

## 設計方針

- レスポンスで `body=None`、Transfer-Encoding なし、Content-Length なし、`omit_body` が false、かつステータスがボディを許す場合、`Content-Length: 0` を自動付与する。これにより 200 と 205 の応答が close-delimited にならない。
- HEAD 応答で `omit_body` が true の場合は、表現長を送信しない限り Content-Length を自動付与しない。既存の `omit_body` の挙動を維持する。
- 1xx / 204 / 304 は Content-Length を自動付与しない。既存の禁止ルールを維持する。
- `body=None` の定義を「ボディを送らない」に保つか、「Content-Length: 0 を送る」に変えるかは、`Response` のドキュメントとテストを合わせて更新する。
- もう 1 つの選択肢として、self-defined な長さがない 200 応答をエラーにする方針もある。既存 API の利用者への影響を比較して決める。

## 完了条件

- `Response::with_status(StatusCode::OK)` のエンコード結果に Content-Length 0 が含まれる (または明示的なエラーになる)
- 205 の `body=None` でも close-delimited にならない
- HEAD 応答の `omit_body`、1xx / 204 / 304 の既存の自動付与禁止が壊れない
- リクエストの body=None の挙動は変わらない
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
