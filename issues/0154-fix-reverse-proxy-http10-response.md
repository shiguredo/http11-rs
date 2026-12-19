# reverse proxy が HTTP/1.0 クライアントに chunked と 100 Continue を返すのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-reverse-proxy-http10-response
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` は下流リクエストの HTTP-version を捨てて `Request::new` / `Response::new` で常に HTTP/1.1 を構築し、upstream のボディが chunked なら下流が HTTP/1.0 クライアントでも chunked を送る。HTTP/1.0 クライアントには Expect: 100-continue を無視し、100 Continue を送らないことも RFC 9110 Section 10.1.1 で MUST とされている。HTTP/1.0 クライアントとの互換性を確保する。

## 根拠

- RFC 9112 Section 2.3
  - "When an HTTP/1.1 message is sent to an HTTP/1.0 recipient [HTTP/1.0] or a recipient whose version is unknown, the HTTP/1.1 message is constructed such that it can be interpreted as a valid HTTP/1.0 message if all of the newer features are ignored."
- RFC 9110 Section 10.1.1
  - "A server that receives a 100-continue expectation in an HTTP/1.0 request MUST ignore that expectation."
- RFC 9112 Section 9.3
  - "A proxy server MUST NOT maintain a persistent connection with an HTTP/1.0 client"

## 現状

- `tokio-http11/src/proxy.rs` の `handle_client` は、リクエストの version を `_version` として受け取り、応答の構築では `Response::new(status_code, reason_phrase)` を使うため常に HTTP/1.1 を出力する。
- upstream の body kind が `Chunked` の場合、`use_chunked` は下流の version に関係なく true になり、`Transfer-Encoding: chunked` を付ける。
- `Expect: 100-continue` の処理はリクエストの version を見ずに `HTTP/1.1 100 Continue` を送る。
- HTTP/1.0 クライアントが `Expect: 100-continue` とボディを送ると、100 Continue が返る。RFC 9110 Section 10.1.1 では HTTP/1.0 リクエストの expectation を無視しなければならない。
- 既存の結合テストは HTTP/1.1 クライアントを前提にしており、HTTP/1.0 クライアント向けの応答ヘッダーを検証していない。

## 設計方針

- 下流リクエストの version を保持し、HTTP/1.0 クライアントには HTTP/1.0 として解釈可能な応答を返す。
- HTTP/1.0 クライアントに chunked を送らない。Content-Length が分かる場合は Content-Length を送り、分からない場合は close-delimited として `Connection: close` を付けて接続を閉じる。
- HTTP/1.0 クライアントの Expect: 100-continue は無視し、100 Continue を送らない。
- HTTP/1.0 クライアントとは持続接続を維持しない (`Connection: close` を付けるか、1 リクエストで閉じる)。
- HTTP/1.1 クライアントの既存の chunked / 100 Continue / Upgrade の挙動を維持する。
- `tokio-http11/tests/` に HTTP/1.0 クライアントで chunked upstream を受けた場合と Expect を送った場合のテストを追加する。

## 完了条件

- HTTP/1.0 クライアントへの応答に Transfer-Encoding: chunked が含まれない
- HTTP/1.0 クライアントの Expect: 100-continue に対して 100 Continue を送らない
- HTTP/1.0 クライアントとの持続接続を維持しない
- HTTP/1.1 クライアントの既存のテストが成功する
- 結合テストで HTTP/1.0 の応答と Expect を検証する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
