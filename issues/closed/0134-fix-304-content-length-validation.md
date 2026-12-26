# 304 応答の Content-Length 検証をスキップしない

- Created: 2026-12-19
- Completed: 2026-12-27
- Branch: feature/fix-304-content-length-validation
- Polished: 2026-12-27

## 目的

304 応答のエンコード時に Content-Length の ABNF 検証と値の異なる重複 Content-Length の検証をスキップしているため、`Content-Length: abc` や値の異なる重複 Content-Length を送信できる。
RFC 9110 Section 8.6 は Content-Length を `1*DIGIT` と定め、ABNF に合わない値を転送してはならないとしている。304 でも Content-Length の ABNF 検証と値の異なる重複の検証を行う。
同一値の重複ヘッダー行の拒否は issues/0135-fix-duplicate-content-length.md が扱う。本 issue では `validate_content_length_headers` の同一値許容を変更しない。

## 根拠

- RFC 9110 Section 8.6
  - "Content-Length = 1*DIGIT"
  - "A server MAY send a Content-Length header field in a 304 (Not Modified) response to a conditional GET request (Section 15.4.5);
    a server MUST NOT send Content-Length in such a response unless its field value equals the decimal number of octets that would have been sent in the content of a 200 (OK) response to the same request."
  - "a sender MUST NOT forward a message with a Content-Length header field value that does not match the ABNF above, with one exception:
    a recipient of a Content-Length header field value consisting of the same decimal value repeated as a comma-separated list (e.g, "Content-Length: 42, 42")
    MAY either reject the message as invalid or replace that invalid field value with a single instance of the decimal value"
    つまり ABNF に合わない値は送信者・転送者にとって不正であり、受信者が同一値のカンマ区切りリストを拒否または正規化できる例外とは区別される。
- RFC 9110 Section 5.3 は送信者が同名フィールド行を重複生成しないことを求める。Content-Length はカンマ区切りリストを許すフィールドではないため、同一値の重複行も送信側では拒否すべきだが、その変更は 0135 の責務とする。
- 304 はメッセージボディを持たないが、Content-Length は仮想的な 200 応答の表現長として送信できる。したがって「ボディがないから Content-Length を検証しない」という扱いは RFC の意図に合わない。

## 現状

- `src/encoder.rs` の `encode_response` と `encode_response_headers` は、`validate_content_length_headers` の呼び出し全体を `response_status_has_body(response.status_code()) && !response.has_header("Transfer-Encoding")` でガードしている。
- `response_status_has_body` は 304 で false を返す。このため 304 では Content-Length の ABNF 検証も値の異なる重複の検証も実行されない。
- 次のコードが成功する。

```rust
let res = Response::with_status(StatusCode::NOT_MODIFIED)
    .header(HeaderName::from_static(b"Content-Length"), "abc")
    .expect("ヘッダー設定は成功するはず");
encode_response(&res); // 現在は Ok
```

同じ値でない複数の Content-Length を付けた 304 も成功する。

```rust
let res = Response::with_status(StatusCode::NOT_MODIFIED)
    .header(HeaderName::from_static(b"Content-Length"), "5")
    .expect("ヘッダー設定は成功するはず")
    .header(HeaderName::from_static(b"Content-Length"), "10")
    .expect("ヘッダー設定は成功するはず");
encode_response(&res); // 現在は Ok
```

- `validate_content_length_headers` は全 Content-Length を走査し、`1*DIGIT` 違反と u64 オーバーフローを `InvalidContentLengthValue`、値の異なる重複を `DuplicateContentLength`、同一値の重複は許容して `Some(parsed)` を返す。
- `tests/test_encoder/main.rs` の `test_encode_response_304_content_length_representation_size_ok` は `encode_response` に正しい Content-Length を付けた 304 が成功することだけを検証している。`encode_response_headers` の 304 成功経路、不正な値、値の異なる重複のテストはない。
- `omit_body(true)` の既存挙動: `body` が空 (`None` または `Some(vec![])`) のときだけボディ長との一致検証をスキップする。
  `body` が非空の場合は既存どおり一致検証を行い、`ContentLengthMismatch` を返す。
  `tests/test_encoder/main.rs` の `test_encode_response_omit_body_with_non_empty_body_still_validates_content_length` と
  `test_encode_response_headers_omit_body_with_body_mismatch` がこの挙動を固定している。
- 現在の 304 は検証全体をスキップするため、304 に非空ボディと一致しない Content-Length を付けても成功する。変更後も 304 ではボディ長との一致検証を行わない。
- なお、304 の Content-Length が仮想的な 200 応答の長さと一致するかは、このライブラリの情報だけでは検証できない。構文と値の異なる重複の検証に限定する。

## 設計方針

- `encode_response` と `encode_response_headers` で、Transfer-Encoding ヘッダーがない場合は `response_status_has_body` に関係なく `validate_content_length_headers` を呼び、304 でも Content-Length の ABNF 検証と値の異なる重複の検証を行う。
  - 1xx / 204 は既存の `ForbiddenContentLength` が先行する。205 は既存の `Content-Length: 0` 限定チェックが先行する。Transfer-Encoding と Content-Length の共存は既存の `ConflictingTransferEncodingAndContentLength` が先行する。
  - 304 に Transfer-Encoding のみがあり Content-Length がない場合は、従来どおり Content-Length 検証は行わない。
- エラー種別は既存の `EncodeError::InvalidContentLengthValue` (1*DIGIT 違反・u64 オーバーフロー) と `EncodeError::DuplicateContentLength` (値の異なる重複) を使う。新しい `EncodeError` variant は追加しない。
- 検証順序は既存の優先順位を維持する。Transfer-Encoding の構文検証 → Transfer-Encoding と Content-Length の共存検証 → 1xx / 204 の Transfer-Encoding 禁止 → 1xx / 204 の Content-Length 禁止 → 205 の制約 → Content-Length の ABNF 検証と値の異なる重複の検証 → Transfer-Encoding の version 検査。
  - 304 + Transfer-Encoding + Content-Length は `ConflictingTransferEncodingAndContentLength` を優先する。
  - 304 + `Content-Length: abc` は `InvalidContentLengthValue`、304 + 値の異なる Content-Length 2 行は `DuplicateContentLength` になる。
- `validate_content_length_headers` の同一値許容は変更しない。304 に同一値の Content-Length を 2 行付けた場合は本 issue では従来どおり受理され、0135 実装後に `DuplicateContentLength` で拒否される。0134 で同一値の重複行の受理を固定するテストは追加しない。
- ボディ長と Content-Length の一致検証は、ABNF 検証と値の異なる重複の検証から分離する。
  - `response_status_has_body` の戻り値は変更しない。304 のボディ抑止と Content-Length 自動付与禁止は維持する。
  - 一致検証は `response_status_has_body(status)` が true の場合に限る。既存の `body_will_be_encoded || body_length != 0` の条件は維持する。
  - したがって 304 では、ボディが設定されていても一致検証を行わず、`ContentLengthMismatch` を返さない。
  - HEAD 応答の `omit_body(true)` は、body が空なら従来どおり一致検証をスキップし、body が非空なら従来どおり一致検証を行う (既存テストを維持する)。
- `Response::encode` / `Response::encode_headers` はそれぞれ `encode_response` / `encode_response_headers` に委譲するため、同じ結果になる。
- `src/encoder.rs` の `encode_response` / `encode_response_headers` の Content-Length 検証コメントを「304 でも ABNF 検証と値の異なる重複を検証し、ボディ長との一致検証は行わない」に更新する。`src/response.rs` の 304 の注記にも、エンコード時に Content-Length の ABNF 検証と値の異なる重複の検証が行われることを追記する。
- `skills/shiguredo-http11/SKILL.md` のエンコーダー検証一覧に、304 を含むレスポンスで Content-Length の ABNF 検証と値の異なる重複の検証を行い、304 ではボディ長との一致検証を行わないことを追記する。

## 変更対象

- `src/encoder.rs`: `encode_response` と `encode_response_headers` の Content-Length 検証を、ABNF 検証・値の異なる重複検証と、ボディ長との一致検証に分離する。検証コメントを更新する。
- `src/response.rs`: 304 の Content-Length に関する注記を更新する。
- `skills/shiguredo-http11/SKILL.md`: 304 の Content-Length 検証の扱いを追記する。
- `tests/test_encoder/main.rs`:
  - `test_encode_response_304_content_length_representation_size_ok` を `encode_response` / `encode_response_headers` / `Response::encode` / `Response::encode_headers` の 4 経路で、正しい Content-Length を維持しボディを出力しないことを検証するよう拡張する。
  - 304 + `Content-Length: abc` が 4 経路すべてで `InvalidContentLengthValue` になるテストを追加する。
  - 304 + 値の異なる Content-Length 2 行が 4 経路すべてで `DuplicateContentLength` になるテストを追加する。
  - 304 + 非空ボディ + 一致しない Content-Length が 4 経路すべてで成功し、Content-Length を維持してボディを出力しないテストを追加する。
  - 304 + Transfer-Encoding + Content-Length が 4 経路すべてで `ConflictingTransferEncodingAndContentLength` になる検証を追加する (既存の優先順位の確認)。
- `CHANGES.md`: `## develop` に 304 応答でも Content-Length の ABNF 検証と値の異なる重複の検出を行う `[FIX]` を追記する。

## 完了条件

- 304 に `Content-Length: abc` を付けてエンコードすると、`encode_response` / `encode_response_headers` / `Response::encode` / `Response::encode_headers` のすべてで `EncodeError::InvalidContentLengthValue` になる
- 304 に値の異なる Content-Length を 2 つ付けてエンコードすると、4 経路すべてで `EncodeError::DuplicateContentLength` になる
- 304 + `Transfer-Encoding` + `Content-Length` は、4 経路すべてで `EncodeError::ConflictingTransferEncodingAndContentLength` になる
- 304 に正しい Content-Length を付ける既存テストが成功し、`encode_response` / `encode_response_headers` / `Response::encode` / `Response::encode_headers` のすべてで Content-Length が維持されボディが出力されない
- 304 に非空ボディと一致しない Content-Length を付けても 4 経路すべてで成功し、Body 長との一致検証による `ContentLengthMismatch` にならない
- 304 に同一値の Content-Length を 2 行付けた場合の挙動は本 issue では変更しない (0135 で拒否する)
- HEAD 応答の `omit_body(true)` の既存挙動 (body が空なら一致検証をスキップ、body が非空なら一致検証) と、1xx / 204 / 205 の既存の禁止エラーが維持される
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0133-fix-http10-transfer-encoding.md
- issues/0135-fix-duplicate-content-length.md
- issues/0179-fix-bodyless-response-framing-validation.md
- issues/0174-fix-proxy-304-content-length.md
- issues/closed/0132-fix-connect-204-tunnel.md
- issues/closed/0129-fix-empty-transfer-encoding.md

## 解決方法

- `src/encoder.rs` に private ヘルパー `validate_response_content_length` を追加し、`encode_response` と `encode_response_headers` から呼ぶようにした。
  Transfer-Encoding と Content-Length の共存は呼び出し側で既に拒否されているため、ヘルパーは `validate_content_length_headers` を常に呼び、
  ABNF 検証と値の異なる重複の検証を 304 を含むすべてのレスポンスで行う。エラーは既存の `InvalidContentLengthValue` と
  `DuplicateContentLength` を使い、新しい `EncodeError` variant は追加していない。
- ヘルパーは ABNF 検証と値の異なる重複の検証の後、`response_status_has_body` が true のステータス (1xx / 204 / 304 以外) でのみ
  ボディ長との一致を検証する。304 は message body を持たないため、304 に非空ボディと一致しない Content-Length を付けても
  `ContentLengthMismatch` にならない。`response_status_has_body` は変更せず、304 のボディ抑止と Content-Length 自動付与禁止を維持した。
  `omit_body(true)` の既存挙動 (body が空なら一致検証をスキップ、body が非空なら一致検証) も維持している。
- 検証順序は既存の優先順位を維持した。Transfer-Encoding の構文検証 → Transfer-Encoding と Content-Length の共存検証 →
  1xx / 204 の Transfer-Encoding 禁止 → 1xx / 204 の Content-Length 禁止 → 205 の制約 → Content-Length の ABNF 検証と
  値の異なる重複の検証 → Transfer-Encoding の version 検査である。304 + Transfer-Encoding + Content-Length は
  `ConflictingTransferEncodingAndContentLength` を優先する。`validate_content_length_headers` の同一値許容は変更していない。
- `src/encoder.rs` のヘルパー doc に RFC 9110 Section 5.3 / 8.6 と RFC 9112 Section 6.3 item 1 の根拠、`omit_body` と 304 の扱い、
  205 の前提、同一値の重複行を現時点で受理すること、将来の RFC 改訂・erratum で規則が変更される可能性を記載した。
  `src/response.rs` の 304 の注記にも RFC の根拠と将来変更の可能性を追記し、`skills/shiguredo-http11/SKILL.md` の検証一覧を実装に合わせて更新した。
  `CHANGES.md` の `## develop` に `[FIX]` を追記した。
- `tests/test_encoder/main.rs` の既存 `test_encode_response_304_content_length_representation_size_ok` を
  `encode_response` / `encode_response_headers` / `Response::encode` / `Response::encode_headers` の 4 経路で
  Content-Length の維持とボディ非出力を検証するよう拡張した。あわせて 304 + `Content-Length: abc` の `InvalidContentLengthValue`、
  304 + 値の異なる Content-Length 2 行の `DuplicateContentLength`、304 + 非空ボディ + 不一致 Content-Length の成功と
  ボディ非出力、304 + Transfer-Encoding + Content-Length の `ConflictingTransferEncodingAndContentLength` を
  4 経路すべてで検証するテストを追加した。既存の 304 と同一値重複の受理を固定するテストは追加していない。
- `/review-diff-code` は 3 周と最終確認を 2 レビュアーずつ実施し、致命的・重要の指摘が 0 件になるまで修正した。
- `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace --exclude shiguredo_tokio_http11` (test_encoder 127 件、test_decoder 224 件、PBT を含む)、
  `cargo test -p shiguredo_tokio_http11 --lib` (41 件)、`prek run --files <変更ファイル>` が成功した。
  Docker / nginx が必要な nginx 結合テストはローカル環境では実行できないため CI で確認する。
