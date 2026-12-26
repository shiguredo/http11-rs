# HTTP-version 検証の緩さで Host 必須をすり抜けるのを修正する

- Created: 2026-12-19
- Completed: 2026-12-27
- Branch: feature/fix-http-version-host-validation
- Polished: 2026-12-27

## 目的

HTTP-version の検証が `token "/" DIGIT+ "." DIGIT+` と広く、`http/1.1` や `HTTP/1.10` を受理する。
さらに Host 必須の判定は `version == "HTTP/1.1"` の完全一致だけで行っているため、`http/1.1` や `HTTP/1.10` のリクエストは Host ヘッダーなしで受理される。
RFC 9112 Section 2.3 は HTTP-version を case-sensitive と定め、Section 3.2 は HTTP/1.1 リクエストに Host を要求している。
HTTP の version 検証を厳格化し、不正な HTTP-version が Host 必須判定をすり抜けないようにする。
RTSP と独自プロトコルの version 受理は既存のまま維持する。

## 根拠

- RFC 9112 Section 2.3
  - "HTTP-version is case-sensitive."
  - "HTTP-version = HTTP-name "/" DIGIT "." DIGIT"
  - "HTTP-name = %s"HTTP""
- RFC 9112 Section 3.2
  - "A server MUST respond with a 400 (Bad Request) status code to any HTTP/1.1 request message that lacks a Host header field and to any request message that contains more than one Host header field line or a Host header field with an invalid field value."
- RFC 9110 Section 6.2 (Control Data)
  - "A recipient that receives a message with a major version number that it implements and a minor version number higher than what it implements SHOULD process the message as if it were in the highest minor version within that major version to which the recipient is conformant."
- RFC 7826 Section 20.2.2
  - `RTSP-Version = "RTSP/" 1*DIGIT "." 1*DIGIT`
- CODEBASE.md は RTSP/1.0 と RTSP/2.0 の利用を求めている。HTTP と RTSP で version 検証を分けるが、RTSP と独自プロトコルの受理範囲は既存のまま維持する (issues/closed/0046-fix-transfer-encoding-only-http11.md の方針)。
- issues/closed/0040-fix-is-keep-alive-http11-exact-match.md と issues/closed/0046-fix-transfer-encoding-only-http11.md は、HTTP/1.1 完全一致を version 判定の基本方針とし、HTTP/1.2 以降の扱いを将来の判断としている。

## 現状

- `src/validate.rs` の `is_valid_protocol_version` は `token "/" DIGIT+ "." DIGIT+` を受理する。`http/1.1`、`Http/1.1`、`HTTP/1.10`、`HTTP/2.0`、`RTSP/1.0`、`FOO/1.1` がすべて通る。
- `src/decoder/request.rs` の `RequestDecoder::decode_headers` は start-line の version 検証に `is_valid_protocol_version` を使い、Host 必須判定を `version == "HTTP/1.1"` の完全一致で行う。このため `http/1.1` や `HTTP/1.10` で Host を省略したリクエストが受理される。
- `src/decoder/response.rs` の `ResponseDecoder::decode_headers` も status-line の version 検証に同じ `is_valid_protocol_version` を使う。
- `src/decoder/request.rs` の `RequestDecoder::determine_body_kind` と `src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` は Transfer-Encoding の version 判定を `version != "HTTP/1.1"` の完全一致で行う。`HTTP/1.10` は start-line 検証を通った後に TE の version 判定で拒否される。
- `Request::with_version`、`Response::with_version`、`RequestHead::with_version`、`ResponseHead::with_version` も同じ緩い検証を通る。再構築経路として `RequestHead::from_validated_parts`、`ResponseHead::from_validated_parts`、`Request::from_raw_parts`、`Response::from_raw_parts` の debug_assert も同じ関数を使う。
- `src/encoder.rs` の `is_valid_version_for_encode` は VCHAR のみを検証し、`validate_host_header` は Host 必須判定を `request.version() == "HTTP/1.1"` の完全一致で行う。
- `tokio-http11/src/server.rs` と `tokio-http11/src/client/transport.rs` は decode 済みの version を `Request::with_version` / `Response::with_version` に渡して再構築する。
- `tests/test_request.rs` の `test_request_with_version_accepts_http_versions` は `HTTP/2.0` と `HTTP/0.9` を受理する前提であり、小文字や複数桁の HTTP-version を拒否するテストはない。
- `tests/test_decoder/decode_body.rs` の `lower_case_http11_request_with_transfer_encoding_should_fail` は `http/1.1` が start-line 検証で拒否される前提のコメントを持つが、現状は start-line を通過して TE の version 判定で拒否している。
- 再現:

```text
GET / http/1.1\r\n\r\n
GET / HTTP/1.10\r\n\r\n
```

両方とも `RequestDecoder::decode_headers` が成功する。Host ヘッダーは不要とされている。

## 設計方針

### HTTP-version 検証

- `src/validate.rs` に HTTP 専用の `is_valid_http_version` を追加し、RFC 9112 Section 2.3 の `HTTP-version = %s"HTTP" "/" DIGIT "." DIGIT` に完全一致する場合だけ受理する。HTTP は case-sensitive で、major / minor はそれぞれ 1 桁の ASCII 数字に限る。
- `is_valid_protocol_version` はバージョン文字列の `/` より前のプロトコル名で振り分ける。
  - プロトコル名が ASCII case-insensitive で `HTTP` と一致する場合は `is_valid_http_version` を使う。これにより `http/1.1`、`Http/1.1`、`HTTP/1.10`、`HTTP/01.1`、`HTTP/1.01` は拒否される。
  - `HTTP` 以外のプロトコル名 (RTSP/1.0、RTSP/2.0、独自プロトコル `FOO/1.1` 等) は既存の `token "/" DIGIT+ "." DIGIT+` 検証を維持し、受理範囲を変えない。
- decoder の start-line 検証と、`Request` / `Response` / `RequestHead` / `ResponseHead` の `with_version` は共通の `is_valid_protocol_version` を使い続ける。decoder の受理範囲と構築 API の受理範囲を一致させ、新たな構築 API は追加しない。RTSP の構築経路も既存の `with_version` を使い続ける。
- `RequestHead::from_validated_parts`、`ResponseHead::from_validated_parts`、`Request::from_raw_parts`、`Response::from_raw_parts` の debug_assert も同じ関数を使う。
- `src/encoder.rs` の `is_valid_version_for_encode` を削除し、`validate_request_fields` と `validate_response_fields` の version 検証を `is_valid_protocol_version` に統一する。

### Host 必須判定と HTTP/1.2 以降

- Host 必須判定は `version == "HTTP/1.1"` の完全一致とする。`HTTP/1.2`〜`HTTP/1.9` や `HTTP/2.0` は構文上受理されるが、本 issue では HTTP/1.1 として扱わない。
- 判定を `src/validate.rs` の `requires_host_header` にまとめ、`RequestDecoder::decode_headers` と `src/encoder.rs` の `validate_host_header` の両方で使う。これにより encoder と decoder の Host 必須判定を一致させる。
- `RequestDecoder::determine_body_kind` と `ResponseDecoder::determine_body_kind` の Transfer-Encoding 判定 (`HTTP/1.1` 完全一致) および `HttpHead::is_keep_alive` の完全一致判定は本 issue では変更しない。HTTP/1.2 が将来定義された時点で、RFC 9110 Section 6.2 の SHOULD に従って Host / Transfer-Encoding / keep-alive を HTTP/1.1 として扱うかを別 issue で決定する。
- 本 issue の修正では `http/1.1` や `HTTP/1.10` などの不正な HTTP-version が start-line 検証で拒否されるため、Host 必須判定のすり抜けは起きない。

### API と影響範囲

- 公開構築 API のシグネチャとエラー型 (`EncodeError::InvalidVersion`) は変更しない。`Request::with_version` / `Response::with_version` の doc コメントから「HTTP-version の case-sensitive 検証を強制しない」旨の記述を削除し、HTTP は厳格に検証し、RTSP と独自プロトコルは既存どおり受理することを明記する。`RequestHead::with_version` / `ResponseHead::with_version` にも同じ方針を追記する。
- `src/validate.rs` の `is_valid_protocol_version` の doc コメント、`src/request.rs` / `src/response.rs` のフィールド説明、`src/decoder/head.rs` の debug_assert メッセージも新しい受理範囲に合わせる。
- `tokio-http11/src/server.rs` と `tokio-http11/src/client/transport.rs` は、decoder が受理した version を同じ検証を通る `with_version` に渡す。追加の分岐は不要で、既存の再構築テストがそのまま通ることを確認する。
- `HTTP/1.10` の start-line 拒否により、TE の version 判定に到達する HTTP-version は従来どおり `HTTP/1.1` 完全一致以外 (HTTP/1.0、HTTP/0.9、HTTP/2.0、RTSP、独自プロトコル等) である。既存の TE 拒否テストと PBT の version 一覧は維持する。
- 既存テスト `tests/test_request.rs` の `HTTP/2.0` / `RTSP/1.0` 受理テストと `pbt` の version 生成テストは受理範囲として維持し、小文字や複数桁の HTTP-version を拒否するテストを追加する。

## 完了条件

- `GET / http/1.1\r\n\r\n` と `GET / HTTP/1.10\r\n\r\n` が start-line の version 検証でエラーになる
- `Http/1.1`、`HTTP/01.1`、`HTTP/1.01` など `%s"HTTP" "/" DIGIT "." DIGIT` に一致しない HTTP-version が、リクエストとレスポンスの start-line で拒否される
- `GET / HTTP/1.1\r\n\r\n` (Host なし) がエラーになる
- `GET / HTTP/1.0\r\n\r\n` (Host なし) は引き続き受理される
- RTSP/1.0 と RTSP/2.0、独自プロトコル `FOO/1.1` の既存の受理挙動が壊れない
- `HTTP/2.0` と `HTTP/0.9` の既存の構文受理テストが成功する
- `RequestDecoder` / `ResponseDecoder` / `Request::with_version` / `Response::with_version` / `RequestHead::with_version` / `ResponseHead::with_version` の不正な HTTP-version 拒否と RTSP 受理のテストがある
- encoder の `validate_host_header` が `requires_host_header` を使い、HTTP/1.1 の Host なしを拒否し、HTTP/1.0 と RTSP の Host なしを受理するテストがある
- encoder の version 検証が `is_valid_protocol_version` を使っている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `src/validate.rs` に HTTP 専用の `is_valid_http_version` を追加し、RFC 9112 Section 2.3 の `HTTP-version = %s"HTTP" "/" DIGIT "." DIGIT` に完全一致する場合だけ受理するようにした。
  `is_valid_protocol_version` は `/` より前のプロトコル名が ASCII case-insensitive で `HTTP` と一致する場合にこの関数を使い、RTSP と独自プロトコルは既存の `token "/" DIGIT+ "." DIGIT+` 検証を維持する。
- `src/validate.rs` に `requires_host_header` を追加し、HTTP/1.1 完全一致の場合だけ Host を必須とする判定を `RequestDecoder::decode_headers` と `src/encoder.rs` の `validate_host_header` で共有した。
  HTTP/1.2〜HTTP/1.9 と HTTP/2.0 は構文上受理するが HTTP/1.1 として扱わない方針をコメントに明記し、RFC 9110 Section 6.2 の SHOULD との関係と将来の判断を記録した。
- `src/encoder.rs` の `is_valid_version_for_encode` を削除し、`validate_request_fields` と `validate_response_fields` の version 検証を `is_valid_protocol_version` に統一した。
- `Request::with_version` / `Response::with_version` / `RequestHead::with_version` / `ResponseHead::with_version` の doc と、`version` フィールド / アクセサ / `into_version` / `EncodeError::InvalidVersion` の doc を新しい受理範囲に合わせた。
  `RequestHead::from_validated_parts` / `ResponseHead::from_validated_parts` / `Request::from_raw_parts` / `Response::from_raw_parts` の debug_assert も同じ検証関数を使う。公開 API のシグネチャは変更していない。
- `tests/test_decoder/version.rs` を新設し、リクエスト / レスポンスの start-line と `RequestDecoder` / `ResponseDecoder` / `RequestHead` / `ResponseHead` の version 検証 (大文字小文字・複数桁・各桁の不正文字、RTSP と独自プロトコルの受理) を追加した。
  `tests/test_request.rs` / `tests/test_response.rs` / `tests/test_encoder/main.rs` / `tests/test_decoder/decode_body.rs` のテストを追従させ、`pbt/tests/prop_response.rs` の不正 version 生成器に新しい拒否ケースを追加した。
- `CHANGES.md` の `## develop` に `[FIX]` を追記した。
