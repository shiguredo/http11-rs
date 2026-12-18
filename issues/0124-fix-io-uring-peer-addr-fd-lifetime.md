# io_uring サーバーの peer_addr 取得失敗時に fd を閉じないようにする

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-io-uring-peer-addr-fd-lifetime
- Polished: {YYYY-MM-DD}

## 目的

`examples/http11_server_io_uring` の `get_peer_addr` がエラー時に受け取った fd を閉じてしまうため、呼び出し側が閉じられた fd を使って接続を登録する可能性がある。fd の所有権を呼び出し側に残したまま peer address を取得する。

## 現状

`examples/http11_server_io_uring/src/main.rs` の `get_peer_addr` は `TcpStream::from_raw_fd(fd)` で `TcpStream` を作り、`let addr = stream.peer_addr()?;` の後に `std::mem::forget(stream)` で所有権を戻している。

しかし `peer_addr()` が `Err` を返した場合、`?` で早期 return するため `stream` が Drop され、元の fd が閉じられる。呼び出し側は `get_peer_addr(client_fd).unwrap_or_else(...)` でエラーを無視して同じ `client_fd` を `Connection` に登録するため、閉じた fd に対する読み取りや fd 再利用との競合が起こり得る。

## 設計方針

- `from_raw_fd` の直後に `ManuallyDrop` を使うか、エラー経路でも `std::mem::forget(stream)` を実行する
- `peer_addr()` の結果に関係なく fd の所有権を呼び出し側に戻す
- `peer_addr()` が失敗した場合のフォールバックの扱いを明示する

## 完了条件

- `get_peer_addr` がエラーを返しても fd が閉じられない
- `get_peer_addr` の成功時・失敗時のどちらでも fd の所有権が `Connection` に残る
- 失敗経路の単体テストまたはソケットを使った確認手順が追加されている
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
