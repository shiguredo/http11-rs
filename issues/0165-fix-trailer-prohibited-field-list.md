# trailer 禁止フィールド一覧の不足を修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-trailer-prohibited-field-list
- Polished: 2026-12-29

## 目的

`src/trailer.rs` の `is_prohibited_trailer_field` は、RFC 9110 Section 6.5.1 のカテゴリごとの代表的なフィールドだけを列挙しており、`Cookie`、`Max-Forwards`、`Location`、`Retry-After`、`Content-Language`、`Content-Location`、`Content-Disposition` などが禁止されない。アプリケーションが trailer を header へマージすると、これらを trailer 経由で注入できる。

RFC 9110 Section 6.5.1 は、フィールド定義が trailer での利用を明示的に許可しない限り trailer に置けないことを既定としている。既知の HTTP フィールドを、明示的に trailer 利用が許可されたフィールド以外は禁止する分類に変更し、禁止対象の抜けを再発しにくくする。

## 根拠

- RFC 9110 Section 6.5.1
  - "A sender MUST NOT generate a trailer field unless the sender knows the corresponding header field name's definition permits the field to be sent in trailers."
  - "A recipient MUST NOT merge a trailer field into a header section unless the recipient understands the corresponding header field definition and that definition explicitly permits and defines how trailer field values can be safely merged."
  - フィールド定義が trailer 利用を明示的に許可していない場合、送信も header へのマージも禁止される。
- RFC 9110 Section 16.3.2
  - "If the field is allowable in trailers; by default, it will not be (see Section 6.5.1)."
  - 新しいフィールドは trailer 利用を明示しない限り trailer に置けない。
- RFC 9110 Section 6.6.2
  - `Trailer` ヘッダーは、送信者が trailer に置く予定のフィールド名を事前に示すものであり、送信者に対する SHOULD で定義される。受信デコーダーが `Trailer:` ヘッダーに禁止フィールド名があることだけを理由にメッセージを拒否することは、本 issue の要件に含めない。
- trailer 利用が明示的に許可されている既知フィールド
  - RFC 9110 Section 8.8.3 の `ETag` ("A sender MAY send the ETag field in a trailer section") と Section 14.3 の `Accept-Ranges` ("The Accept-Ranges field MAY be sent in a trailer section")。
  - RFC 9110 Section 11.6.3 の `Authentication-Info` と Section 11.7.3 の `Proxy-Authentication-Info`。いずれも認証スキームが明示的に許可する場合に限り trailer に置ける。
  - RFC 9530 Section 2 の `Content-Digest` と Section 3 の `Repr-Digest`。どちらも trailer に置ける。
- RFC 9112 Section 7.1.2 も、受信者が trailer を選択的に保持または破棄できることと、フィールド定義が明示的に許可しない限り header へマージしてはならないことを定めている。

本ライブラリが対象とする HTTP 仕様で既知とするフィールドは、次の各仕様のフィールド名登録または定義に含まれるフィールド名とする。

- RFC 9110 Section 18.4 Table 9 の全フィールドと、同節で obsoleted として登録される `Content-MD5`
- RFC 9112 Section 12.1 Table 1 の `Transfer-Encoding`、`Close`、`MIME-Version`
- RFC 9111 Sections 5.1 から 5.5 の `Age`、`Cache-Control`、`Expires`、`Pragma`、`Warning`
- RFC 6265 Sections 9.1 から 9.4 の `Cookie`、`Set-Cookie`、`Cookie2`、`Set-Cookie2`
- RFC 6266 Section 8.2 の `Content-Disposition`
- RFC 9530 Section 7.1 の `Content-Digest`、`Repr-Digest`、`Want-Content-Digest`、`Want-Repr-Digest`、`Digest`、`Want-Digest`
- RFC 10008 Section 5.2 の `Accept-Query`

非推奨・廃止されたフィールド (`Accept-Charset`、`Pragma`、`Warning`、`Content-MD5`、`Cookie2`、`Set-Cookie2`、`Digest`、`Want-Digest`) も既知フィールドに含める。RFC 9110 Section 18.4 で予約されている `*` と、RFC 9112 Section 9.6 で予約されている `Close` は trailer フィールド名として受理しない対象に含める。

## 現状

- `src/trailer.rs` の `is_prohibited_trailer_field` は 27 個の代表的なフィールド名を大文字小文字を区別せずに判定している。
  - `Accept`、`Accept-Encoding`、`Allow`、`Cookie`、`From`、`Last-Modified`、`Location`、`Max-Forwards`、`Referer`、`Retry-After`、`Server`、`User-Agent`、`Via` が抜けている。
  - `Content-Disposition`、`Content-Language`、`Content-Location`、`Pragma`、`Warning`、`Want-Content-Digest`、`Want-Repr-Digest`、`Content-MD5`、`Cookie2`、`Set-Cookie2`、`Close`、`MIME-Version` なども抜けている。
- `ETag`、`Accept-Ranges`、`Authentication-Info`、`Proxy-Authentication-Info`、`Content-Digest`、`Repr-Digest` は禁止リストにないという理由だけで受理されている。trailer 利用が許可されたフィールドであることは明示されていない。
- `Trailer::parse` と `src/decoder/body.rs` の `BodyDecoder::process_trailers` が同じ `is_prohibited_trailer_field` を呼び出している。`Trailer::parse` は送信側の `Trailer:` ヘッダー値を検証する公開 API、`process_trailers` は受信した trailer フィールドを検証する経路である。
- 現在の実装で、次の chunked リクエストは `Cookie: a=b` を trailer として受理し、`BodyProgress::Complete { trailers }` に含めることを確認した。

```text
POST / HTTP/1.1\r\n
Host: example.com\r\n
Transfer-Encoding: chunked\r\n
Trailer: Cookie\r\n
\r\n
0\r\n
Cookie: a=b\r\n
\r\n
```

## 設計方針

- 既知の HTTP フィールドを、フィールド名ごとに trailer 利用が明示的に許可されているかどうかで分類する。許可フィールドは次の 6 つとする。
  - `ETag`、`Accept-Ranges`、`Authentication-Info`、`Proxy-Authentication-Info`、`Content-Digest`、`Repr-Digest`
  - `Authentication-Info` / `Proxy-Authentication-Info` の認証スキーム条件はフィールド名だけでは判定できない。この関数はフィールド名の分類だけを行い、条件の確認は呼び出し側の責任とすることを doc に明記する。
- 既知フィールドのうち、上記の許可フィールド以外は禁止する。RFC 9110 Section 18.4、RFC 9112 Section 12.1、RFC 9111、RFC 6265、RFC 6266、RFC 9530、RFC 10008 の既知名を既知フィールド一覧として管理し、一覧に含まれるフィールドは許可フィールド一覧にない限り禁止される分類にする。
- 既知フィールドの一覧に含まれない名前は未知の拡張フィールドとして扱い、禁止しない。任意の拡張フィールドの定義はライブラリから判断できないため、`X-Checksum` のような拡張 trailer を引き続き受理する。`is_prohibited_trailer_field` が `false` を返すことは、trailer を header に安全にマージできることを意味しない旨を doc に明記する。
- `is_prohibited_trailer_field(name: &str) -> bool` の公開シグネチャは維持する。名前の比較は ASCII 大文字小文字を無視する。新しい `TrailerError` の variant は追加しない。
- `src/trailer.rs` の既知フィールド一覧と許可フィールド一覧、および関数 doc のカテゴリ列挙を、上記の分類に置き換える。doc には RFC 9110 Section 6.5.1 / 16.3.2 と許可フィールドの根拠節、未知の拡張フィールド、将来の RFC 改訂や erratum で規則が変わる可能性を明記する。
  - `Transfer-Encoding`、`Close`、`MIME-Version` の根拠として RFC 9112 Section 6.1 / 9.6 / 12.1 / Appendix B.1 も示す。
  - `Content-MD5` は RFC 9110 Section 18.4、`Cookie2` / `Set-Cookie2` は RFC 6265 Sections 9.3 / 9.4 の根拠も示す。
- `Trailer::parse` と `BodyDecoder::process_trailers` は同じ判定関数を使い続け、送信側と受信側の判定結果を一致させる。`process_trailers` のコメントに残る旧カテゴリ列挙も新しい分類に合わせて更新する。
- `Trailer:` ヘッダーから申告名を集める `collect_declared_trailers` と、未申告 trailer の扱いは変更しない。受信側では、`Trailer: Cookie` と実際の trailer の `Cookie: a=b` が揃ったメッセージを trailer 処理時に拒否する。`Trailer:` ヘッダーだけのメッセージを拒否することは本 issue の対象外とする。
- 0139 で未申告 trailer の扱いを変更する場合も、本 issue で定める禁止フィールドの判定は維持する。0139 が禁止フィールドの受信時の扱い (拒否か破棄か) を変更する場合は、本 issue の受信側の完了条件とテストの期待値をあわせて見直す。
- `pbt/tests/prop_trailer.rs` の `allowed_trailer_token` は `is_prohibited_trailer_field` で拒否名を除外しているため、PBT のロジック変更は不要とする。禁止カテゴリを列挙しているコメントは新しい分類に合わせて更新する。
- 非標準の拡張フィールドや、本ライブラリが扱わない HTTP 仕様のフィールドは既知フィールドに含めない。RTSP は trailer を使用しないため対象外とする。

## 完了条件

- `is_prohibited_trailer_field` が、RFC 9110 Section 18.4、RFC 9112 Section 12.1、RFC 9111、RFC 6265、RFC 6266、RFC 9530、RFC 10008 の既知フィールドについて、`ETag`、`Accept-Ranges`、`Authentication-Info`、`Proxy-Authentication-Info`、`Content-Digest`、`Repr-Digest` 以外を禁止する。大文字小文字を区別しない。
- 少なくとも `Cookie`、`Max-Forwards`、`Location`、`Retry-After`、`Content-Language`、`Content-Location`、`Content-Disposition`、`Accept`、`Accept-Encoding`、`Allow`、`From`、`Last-Modified`、`Referer`、`Server`、`User-Agent`、`Via` が `is_prohibited_trailer_field` で `true` になる。
- `Transfer-Encoding`、`MIME-Version`、`Close`、`Content-MD5`、`Cookie2`、`Set-Cookie2` が `is_prohibited_trailer_field` で `true` になる。`Transfer-Encoding` は既存の禁止テストでも引き続き `true` になる。
- `Pragma`、`Warning`、`Want-Content-Digest`、`Want-Repr-Digest`、`Accept-Query`、`Digest`、`Want-Digest`、`*` も `is_prohibited_trailer_field` で `true` になる。
- `ETag`、`Accept-Ranges`、`Authentication-Info`、`Proxy-Authentication-Info`、`Content-Digest`、`Repr-Digest` は `is_prohibited_trailer_field` で `false` になる。`Authentication-Info` / `Proxy-Authentication-Info` の認証スキーム上の条件はフィールド名だけでは判定しないことを doc に明記する。
- 未知の拡張フィールド (`X-Checksum`、`X-Custom` など) は `is_prohibited_trailer_field` で `false` のままである。既存の拡張 trailer のテストと PBT が成功する。
- `Trailer::parse` が新たに禁止対象となったフィールドを `TrailerError::ProhibitedField` で拒否し、許可フィールドと拡張フィールドを受理する。`Cookie` と `ETag` を代表例として確認する。
- 受信側の chunked リクエストで、`Trailer: Cookie` と実際の trailer の `Cookie: a=b` を含むメッセージが禁止 trailer フィールドとして拒否される。
- 受信側の chunked 応答で、`Trailer: ETag` と実際の trailer の `ETag` を含むメッセージが受理され、`BodyProgress::Complete { trailers }` に `ETag` が含まれる。許可フィールドを禁止しないことを受信側でも確認する。
- `is_prohibited_trailer_field` と `process_trailers` のコメントに、既定で禁止であること、許可フィールド、未知の拡張フィールドの扱い、RFC 9110 Section 6.5.1 / 16.3.2 / 18.4、RFC 9112 Section 6.1 / 9.6 / 12.1 / Appendix B.1、RFC 9111、RFC 6265、RFC 6266、RFC 9530、RFC 10008 の根拠、将来の RFC 改訂や erratum の可能性が記載されている。
- 公開 API のシグネチャと `TrailerError` の variant は変更しない。未申告 trailer の扱いと `Trailer:` ヘッダーだけのメッセージの扱いは変更しない。
- 既存の trailer テスト、decoder の trailer テスト、PBT が成功する。
- `make fmt`、`make clippy`、`make check` が成功する。
- `cargo test --workspace --exclude shiguredo_tokio_http11` が成功する。
- `cargo test -p shiguredo_tokio_http11 --lib` と `cargo test -p shiguredo_tokio_http11 --no-run` が成功する。nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- 変更ファイルに対する `prek run --files <変更ファイル>` が成功する。
- `CHANGES.md` の `## develop` に `[FIX]` を追記する。
