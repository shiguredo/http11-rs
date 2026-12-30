# client のレスポンス受信に総時間の上限を設ける

- Created: 2026-12-30
- Completed: 2026-12-30
- Branch: feature/fix-client-response-total-timeout
- Polished: 2026-12-30

## 目的

`tokio-http11` の client は接続、書き込み、読み取りの各操作に 30 秒のタイムアウトを設定しているが、1 回の `read` ごとにタイムアウトがリセットされる。サーバーが 30 秒未満の間隔で 1 バイトずつ送り続けると、レスポンス完了までの総時間に上限がなく、呼び出し側は極めて長時間待機し得る。リクエスト送信の開始からレスポンス完了までの総時間上限を設ける。

## 根拠

- `tokio-http11/src/client/transport.rs` の `IO_TIMEOUT` は 30 秒で、`connect_tcp` の TCP 接続、`write_request` の `write_all` と `flush`、`read_with_timeout` の `read`、`https_request` の TLS ハンドシェイクに適用される。
- `http_request` / `https_request` は `send_request` のループで `read_with_timeout` を繰り返すため、データが届くたびに 30 秒のタイムアウトが新しくなり、総時間は制限されない。
- 0176 は server / proxy の総時間上限と書き込みタイムアウトを扱うが、client のレスポンス受信は対象に含まれていない。
- `skills/shiguredo-tokio-http11/SKILL.md` は client のタイムアウトを「接続と I/O のタイムアウトは 30 秒」と説明しており、総時間上限と設定 API を追加したら更新が必要である。

## 現状

- `tokio-http11/src/client/transport.rs` の `IO_TIMEOUT` は 30 秒で、`connect_tcp`、`write_request`、`read_with_timeout`、TLS ハンドシェイクに適用される。
- `send_request` は `write_request` の完了後に `ResponseSession` で read ループを回し、開始時刻から残り時間を計算していない。`connect_at` と `request_sent_at` は timing ログ用に保持しているだけである。
- ヘッダー完了までの上限もボディ完了までの上限もなく、1 バイトずつ届く応答で完了までの時間が極めて長くなる。
- client の公開 API は `http_request` / `https_request` の 2 関数と `decompressor` モジュールで、タイムアウトを設定する引数や設定型はない。`tokio-http11/src/client.rs` は `pub mod decompressor;` と `pub use transport::{http_request, https_request};` を公開している。
- `tokio-http11/src/client/transport.rs` は rustls の `ClientConfig` を `use rustls::ClientConfig;` で取り込んでおり、自前の `ClientConfig` を参照する場合は名前が衝突する。
- 既存の `http_request` / `https_request` の doc はタイムアウトに触れていない。

## 設計方針

- `tokio-http11/src/client.rs` に `ClientConfig` を追加し、`client` モジュールから公開する。
  - `pub total_timeout: Duration` を持ち、`Default` は 300 秒とする。大きなレスポンスを遅い回線で受信する経路を壊さないための安全側の既定値で、利用者は個別に調整できる。
  - `#[derive(Debug, Clone)]` とし、公開フィールドと型に doc コメントを付ける (`missing_docs` 対応)。
  - 個別の connect / write / read / TLS ハンドシェイクのタイムアウトは既存の `IO_TIMEOUT` (30 秒) のまま固定し、`ClientConfig` には含めない。
  - `total_timeout` が 0 の場合は設定エラーとして `Err("total_timeout must be greater than zero")` を返す。
  - `http_request_with_config` / `https_request_with_config` の入口で設定を検証してから接続する。検証では `total_timeout` が 0 でないことと、`Instant::now().checked_add(total_timeout)` が `Some` であることを確認し、後者が失敗した場合は `Err("total_timeout is too large")` を返す。`send_request` でも `checked_add` を確認する。
- 設定付きの新しい API を追加し、既存の API のシグネチャは維持する。
  - `http_request_with_config(host, port, request_method, request_bytes, config: ClientConfig)` と `https_request_with_config(同じ引数)` を `client` モジュールから公開する。`config` は値で受け取る (`ServerConfig` / `ProxyConfig` と同じ扱い)。
  - `http_request` / `https_request` は `ClientConfig::default()` (総時間上限 300 秒) を渡して新しい関数へ委譲する。既存の API のシグネチャは維持し、通常の応答の挙動は変わらないが、300 秒を超える応答は新たに `total timeout exceeded` で失敗するようになる。既存の 2 関数の doc にも既定の総時間上限を追記する。設定付き API を分けたのは、既存の利用者と examples / E2E テストの呼び出しを変えずに既定の上限を適用するためである。
- 総時間上限は、リクエスト送信の開始からレスポンス完了までとする。
  - `send_request` の先頭 (リクエストの `write_all` 開始前) で `deadline = Instant::now().checked_add(config.total_timeout)` を計算し、`write_request` に渡す。入口で検証済みだが、ここでも `None` なら `total_timeout is too large` を返す。
  - connect と TLS ハンドシェイクは総時間上限に含めない。`connect_tcp` と TLS ハンドシェイクは既存の `IO_TIMEOUT` (30 秒) の個別タイムアウトだけで抑える。この関係を実装コメントに明記する。
  - `write_all`、`flush`、`read` には、`IO_TIMEOUT` と `deadline` までの残り時間の短い方を適用する。残り時間が 0 または期限を過ぎている場合は、その操作を待たずに失敗する。
  - 外側の read ループの各反復でも期限を確認し、期限超過なら応答を返さずに失敗する。展開などの CPU 処理は中断せず、次の I/O またはループ先頭で検出する。
  - 総時間上限の期限超過による失敗は `total timeout exceeded` を返す。個別タイムアウトは既存のメッセージ (`connection timed out` / `request write timed out` / `request flush timed out` / `read timed out` / `TLS handshake timed out`) を維持する。
  - 失敗時は関数から戻ることでストリームを drop し、接続を閉じる。
- `transport.rs` の `use rustls::ClientConfig;` は、自前の `ClientConfig` を参照する場合に名前が衝突するため、rustls 側を別名 (例: `use rustls::ClientConfig as RustlsClientConfig;`) に変更する。
- テストでは、次を確認する。
  - 1 バイトずつ遅れてレスポンスを送るローカルサーバー (送信間隔は 30 秒より十分短い値、例: 50 ms) に対して短い `total_timeout` (例: 200 ms) を設定すると、`http_request_with_config` が `total timeout exceeded` で失敗する。テスト側の外側タイムアウトで固まらずに返ることも確認する。
  - 期限内に完了する通常のレスポンスが `http_request_with_config` で成功する。
  - `total_timeout` が 0 と `Duration::MAX` の場合は、リスナーを用意した状態で `http_request_with_config` / `https_request_with_config` を呼び、設定エラー (`total_timeout must be greater than zero` / `total_timeout is too large`) が返り、リスナーへの接続が発生しないことを確認する。
  - 既存の `http_request` が既定の `ClientConfig` で成功する (既存テストを維持する)。
  - `https_request_with_config` の設定検証は接続前に `http_request_with_config` と同じ関数で行うため、上記の設定エラーのテストで確認できる。実際の TLS 接続を伴う `https_request` の自動テストは現行リポジトリに存在せず、自己署名証明書はプラットフォーム検証で信頼されないため、この issue では TLS 実通信のテストを追加しない。
  - `https_request_with_config` は `https_request` と同じ TLS 設定・ハンドシェイクを使い、送受信は `http_request_with_config` と共通の `send_request` を通る。タイムアウトの動作は HTTP のローカルサーバーテストで確認する。
  - 大きなレスポンスは既存の nginx streaming E2E (1 MiB の Content-Length と gzip chunked) で確認する。
  - 新しい client の結合テストは prek の pre-push では実行されない。ローカルでは `cargo test -p shiguredo_tokio_http11 --test client` で実行し、CI では e2e-test の `cargo test -p shiguredo_tokio_http11` で実行される。
  - 個別タイムアウトの既存メッセージは 30 秒の実時間が必要なため自動テストでは確認せず、コードレビューで確認する。
- `skills/shiguredo-tokio-http11/SKILL.md` の client のタイムアウト説明を、connect / TLS ハンドシェイク 30 秒、write / read 30 秒、総時間上限 300 秒 (設定可能) と新しい API に合わせて更新する。

## 変更対象

- `tokio-http11/src/client.rs` (`ClientConfig`、`http_request_with_config` / `https_request_with_config` の re-export)
- `tokio-http11/src/client/transport.rs` (総時間上限の deadline、`write_request` / `read_with_timeout` の残り時間適用、設定 API の実装、既存 `http_request` / `https_request` の doc 更新、rustls `ClientConfig` の別名化)
- `tokio-http11/tests/client.rs` (遅いローカルサーバー、通常応答、`total_timeout` が 0 と `Duration::MAX` の検証)
- `skills/shiguredo-tokio-http11/SKILL.md` (client のタイムアウトと設定 API の説明)
- `CHANGES.md` (`## develop` に `[ADD]` と `[FIX]` を追記する。種別順は CHANGE → ADD → UPDATE → FIX)

## 完了条件

- リクエスト送信開始からレスポンス完了までの総時間上限があり、1 バイトずつ届く応答で上限を超えると `total timeout exceeded` のエラーになる
- 総時間上限を設定する `ClientConfig` と `http_request_with_config` / `https_request_with_config` があり、既定値で既存の client のテストが成功する
- `ClientConfig` の `total_timeout` が 0 の場合と `Instant::checked_add` が失敗する場合に、接続前に設定エラーになる
- 既存の `http_request` / `https_request` の doc に既定の総時間上限 (300 秒) が記載されている
- 個別の connect / TLS ハンドシェイク / write / read タイムアウトと総時間上限の関係が実装コメントに明記されている
- 大きなレスポンスを期限内に受信する経路が壊れていない (既存の nginx streaming E2E で確認する)
- `skills/shiguredo-tokio-http11/SKILL.md` の client のタイムアウトと設定 API の記述が実装と一致する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- `cargo test -p shiguredo_tokio_http11 --test client` がローカルで成功する (この結合テストは prek の pre-push では実行されず、CI の e2e-test で実行される)
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[ADD]` と `[FIX]` を追記する (ADD を FIX より前に置く)

## 関連 issue

- issues/0176-fix-tokio-http11-slow-connection-timeouts.md (open)
- issues/0171-fix-client-truncated-compressed-body.md (open)
- issues/0181-fix-client-decompressed-response-headers.md (open)
- issues/0156-fix-tokio-http11-tls-close-notify.md (open)
- issues/0170-fix-client-content-encoding-chain.md (open)
- issues/0192-fix-client-content-encoding-error-log.md (open)

## 解決方法

- `tokio-http11/src/client.rs` に `ClientConfig { pub total_timeout: Duration }` を追加した。既定値は 300 秒で、`Instant::now().checked_add(total_timeout)` が失敗する値は `total_timeout is too large`、0 は `total_timeout must be greater than zero` として、設定 API の入口で接続前に検証する。
  - `http_request_with_config` / `https_request_with_config` を追加し、既存の `http_request` / `https_request` は `ClientConfig::default()` で委譲する。既存 API のシグネチャは維持し、300 秒を超える応答は新たに `total timeout exceeded` で失敗する。
  - 期限の計算と比較には `tokio::time::Instant` を使い、tokio のタイマーと同じ時計に揃えた。
  - `transport.rs` の rustls `ClientConfig` は `RustlsClientConfig` に別名化した。
- `tokio-http11/src/client/transport.rs` に総時間上限を実装した。
  - `send_request` の先頭 (リクエストの `write_all` 開始前) で `deadline` を計算し、`write_request` と `read_with_timeout` に渡す。connect と TLS ハンドシェイクは総時間上限に含めず、`IO_TIMEOUT` (30 秒) の個別タイムアウトだけで抑える。
  - `write_all` / `flush` / `read` には、`IO_TIMEOUT` と `deadline` までの残り時間の短い方を適用する (`effective_timeout`)。残り時間が 0 または期限超過なら操作を待たずに失敗する。
  - 期限超過時のメッセージは `total timeout exceeded`、個別タイムアウト時は既存の `connection timed out` / `request write timed out` / `request flush timed out` / `read timed out` / `TLS handshake timed out` を維持する (`timeout_error`)。
  - read ループの先頭 (バッファ準備前) とボディ完了の検出直後 (応答構築前) に期限を確認する。展開などの CPU 処理は中断せず、次の I/O またはループ先頭で検出する。応答の構築と timing ログの出力は完了判定に含めない。
  - 既存の `http_request` / `https_request` の doc に既定の総時間上限を追記し、公開 API の doc に設定エラーと期限超過のメッセージを明記した。
- テストを追加した。
  - `tokio-http11/src/client.rs` の単体テストで `ClientConfig::default().total_timeout` が 300 秒であることを確認する。
  - `tokio-http11/tests/client.rs`: 設定付きの通常応答、1 バイトずつ遅れて届く応答 (1 バイト / 50 ms、総時間上限 1 秒)、ヘッダー後にボディを送らない応答 (総時間上限 1 秒で個別 30 秒を待たない)、サーバーが読まず送信が詰まる 16 MiB の POST (受信バッファを小さくし、総時間上限 200 ms)、HTTP / HTTPS × `Duration::ZERO` / `Duration::MAX` の設定エラーと接続が発生しないこと。
  - 既存テストを `build_get_request` / `read_request_headers` / `bind_local_listener` / `spawn_single_response_server` に整理し、サーバータスクの panic を検出する `abort_server` を追加した。
- `skills/shiguredo-tokio-http11/SKILL.md` の client のタイムアウト説明と設定 API、`CHANGES.md` の `## develop` に `[ADD]` と `[FIX]` を追記した。
- 検証: `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (44 passed) が成功した。
- `cargo test -p shiguredo_tokio_http11 --test client` (6 passed)、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功した。
  - nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。実際の TLS 接続を伴う `https_request` の自動テストは現行リポジトリに存在しないため、この issue では追加していない。
- review-diff-code を 3 周実施し、最終確認パスを含めて致命的・重要な指摘は 0 件だった。
  - 1 周目: 停止サーバーで read の残り時間適用を直接検証するテストと、設定エラー条件の公開 doc / SKILL の記載を追加した。
  - 2 周目: 致命的・重要 0 件。完了境界を「ボディ完了」と明確化し、定数とテストヘルパーを整理した。
  - 3 周目: 送信が詰まる状況で write_all の残り時間適用を検証するテストを追加した。最終確認で致命的・重要 0 件を確認した。
