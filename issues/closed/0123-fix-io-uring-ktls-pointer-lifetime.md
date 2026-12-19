# io_uring サーバーの kTLS 有効化でポインタ寿命と完了カウントを安全にする

- Created: 2026-12-18
- Completed: 2026-12-19
- Branch: feature/fix-io-uring-ktls-pointer-lifetime
- Polished: 2026-12-18

## 目的

`examples/http11_server_io_uring` の kTLS 有効化処理が、`Slab<Connection>` の移動に伴う未定義動作と、完了カウントのアンダーフローを起こし得る。unsafe なポインタを安定した領域へ置き、CQE の数に依存しない状態管理にする。

## 現状

`examples/http11_server_io_uring/src/main.rs` の `submit_enable_ktls` は、`conn.ulp_name`、`conn.ktls_tx`、`conn.ktls_rx` の内部ポインタを io_uring の `SetSockOpt` に渡している。

- `connections` は `Slab<Connection>` であり、別の接続を `insert` すると内部 `Vec` の reallocate で `Connection` 自体が移動する
- `ktls_tx.as_ptr()` と `ktls_rx.as_ptr()` は `Connection` 内の `Option<ktls::CryptoInfo>` を指すため、移動後のポインタは無効になる
- SQPOLL で `SetSockOpt` の実行が遅れると、カーネルが移動後の古いポインタを読む use-after-free になり得る

あわせて `handle_setsockopt_complete` は `conn.ktls_pending_ops -= 1` を無条件に行っており、CQE の数が想定とずれた場合にアンダーフローする。

## 再現手順

Linux 環境 (カーネル 6.7 以上、`tls` モジュールロード済み) で `examples/http11_server_io_uring` を起動し、次の条件を満たす。

1. `Slab::with_capacity(1024)` の容量を超えるまで接続を保持し、ある接続の kTLS 有効化の `SetSockOpt` 3 件が SQPOLL で実行待ちの間に別の接続を accept させて `connections.insert` を呼ぶ。内部 `Vec` の再割り当てで `Connection` が移動し、移動前の `ktls_tx` / `ktls_rx` を指すポインタが `SetSockOpt` に渡される。
2. kTLS 有効化中の接続が閉じられ、`Close` の CQE で `connections.remove` されて `conn_id` が再利用された後に、未完了の `SetSockOpt` の CQE が届く。新しい接続の `ktls_pending_ops` が 0 のときに `handle_setsockopt_complete` が呼ばれると、`conn.ktls_pending_ops -= 1` でアンダーフローする。

## 設計方針

- `ktls::CryptoInfo` を `Box` 化するなど、`Connection` の移動でポインタが変わらない配置にする
- 必要なら `Slab<Box<Connection>>` にして、`Connection` 自体をヒープ上で安定させる
- `ulp_name` も Vec のバッファ寿命が `SetSockOpt` 完了まで保証されることを明示する
- `ktls_pending_ops` は `checked_sub` で減算し、0 のときに完了 CQE が来てもアンダーフローせず、完了処理を二重に実行しないようにする
  - `saturating_sub` は 0 のときに 0 のまま残るため、想定外の CQE で `ktls_pending_ops == 0` の完了処理が誤実行されるので使わない
- CQE の数を数えるのではなく、SQE ごとの操作種別または最終 SQE の完了を user_data で判別するなど、CQE の数に依存しない状態管理にする
- `submit_enable_ktls` が途中で失敗した場合に、送信済み SQ の CQE と `ktls_pending_ops` の整合性を回復し、接続状態を壊さないようにする

## 完了条件

- `submit_enable_ktls` に渡すポインタが `Slab` の reallocate の影響を受けない
- `handle_setsockopt_complete` で `ktls_pending_ops` がアンダーフローしない
- `submit_enable_ktls` の失敗経路で接続状態が壊れない
- Linux 環境で kTLS 有効化のハンドシェイクから初期リクエスト処理までが動作する
- `make fmt && make clippy && make check && make test` がすべて成功する
- `examples/http11_server_io_uring` は workspace の `exclude` 対象なので、Linux 環境で `cargo fmt --check` (`examples/http11_server_io_uring` ディレクトリ) と `cargo clippy --manifest-path examples/http11_server_io_uring/Cargo.toml -- -D warnings` も成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

`examples/http11_server_io_uring` を削除したため、対象コードがなくなり本 issue は不要になった。
