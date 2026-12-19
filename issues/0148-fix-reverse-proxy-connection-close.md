# reverse proxy が下流に Connection: close を送らず接続を閉じる

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-reverse-proxy-connection-close
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` は下流の 1 接続で 1 リクエストだけを処理して `handle_client` を終了し、TCP 接続を閉じる。しかし通常の応答には `Connection: close` を付けていない。RFC 9112 Section 9.3 は、持続接続をサポートしないサーバーが 1xx 以外のすべての応答に `close` コネクションオプションを送ることを MUST としている。下流クライアントが持続接続と解釈して次のリクエストを送ると、応答が返る前に接続が切れる。お手本である reverse proxy の接続管理を修正する。

## 根拠

- RFC 9112 Section 9.3
  - "HTTP/1.1 defaults to the use of "persistent connections", allowing multiple requests and responses to be carried over a single connection."
  - "A server that does not support persistent connections MUST send the "close" connection option in every response message that does not have a 1xx (Informational) status code."
  - "A proxy server MUST NOT maintain a persistent connection with an HTTP/1.0 client"
- RFC 9112 Section 9.6
  - "A server that receives a "close" connection option MUST initiate closure of the connection ... after it sends the final response to the request that contained the "close" connection option. The server SHOULD send a "close" connection option in its final response on that connection."

## 現状

- `tokio-http11/src/proxy.rs` の `handle_client` は 1 回の `decode_headers` と 1 回の `stream_response_on_connection` の後に終了する。accept 側は接続ごとに `handle_client` を spawn し、同じ接続から次のリクエストを読まない。
- `stream_response_on_connection` の応答ヘッダー構築 (`response_for_headers`) は、close-delimited ボディの場合だけ `Connection: close` を追加する。Content-Length や chunked の応答には `Connection` ヘッダーを追加しない。
- 次のリクエストを送るクライアントは、1 つ目の応答に `Connection: close` がないため、HTTP/1.1 の持続接続と解釈する。

```text
GET / HTTP/1.1\r\nHost: example.com\r\n\r\n
```

upstream が `Content-Length` 付きの 200 を返すと、下流への応答は `HTTP/1.1 200 OK` + `Content-Length` などで、`Connection` ヘッダーはない。その直後に reverse proxy は接続を閉じる。

- クライアントが `Connection: close` を送った場合も、reverse proxy はその応答に `Connection: close` を付けない。
- `tokio-http11/tests/proxy.rs` のテストは、クライアント側が `Connection: close` を送ることを前提にしているが、応答ヘッダーに `Connection: close` があることは検証していない。
- `tokio-http11/src/server.rs` は Keep-Alive を実装し、`handle_connection` と `serve_request` で close の有無を反映している。reverse proxy だけが接続管理の要件を満たしていない。

## 設計方針

- 次のいずれかを選ぶ。
  - 下流の接続で複数リクエストを処理する (既存の `tokio-http11/src/server.rs` と同じ Keep-Alive ループを実装する)
  - 1 接続 1 リクエストのままとし、1xx 以外のすべての最終応答に `Connection: close` を付ける
- どちらの場合も、下流クライアントが HTTP/1.0 の場合は持続接続を維持しない (RFC 9112 Section 9.3 の proxy MUST NOT)。
- `Connection: close` を受け取った場合は、最終応答に `Connection: close` を付け、後続のリクエストを処理せず接続を閉じる。
- Upgrade の 101 とトンネル経路では、`Connection: upgrade` とトンネル終了時の接続クローズの扱いを別途維持する。
- `tokio-http11/tests/` に、通常応答の `Connection: close` ヘッダー、`Connection: close` を含むリクエストへの応答、HTTP/1.0 クライアントの接続終了を検証する結合テストを追加する。

## 完了条件

- reverse proxy が持続接続をサポートしない場合、1xx 以外のすべての最終応答に `Connection: close` が含まれる
- 持続接続をサポートする場合、同一接続で複数リクエストを処理できる
- `Connection: close` を送ったクライアントへの最終応答に `Connection: close` が含まれる
- HTTP/1.0 クライアントとの持続接続を維持しない
- Upgrade 101 とトンネルの既存テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
