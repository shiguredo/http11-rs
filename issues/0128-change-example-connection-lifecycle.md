# examples の接続タスク回収と接続数上限を整備する

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/update-example-connection-lifecycle
- Polished: 2026-12-18

## 目的

`examples/http11_server` と `examples/http11_reverse_proxy` は接続ごとにタスクを `JoinSet` へ spawn するが、accept ループ中に完了タスクを回収していないため、長時間稼働でタスク管理情報が蓄積する。あわせて reverse proxy には接続数上限がない。examples の接続ライフサイクルを堅牢にする。

## 現状

- `examples/http11_server/src/main.rs` は TLS 用と HTTP 用の 2 つの accept ループを持ち、どちらも `tasks.spawn(...)` するが、`tasks.join_next()` は shutdown 時まで呼ばない
- `examples/http11_reverse_proxy/src/main.rs` も同様に、`tasks.join_next()` を shutdown 時まで呼ばない
- `examples/http11_server` には `MAX_CONNECTIONS` (1024) の `Semaphore` があり、`try_acquire_owned()` で permit を取得できなかった場合は接続を即座にドロップする
- `examples/http11_reverse_proxy` には downstream の同時接続数の上限がない

## 設計方針

- server の TLS 用・HTTP 用の両方の accept ループと reverse proxy の accept ループで、`tokio::select!` に完了タスクの回収ブランチを追加する。`JoinSet::join_next()` はセットが空のとき即座に `None` を返してビジーループするため、`if !tasks.is_empty()` のガードを付けて呼ぶ
- reverse proxy にも server と同じ方針で同時接続数の上限を追加する。上限値は server と同じ `MAX_CONNECTIONS = 1024` とし、accept 直後に `try_acquire_owned()` で permit を取得し、取得できなければログを出して接続を即座にドロップする (拒否)
- shutdown 時の既存の待機処理とタイムアウトは維持する

## 完了条件

- server の TLS 用・HTTP 用の両方の accept ループと reverse proxy の accept ループ中に完了タスクが回収され、長時間稼働で `JoinSet` に完了タスクが蓄積しない
- reverse proxy に同時接続数の上限 (1024) があり、上限超過時に接続を拒否する
- shutdown 時の graceful shutdown とタイムアウトの挙動が壊れない
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[UPDATE]` を追記する
