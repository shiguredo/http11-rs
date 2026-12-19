# 同一値の Content-Length を重複行で送信しない

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-duplicate-content-length
- Polished: {YYYY-MM-DD}

## 目的

エンコーダは同一値の Content-Length を複数行で生成できる。受信側が同一値の重複を許容するのは RFC 9112 Section 6.3 item 5 の例外だが、送信側は RFC 9110 Section 5.3 で同名フィールド行の重複生成を禁止されている。また Content-Length の値を誤って複数行にすると、下流の受信者によってフレーミング解釈が割れる原因になる。送信側で重複を拒否または 1 行に正規化する。

## 根拠

- RFC 9110 Section 5.3
  - "a sender MUST NOT generate multiple field lines with the same name in a message (whether in the headers or trailers) or append a field line when a field line of the same name already exists in the message,
    unless that field's definition allows multiple field line values to be recombined as a comma-separated list"
- RFC 9110 Section 8.6
  - "Content-Length = 1*DIGIT"
  - 同一値の comma-separated list を受理する例外は「受信者」が拒否または 1 つの値に置換してよいという規定であり、送信者が複数行を生成してよい根拠にはならない。
- RFC 9112 Section 6.3 item 5 は、受信した Content-Length 値が comma-separated list として解釈でき、すべての値が同一なら 1 つの値として処理してよいとしている。本ライブラリの受信側の同一値許容はこの要件に沿っている。

## 現状

- `src/encoder.rs` の `validate_content_length_headers` は、同じ値の Content-Length が複数ある場合に `Some(parsed)` をそのまま返す。
- `encode_request` / `encode_response` / `encode_request_headers` / `encode_response_headers` はヘッダー一覧をそのまま出力するため、次のコードが成功する。

```rust
let req = Request::new(Method::POST, "/")?
    .header("Host", "example.com")?
    .header("Content-Length", "5")?
    .header("Content-Length", "5")?
    .body(b"hello".to_vec());
encode_request(&req)?;
```

出力は `Content-Length: 5\r\nContent-Length: 5\r\n` の 2 行になる。

- `tests/test_encoder/main.rs` の `test_encode_request_duplicate_content_length_same_value` はこの挙動を成功として固定している。
- 値の異なる重複は `validate_content_length_headers` がエラーにするが、同一値は通る。

## 設計方針

- 送信側では、Content-Length ヘッダー行が 2 行以上ある場合にエラーにする。同じ値でも拒否する。
- あるいは `encode_*` の出力時に 1 行へ正規化する方法もあるが、利用者が意図せず重複を付けたケースを隠さないため、エラーにする方を優先する。
- 受信側の同一値許容は維持する。RFC 9112 Section 6.3 item 5 の受信者要件に沿っている。
- `encode_request` と `encode_response` の両方、および `encode_request_headers` / `encode_response_headers` の両方で同じ検証を行う。
- [0134-fix-304-content-length-validation.md](0134-fix-304-content-length-validation.md) の 304 応答の検証と整合させる。

## 完了条件

- 同一値の Content-Length を 2 行付けた Request / Response のエンコードがエラーになる
- 値の異なる重複のエラーは維持される
- Content-Length を受信するデコーダの同一値許容テストは維持される
- 既存の `test_encode_request_duplicate_content_length_same_value` の期待値を更新する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
