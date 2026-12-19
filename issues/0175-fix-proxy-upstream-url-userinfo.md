# reverse proxy が upstream URL の userinfo を無視してログに漏らすのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-proxy-upstream-url-userinfo
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` の `parse_upstream_url` は `Uri::parse` が保持する userinfo を特に検証せず、host と port だけを取り出して接続する。一方 `serve_proxy` は `config.upstream_url` をそのまま info ログに出力するため、URL に認証情報が含まれていると実際には認証に使われないままログに漏れる。userinfo を拒否または安全に扱い、ログから認証情報を除く。

## 根拠

- RFC 9110 Section 4.2.4 は http / https URI の userinfo を非推奨とし、認証情報の扱いをアプリケーションに委ねている。
- `parse_upstream_url` のドキュメントは受理形式を `http://host[:port][/path][?query]` としており、userinfo を使った上流認証を提供する契約になっていない。
- 認証情報を含む URL をそのままログに出すことは CWE-532 (Insertion of Sensitive Information into Log File) に該当する。

## 現状

- `tokio-http11/src/proxy.rs` の `parse_upstream_url` は `uri.host()` と `uri.port()` だけを取り出し、`uri.userinfo()` 相当の情報を無視する。
- `serve_proxy` は `info!(addr = %addr, upstream = %config.upstream_url, ...)` で入力をそのままログ出力する。
- `parse_upstream_url` のエラーメッセージも `{url}` をそのまま含めるため、不正な URL のエラーログからも userinfo が漏れ得る。
- 例として `http://user:password@example.com` を設定すると、`user:password` は接続に使われず、そのままログに出力される。

## 設計方針

- `parse_upstream_url` で userinfo を拒否し、上流 URL は host と port だけの形式に限定する。将来上流認証をサポートする場合は専用の設定項目を設け、URL へ埋め込まない。
- ログには正規化した scheme / host / port のみを出力し、元の URL 全体を出力しない。
- エラーメッセージに URL を含める場合も userinfo を除去または伏せた表現にする。
- 既存の `http://host:port/path`、IPv6 リテラル、空ポートの挙動は維持する。

## 完了条件

- `http://user:password@example.com` を upstream URL に指定するとエラーになる、または安全に扱われる
- `serve_proxy` の起動ログに認証情報が含まれない
- URL のパースエラーにも userinfo が含まれない
- IPv6 と通常の host:port の既存テストが成功する
- userinfo を含む upstream URL の単体テストとログの確認テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
