# content のないリクエストで Expect: 100-continue を拒否する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-expect-100-continue-without-content
- Polished: {YYYY-MM-DD}

## 目的

エンコーダーは content のないリクエストに `Expect: 100-continue` を付けることを許している。RFC 9110 Section 10.1.1 は、client が content を含まないリクエストに 100-continue expectation を生成してはならない (MUST NOT) と定めている。リクエストのボディの有無と Expect の対応を検証する。

## 根拠

- RFC 9110 Section 10.1.1
  - "Expect = #expectation"
  - "The Expect field value is case-insensitive."
  - "The only expectation defined by this specification is "100-continue" (with no defined parameters)."
  - "A client MUST NOT generate a 100-continue expectation in a request that does not include content."
  - "A server that receives a 100-continue expectation in an HTTP/1.0 request MUST ignore that expectation."
- RFC 9112 Section 6 は、リクエストのメッセージボディの有無が Content-Length または Transfer-Encoding で示されるとしている。content がないリクエストは、これらのヘッダーがないか、Content-Length: 0 でボディが空のリクエストである。

## 現状

- `src/encoder.rs` の `validate_request_fields` と `encode_request` / `encode_request_headers` は、Expect ヘッダーの意味論を検証していない。
- `src/expect.rs` の `Expect::parse` は `has_100_continue()` を提供するが、リクエストのボディの有無との関係は検証しない。
- 次のコードが成功する。

```rust
let req = Request::new(Method::POST, "/")?
    .header("Host", "example.com")?
    .header("Expect", "100-continue")?;
encode_request(&req)?;
```

このリクエストには Content-Length も Transfer-Encoding もボディもない。

- `tests/test_encoder/main.rs` に Expect とボディの関係を検証するテストはない。
- 受信側の 100 Continue 送信、HTTP/1.0 の Expect 無視、417 応答、待機時間の制御はアプリケーションの責務であり、この issue の対象外とする。

## 設計方針

- エンコーダでリクエストの `Expect` ヘッダーを解析し、100-continue expectation が含まれる場合は content があることを検証する。
- content があると判定する条件は、ボディが `Some` であるか、Content-Length が 0 以外であるか、Transfer-Encoding が chunked であることとする。Content-Length: 0 かつボディなしは content なしとして扱う。
- 100-continue を含まない Expect は、この issue では拒否しない。未知の expectation はサーバーが 417 を返す MAY の対象であり、送信側の MUST NOT ではない。
- `Expect` のパースは既存の `Expect::parse` を使い、ヘッダー値の複数 expectation や大文字小文字を考慮する。
- 受信側の Expect 処理は変更しない。

## 完了条件

- ボディも Content-Length も Transfer-Encoding もないリクエストに `Expect: 100-continue` を付けるとエラーになる
- Content-Length: 0 のリクエストに `Expect: 100-continue` を付けるとエラーになる
- ボディがあるリクエスト、または Transfer-Encoding: chunked のリクエストでは `Expect: 100-continue` を付けられる
- `Expect: 100-continue, foo` のような複数 expectation でも 100-continue の検出が正しく行われる
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
