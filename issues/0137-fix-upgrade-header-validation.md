# 101 / 426 の Upgrade ヘッダー必須と Connection: upgrade を検証する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-upgrade-header-validation
- Polished: {YYYY-MM-DD}

## 目的

エンコーダは 101 Switching Protocols と 426 Upgrade Required の応答に Upgrade ヘッダーが必須であることを検証していない。また、Upgrade ヘッダーを送る場合は Connection ヘッダーに `upgrade` オプションを含めることが RFC 9110 Section 7.8 で MUST とされているが、これも検証していない。プロトコル切り替えの応答とリクエストを仕様に合わせて検証する。

## 根拠

- RFC 9110 Section 7.8
  - "A server that sends a 101 (Switching Protocols) response MUST send an Upgrade header field to indicate the new protocol(s) to which the connection is being switched"
  - "A server MUST NOT switch to a protocol that was not indicated by the client in the corresponding request's Upgrade header field."
  - "A server that sends a 426 (Upgrade Required) response MUST send an Upgrade header field to indicate the acceptable protocols, in order of descending preference."
  - "A sender of Upgrade MUST also send an "Upgrade" connection option in the Connection header field (Section 7.6.1) to inform intermediaries not to forward this field."
  - "A server that receives an Upgrade header field in an HTTP/1.0 request MUST ignore that Upgrade field."
- RFC 9112 Section 6.3 item 1 は 101 応答をボディなしとして扱う。101 の後のデータは新しいプロトコルのデータであり、HTTP メッセージではない。

## 現状

- `src/encoder.rs` の `encode_response` と `encode_response_headers` は、101 や 426 のステータスコードに対して Upgrade ヘッダーの有無を検証しない。
- `src/encoder.rs` の `encode_request` / `encode_request_headers` は、Upgrade ヘッダーがあっても Connection ヘッダーに `upgrade` が含まれているかを検証しない。
- 次のコードが成功する。

```rust
let res = Response::new(101, "Switching Protocols")?;
encode_response(&res)?;

let res = Response::with_status(StatusCode::UPGRADE_REQUIRED);
encode_response(&res)?;

let req = Request::new(Method::GET, "/")?
    .header("Host", "example.com")?
    .header("Upgrade", "websocket")?;
encode_request(&req)?;
```

- `src/upgrade.rs` の `Upgrade` パーサーはヘッダー値の構文を検証するが、ステータスコードや Connection ヘッダーとの関係は検証しない。
- `tests/test_encoder/main.rs` には 101 と 426 の Upgrade 必須、Upgrade と Connection の関係を検証するテストがない。
- 101 の後のプロトコル移行状態をライブラリのデコーダーが表現するかは [0147-change-101-switching-protocols-state.md](0147-change-101-switching-protocols-state.md) で扱う。

## 設計方針

- 101 と 426 のレスポンスエンコード時に Upgrade ヘッダーが存在することを検証する。存在しない場合はエンコードを拒否する。
- Upgrade ヘッダーが存在するリクエストとレスポンスでは、Connection ヘッダーのトークン列に `upgrade` が含まれることを検証する。Connection は複数行の可能性があるため、すべての Connection ヘッダーをカンマ区切りのトークンとして解析する。
- Upgrade のヘッダー値は既存の `Upgrade::parse` で検証する。空の値や protocol が 1 つもない値は拒否する。
- 101 の応答でクライアントが提示していないプロトコルへ切り替えることの検証は、リクエストとレスポンスの対応が必要になるため、このライブラリの単体 API では扱わない。呼び出し側の責務としてドキュメントに記載する。
- HTTP/1.0 リクエストの Upgrade ヘッダーをサーバーが無視する要件は、例の `is_upgrade_request` が既に version を確認している。ライブラリのエンコーダで Upgrade を生成する際の version 制限は、別途必要性を判断する。

## 完了条件

- 101 応答に Upgrade ヘッダーがない場合にエンコードがエラーになる
- 426 応答に Upgrade ヘッダーがない場合にエンコードがエラーになる
- Upgrade ヘッダーがあり Connection: upgrade がないリクエストとレスポンスのエンコードがエラーになる
- Connection: upgrade があり Upgrade ヘッダーがある既存の利用は成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
