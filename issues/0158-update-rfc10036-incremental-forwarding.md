# RFC 10036 の Incremental 転送を refs と reverse proxy に反映する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/update-rfc10036-incremental-forwarding
- Polished: {YYYY-MM-DD}

## 目的

RFC 10036 (Incremental Forwarding of HTTP Messages、2026 年 8 月) は、`Incremental` ヘッダーで中間者にメッセージの逐次転送を要求する仕組みを定義している。
`tokio-http11/src/proxy.rs` はリクエストボディを全量バッファしてから upstream へ送っており、`Incremental: ?1` を受けても逐次転送しない。
また、RFC 10036 はリポジトリの `refs/` と README に収録されていない。
IETF の最新 RFC とお手本の reverse proxy を同期させる。

## 根拠

- RFC 10036 Section 3
  - "The Incremental HTTP header field expresses the sender's intent for HTTP intermediaries to start forwarding the message downstream before the entire message is received."
  - "Incremental: ?1"
  - "Upon receiving a header section that includes an Incremental header field with a true value, HTTP intermediaries SHOULD NOT buffer the entire message before forwarding it.
    Instead, intermediaries SHOULD transmit the header section downstream and continuously forward the bytes of the message content as they arrive."
  - "The Incremental HTTP header field applies to each HTTP message. Therefore, if both the HTTP request and response need to be forwarded incrementally, the Incremental HTTP header field MUST be set for both the HTTP request and the response."
  - "If an intermediary decides outright to refuse forwarding the message body incrementally, the intermediary MUST generate an error response rather than buffering an entire message before forwarding."
- RFC 10036 Section 4.1 は、セキュリティ上の理由で拒否する場合に 501 Not Implemented と `incremental_refused` の Proxy-Status を SHOULD とする。Section 4.2 は同時接続数制限の場合に 429 と `connection_limit_reached` を SHOULD とする。
  - <https://www.rfc-editor.org/rfc/rfc10036.txt>
- RFC 10036 は RFC 9112 を更新しないが、HTTP/1.1 の中間者の転送挙動に要求を追加する。

## 現状

- `tokio-http11/src/proxy.rs` の `handle_client` は、下流のリクエストボディを `request_body` にすべて読み込んでから upstream へのリクエストを構築し、`stream_upstream_response_pooled` で upstream へ送っている。
- このため、下流が `Incremental: ?1` を付けた chunked リクエストや長いストリーミングリクエストを送っても、reverse proxy はボディ全体をバッファするまで upstream へ転送しない。
- リポジトリの `refs/` に `rfc10036.txt` がなく、README の「規格書」にも RFC 10036 の記載がない。
- `tokio-http11/src/proxy.rs` の `is_hop_by_hop_header` は `incremental` を hop-by-hop として扱っていないが、RFC 10036 の `Incremental` は end-to-end で各メッセージに設定するヘッダーである。
- `tokio-http11/tests/` に `Incremental` ヘッダーのテストはない。

## 設計方針

- `refs/rfc10036.txt` を追加し、README の「規格書」に RFC 10036 を追加する。
- `Incremental` ヘッダーを Structured Fields の Item Boolean として解析する。真値 (`?1`) のリクエストは、reverse proxy がボディ全体をバッファせず、下流から受信したバイト列を upstream へ逐次転送する。
- レスポンス側も、upstream の `Incremental: ?1` を下流へ転送し、既存のストリーミング転送を維持する。リクエストとレスポンスの両方に `Incremental` が必要であることをテストで示す。
- 逐次転送を実装しない場合は、`Incremental: ?1` を受けた時点で 501 Not Implemented と Proxy-Status の `incremental_refused` を返す。黙ってバッファする挙動は残さない。
- 送信中の早期エラー応答 (upstream が 413 を返した場合など) の扱いを検討する。逐次転送と同時に upstream の応答を監視する必要がある。
- 結合テストで、upstream がリクエストボディの完了前にデータを受信できること、`Incremental: ?1` を拒否する場合にエラー応答を返すことを検証する。

## 完了条件

- `refs/rfc10036.txt` が追加され、README の「規格書」に RFC 10036 が記載されている
- reverse proxy が `Incremental: ?1` のリクエストを逐次転送する、または 501 + `incremental_refused` で拒否する
- 黙ってボディ全体をバッファする挙動が残っていない
- `Incremental: ?0` と未知の型の値の扱いがテストされている
- リクエストとレスポンスの両方の Incremental の扱いがドキュメントに記載されている
- 既存の reverse proxy のテストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[UPDATE]` を追記する
