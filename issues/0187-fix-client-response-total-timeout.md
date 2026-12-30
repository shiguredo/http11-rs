# client のレスポンス受信に総時間の上限を設ける

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-client-response-total-timeout
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11` の client は接続、書き込み、読み取りの各操作に 30 秒のタイムアウトを設定しているが、1 回の `read` ごとにタイムアウトがリセットされる。サーバーが 30 秒未満の間隔で 1 バイトずつ送り続けると、レスポンス完了までの総時間に上限がなく、呼び出し側は無期限に待機し得る。リクエスト送信からレスポンス完了までの総時間上限を設ける。

## 根拠

- `tokio-http11/src/client/transport.rs` の `read_with_timeout` は `tokio::time::timeout(IO_TIMEOUT, stream.read(buf))` を 1 回の read に適用するだけである。
- `http_request` / `https_request` はヘッダーとボディが完了するまで read を繰り返すため、データが届くたびにタイムアウトが延長される。
- 0176 は server / proxy の総時間上限を扱うが、client のレスポンス受信は対象に含まれていない。

## 現状

- `tokio-http11/src/client/transport.rs` の `IO_TIMEOUT` は 30 秒で、`connect_tcp`、`write_request`、`read_with_timeout`、TLS ハンドシェイクに適用される。
- レスポンス受信のループは `read_with_timeout` を繰り返し、開始時刻から残り時間を計算していない。
- ヘッダー完了までの上限もボディ完了までの上限もなく、1 バイトずつ届く応答で処理が終わらない。
- client の公開 API は `http_request` / `https_request` の 2 関数で、タイムアウトを設定する引数や設定型はない。

## 設計方針

- リクエストの送信開始からレスポンス完了までの総時間上限を追加する。各 read / write には、総上限の残り時間と個別のタイムアウトの短い方を適用する。
- 総時間上限は `ClientConfig` のような設定型で指定できるようにする。既存の `http_request` / `https_request` のシグネチャは維持し、設定付きの新しい API を追加する。設定型を追加する場合は `CHANGES.md` に `[ADD]` を追記する。
- 既定の総時間上限は安全な値 (例: 60 秒または 300 秒) とし、大きなレスポンスをストリーミングする利用者が個別に調整できるようにする。
- タイムアウト時は `read timed out` など既存のエラー形式に合わせた明確なエラーを返し、接続を閉じる。
- 1 バイトずつ遅れて届くローカルサーバーを使い、短い総時間上限でエラーになることと、期限内に完了する通常のレスポンスが成功することをテストする。

## 完了条件

- リクエスト送信からレスポンス完了までの総時間上限があり、1 バイトずつ届く応答で上限を超えるとエラーになる
- 総時間上限を設定する API があり、既定値で既存の client のテストが成功する
- 個別の connect / write / read タイムアウトと総時間上限の関係が実装コメントに明記されている
- 大きなレスポンスを期限内に受信する経路が壊れていない
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` と、設定 API を追加する場合は `[ADD]` を追記する

## 関連 issue

- issues/0176-fix-tokio-http11-slow-connection-timeouts.md
- issues/0171-fix-client-truncated-compressed-body.md
- issues/0181-fix-client-decompressed-response-headers.md
