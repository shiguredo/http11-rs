# tokio-http11 が decoder エラー時に 400 / 502 を返さないのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-tokio-http11-decoder-error-responses
- Polished: {YYYY-MM-DD}
- Deps-Closed: 0144

## 目的

`tokio-http11/src/server.rs` と `tokio-http11/src/proxy.rs` は、`decode_headers` などのデコードエラーをそのまま伝播し、HTTP 応答を返さずに接続を切断する。RFC 9112 は、不正なリクエストへの 400 応答、不正な Content-Length / Transfer-Encoding のリクエストへの 400 応答、プロキシが受けた不正な response への 502 応答を MUST または SHOULD としている。お手本である統合ライブラリの実装がエラー応答を返すように修正する。

## 根拠

- RFC 9112 Section 2.2
  - "When a server listening only for HTTP request messages, or processing what appears from the start-line to be an HTTP request message,
    receives a sequence of octets that does not match the HTTP-message grammar aside from the robustness exceptions listed above, the server SHOULD respond with a 400 (Bad Request) response and close the connection."
- RFC 9112 Section 5.1
  - "A server MUST reject, with a response status code of 400 (Bad Request), any received request message that contains whitespace between a header field name and a colon."
- RFC 9112 Section 5.2
  - "A server that receives an obs-fold in a request message that is not within a "message/http" container MUST either reject the message by sending a 400 (Bad Request) ... or replace each received obs-fold with one or more SP octets"
  - "A proxy or gateway that receives an obs-fold in a response message ... MUST either discard the message and replace it with a 502 (Bad Gateway) response ... or replace each received obs-fold with one or more SP octets"
- RFC 9112 Section 6.3 item 4
  - "If a Transfer-Encoding header field is present in a request and the chunked transfer coding is not the final encoding, the message body length cannot be determined reliably; the server MUST respond with the 400 (Bad Request) status code and then close the connection."
- RFC 9112 Section 6.3 item 5
  - "If the unrecoverable error is in a request message, the server MUST respond with a 400 (Bad Request) status code and then close the connection.
    If it is in a response message received by a proxy, the proxy MUST close the connection to the server, discard the received response, and send a 502 (Bad Gateway) response to the client."
- RFC 9112 Section 6.1 は TE と CL の両方を含むリクエストを拒否できるが、拒否した場合は応答後に接続を閉じることを MUST としている。

## 現状

- `tokio-http11/src/server.rs` の `serve_http` / `serve_https` は、`handle_connection` が返す `decode_headers()?` や `stream_body` のエラーを呼び出し側で `error!` ログにしてタスクを終了し、接続を drop するだけである。
- `tokio-http11/src/server.rs` に `StatusCode::BAD_REQUEST` を使う分岐はない。`GET / HTTP/1.1\r\nHost : example.com\r\n\r\n` のような colon 前空白を含むリクエストを送ると、400 応答なしで接続が閉じる。
- `tokio-http11/src/proxy.rs` の `handle_client` は下流リクエストの `decode_headers()?` をそのまま返す。upstream の `stream_response_on_connection` も upstream response の `decode_headers()?` をそのまま返し、下流に 502 を返さない。
- 既存の結合テストは正常系が中心で、不正なリクエストへの 400、不正な upstream response への 502 を検証していない。
- 400 と 502 のどちらを返すかはエラー種別に依存する。現在の `Error` は `InvalidData` などの種類を返すが、`tokio-http11` がすべてを 400 にまとめると、response 側の不正を 400 として下流に返すことになる。

## 設計方針

- server 実装は、リクエストのデコードエラーを 400 Bad Request + `Connection: close` として返し、接続を閉じる。0144 で追加される `Error::UnsupportedTransferCoding` は 501 にするか 400 に含めるかを 0144 完了後に決める。ヘッダーが長すぎる場合など、400 以外が適切なエラーがあるかを確認する。
- reverse proxy は、下流リクエストのデコードエラーに 400、upstream response のデコードエラーに 502 を返し、いずれも `Connection: close` を付けて接続を閉じる。
- 不正なリクエストの本文を読み切らずに 400 を返す場合、RFC 9112 Section 9.3 に従い接続を閉じる (`Connection: close` の付与は Section 9.6)。レスポンス送信後に接続を再利用しない。
- エラー応答を送るために、`tokio-http11` 側で `Error` の種別を判定するか、`Response` を構築して送信する。
- `tokio-http11/tests/` に、colon 前空白、obs-fold、TE と CL の競合、Content-Length 不一致などの不正リクエストと、upstream の不正 response の結合テストを追加する。

## 完了条件

- server 実装が不正なリクエストに 400 を返し、接続を閉じる (Transfer-Encoding の未対応コーディングの 400 / 501 は 0144 完了後に決める)
- reverse proxy が不正な下流リクエストに 400 を返し、接続を閉じる (Transfer-Encoding の未対応コーディングの 400 / 501 は 0144 完了後に決める)
- reverse proxy が不正な upstream response に 502 を返し、upstream 接続を閉じる
- 正常な Keep-Alive と Upgrade 101 の既存テストが成功する
- 400 / 502 の応答ヘッダーと接続終了を検証する結合テストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/0144-fix-unsupported-transfer-coding.md (open。`UnsupportedTransferCoding` の追加元)
