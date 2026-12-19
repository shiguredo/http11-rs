# reverse proxy が absolute-form のリクエストを上流へ転送できるようにする

- Created: 2026-12-18
- Completed: 2026-12-19
- Branch: feature/fix-reverse-proxy-absolute-form-host
- Polished: 2026-12-18

## 目的

`examples/http11_reverse_proxy` はクライアントの `Host` ヘッダーを upstream のホストへ差し替えるが、absolute-form のリクエストでは request-target の authority と `Host` が一致しなくなり、`encode_request` の `HostAuthorityMismatch` で失敗する。absolute-form のリクエストも正しく上流へ転送できるようにする。

## 現状

`examples/http11_reverse_proxy/src/main.rs` の `handle_client` は次の処理を行う。

1. `req_head.into_parts()` で受け取った `uri` をそのまま `Request::new(method, uri)?` に渡す
2. 元の `Host` ヘッダーを削除し、upstream 用の `Host` ヘッダーを追加する
3. `upstream_request.encode()` を呼ぶ

クライアントが `GET http://example.com/path HTTP/1.1` のような absolute-form を送ると、request-target の authority は `example.com` のまま、`Host` は upstream のホストになるため、`encoder` の `validate_host_header` が `HostAuthorityMismatch` を返す。

## 設計方針

- upstream へ送るリクエストの request-target のうち、http/https の absolute-form を origin-form に変換する
  - クライアントの request-target が absolute-form の場合、`Uri::parse` でパースし、`scheme()` が `http` または `https` (case-insensitive) であることを確認してから `origin_form()` を得る
  - OPTIONS の absolute-form で path が空かつ query がない場合は `*` に変換する (RFC 9112 Section 3.2.4)
  - origin-form (先頭が `/`) と asterisk-form (`*`) の入力は従来どおりそのまま扱う
  - http/https 以外のスキームや authority を持たない absolute-form は変換対象外とし、従来どおりの挙動にする
- `Host` ヘッダーは upstream のホストで統一する
- 変換できない不正な URI は従来どおりエラーにする

## 完了条件

- http/https の absolute-form のリクエストを送っても `encode_request` が `HostAuthorityMismatch` を返さず上流へ転送される
- origin-form のリクエストは従来どおり動作する
- upstream の `Host` ヘッダーは引き続き upstream のホストになる
- `examples/http11_reverse_proxy/src/main.rs` の単体テストに、absolute-form から origin-form へ変換するケース、OPTIONS の absolute-form から `*` へ変換するケース、origin-form をそのまま維持するケースを追加する
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `handle_client` で `req_head.into_parts()` の `uri` を `upstream_request_target` で変換してから `Request::new` に渡すようにした。http/https の absolute-form は origin-form に、OPTIONS で path が空かつ query がない absolute-form は `*` に変換する。origin-form、asterisk-form、非 http/https、authority なし、fragment 付き、parse 不能な入力は変更しない
- 変換後の request-target と upstream の Host で `HostAuthorityMismatch` にならないよう、`src/encoder.rs` の request-target 形式判定を decoder と同じ順序に修正し、authority を持たない absolute-form の Host 検証を `Uri::parse` の authority に基づくよう修正した。scheme を持たない `://` 付き target は拒否し、userinfo のみの authority では Host を空に限定する
- `examples/http11_reverse_proxy/src/main.rs` に absolute-form / OPTIONS / origin-form / unsupported form の単体テストと、`tests/upgrade_tunnel.rs` に実 proxy を通した absolute-form 転送と Host 差し替えの結合テストを追加した。encoder の回帰テストも追加した
- `CHANGES.md` の `## develop` の `### misc` に reverse proxy の `[FIX]`、トップレベルに encoder の `[FIX]` を追記した
