# reverse proxy の 101 Upgrade トンネルにアイドルタイムアウトを設定する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-proxy-upgrade-tunnel-timeout
- Polished: {YYYY-MM-DD}
- Deps-Closed: 0176

## 目的

`tokio-http11` の reverse proxy は upstream から 101 Switching Protocols を受信すると、`tokio::io::copy_bidirectional` で downstream と upstream を双方向に転送する。このトンネルには読み取り・書き込みのタイムアウトがなく、片側がデータを送らないまま接続を保持すると、タスクと接続を無期限に占有できる。0176 で導入するタイムアウト設定を再利用し、Upgrade 後のトンネルにもアイドルタイムアウトを設ける。

## 根拠

- RFC 9110 Section 7.8 は 101 Switching Protocols の後にプロトコルが切り替わるとしている。
- 0176 は server / proxy のヘッダー完了までとボディ完了までの総時間上限、および書き込みタイムアウトを扱うが、101 後の `copy_bidirectional` はその対象に含まれていない。
- 101 のトンネルは長期間の接続を意図するため、接続全体の総時間上限ではなく、データが流れない状態のアイドルタイムアウトが必要である。

## 現状

- `tokio-http11/src/proxy.rs` の `stream_response_on_connection` は、`head.status_code() == 101` の場合に decoder の残りデータとクライアントの早期データを書き込んだ後、`tokio::io::copy_bidirectional(downstream.get_mut(), upstream).await?` を呼ぶ。
- `copy_bidirectional` にはタイムアウトがなく、downstream / upstream のどちらかが停止しても処理が終わらない。
- 101 の検証と hop-by-hop 処理は 0151 で扱う。decoder の 101 後の状態表現は 0147 で扱う。

## 設計方針

- 0176 で追加する `ProxyConfig` のタイムアウト設定を使い、101 後のトンネルに読み取り・書き込みのアイドルタイムアウトを設定する。
- 接続全体の寿命を制限するのではなく、一定時間データが流れない場合にトンネルを閉じる。長期間データが流れ続ける接続は維持する。
- `copy_bidirectional` をそのまま包むのではなく、双方向の読み取りと書き込みを個別のタイムアウトで扱うか、`copy_bidirectional` の各方向のコピーをタイムアウト付きのループで実装する。
- 101 のヘッダー転送後の残りデータと早期データの書き込みにも同じ書き込みタイムアウトを適用する。
- タイムアウト時は downstream / upstream の両方を閉じ、接続数やタスクを解放する。
- 短いタイムアウトを設定したテストで、データが流れないトンネルが所定時間で閉じることと、データが流れ続けるトンネルが維持されることを確認する。既存の 101 と早期データのテストが成功することも確認する。

## 完了条件

- 101 Upgrade 後のトンネルにアイドルタイムアウトがあり、タイムアウト時に接続とタスクが終了する
- トンネル中にデータが流れ続ける場合は接続が維持される
- 101 の残りデータと早期データの書き込みにもタイムアウトが適用される
- タイムアウト設定は `ProxyConfig` から設定できる
- 既存の 101 検証、早期データ、トンネル転送のテストが成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/0176-fix-tokio-http11-slow-connection-timeouts.md
- issues/0151-fix-reverse-proxy-upgrade-handling.md
- issues/0147-change-101-switching-protocols-state.md
