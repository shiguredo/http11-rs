# 送信側フィールド値の前後 OWS を正規化する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-header-value-ows-normalization
- Polished: {YYYY-MM-DD}

## 目的

`Request` / `Response` のヘッダー追加 API は、フィールド値の前後の OWS (SP / HTAB) を除去せずに保存し、エンコーダは `name: value` の形でそのまま出力する。一方、デコーダーはフィールド値の前後 OWS を除去して保持する。このため送信と受信で値が変わり、Host ヘッダーに前後空白があると absolute-form の authority 比較が誤って不一致になる。RFC 9110 Section 5.5 はフィールド値に前後の空白を含めないと定めているため、送信側で正規化する。

## 根拠

- RFC 9110 Section 5.5
  - "field-value = *field-content"
  - "A field value does not include leading or trailing whitespace. When a specific version of HTTP allows such whitespace to appear in a message, a field parsing implementation MUST exclude such whitespace prior to evaluating the field value."
- RFC 9112 Section 5.1
  - "A field line value might be preceded and/or followed by optional whitespace (OWS); a single SP preceding the field line value is preferred for consistent readability by humans.
    The field line value does not include that leading or trailing whitespace: OWS occurring before the first non-whitespace octet of the field line value, or after the last non-whitespace octet of the field line value, is excluded by parsers when extracting the field line value from a field line."
- RFC 9112 Section 3.2 は Host のフィールド値が target URI の authority と同一であることを MUST としている。

## 現状

- `src/request.rs` の `Request::add_header` と `src/response.rs` の `Response::add_header` は `is_valid_field_value` だけを検証し、`trim_ows` を呼ばずに値を保存する。
- `src/encoder.rs` の `encode_request` / `encode_response` は保存された値をそのまま `name: value` として出力する。
- `src/decoder/body.rs` の `parse_header_line` は `trim_ows` で前後 OWS を除去して保持する。
- 次のコードが成功する。

```rust
let req = Request::new(Method::GET, "http://example.com/")?
    .header("Host", " example.com ")?;
```

`src/encoder.rs` の `validate_host_header` は `Host` の値を trim せずに absolute-form の authority と比較するため、この構築は `HostAuthorityMismatch` になる。Host 値が `\texample.com\t` でも同じである。

- 任意のヘッダーで値の前後に空白を付けると、出力は `X-A:` の後に空白 2 つと `value` と空白 1 つが続く形になり、受信側の `get_header("X-A")` は `"value"` を返す。送信時と受信時で値が一致しない。
- `tests/test_request.rs` と `tests/test_encoder/main.rs` の既存テストは、OWS を trim しないことを暫定挙動として固定している。
- `src/decoder/head.rs` の `RequestHead::add_header` / `ResponseHead::add_header` も同じ検証のみを行っている。

## 設計方針

- ヘッダー値を保存する前に `trim_ows` で前後の OWS を除去する。あるいは前後 OWS を含む値をエラーにする。どちらにするかを決める。
- `trim_ows` は SP と HTAB だけを除去し、Unicode 空白を除去しない既存の方針を維持する。
- `Request` / `Response` だけでなく `RequestHead` / `ResponseHead` のヘッダー追加 API も同じ正規化に揃える。
- Host の空値は許可する。OWS だけの Host 値は trim 後に空になり、既存の空 Host の扱いと整合する。
- Content-Length や Transfer-Encoding など独自のパーサーを持つヘッダーにも、正規化後の値が渡ることを確認する。
- `tests/test_request.rs` と `tests/test_encoder/main.rs` の暫定挙動のテストを更新する。

## 完了条件

- `Request` / `Response` / `RequestHead` / `ResponseHead` の header 追加 API で、前後 OWS が除去されるかエラーになる
- Host の値の前後に空白を付けた場合も absolute-form の組み合わせが正しく受理される
- 任意のヘッダー値の round-trip で送信側と受信側の値が一致する
- Unicode 空白を OWS として扱わない既存テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
