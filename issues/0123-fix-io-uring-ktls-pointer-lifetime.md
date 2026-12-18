# io_uring サーバーの kTLS 有効化でポインタ寿命と完了カウントを安全にする

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-io-uring-ktls-pointer-lifetime
- Polished: {YYYY-MM-DD}

## 目的

`examples/http11_server_io_uring` の kTLS 有効化処理が、`Slab<Connection>` の移動に伴う未定義動作と、完了カウントのアンダーフローを起こし得る。unsafe なポインタを安定した領域へ置き、CQE の数に依存しない状態管理にする。

## 現状

`examples/http11_server_io_uring/src/main.rs` の `submit_enable_ktls` は、`conn.ulp_name`、`conn.ktls_tx`、`conn.ktls_rx` の内部ポインタを io_uring の `SetSockOpt` に渡している。

- `connections` は `Slab<Connection>` であり、別の接続を `insert` すると内部 `Vec` の reallocate で `Connection` 自体が移動する
- `ktls_tx.as_ptr()` と `ktls_rx.as_ptr()` は `Connection` 内の `Option<ktls::CryptoInfo>` を指すため、移動後のポインタは無効になる
- SQPOLL で `SetSockOpt` の実行が遅れると、カーネルが移動後の古いポインタを読む use-after-free になり得る

あわせて `handle_setsockopt_complete` は `conn.ktls_pending_ops -= 1` を無条件に行っており、CQE の数が想定とずれた場合にアンダーフローする。

## 設計方針

- `ktls::CryptoInfo` を `Box` 化するなど、`Connection` の移動でポインタが変わらない配置にする
- 必要なら `Slab<Box<Connection>>` にして、`Connection` 自体をヒープ上で安定させる
- `ulp_name` も Vec のバッファ寿命が `SetSockOpt` 完了まで保証されることを明示する
- `ktls_pending_ops` は `checked_sub` または `saturating_sub` で扱い、想定外の CQE でアンダーフローしないようにする
- `submit_enable_ktls` が途中で失敗した場合に、`ktls_pending_ops` と送信済み SQ の整合性を回復する

## 完了条件

- `submit_enable_ktls` に渡すポインタが `Slab` の reallocate の影響を受けない
- `handle_setsockopt_complete` で `ktls_pending_ops` がアンダーフローしない
- `submit_enable_ktls` の失敗経路で接続状態が壊れない
- Linux 環境で kTLS 有効化のハンドシェイクから初期リクエスト処理までが動作する
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
