# examples の接続タスク回収と接続数上限を整備する

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/change-example-connection-lifecycle
- Polished: {YYYY-MM-DD}

## 目的

`examples/http11_server` と `examples/http11_reverse_proxy` は接続ごとにタスクを `JoinSet` へ spawn するが、accept ループ中に完了タスクを回収していないため、長時間稼働でタスク管理情報が蓄積する。あわせて reverse proxy には接続数上限がない。examples の接続ライフサイクルを堅牢にする。

## 現状

- `examples/http11_server/src/main.rs` は accept ループで `tasks.spawn(...)` するが、`tasks.join_next()` は shutdown 時まで呼ばない
- `examples/http11_reverse_proxy/src/main.rs` も同様に、`tasks.join_next()` を shutdown 時まで呼ばない
- `examples/http11_server` には `MAX_CONNECTIONS` の `Semaphore` があるが、`examples/http11_reverse_proxy` には同時接続数の上限がない

## 設計方針

- accept ループの `tokio::select!` に完了タスクの回収を追加するか、完了タスクを逐次回収する仕組みに置き換える
- reverse proxy にも server と同じ方針で同時接続数の上限を追加する
- shutdown 時の既存の待機処理とタイムアウトは維持する

## 完了条件

- accept ループ中に完了タスクが回収され、長時間稼働で `JoinSet` に完了タスクが蓄積しない
- reverse proxy に同時接続数の上限があり、上限超過時に接続を拒否または待機する
- shutdown 時の graceful shutdown とタイムアウトの挙動が壊れない
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` を追記する
