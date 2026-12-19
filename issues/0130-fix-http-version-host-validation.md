# HTTP-version 検証の緩さで Host 必須をすり抜けるのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-http-version-host-validation
- Polished: {YYYY-MM-DD}

## 目的

HTTP-version の検証が `token "/" DIGIT+ "." DIGIT+` と広く、`http/1.1` や `HTTP/1.10` を受理する。
さらに Host 必須の判定は `"HTTP/1.1"` との完全一致だけで行っているため、`http/1.1` や `HTTP/1.10` のリクエストは Host ヘッダーなしで通る。
RFC 9112 Section 2.3 は HTTP-version を case-sensitive と定め、Section 3.2 は HTTP/1.1 リクエストに Host を要求している。
HTTP と RTSP の version 検証を分離し、HTTP の必須要件がすり抜けないようにする。

## 根拠

- RFC 9112 Section 2.3
  - "HTTP-version is case-sensitive."
  - "HTTP-version = HTTP-name "/" DIGIT "." DIGIT"
  - "HTTP-name = %s"HTTP""
- RFC 9112 Section 3.2
  - "A server MUST respond with a 400 (Bad Request) status code to any HTTP/1.1 request message that lacks a Host header field and to any request message that contains more than one Host header field line or a Host header field with an invalid field value."
- RFC 9110 Section 2.5
  - "A recipient that receives a message with a major version number that it implements and a minor version number higher than what it implements SHOULD process the message as if it were in the highest minor version within that major version to which the recipient is conformant."
- CODEBASE.md は RTSP/1.0 と RTSP/2.0 の利用を求めている。RTSP の version を受理すること自体は意図的な拡張であるが、HTTP の version を同じ緩さで扱うことで HTTP の MUST 要件が抜けるのは避ける必要がある。

## 現状

- `src/validate.rs` の `is_valid_protocol_version` は `token "/" DIGIT+ "." DIGIT+` を受理する。`http/1.1`、`HTTP/1.10`、`HTTP/2.0`、`RTSP/1.0`、`FOO/1.1` がすべて通る。
- `src/decoder/request.rs` の `RequestDecoder::decode_headers` は Host 必須判定を `version == "HTTP/1.1"` の完全一致で行う。`http/1.1` や `HTTP/1.10` で Host を省略したリクエストが受理される。
- `src/decoder/request.rs` の `determine_body_kind` と `src/decoder/response.rs` の `determine_body_kind` も `"HTTP/1.1"` 完全一致で Transfer-Encoding の有無を判定する。`HTTP/1.10` は HTTP/1.1 として扱われず、TE の扱いも HTTP/1.1 と変わってしまう。
- `src/request.rs` の `Request::with_version` と `src/response.rs` の `Response::with_version` も同じ緩い検証を通る。
- 再現:

```text
GET / http/1.1\r\n\r\n
GET / HTTP/1.10\r\n\r\n
```

両方とも `RequestDecoder::decode_headers` が成功する。Host ヘッダーは不要とされている。

## 設計方針

- HTTP 用の version 検証と RTSP 用の version 検証を分ける。RTSP の受理範囲は既存のまま維持する。
- HTTP 用の version 検証では `%s"HTTP" "/" DIGIT "." DIGIT` を要求し、大文字小文字の違いや複数桁の数字を拒否する。
- HTTP/1.1 の Host 必須判定は、完全一致ではなく「HTTP の 1.1 として扱うメッセージか」で判定する。HTTP/1.1 以外の HTTP の version を受理する場合は、どの version を HTTP/1.1 として扱うかを明示する。
- ただし将来の HTTP/1.2 を HTTP/1.1 として扱うかは別途決定する。少なくとも `http/1.1` と `HTTP/1.10` を HTTP/1.1 の必須要件の抜け道にしない。
- `Request::with_version` / `Response::with_version` でも同じ HTTP 用検証を使う。RTSP 用の構築経路を残す方法は API の一貫性を考慮して決める。
- 既存テスト `tests/test_request.rs` の `HTTP/2.0` / `RTSP/1.0` 受理テストと `pbt/tests/prop_decoder/request.rs` の version 生成テストを、意図した受理範囲に合わせて整理する。

## 完了条件

- `GET / http/1.1\r\n\r\n` と `GET / HTTP/1.10\r\n\r\n` がエラーになる
- `GET / HTTP/1.1\r\n\r\n` (Host なし) がエラーになる
- `GET / HTTP/1.0\r\n\r\n` (Host なし) は引き続き受理される
- RTSP/1.0 と RTSP/2.0 の既存の受理挙動が壊れない
- `RequestDecoder` / `ResponseDecoder` / `Request::with_version` / `Response::with_version` の version 検証テストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
