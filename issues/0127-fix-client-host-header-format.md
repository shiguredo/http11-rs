# http11_client の Host ヘッダーが IPv6 と非デフォルトポートで不正になるのを修正する

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-client-host-header-format
- Polished: {YYYY-MM-DD}

## 目的

`examples/http11_client` は IPv6 リテラルの URL で角括弧を外したホストをそのまま `Host` ヘッダーに使い、非デフォルトポートも `Host` に含めないため、RFC 9112 Section 3.2 の `Host` 要件に反する。接続先ホストと `Host` ヘッダーを正しく組み立てる。

## 現状

`examples/http11_client/src/main.rs` は `parse_url` の戻り値 `host` をそのまま `Request::header("Host", &host)` に渡している。

- `parse_url` は TcpStream 接続用に IPv6 の角括弧を外すため、`https://[::1]/` では `Host: ::1` となり、`Host::parse` が失敗して `encode()` が `InvalidHostHeader` を返す
- `http://example.com:8080/` でも `Host: example.com` となり、ポート `8080` が欠落する

## 設計方針

- 接続用のホスト (角括弧なし) と `Host` ヘッダー用のホスト表記を分ける
- IPv6 リテラルは `Host` ヘッダーで角括弧で囲む
- 非デフォルトポートの場合は `:port` を付与する。デフォルトポートは省略する
- 代表的な URL の組み立てを単体テストで確認する

## 完了条件

- `http://[::1]:8080/path` で `Host: [::1]:8080` が送られる
- `https://[::1]/` で `Host: [::1]` が送られる
- `http://example.com:8080/` で `Host: example.com:8080` が送られる
- `http://example.com/` で `Host: example.com` が送られる
- IPv6 と非デフォルトポートの単体テストが追加されている
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
