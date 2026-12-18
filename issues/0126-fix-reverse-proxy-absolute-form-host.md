# reverse proxy が absolute-form のリクエストを上流へ転送できるようにする

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-reverse-proxy-absolute-form-host
- Polished: {YYYY-MM-DD}

## 目的

`examples/http11_reverse_proxy` はクライアントの `Host` ヘッダーを upstream のホストへ差し替えるが、absolute-form のリクエストでは request-target の authority と `Host` が一致しなくなり、`encode_request` の `HostAuthorityMismatch` で失敗する。absolute-form のリクエストも正しく上流へ転送できるようにする。

## 現状

`examples/http11_reverse_proxy/src/main.rs` の `handle_client` は次の処理を行う。

1. `req_head.into_parts()` で受け取った `uri` をそのまま `Request::new(method, uri)?` に渡す
2. 元の `Host` ヘッダーを削除し、upstream 用の `Host` ヘッダーを追加する
3. `upstream_request.encode()` を呼ぶ

クライアントが `GET http://example.com/path HTTP/1.1` のような absolute-form を送ると、request-target の authority は `example.com` のまま、`Host` は upstream のホストになるため、`encoder` の `validate_host_header` が `HostAuthorityMismatch` を返す。

## 設計方針

- upstream へ送るリクエストの request-target を origin-form に変換する
  - `Uri::parse` で URI をパースし、`origin_form()` を得る
  - origin-form の入力は従来どおりそのまま扱う
- `Host` ヘッダーは upstream のホストで統一する
- 変換できない不正な URI は従来どおりエラーにする

## 完了条件

- absolute-form のリクエストを送っても `encode_request` が `HostAuthorityMismatch` を返さず上流へ転送される
- origin-form のリクエストは従来どおり動作する
- upstream の `Host` ヘッダーは引き続き upstream のホストになる
- absolute-form と origin-form のテストが追加されている
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
