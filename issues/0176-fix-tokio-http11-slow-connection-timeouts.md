# tokio-http11 の server / proxy が遅いクライアントで接続枠を長時間占有できるのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-tokio-http11-slow-connection-timeouts
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11` の server と reverse proxy は読み取り 1 回ごとにタイムアウトを設定しているが、ヘッダーやボディ全体の完了までの総時間上限と書き込みタイムアウトがない。1 バイトずつ送る slowloris や読み取りを停止したクライアントが接続枠を長時間占有し、同時接続数上限を埋め尽くせる。総時間のデッドラインと書き込みタイムアウトを導入する。

## 根拠

- `Connection` 上限だけでは、接続を保持し続けるクライアントを排除できない。
- 読み取りごとのタイムアウトはデータが届くたびにリセットされるため、1 バイトずつ送るだけで延長できる。
- 書き込みの `write_all` はクライアントが読まない場合に OS バッファが埋まると待機し続け、タイムアウトがない。
- お手本となる実装では遅いクライアントによる資源枯渇を防ぐ必要がある。

## 現状

- `tokio-http11/src/server.rs` の `handle_connection` は、各 `reader.read(buf)` を `conn_state.keep_alive_timeout` でラップしている。このタイムアウトはリクエスト間の待機だけでなく、ヘッダー受信途中やボディ受信途中の各 read にも適用され、バイトが届くたびにリセットされる。
- 同じファイルの `serve_request` は `writer.write_all(&response_bytes).await?` にタイムアウトを付けていない。
- `tokio-http11/src/proxy.rs` の `read_with_timeout` は `IO_TIMEOUT` (30 秒) を 1 回の read に適用するだけである。`handle_client` と `stream_response_on_connection` は読み取りを繰り返すが、ヘッダー完了までの総時間は制限しない。
- proxy の downstream / upstream への `write_all` にもタイムアウトがない。
- server と proxy は同時接続数セマフォを持っているが、遅いクライアントが permit を保持し続けると新規接続を拒否し続ける。

## 設計方針

- `keep_alive_timeout` を「リクエスト間のアイドル待機」に限定し、リクエストヘッダー完了までのデッドライン、ボディ受信完了までのデッドライン、レスポンス書き込みのタイムアウトを別々に設定できるようにする。
- 読み取りループでは 1 回ごとの timeout を更新するのではなく、開始時刻から残り時間を計算して同じデッドラインを適用する。
- すべての `write_all` / `flush` をタイムアウトで包み、タイムアウト時は接続を閉じて permit を解放する。
- タイムアウト値を `ServerConfig` と `ProxyConfig` で設定可能にし、安全な既定値を定める。テストでは短いタイムアウトを設定して、slowloris と読み取り停止クライアントが所定時間で切断されることを確認する。

## 完了条件

- ヘッダー完了までの総時間上限があり、1 バイトずつの送信で延長できない
- ボディ完了までの総時間上限がある
- server と proxy のすべての書き込みにタイムアウトがある
- タイムアウト時に接続タスクが終了し、接続数セマフォの permit が解放される
- 遅いクライアントの結合テストまたは tokio の時刻制御を使ったテストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
