# chunked 以外の Transfer-Encoding のパラメータ ABNF を検証する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-transfer-coding-parameter-validation
- Polished: {YYYY-MM-DD}
- Deps-Closed: 0144

## 目的

`parse_transfer_encoding_for_response` と `parse_transfer_encoding_for_request` は、`Transfer-Encoding` の各トークンを `;` で分割し、ベースのコーディング名だけを token として検証する。
chunked 以外のコーディングでは `;` 以降のパラメータを ABNF 検証せずに無視するため、`gzip;`、`gzip; q`、`gzip; =x` のような不正なパラメータを受理する。RFC 9110 Section 10.1.4 の `transfer-coding` と RFC 9112 Section 6.1 の `Transfer-Encoding` に従ってパラメータを検証し、パーサー差 (smuggling の足場) を塞ぐ。

## 根拠

- RFC 9112 Section 6.1: `Transfer-Encoding = #transfer-coding` (RFC 9110 Section 10.1.4 の `transfer-coding`)。
- RFC 9110 Section 10.1.4: `transfer-coding = token *( OWS ";" OWS transfer-parameter )`、`transfer-parameter = token BWS "=" BWS ( token / quoted-string )`。
- RFC 9112 Section 7.1: chunked coding はパラメータを定義していない。その存在は error として扱う SHOULD。
- `src/decoder/body.rs` の `parse_transfer_encoding_for_response` と `parse_transfer_encoding_for_request` は、ベースの `base_coding` だけを `is_valid_token` で検証し、chunked のときだけ `;` の存在を拒否する。
- リポジトリ外の検証で、`Transfer-Encoding: gzip;`、`gzip; q`、`gzip; =x` が `ResponseDecoder::decode_headers` で受理された。

## 現状

- `src/decoder/body.rs` の `parse_transfer_encoding_for_response` は `value.split(',')` の各トークンを `trim_ows` し、`token.split(';').next()` を `base_coding` として token 検証する。
- 同じ関数は `base_coding` が `chunked` の場合だけ `token.contains(';')` をエラーにし、非 chunked のパラメータは検証しない。
- `parse_transfer_encoding_for_request` も同様に、非 chunked コーディングのパラメータを検証しない。リクエストでは chunked 以外のコーディングを拒否する既存方針だが、ABNF 検証より先に未対応コーディングのエラーになる。
- `src/encoder.rs` は同じ解析関数を容量見積もりと検証に使うため、エンコーダーでも同じ不正なパラメータが受理される。

## 設計方針

- `transfer-coding` のパラメータ ABNF を検証する共通ヘルパーを追加し、リクエストとレスポンスの両方のパーサーで使う。パラメータ名は `token`、値は `token` または `quoted-string`、区切りは `OWS ";" OWS` とする。
- 非 chunked のコーディングでも、`gzip; foo=bar` や `gzip; foo="bar"` のような正当なパラメータは受理する。`gzip;`、`gzip; q`、`gzip; =x`、不正な token や閉じていない quoted-string は `Error::InvalidData` で拒否する。
- chunked のパラメータ拒否は既存どおり維持する。リクエストの chunked 以外のコーディング拒否も既存方針を維持し、ABNF 検証を先に行う。0144 でエラー種別や variant を変更する場合は、その設計に合わせる。
- エンコーダーの `transfer_encoding_for_response` / `transfer_encoding_for_request` も同じ検証を使い、不正なパラメータを生成できないようにする。
- リクエスト、レスポンス、エンコーダーのそれぞれで、正当なパラメータ、不正なパラメータ、chunked のパラメータ拒否をテストする。

## 完了条件

- `Transfer-Encoding: gzip; foo=bar` と `gzip; foo="bar"` が受理される
- `gzip;`、`gzip; q`、`gzip; =x`、不正な token、閉じていない quoted-string が `Error::InvalidData` で拒否される
- chunked のパラメータは既存どおり拒否される
- リクエストとレスポンスの両方のパーサーで同じ ABNF 検証が行われる
- エンコーダーも不正なパラメータを拒否する
- 既存の Transfer-Encoding のテストが成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/0144-fix-unsupported-transfer-coding.md
- issues/closed/0129-fix-empty-transfer-encoding.md
- issues/closed/0165-fix-trailer-prohibited-field-list.md
