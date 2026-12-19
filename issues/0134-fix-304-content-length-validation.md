# 304 応答の Content-Length 検証をスキップしない

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-304-content-length-validation
- Polished: {YYYY-MM-DD}

## 目的

304 応答のエンコード時に Content-Length の ABNF 検証と重複値の検証をスキップしているため、`Content-Length: abc` や値の異なる重複 Content-Length を送信できる。RFC 9110 Section 8.6 は Content-Length を `1*DIGIT` と定め、不正な値や重複した値を転送してはならないとしている。304 でも Content-Length の構文検証は行う。

## 根拠

- RFC 9110 Section 8.6
  - "Content-Length = 1*DIGIT"
  - "A server MAY send a Content-Length header field in a 304 (Not Modified) response to a conditional GET request (Section 15.4.5);
    a server MUST NOT send Content-Length in such a response unless its field value equals the decimal number of octets that would have been sent in the content of a 200 (OK) response to the same request."
  - "a sender MUST NOT forward a message with a Content-Length header field value that does not match the ABNF above"
- RFC 9110 Section 5.3 は送信者が同名フィールド行を重複生成しないことを求める。
- 304 はメッセージボディを持たないが、Content-Length は仮想的な 200 応答の表現長として送信できる。したがって「ボディがないから Content-Length を検証しない」という扱いは RFC の意図に合わない。

## 現状

- `src/encoder.rs` の `encode_response` と `encode_response_headers` は、`validate_content_length_headers` の呼び出し全体を `response_status_has_body(response.status_code())` でガードしている。
- `response_status_has_body` は 304 で false を返す。このため 304 では Content-Length の ABNF 検証も重複値の検証も実行されない。
- 次のコードが成功する。

```rust
let res = Response::with_status(StatusCode::NOT_MODIFIED)
    .header("Content-Length", "abc")?;
encode_response(&res)?;
```

同じ値でない複数の Content-Length を付けた 304 も成功する。

```rust
let res = Response::with_status(StatusCode::NOT_MODIFIED)
    .header("Content-Length", "5")?
    .header("Content-Length", "10")?;
encode_response(&res)?;
```

- `tests/test_encoder/main.rs` の `test_encode_response_304_content_length_representation_size_ok` は正しい値の Content-Length を 304 に付けられることだけを検証している。不正な値と重複行のテストはない。
- なお、304 の Content-Length が仮想的な 200 応答の長さと一致するかは、このライブラリの情報だけでは検証できない。構文と重複値の検証に限定する。

## 設計方針

- `encode_response` と `encode_response_headers` で、304 を含むすべてのレスポンスに対して Content-Length の ABNF 検証と重複値の検証を行う。
- ボディ長と Content-Length の一致検証は、HEAD 応答の `omit_body` や 304 のように表現長を示すケースでは従来どおり行わない。
- 1xx / 204 の Content-Length 禁止、205 の Content-Length 0 限定、Transfer-Encoding との競合禁止は既存の検証を維持する。
- [0133-fix-http10-transfer-encoding.md](0133-fix-http10-transfer-encoding.md) と [0135-fix-duplicate-content-length.md](0135-fix-duplicate-content-length.md) の判定と整合させる。

## 完了条件

- 304 に `Content-Length: abc` を付けてエンコードするとエラーになる
- 304 に値の異なる Content-Length を 2 つ付けてエンコードするとエラーになる
- 304 に正しい Content-Length を付ける既存テストは成功する
- `encode_response` と `encode_response_headers` の両方で検証される
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
