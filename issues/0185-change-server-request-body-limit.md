# tokio-http11 server のリクエストボディ保持に上限を設定できるようにする

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/change-server-request-body-limit
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11` の server は、受信したリクエストボディを `StreamingState.body` の `Vec<u8>` に全量蓄積してから `Handler` に渡す。`RequestDecoder::new()` の既定の `max_body_size` は 10MB であり、`ServerConfig` にはボディ上限の設定がない。
既定の `max_connections` は 1024 のため、1024 接続が同時に 10MB のボディを受信すると最大で約 10GB のメモリを保持し得る。server の設定でリクエストボディ上限を指定できるようにし、上限超過時に早期に拒否する。

## 根拠

- `src/decoder/response.rs` ではなく `src/decoder/request.rs` の `RequestDecoder` が `DecoderLimits::max_body_size` を持つ。既定値は 10MB である。
- `tokio-http11/src/server.rs` の `handle_connection` は `RequestDecoder::new()` を使っており、`ServerConfig` にボディ上限がない。
- `ServerConfig` の `max_connections` の既定値は 1024 であり、`max_body_size` の 10MB と組み合わせると保持メモリが接続数に比例して増える。
- お手本である server は、遅いクライアントや大きなボディによる資源枯渇を防ぐ必要がある。

## 現状

- `tokio-http11/src/server.rs` の `handle_connection` は `RequestDecoder::new()` を生成し、`stream_body` が `BodyKind::ContentLength` と `BodyKind::Chunked` のボディを `StreamingState.body` の `Vec<u8>` に `extend_from_slice` で蓄積する。
- `serve_request` は `state.body.take()` を `Request::body` に設定して `Handler` に渡すため、ハンドラーは常に全量のボディを受け取る。
- `ServerConfig` は `keep_alive_timeout`、`max_requests`、`max_connections`、`shutdown_timeout`、`tls_handshake_timeout` を持ち、ボディ上限のフィールドがない。
- `RequestDecoder` には `with_limits` があるが、server はこれを使っていない。
- `ServerConfig` は公開フィールドを持つ構造体で、`#[non_exhaustive]` ではない。フィールドを追加すると、構造体リテラルで構築している利用者にとっては後方互換のない変更になる。

## 設計方針

- `ServerConfig` にリクエストボディ上限の設定を追加する。フィールド名は `max_request_body_size` (または `DecoderLimits` を渡す形) とし、既定値は現在の `RequestDecoder` の既定値 10MB と同じにする。追加する公開フィールドによる後方互換のない変更として扱い、`CHANGES.md` に `[CHANGE]` と `[FIX]` を追記する。
- `handle_connection` で `RequestDecoder::with_limits` を使い、設定した上限を `max_body_size` に反映する。`max_buffer_size` などのほかの制限は既存の既定値を維持する。
- 上限超過時は `Error::BodyTooLarge` を返して受信を中断し、接続を閉じる。HTTP 413 応答を返すかは decoder エラー応答の整備 (0149) と整合させる。すくなくとも上限超過後にボディを `Vec` に蓄積し続けない。
- `ServerConfig` の既存の設定検証に、上限値の検証 (0 を許可するか、上限をどう扱うか) を追加する。
- `tokio-http11` の結合テストで、設定した上限を超える `Content-Length` と chunked のボディが拒否されること、上限以内のボディが従来どおり処理されることを確認する。

## 完了条件

- `ServerConfig` でリクエストボディ上限を設定でき、`handle_connection` の `RequestDecoder` に反映される
- 上限を超える `Content-Length` と chunked のリクエストがエラーになり、ボディを全量保持しない
- 既定の設定で既存の結合テストが成功する
- `ServerConfig` の公開フィールド追加に伴う `[CHANGE]` と、メモリ枯渇対策の `[FIX]` が `CHANGES.md` の `## develop` に記載されている
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する

## 関連 issue

- issues/0176-fix-tokio-http11-slow-connection-timeouts.md
- issues/0149-fix-tokio-http11-decoder-error-responses.md
- issues/0158-update-rfc10036-incremental-forwarding.md
