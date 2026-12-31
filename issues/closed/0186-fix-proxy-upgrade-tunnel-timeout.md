# reverse proxy の 101 Upgrade トンネルにアイドルタイムアウトを設定する

- Created: 2026-12-30
- Completed: 2027-01-01
- Branch: feature/fix-proxy-upgrade-tunnel-timeout
- Polished: 2027-01-01
- Deps-Closed: 0176

## 目的

`tokio-http11` の reverse proxy は upstream から 101 Switching Protocols を受信すると、`tokio::io::copy_bidirectional` で downstream と upstream を双方向に転送する。このトンネルには読み取り・書き込みのタイムアウトがなく、データが流れないまま接続を保持すると、タスクと接続を無期限に占有できる。0176 で追加された `ProxyConfig::read_timeout` / `write_timeout` を再利用し、Upgrade 後のトンネルに接続全体のアイドルタイムアウトと書き込みタイムアウトを設ける。

## 根拠

- RFC 9110 Section 7.8 は 101 Switching Protocols の後にプロトコルが切り替わるとしている。
- RFC 9112 Section 9.5 は、接続をタイムアウトさせる実装が graceful close を行うこと (SHOULD) と、開いている接続のクローズを監視して双方向のクローズを速やかに行うことでリソースを回収できるとしている。同節はタイムアウトの長さや存在自体を要求していない。本 issue のアイドルタイムアウトは、101 後のトンネルが接続枠を無期限に占有するのを防ぐための設計判断である。
- 0176 は server / proxy のヘッダー完了までとボディ完了までの総時間上限、および書き込みタイムアウトを扱った。0176 は 101 の leftover とクライアントの早期データの書き込みには `write_timeout` を適用済みで、`copy_bidirectional` によるトンネル転送だけが対象外である。
- `ProxyConfig::read_timeout` / `write_timeout` の doc と `skills/shiguredo-tokio-http11/SKILL.md` は、101 後のトンネル転送を現時点で対象外としている。
- 101 のトンネルは長期間の通信に使われるため、接続全体の総時間上限ではなく、データが流れない状態のアイドルタイムアウトが必要である。
- 101 の検証は 0151、hop-by-hop 処理は 0150、decoder の 101 後の状態表現は 0147 が扱う。本 issue はトンネル転送のタイムアウトだけを扱い、これらは変更しない。

## 現状

- `tokio-http11/src/proxy.rs` の `stream_response_on_connection` は、`head.status_code() == 101` の場合に decoder の残りデータとクライアントの早期データを書き込み、flush した後、`tokio::io::copy_bidirectional(downstream.get_mut(), upstream).await?` を呼ぶ。101 分岐には「ここではアイドルタイムアウトを設けず双方向転送を続ける」というコメントがある。
- 残りデータとクライアントの早期データの書き込みには 0176 で `write_timeout` が適用済みである。`copy_bidirectional` にはタイムアウトがなく、downstream / upstream のどちらかがデータを送らない状態になっても処理が終わらない。
- `ProxyConfig::read_timeout` と `write_timeout` の doc は「101 Switching Protocols 後のトンネル転送には適用しない」と明記している。`skills/shiguredo-tokio-http11/SKILL.md` も 101 後のトンネル転送を対象外としている。
- `tokio-http11/tests/proxy_connection_timeout.rs` は各フェーズの `read_timeout` と、downstream が読まない場合の `write_timeout` を検証しているが、101 トンネル中のタイムアウトは検証していない。`tokio-http11/tests/proxy.rs` は 101 と早期データの転送を検証している。

## 設計方針

- 0176 の `ProxyConfig::read_timeout` / `write_timeout` をそのまま使う。新しい公開フィールドは追加しない。
- 101 後のトンネル転送で `copy_bidirectional` を置き換え、downstream→upstream と upstream→downstream の各方向のコピーを独立したループで並行実行する。
  - `read_timeout` は接続全体のアイドルタイムアウトとして使う。downstream / upstream のいずれかの方向でデータを受信したとき、または書き込みが完了したときにアイドル期限を更新し、データの受信も書き込み処理の実行もない状態が `read_timeout` の間続く場合にトンネルを閉じる。
  - 書き込み処理の実行中は `write_timeout` で有界なため、反対方向の read のアイドルタイムアウトでは打ち切らない。片方向だけが活性のトンネルは維持する。接続全体の総時間上限は設けない。
  - 書き込み (`write_all`) と flush、EOF 時の shutdown は `write_timeout` で打ち切る。書き込みが進み続ける限り、書き込み全体の総時間は制限しない。
  - どちらかの方向で読み取りアイドルタイムアウトまたは書き込みタイムアウト、I/O エラーが発生した時点で、もう片方の方向の転送も中断する。downstream と upstream の書き込み先を `write_timeout` 以下で shutdown してから両方を閉じる (RFC 9112 Section 9.5 の graceful close に沿う)。101 応答後なので HTTP エラー応答は送らない。
  - 片方向が EOF になった場合は、その方向の書き込み先を shutdown し、もう片方向の転送は継続する。`copy_bidirectional` の半クローズ挙動を維持する。両方向が EOF になった場合は即座に終了する。片方向が EOF になった後、残った方向でデータを受信しているか書き込み処理が実行中の間は接続を維持し、残った方向が EOF になるか、データの受信も書き込み処理の実行もない状態が `read_timeout` の間続くと閉じる。
- 正常終了・タイムアウトのどちらでも、101 後は upstream 接続をプールへ返さずに破棄する。
- タイムアウト時は接続タスクを終了させ、接続数セマフォの permit を解放する。
- 本 issue は 101 後のトンネル転送部分だけを変更し、0176 で `write_timeout` を適用済みの leftover / early data の書き込み経路は変更しない。トンネルの書き込みと flush には同じ `write_timeout` を使う。
- `ProxyConfig::read_timeout` の doc を更新し、101 後のトンネルでは接続全体のアイドルタイムアウトとして使うことを明記する。`write_timeout` の doc、101 分岐のコメント、`skills/shiguredo-tokio-http11/SKILL.md` もトンネルへの適用に合わせて更新する。
- テスト:
  - `tokio-http11/tests/proxy_connection_timeout.rs` に、短い `read_timeout` / `write_timeout` を設定したトンネルのテストを追加する。データの受信も書き込み処理の実行もないトンネルが `read_timeout` で閉じること、片方向だけにデータを流し続けるトンネルが `read_timeout` を超えて維持され、流れなくなると閉じること、書き込み先が読まないトンネルが `write_timeout` で閉じることを確認する。
  - 書き込みタイムアウトのテストは、`read_timeout` を `write_timeout` より十分長くするか逆方向の read を活性に保ち、`read_timeout` によるアイドルタイムアウトと区別する。既存の `write_timeout` テストと同様に、受信バッファを小さくして大きなデータを送る方法で再現する。
  - `tokio-http11/tests/proxy_connection_timeout.rs` に、`read_timeout` を `write_timeout` より短くし、書き込み処理が実行中 (完了待ちを含む) の間は反対方向の read のアイドルタイムアウトで打ち切られないテストと、書き込みが停止した場合に `write_timeout` で閉じるテストを追加する。
  - タイムアウト後に `max_connections: 1` で次の接続が受理されるなど、接続タスクと permit が解放されることを確認する。
  - `tokio-http11/tests/proxy.rs` に、片方向の EOF 後も逆方向の転送が継続する半クローズのテストと、101 トンネルの正常終了後に次のリクエストが upstream 接続を再利用しないテストを追加する。タイムアウト後の非再利用は `proxy_connection_timeout.rs` の第二接続の検証で確認する。
  - `tokio-http11/tests/proxy.rs` の既存の 101 と早期データのテスト、`tokio-http11/tests/proxy_connection_timeout.rs` と `tokio-http11/tests/proxy_connection_lifecycle.rs` の既存テストが成功することを確認する。
- 101 の検証 (0151)、hop-by-hop 処理 (0150)、decoder の 101 後の状態表現 (0147) は変更しない。

## 変更対象

- `tokio-http11/src/proxy.rs` (101 トンネル転送のカスタム双方向コピー、`ProxyConfig::read_timeout` / `write_timeout` の doc、101 分岐のコメント)
- `tokio-http11/tests/proxy_connection_timeout.rs` (トンネルのアイドルタイムアウト、片方向活性、write_timeout、permit 解放のテスト)
- `tokio-http11/tests/proxy.rs` (半クローズ、upstream 非再利用のテスト、既存の 101 と早期データのテストを維持)
- `tokio-http11/tests/helpers.rs` (Upgrade 101 とタイムアウトのテスト用ヘルパー)
- `skills/shiguredo-tokio-http11/SKILL.md` (タイムアウトの説明と 101 後のトンネル転送)
- `CHANGES.md` (`## develop` に `[FIX]` を追記する)

## 完了条件

- 101 Upgrade 後のトンネルで、データの受信も書き込み処理の実行もない状態が `read_timeout` の間続くと閉じ、タイムアウト時に接続とタスクが終了する
- 片方向だけにデータが流れ続けるトンネルが `read_timeout` を超えて維持され、流れなくなると `read_timeout` で閉じる
- 書き込み処理が実行中 (完了待ちを含む) の間は、反対方向の `read_timeout` のアイドルタイムアウトで打ち切られない。書き込みが停止した場合は `write_timeout` で閉じる
- 101 Upgrade 後のトンネルで、write / flush が `write_timeout` で打ち切られ、タイムアウト時に接続とタスクが終了する
- タイムアウト時に HTTP エラー応答を送らず、downstream と upstream の書き込み先を shutdown してから両方を閉じる
- 片方向が EOF になった場合、その方向の書き込み先を shutdown し、もう片方向の転送が継続する。データの受信も書き込み処理の実行もない状態が `read_timeout` の間続くと閉じる
- 正常終了・タイムアウトを問わず、101 後は upstream 接続をプールへ返さない
- タイムアウト後に接続タスクと接続数セマフォの permit が解放される
- タイムアウト設定は既存の `ProxyConfig::read_timeout` / `write_timeout` で設定でき、新しい公開フィールドを追加していない
- `ProxyConfig::read_timeout` / `write_timeout` の doc、101 分岐のコメント、`skills/shiguredo-tokio-http11/SKILL.md` が実装と一致する
- 既存の 101 転送、早期データ、トンネル転送、タイムアウトのテストが成功する
- `cargo test -p shiguredo_tokio_http11 --test proxy --test proxy_connection_timeout --test proxy_connection_lifecycle` がローカルで成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0176-fix-tokio-http11-slow-connection-timeouts.md
- issues/0151-fix-reverse-proxy-upgrade-handling.md
- issues/0150-fix-reverse-proxy-informational-hop-by-hop.md
- issues/0147-change-101-switching-protocols-state.md
- issues/closed/0125-fix-reverse-proxy-upgrade-leftover-data.md
- issues/0156-fix-tokio-http11-tls-close-notify.md

## 解決方法

- `tokio-http11/src/proxy.rs` の 101 分岐を `tokio::io::copy_bidirectional` から `copy_upgrade_tunnel` に置き換えた。
  - downstream→upstream と upstream→downstream を `copy_tunnel_direction` の独立したループで並行実行する。
  - `TunnelActivity` で接続全体のアイドル期限を管理し、`ProxyConfig::read_timeout` を接続全体のアイドルタイムアウトとして使う。
    いずれかの方向でデータを受信したとき、または書き込みが完了したときに期限を更新する。
  - 書き込み処理の実行中は `active_writes` で反対方向の read のアイドルタイムアウトを保留し、`write_timeout` で書き込みを打ち切る。
  - `write_all` / `flush` と EOF 時の `shutdown` に `write_timeout` を適用する。タイムアウトまたは I/O エラー時は
    downstream / upstream の `shutdown` を `write_timeout` 以下で並列に試みてからエラーを返す。
  - 片方向が EOF になった場合は書き込み先を shutdown し、逆方向の転送を継続する。両方向が EOF になると終了する。
  - 101 後は正常終了・タイムアウトのどちらでも upstream 接続をプールへ返さず、接続タスクの終了に伴って permit を解放する。
  - `ErrorKind::Interrupted` の read は再試行する。
- `ProxyConfig::read_timeout` / `write_timeout` の doc を 101 後のトンネルでの用途に合わせて更新し、101 分岐コメントの RFC 帰属を整理した。
  `skills/shiguredo-tokio-http11/SKILL.md` と `CHANGES.md` の `## develop` にも 101 トンネルのアイドルタイムアウトと shutdown の挙動を追記した。
- テストを追加した。
  - `tokio-http11/tests/proxy_connection_timeout.rs`: 両方向 idle での `read_timeout` 切断と permit 解放、片方向だけ活性の維持、
    書き込み処理実行中のアイドル保留、half-close 後の idle 切断、`write_timeout` での切断と permit 解放。
  - `tokio-http11/tests/proxy.rs`: 片方向 EOF 後の逆方向転送継続と、101 トンネル正常終了後の upstream 接続非再利用。
  - `tokio-http11/tests/helpers.rs` に 101 / タイムアウトテスト用のヘルパーを集約した。
- 検証:
  - `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、
    `cargo test -p shiguredo_tokio_http11 --no-run`、`cargo test -p shiguredo_tokio_http11 --test proxy --test proxy_connection_timeout
    --test proxy_connection_lifecycle`、変更ファイルを引数に渡した `prek run --files` が成功した。
  - nginx を含む E2E テストはローカルで実行せず CI の e2e-test で確認する。TLS upstream の 101 トンネルは proxy の TLS 結合テスト基盤が
    ないため、`upstream.shutdown()` による close_notify 経路をローカルでは検証していない (RFC 9112 Section 9.8 の close_notify は 0156 の範囲)。
- review-diff-code を 3 周実施し、致命的・重要な指摘は 0 件だった。
