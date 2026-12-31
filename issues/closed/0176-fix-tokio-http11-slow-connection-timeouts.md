# tokio-http11 の server / proxy が遅いクライアントで接続枠を長時間占有できるのを修正する

- Created: 2026-12-19
- Completed: 2026-12-31
- Branch: feature/fix-tokio-http11-slow-connection-timeouts
- Polished: 2026-12-31

## 目的

`tokio-http11` の server と reverse proxy は接続ごとの読み取りを固定のタイムアウトでラップしているが、リクエストのヘッダー完了・ボディ完了までの総時間上限と、書き込みのタイムアウトがない。1 バイトずつ送る slowloris や読み取りを停止したクライアントが接続枠と接続数セマフォの permit を長時間占有し、同時接続数上限を埋め尽くせる。proxy では応答しない upstream も downstream 接続タスクと permit を占有する。ヘッダー完了・ボディ完了までのデッドラインと、すべての書き込みのタイムアウトを導入する。

## 根拠

- server と proxy は同時接続数セマフォを持ち、接続タスクが終了するまで permit を保持する。遅いクライアントのタスクが終了しないと permit が解放されず、新規接続を拒否し続ける。
- server の `handle_connection` は各 `reader.read(buf)` を `conn_state.keep_alive_timeout` (既定 60 秒) でラップしている。データが届くたびにタイムアウトがリセットされるため、1 バイトずつ送るだけで延長できる。
- proxy の `read_with_timeout` は `IO_TIMEOUT` (30 秒) を 1 回の read に適用するだけである。読み取りを繰り返すループは、ヘッダーやボディの完了までの総時間を制限しない。
- 書き込みの `write_all` は、クライアントが読まない場合に OS の送信バッファが埋まると待機し続ける。server の `serve_request` と proxy の downstream / upstream への書き込みにはタイムアウトがない。
- proxy の upstream がレスポンスヘッダーやボディを送らない場合も、downstream の接続タスクが permit を保持したまま待機する。
- 0186 が 101 Upgrade 後のトンネルにアイドルタイムアウトを追加する。0186 は本 issue で追加する `ProxyConfig` の `read_timeout` / `write_timeout` を再利用する。
- 0187 は client のレスポンス受信に同じ考え方の総時間上限を追加した。本 issue は server / proxy 側を扱う。

## 現状

- `tokio-http11/src/server.rs` の `handle_connection` は、`reader.read(buf)` を `tokio::time::timeout(conn_state.keep_alive_timeout, ...)` でラップしている。この `keep_alive_timeout` はリクエスト間の待機だけでなく、ヘッダー受信途中・ボディ受信途中の各 read にも適用され、データが届くたびにリセットされる。
- 同じファイルの `handle_connection` は `Expect` の 417 応答と 100 Continue の書き込みに、`serve_request` は CONNECT の 501 応答と最終応答の `write_all` / `flush` に、タイムアウトを付けていない。
- `tokio-http11/src/proxy.rs` の `read_with_timeout` は `IO_TIMEOUT` (30 秒) を 1 回の read に適用する。`handle_client` は downstream のリクエストヘッダーとボディを、`stream_response_on_connection` は upstream のレスポンスヘッダーとボディをループで読むが、開始時刻から残り時間を計算していない。
- proxy の downstream / upstream への `write_all` / `flush` (405 応答、100 Continue、upstream へのリクエスト、downstream へのレスポンスヘッダー・ボディ・chunk 終端・close-delimited ボディ、informational 応答、101 の leftover と client_early_data の書き込み) にもタイムアウトがない。
- `tokio-http11/src/proxy.rs` の `CONNECT_TIMEOUT` (10 秒) は upstream の TCP 接続と TLS ハンドシェイクに適用済みである。`ServerConfig::tls_handshake_timeout` (既定 10 秒) と `shutdown_timeout` (既定 30 秒) も既存のまま維持する。

## 設計方針

- タイムアウトの設定を `ServerConfig` と `ProxyConfig` に追加し、公開フィールドと doc コメントを付ける (`#![warn(missing_docs)]` 対応)。各フィールドの doc コメントに意味と既定値を書く。
  - 公開フィールドの追加は、構造体リテラルで構築している利用者に対する後方互換のない変更として扱い、`CHANGES.md` に `[CHANGE]` と `[FIX]` を追記する (0185 の `ServerConfig` への公開フィールド追加と同じ扱い)。
  - `ServerConfig`
    - `request_header_timeout: Duration` (既定 30 秒): リクエストのヘッダー受信開始から完了までの上限
    - `request_body_timeout: Duration` (既定 300 秒): リクエストのヘッダー完了からボディ完了までの上限
    - `write_timeout: Duration` (既定 30 秒): 1 回の `write_all` / `flush` の上限
    - 既存の `keep_alive_timeout` (既定 60 秒) は、接続直後とリクエスト完了後に次のリクエストの先頭バイトを待つアイドル待機に限定する。
  - `ProxyConfig`
    - `request_header_timeout: Duration` (既定 30 秒): downstream のリクエストヘッダーを接続開始から受信完了するまでの上限
    - `request_body_timeout: Duration` (既定 300 秒): downstream のリクエストヘッダー完了からボディ完了までの上限
    - `response_header_timeout: Duration` (既定 30 秒): upstream へのリクエスト送信完了からレスポンスヘッダー完了までの上限
    - `response_body_timeout: Duration` (既定 300 秒): upstream のレスポンスヘッダー完了からボディ完了までの上限
    - `read_timeout: Duration` (既定 30 秒): 1 回の read の上限。現在固定の `IO_TIMEOUT` を置き換える。0186 の 101 トンネルの読み取りアイドルタイムアウトでも再利用する。
    - `write_timeout: Duration` (既定 30 秒): 1 回の `write_all` / `flush` の上限。0186 の 101 トンネルの書き込みアイドルタイムアウトでも再利用する。
  - ボディの既定値を 300 秒にするのは、0187 の client の総時間上限 (既定 300 秒) と揃え、大きなボディを遅い回線で送受信する既存の経路を壊さないためである。
  - server は `keep_alive_timeout` と各フェーズのデッドラインで read を制限するため、個別の `read_timeout` は追加しない。proxy は 0186 の再利用のため `read_timeout` を持つ。
  - 値の範囲検証は追加しない。0 の場合はデッドラインが現在時刻になり、次に待機が必要な read / write で即時タイムアウトする (既存の `shutdown_timeout` / `tls_handshake_timeout` と同じ扱い)。
  - 期限は `tokio::time::Instant` で計算し、`checked_add` が `None` になる極端な値ではそのフェーズの期限を設けない (実質タイムアウトなしとして扱う)。
  - 既存の `ServerConfig` / `ProxyConfig` を構造体リテラルで作っている tests と examples は `..Default::default()` を使っているため、フィールド追加による変更は不要なはずである。必要なら修正する。
- 読み取りのデッドライン適用:
  - 各 read の前にデッドラインまでの残り時間を計算し、残り時間を read のタイムアウトに適用する。残り時間が 0 以下の場合は read を待たずにタイムアウトにする。
  - タイムアウトした場合はログを出して接続を閉じ、タスクを終了する。HTTP エラー応答は送らない (既存の `keep_alive_timeout` による切断と同じ扱い)。upstream のタイムアウトでも downstream に HTTP エラー応答は送らない (既存の upstream エラー時と同じ扱い)。
  - server は、新規接続で最初のリクエストを待つ間と、リクエスト完了後に次のリクエストの先頭バイトを待つ間に `keep_alive_timeout` を適用する。最初の 1 バイトを受信した時点で `request_header_timeout` のデッドラインを開始し、ヘッダー完了時点で `request_body_timeout` のデッドラインに切り替える (ボディがないリクエストではボディのデッドラインを使わない)。すでにバッファに次のリクエストのデータがある場合は、そのリクエストの処理を開始した時点でヘッダーのデッドラインを開始する。
  - proxy は downstream の 1 接続で 1 リクエストを扱う。downstream のリクエストヘッダーは接続開始から `request_header_timeout`、downstream のリクエストボディはヘッダー完了から `request_body_timeout` のデッドラインを適用する。
  - proxy の upstream 側は、レスポンスヘッダーにリクエスト送信完了から `response_header_timeout`、レスポンスボディにヘッダー完了から `response_body_timeout` のデッドラインを適用する。
  - proxy の downstream / upstream の各 read には、デッドラインまでの残り時間と `read_timeout` の短い方を適用する。
  - upstream への接続 (`CONNECT_TIMEOUT`) と TLS ハンドシェイクは既存のタイムアウトのまま変更しない。
- 書き込みのタイムアウト適用:
  - server と proxy のすべての `write_all` / `flush` を `write_timeout` でラップする。101 の leftover と client_early_data の書き込みも `write_all` なので本 issue で `write_timeout` を適用する。`copy_bidirectional` によるトンネル転送は 0186 の対象であり、本 issue では変更しない (0186 では `copy_bidirectional` の置き換えとアイドルタイムアウトを扱う)。
  - 書き込みタイムアウト時はログを出して接続を閉じ、タスクを終了して permit を解放する。
  - タイムアウトのログは、どのタイムアウトかが分かる英語メッセージにする (例: "Request header timeout"、"Request body timeout"、"Upstream response header timeout"、"Write timeout")。既存の "Keep-Alive timeout" は維持する。
  - `write_timeout` は 1 回の `write_all` / `flush` の上限である。応答を少しずつ読み続けるクライアントに対する総時間上限は本 issue の対象外とする。
  - `Handler::handle` の実行時間は本 issue のタイムアウト対象外とする。
- テストは、tokio の時刻制御ではなく、短いタイムアウト値 (例: 200 ms) を設定した結合テストで行う。`tokio-http11/tests/helpers.rs` に `ServerConfig` / `ProxyConfig` を渡して起動するヘルパーを追加する。
  - server: 1 バイトずつ送る slowloris が `request_header_timeout` で切断されること、ボディを送り続けても `request_body_timeout` で切断されること、書き込みが詰まる大きなレスポンスが `write_timeout` で切断されることを確認する。
  - server: `keep_alive_timeout` を短く (例: 200 ms)、`request_header_timeout` を長く (例: 2 秒) 設定し、次のリクエストの先頭バイトを `keep_alive_timeout` 以内に送って残りのヘッダーを `keep_alive_timeout` を超えて `request_header_timeout` 以内に送ると受理されること、先頭バイトを `keep_alive_timeout` 以内に送らないと接続が閉じることを確認する。
  - server: `max_connections: 1` でタイムアウト後に次の接続が受理されること。
  - proxy: downstream の slowloris が `request_header_timeout` で切断されること、downstream のボディ停止が `request_body_timeout` で切断されること、`read_timeout` が各 read に適用されることを確認する。
  - proxy: upstream のレスポンスヘッダー停止が `response_header_timeout` で切断されること、upstream のレスポンスボディ停止が `response_body_timeout` で切断されること、downstream のクライアントが大きなレスポンスを読まない場合に `write_timeout` で切断されること、`max_connections: 1` でタイムアウト後に次の接続が受理されることを確認する。
  - 既存の 101 と早期データのテスト (`upgrade_101_preserves_buffered_data_both_directions`、`upgrade_rejection_does_not_forward_early_data`)、Keep-Alive のテスト、proxy の通常転送テストが成功すること。
- `skills/shiguredo-tokio-http11/SKILL.md` の `ServerConfig` / `ProxyConfig` の既定値の一覧とタイムアウトの説明を更新し、テスト選択のコマンドに新しいテストファイルを追加する。

## 変更対象

- `tokio-http11/src/server.rs` (`ServerConfig` のフィールドと doc、`handle_connection` のアイドル待機とヘッダー・ボディのデッドライン、すべての書き込みの `write_timeout`)
- `tokio-http11/src/proxy.rs` (`ProxyConfig` のフィールドと doc、`handle_client` / `stream_response_on_connection` / `read_with_timeout` のデッドラインと `read_timeout` / `write_timeout`)
- `tokio-http11/tests/helpers.rs` (設定を渡して server / proxy を起動するヘルパー)
- `tokio-http11/tests/server_connection_timeout.rs`、`tokio-http11/tests/proxy_connection_timeout.rs` (新設。既存の `*_connection_lifecycle.rs` は接続タスク回収のテストなので分ける)
- `skills/shiguredo-tokio-http11/SKILL.md` (`ServerConfig` / `ProxyConfig` のフィールド・既定値、タイムアウトの説明、テスト選択コマンド)
- `CHANGES.md` (`## develop` に公開フィールド追加の `[CHANGE]` と不具合修正の `[FIX]` を追記する。種別順は CHANGE → ADD → UPDATE → FIX)

## 完了条件

- server と proxy で、リクエストのヘッダー完了までの総時間上限があり、1 バイトずつ送信しても延長できない
- server と proxy で、リクエストボディ完了までの総時間上限がある
- proxy で、upstream レスポンスのヘッダーとボディ完了までの総時間上限がある
- server と proxy のすべての `write_all` / `flush` にタイムアウトがある (101 の leftover と client_early_data を含む。`copy_bidirectional` は 0186 の対象として除く)
- タイムアウト時に接続タスクが終了し、接続数セマフォの permit が解放される
- `keep_alive_timeout` がリクエスト間のアイドル待機に限定され、リクエストのヘッダー・ボディ受信には `request_header_timeout` / `request_body_timeout` が適用される
- 短いタイムアウトを設定した結合テストで、slowloris、ボディ停止、upstream のレスポンスヘッダー・ボディ停止、server / proxy の書き込み停止、permit 解放が確認できる
- 既存の 101 と早期データ、Keep-Alive、proxy の通常転送のテストが成功する
- `ServerConfig` と `ProxyConfig` の新しいフィールドと既定値が doc と `skills/shiguredo-tokio-http11/SKILL.md` に記載されている
- `cargo test -p shiguredo_tokio_http11 --test server_connection_timeout --test proxy_connection_timeout`、`cargo test -p shiguredo_tokio_http11 --test proxy --test server_http_keep_alive` がローカルで成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- 新しい結合テストは prek の pre-push では実行されず、CI の e2e-test (`cargo test -p shiguredo_tokio_http11`) で実行される。nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する (CHANGE を FIX より前に置く)

## 関連 issue

- issues/0186-fix-proxy-upgrade-tunnel-timeout.md (open。本 issue の `ProxyConfig::read_timeout` / `write_timeout` を再利用する)
- issues/0185-change-server-request-body-limit.md (open。`ServerConfig` への公開フィールド追加の前例)
- issues/closed/0187-fix-client-response-total-timeout.md
- issues/0156-fix-tokio-http11-tls-close-notify.md (open)

## 解決方法

- `tokio-http11/src/server.rs` の `ServerConfig` に `request_header_timeout` (既定 30 秒)、`request_body_timeout` (既定 300 秒)、`write_timeout` (既定 30 秒) を追加した。`keep_alive_timeout` は接続直後とリクエスト完了後の先頭バイト待ちに限定し、ヘッダー受信途中とボディ受信途中には適用しない。
  - 最初の 1 バイトを受信した時点でヘッダーのデッドラインを開始し、ヘッダー完了時点でボディのデッドラインに切り替える。パイプラインされた次リクエストは、すでにバッファにある場合に処理開始時点からヘッダーのデッドラインを開始する。
  - `Expect: 100-continue` の書き込みはヘッダー完了後に開始するボディのデッドラインの経過に含め、書き込み自体は `write_timeout` で打ち切る。
  - すべての `write_all` / `flush` を `write_timeout` でラップし、`write_response` で接続終了の判定と "Write timeout" ログを集約した。`write_timeout` が 0 でも、データがすでに届いているアイドル待機の read は成功する。
- `tokio-http11/src/proxy.rs` の `ProxyConfig` に `request_header_timeout` (30 秒)、`request_body_timeout` (300 秒)、`response_header_timeout` (30 秒)、`response_body_timeout` (300 秒)、`read_timeout` (30 秒)、`write_timeout` (30 秒) を追加した。`IO_TIMEOUT` を `read_timeout` に置き換えた。
  - downstream のリクエストヘッダーは接続開始、downstream のボディはヘッダー完了、upstream のレスポンスヘッダーはリクエスト送信完了、upstream のレスポンスボディはヘッダー完了からデッドラインを開始する。各 read にはデッドラインまでの残り時間と `read_timeout` の短い方を適用する。
  - すべての `write_all` / `flush` (405 応答、100 Continue、upstream へのリクエスト送信、101 の leftover と client_early_data、close-delimited / chunked の転送、informational 応答を含む) に `write_timeout` を適用した。101 後の `copy_bidirectional` によるトンネル転送は変更していない。
  - `read_with_timeout` のタイムアウトメッセージをフェーズ名 (`request header timeout`、`request body timeout`、`upstream response header timeout`、`upstream response body timeout` など) に統一した。
- `tokio-http11/src/timeout.rs` に `deadline_after`、`write_all_with_timeout`、`flush_with_timeout` を追加し、server と proxy で共有した。`write_all_with_timeout` は 64 KiB 単位に分割して書き込むため、書き込みが進み続ける限り送信全体の総時間は制限されず、`write_timeout` は 1 回の書き込みの上限になる。`checked_add` が失敗する極端な値ではそのフェーズのデッドラインを設けない。
- 結合テストを追加した。
  - `tokio-http11/tests/server_connection_timeout.rs` (10 件): slowloris、ボディ停止、ボディ送信継続、keep-alive アイドル切断、最初のリクエスト・次のリクエスト・パイプライン済みリクエストの遅いヘッダー受理、write_timeout による permit 解放、ヘッダータイムアウトによる permit 解放、`keep_alive_timeout = 0` で到着済みリクエストの処理。
  - `tokio-http11/tests/proxy_connection_timeout.rs` (11 件): downstream の slowloris、downstream のボディ停止と送信継続、upstream のレスポンスヘッダー・ボディ停止、downstream と upstream の各 read への `read_timeout` 適用 (ヘッダーとボディ)、write_timeout による permit 解放、ヘッダータイムアウトによる permit 解放。
  - `tokio-http11/src/timeout.rs` の単体テスト (4 件): 書き込みの進捗継続、write_all / flush のタイムアウト、`deadline_after(Duration::MAX)`。
  - `tokio-http11/tests/helpers.rs` に設定付きの server / proxy 起動、`read_until_close`、`assert_connection_closed`、`abort_task` を追加し、reverse proxy 起動の重複を整理した。write_timeout テストはクライアントの受信バッファを小さくし、permit 解放を期限付きの再試行で確認する。
- `skills/shiguredo-tokio-http11/SKILL.md` に既定値、タイムアウトの説明、101 トンネルが書き込みタイムアウトの対象外であること、`timeout.rs` の対応関係、テスト選択コマンドを追記した。`CHANGES.md` の `## develop` に `[CHANGE]` (公開フィールド追加) と `[FIX]` を追記した。
- 検証:
  - `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (48 passed) が成功した。
  - nginx 以外の `shiguredo_tokio_http11` 結合テスト (client 6、proxy 6、proxy_connection_lifecycle 1、proxy_connection_timeout 11、server_connection_lifecycle 2、server_connection_timeout 10、server_http_basic 8、server_http_compression 9、server_http_keep_alive 3、server_http_upload 3、server_https_tls 4 passed) が成功した。
  - nginx テストの `--no-run` と、変更ファイルに対する `prek run --files` が成功した。nginx を含む E2E テストはローカルで実行せず CI の e2e-test で確認する。
- review-diff-code を 3 周と最終確認パスで実施し、致命的・重要な指摘は 0 件だった。
