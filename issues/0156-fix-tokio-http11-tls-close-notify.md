# tokio-http11 が TLS の closure alert を送らないのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-tokio-http11-tls-close-notify
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/server.rs`、`tokio-http11/src/client/transport.rs`、`tokio-http11/src/proxy.rs` は、TLS 接続を終了するときに TLS の closure alert (`close_notify`) を明示的に送信していない。
RFC 9112 Section 9.8 は、client が接続を閉じる前に closure alert を送ることを MUST、server が接続を閉じる前に closure alert の交換を開始することを MUST としている。
また、chunked でも Content-Length でもないレスポンスは、有効な closure alert を受信した場合にのみ完了する。
お手本である統合ライブラリの TLS 終了処理を修正する。

## 根拠

- RFC 9112 Section 9.8
  - "Clients MUST send a closure alert before closing the connection. Clients that do not expect to receive any more data MAY choose not to wait for the server's closure alert and simply close the connection, thus generating an incomplete close on the server side."
  - "Servers MUST attempt to initiate an exchange of closure alerts with the client before closing the connection. Servers MAY close the connection after sending the closure alert, thus generating an incomplete close on the client side."
  - "A response that has neither chunked transfer coding nor Content-Length is complete only if a valid closure alert has been received. Treating an incomplete message as complete could expose implementations to attack."
- RFC 9112 Section 9.8 は、Content-Length 分のデータまたは終端チャンクを受信済みなら、incomplete close でも完了として扱えるとしている。close-delimited のレスポンスは closure alert が必要である。

## 現状

- `tokio-http11/src/server.rs` の `serve_inner` は TLS acceptor から生成したストリームを `handle_connection` に渡し、接続終了時に TLS ストリームの `shutdown()` を呼ばない。
- `tokio-http11/src/client/transport.rs` の `https_request` / `send_request` は TLS ストリームを保持し、レスポンス受信後に接続を drop する。明示的な `shutdown` / `send_close_notify` は呼ばない。
- `tokio-http11/src/proxy.rs` の `UpstreamStream` は `poll_shutdown` を実装しているが、接続プールの `drain` や接続の終了時に呼んでいない。`ConnectionPool::drain` のコメントは「TLS close_notify は tokio_rustls の Drop 実装に委ねる」としている。
- `tokio-rustls` の `TlsStream::shutdown` は close_notify を送る。drop だけでは close_notify が送られないため、接続の相手側は clean な closure alert を受け取れない。
- 既存の TLS の結合テストは handshake と HTTP の送受信を検証しているが、close_notify の送受信を検証していない。

## 設計方針

- server 実装は、TLS 接続でレスポンス送信後、接続を閉じる前に TLS ストリームの `shutdown().await` を呼ぶ。Graceful shutdown とタイムアウトの既存の処理と整合させる。
- client 実装は、レスポンス受信後に TLS 接続を閉じる前に `shutdown().await` を呼ぶ。待機が長時間になる可能性があるため、既存のタイムアウト設定と組み合わせる。
- reverse proxy は、接続プールから破棄する upstream TLS 接続と、downstream が TLS の場合の接続終了で close_notify を送る。接続プールの再利用時は close_notify を送らず、破棄時だけ送る。
- close-delimited のレスポンスを TLS で送信する場合、最終レスポンスの後に close_notify を送る。`Connection: close` と TLS の closure alert の関係をテストする。
- TLS のテストで、相手側が clean EOF (close_notify を受信) として観測できることを検証する。`rustls` の `UnexpectedEof` が出ないことも確認する。

## 完了条件

- TLS server 実装が接続終了前に close_notify を送る
- TLS client 実装が接続終了前に close_notify を送る
- reverse proxy の TLS 接続の終了時に close_notify が送られる
- close-delimited の TLS レスポンスが clean に完了する
- TLS の既存のテストが成功し、close_notify のテストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
