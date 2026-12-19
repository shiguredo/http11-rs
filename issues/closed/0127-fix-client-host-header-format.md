# http11_client の Host ヘッダーが IPv6 と非デフォルトポートで不正になるのを修正する

- Created: 2026-12-18
- Completed: 2026-12-19
- Branch: feature/fix-client-host-header-format
- Polished: 2026-12-18

## 目的

`examples/http11_client` は IPv6 リテラルの URL で角括弧を外したホストをそのまま `Host` ヘッダーに使い、非デフォルトポートも `Host` に含めないため、RFC 9112 Section 3.2 の `Host` 要件に反する。接続先ホストと `Host` ヘッダーを正しく組み立てる。

## 現状

`examples/http11_client/src/main.rs` は `parse_url` の戻り値 `host` をそのまま `Request::header("Host", &host)` に渡している。

- `parse_url` は TcpStream 接続用に IPv6 の角括弧を外すため、`https://[::1]/` では `Host: ::1` となり、`Host::parse` が失敗して `encode()` が `InvalidHostHeader` を返す
- `http://example.com:8080/` でも `Host: example.com` となり、ポート `8080` が欠落する

## 設計方針

- 接続用のホスト (角括弧なし) と `Host` ヘッダー用のホスト表記を分ける
- URL は 1 回だけパースし、接続用ホスト・ポート・path と `Host` ヘッダー値をまとめて返す
- IPv6 リテラルは `Host` ヘッダーで角括弧で囲む
- `Host` ヘッダーは target URI の authority (userinfo を除く) と同一にする
  - URL に明示されたポートはデフォルトポートでも省略せず、URL にポートがなければ省略する (RFC 9112 Section 3.2)
  - IPv6 / IPvFuture の IP-literal は角括弧を保持する
- 代表的な URL の組み立てを単体テストで確認する

## 完了条件

- `http://[::1]:8080/path` で `Host: [::1]:8080` が送られる
- `https://[::1]/` で `Host: [::1]` が送られる
- `http://example.com:8080/` で `Host: example.com:8080` が送られる
- `http://example.com/` で `Host: example.com` が送られる
- IPv6、IPvFuture、明示ポート、ポート省略の Host ヘッダーの単体テストが追加されている
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `parse_url` は URL を 1 回だけパースし、scheme、接続用の角括弧なしホスト、Host ヘッダー値、ポート、path を保持する `ParsedUrl` を返すようにした
- `Host` ヘッダー値は target URI の authority から userinfo とその `@` を除いた文字列をそのまま使用する。IPv6 / IPvFuture の角括弧、明示されたポート、空ポートの `:`、先頭ゼロ付きポートの表記を保持する
- `main.rs` と nginx の integration test 3 ファイルすべてで `ParsedUrl` の接続用ホストと Host ヘッダー値をそれぞれ使うようにした
- `examples/http11_client/src/url.rs` の単体テストに、IPv6 / IPvFuture、明示デフォルトポート、空ポート、先頭ゼロ付きポート、userinfo 除外、エンコーダー通過、エラー経路を追加した
- `CHANGES.md` の `## develop` の `### misc` に `[FIX]` エントリを追加した
