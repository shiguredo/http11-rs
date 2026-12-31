# chunked 以外の Transfer-Encoding のパラメータ ABNF を検証する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-transfer-coding-parameter-validation
- Polished: 2027-01-01
- Deps-Closed: 0144

## 目的

`parse_transfer_encoding_for_request` と `parse_transfer_encoding_for_response` は、`Transfer-Encoding` の各要素を `,` と `;` で分割し、ベースのコーディング名だけを token として検証する。
chunked 以外のコーディングでは `;` 以降のパラメータを ABNF 検証せずに無視するため、`gzip;`、`gzip; q`、`gzip; =x` のような不正なパラメータが構文エラーにならない。レスポンスでは受理され、リクエストでは framing fault の分類になる。
また、`value.split(',')` は quoted-string 内のカンマでも分割するため、`foo; bar="a,b", chunked` のような正当な値を誤って拒否する。
`HttpHead::is_chunked` も同じ規則を独自に実装しており、新しいパーサーを導入すると、quoted-string を含む値やパラメータエラーで decoder の Transfer-Encoding 解析と食い違う。
さらにエンコーダーは受信者向けパーサーを共有するため、`foo; bar = baz, chunked` のような BWS を送信可能なままにする。
RFC 9110 Section 10.1.4 の `transfer-coding` と RFC 9112 Section 6.1 の `Transfer-Encoding` に従ってパラメータを ABNF 検証し、quoted-string を考慮してリストを解析する。
RFC 9112 Section 7.1 と Section 7.2 でパラメータが定義されていない chunked と圧縮コーディングのパラメータは拒否する。
`HttpHead::is_chunked` を同じ判定に揃え、エンコーダーでは送信者に対する BWS の禁止 (RFC 9110 Section 5.6.3) を適用する。パーサー差 (smuggling の足場) を塞ぐ。

## 根拠

- RFC 9112 Section 6.1: `Transfer-Encoding = #transfer-coding` (RFC 9110 Section 10.1.4 の `transfer-coding`)。
- RFC 9110 Section 10.1.4: `transfer-coding = token *( OWS ";" OWS transfer-parameter )`、`transfer-parameter = token BWS "=" BWS ( token / quoted-string )`。
- RFC 9110 Section 5.6.2: `token = 1*tchar`、Section 5.6.3: `OWS = *( SP / HTAB )`、`BWS = OWS`。送信者は BWS を生成してはならず (MUST NOT)、受信者は BWS を解析して解釈前に除去する (MUST)。Section 5.6.4: `quoted-string = DQUOTE *( qdtext / quoted-pair ) DQUOTE`。
- RFC 9110 Section 5.6.1.2: 受信者は合理的な数の空のリスト要素を無視しなければならない (MUST)。本実装は現行どおり空要素を個数制限なしに無視し (ヘッダー行長などの既存上限は適用される)、この挙動は変更しない。
- RFC 9112 Section 7.1: chunked はパラメータを定義せず、存在は error として扱う SHOULD。
- RFC 9112 Section 7.2: compress (and x-compress) / deflate / gzip (and x-gzip) はパラメータを定義せず、存在は error として扱う SHOULD。
- RFC 9112 Section 7: transfer-coding の名前は大文字小文字を区別しない。
- `src/decoder/body.rs` の両パーサーは、`value.split(',')` と `split(';')` でベースコーディング名だけを取り出し、chunked のときだけ `;` の存在を拒否する。非 chunked のパラメータは検証しない。
- そのため `ResponseDecoder::decode_headers` は `Transfer-Encoding: gzip;`、`gzip; q`、`gzip; =x` を受理する。一方 `foo; bar="a,b", chunked` は quoted-string 内のカンマで分割され、`b"` が不正 token になる。
- `src/decoder/head.rs` の `HttpHead::is_chunked` は `value.split(',')` と `split_once(';')` で独自に判定し、`parse_transfer_encoding_for_response` と同じ規則で検証するとしている。quoted-string を考慮せず、非 chunked のパラメータも無視するため、新しいパーサーと判定が食い違う。
- `src/encoder.rs` は同じ受信者向けパーサーをリクエストとレスポンスの検証に使うため、デコーダーだけでなくエンコーダーも同じ受理・拒否になる。送信者に禁止された BWS も受理する。
- 0144 でリクエストは `RequestTransferEncoding` を返して HTTP version とメソッドに応じたエラー変換を呼び出し側で行い、レスポンスは `TransferEncodingResult` を返す形になった。構文エラーは分類より先に `Error::InvalidData` で返る。

## 現状

- `parse_transfer_encoding_for_request` は `value.split(',')` の各要素を `trim_ows` し、空要素を無視する。`;` の前を `base_coding` として `is_valid_token` で検証し、chunked なら `;` の存在と重複を拒否する。
- 有効トークンの数と最後のトークンから `RequestTransferEncoding::None` / `Chunked` / `UnsupportedCoding` / `FramingFault` を返す。非 chunked のパラメータは検証しない。
- `parse_transfer_encoding_for_response` も同じ `value.split(',')` と `split(';')` を使い、chunked のパラメータと重複を拒否して `TransferEncodingResult::None` / `Chunked` / `Other` を返す。非 chunked のパラメータは検証しない。
- `HttpHead::is_chunked` は `value.split(',')` と `split_once(';')` で独自に解析し、chunked が最後なら true、不正 token・重複 chunked・chunked のパラメータなら false を返す。非 chunked のパラメータは無視する。
- `src/decoder/request.rs` と `src/encoder.rs` は `RequestTransferEncoding` を version / メソッドに応じた `Error` または `EncodeError::InvalidHeaderValue` に変換する。レスポンスのエンコーダーは `TransferEncodingResult` を使う。
- エンコーダーは受信者向けパーサーだけを使うため、`foo; bar = baz, chunked` の BWS を拒否しない。
- `tests/test_decoder/body.rs` には chunked パラメータ拒否のテストがあり、`tests/test_encoder/transfer_encoding.rs` には不正 token、chunked パラメータ、重複 chunked のテストがある。非 chunked のパラメータ ABNF、quoted-string 内のカンマ、BWS、`HttpHead::is_chunked` の新しい挙動を扱うテストはない。
- `src/validate.rs` に `is_valid_token`、`trim_ows`、`trim_ows_start`、`parse_quoted_string`、`split_with_quotes` がある。

## 設計方針

- `src/decoder/body.rs` に、1 つの transfer-coding 要素を解析する crate 内部の共通ヘルパーを追加し、リクエストとレスポンスの両パーサーで使う。
  - 要素のベースコーディングを token として検証し、ASCII 小文字化した名前を返す。
  - `,` でのリスト分割は quoted-string 内のカンマで分割しない。`;` でのパラメータ分割も quoted-string 内のセミコロンで分割しない。既存の `split_with_quotes` を使う。
  - 空のリスト要素と前後の OWS は現行どおり無視する。空のパラメータ要素 (`foo;;bar=baz`、`foo; ;bar=baz`) は ABNF 違反として拒否する。
  - パラメータは `OWS ";" OWS transfer-parameter` の繰り返しとし、各パラメータを `token BWS "=" BWS ( token / quoted-string )` で検証する。名前と値の token は `is_valid_token`、値の quoted-string は `parse_quoted_string` で検証する。OWS / BWS は SP / HTAB のみとし、Unicode 空白を除去しない。
  - 受信者向け検証では、`=` 前後の OWS を RFC 9110 Section 5.6.3 の BWS として受理して無視する。送信者向け検証では、すべてのパラメータの ABNF 検証が成功した後に `=` 前後の OWS を BWS として拒否する。パラメータ ABNF 違反が同時に成立する場合は ABNF 違反を先に返す。
  - 受信者向けの既存パーサーはシグネチャを維持し、送信者向けの crate 内部関数を追加する。エンコーダーは `src/decoder.rs` の crate 内部 re-export を通して送信者向け関数を使う。デコーダーと `HttpHead::is_chunked` は受信者向け検証を使う。
  - ベースコーディング名の token 検証は既存の `Error::InvalidData("invalid Transfer-Encoding: not a valid token")` とトークン順のエラー優先を維持する。
- パラメータのエラーは `Error::InvalidData` の固定メッセージにし、未信頼の入力値を含めない。
  - パラメータ ABNF 違反は `Error::InvalidData("invalid Transfer-Encoding: invalid transfer-coding parameter")` で拒否する。名前の token 不正、`=` の欠落、値の欠落、不正な token 値、閉じていない quoted-string、quoted-string の後ろの余分な文字、末尾の `;`、空のパラメータ要素などを含む。
  - chunked のパラメータは、パラメータ ABNF の検証より先に既存の `Error::InvalidData("invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)")` で拒否する。`chunked;` などの既存挙動を維持する。
  - compress / x-compress / deflate / gzip / x-gzip (ASCII 大文字小文字を区別しない) にパラメータがある場合は、ABNF 検証の後に
    `Error::InvalidData("invalid Transfer-Encoding: compression coding does not accept parameters (RFC 9112 Section 7.2)")` で拒否する。
    RFC 9112 Section 7.2 の SHOULD に従い、パラメータが定義されていない圧縮コーディングでは構文が正しいパラメータも受理しない。
  - 送信者向け検証で `=` 前後の BWS を検出した場合は
    `Error::InvalidData("invalid Transfer-Encoding: BWS is not allowed in transfer-coding parameter (RFC 9110 Section 5.6.3)")` で拒否する。
    BWS はパラメータ ABNF 検証の完了後に検出し、パラメータ ABNF 違反が同時に成立する場合は ABNF 違反を先に返す。圧縮コーディングのパラメータ拒否より先に返す。
  - chunked と圧縮コーディング以外の未知の transfer-coding は、正当なパラメータを受理する。未知のコーディングにパラメータがあること自体はエラーにしない。
  - 重複 chunked の拒否とメッセージ、およびトークン順のエラー優先は既存どおり維持する。
- リクエストパーサーの `RequestTransferEncoding` の分類規則 (有効トークンの数と最後のトークンによる `None` / `Chunked` / `UnsupportedCoding` / `FramingFault` の判定) は変更しない。0193 は分類に到達する入力を変える。quoted-string 内のカンマは正しく受理し、パラメータ ABNF 違反、圧縮コーディングのパラメータ、BWS (送信者向け検証時)、chunked のパラメータ、重複 chunked、不正 token は分類より先に `Error::InvalidData` になる。
  - `foo; bar=baz, chunked` のように token パラメータを持つ未知コーディングは、従来どおり HTTP/1.1 の非 CONNECT リクエストで `UnsupportedTransferCoding`、CONNECT / HTTP/1.1 以外で unsupported coding の `InvalidData` になる。
  - `foo; bar="a,b", chunked` のように quoted-string 内にカンマを含む値は、パラメータを正しく受理したうえで同じ分類になる。
  - `gzip; foo=bar` は framing fault の `InvalidData` から圧縮コーディングのパラメータエラーに変わる。`gzip; foo=bar, chunked` は `UnsupportedTransferCoding` から同じエラーに変わる。
- レスポンスパーサーの `TransferEncodingResult` の分類規則 (`None` / `Chunked` / `Other` の判定) も変更しない。0193 は quoted-string 内のカンマを正しく受理し、パラメータエラーを分類より先に返す。`foo; bar=baz, chunked` は `Chunked`、`foo; bar=baz` は `Other`、`gzip; foo=bar` は圧縮コーディングのパラメータエラーになる。
- パラメータの構文エラーは 0144 の構文検証と同じ優先順位で返す。
  - リクエストデコーダーとエンコーダーは、Transfer-Encoding の構文解析が version 検査より先である。レスポンスデコーダーは、0144 と同じく version 検査が Transfer-Encoding の構文解析より先である。
  - パラメータエラーは分類と TE+CL 共存チェックより先に返る。既存の不正 token・chunked パラメータ・重複 chunked の優先順位と、空 TE の扱いは変更しない。
- `src/decoder/head.rs` の `HttpHead::is_chunked` は独自解析をやめ、`parse_transfer_encoding_for_response` の結果が `Ok(TransferEncodingResult::Chunked)` のときだけ true を返す。
  - 受信者向け検証なので BWS を受理する。パラメータ ABNF 違反、圧縮コーディングのパラメータ、quoted-string 内のカンマを decoder と同じ規則で扱い、エラー時は false を返す。
  - 公開シグネチャと「不正な token、重複 chunked、chunked のパラメータは false」という既存の性質を維持し、doc を更新する。
  - `is_chunked` はヘッダー値だけの判定であり、version 検査、HEAD / 304 の bodyless 判定、TE+CL 共存チェックは行わない。`BodyKind` はこれらを含むため、一般に一致を保証しない。HTTP/1.1 の body あり 200 応答で `BodyKind::Chunked` になる場合に一致することをテストする。
- エンコーダーはリクエストとレスポンスで送信者向け検証を使う。パラメータ ABNF 違反、圧縮コーディングのパラメータ、BWS のエラーは
  `EncodeError::InvalidHeaderValue { name: "Transfer-Encoding", value: error.to_string() }` に変換される。
  - リクエストエンコーダーは HTTP/1.1 の非 CONNECT で、`foo; bar=baz, chunked` を従来どおり、`foo; bar="a,b", chunked` を quoted-string の受理後に、どちらも `InvalidHeaderValue` の `unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)` で拒否し、`gzip, chunked` を生成しない。
  - レスポンスエンコーダーは `foo; bar=baz, chunked` と `foo; bar="a,b", chunked` をヘッダー値そのまま、chunked フレーミングで出力する。`foo; bar = baz, chunked` は BWS エラー、`gzip; foo=bar` は圧縮コーディングのパラメータエラーで拒否する。
  - 新しい `EncodeError` variant は追加せず、公開 API のシグネチャも変更しない。
- ドキュメントを更新する。
  - `src/decoder/body.rs` の両パーサー、`src/decoder/head.rs` の `is_chunked`、`src/encoder.rs` の Transfer-Encoding ヘルパーの doc に、
    パラメータ ABNF、quoted-string を考慮したリスト解析、chunked と圧縮コーディングのパラメータ拒否、BWS の受信者 / 送信者の違いを追記する。
    本リリース時点の RFC 9110 Section 10.1.4 / Section 5.6.3 / RFC 9112 Section 6.1 / 7.1 / 7.2 に基づくことと、将来の RFC 改訂や erratum の可能性を明記する。
  - `src/request.rs` と `src/response.rs` の `is_chunked` の doc に、受信者向け検証でヘッダー値が不正な場合は false になること (未対応コーディングを含むだけでは false にせず、chunked が最後なら true)、BWS は受理すること、判定の詳細は `HttpHead::is_chunked` を参照することを追記する。
  - `skills/shiguredo-http11/SKILL.md` の Transfer-Encoding の説明に、非 chunked のパラメータ ABNF 検証、圧縮コーディングのパラメータ拒否、未知コーディングの正当なパラメータ受理、quoted-string 内のカンマ、BWS の受信者 / 送信者の違い、`is_chunked()` の判定を追記する。
    「エンコーダーとデコーダーで Transfer-Encoding の判定が食い違わないようにする」という不変条件にも、受信者が BWS を受理し送信者が BWS を拒否する意図的な差を例外として追記する (または framing 分類に限定する表現にする)。
  - `CHANGES.md` の `## develop` の `[FIX]` に、Transfer-Encoding のパラメータ ABNF 検証、quoted-string を考慮したリスト解析、chunked と圧縮コーディングのパラメータ拒否、BWS の送信者側拒否、`is_chunked` の判定の整合を簡潔に記載する。公開 API と Error variant の変更はないため `[CHANGE]` は追加しない。
- テストを追加・更新する。
  - `tests/test_decoder/body.rs`: リクエストとレスポンスの両方で、非 chunked の不正パラメータ (`gzip;`、`gzip; q`、`gzip; =x`、`gzip; q=`、`gzip; q="unterminated`、
    `gzip; q=bad/value`、`gzip; q=bar=baz`、`gzip; q=bar;`、`gzip;;q=bar`、`gzip; ;q=bar`) が
    `Error::InvalidData("invalid Transfer-Encoding: invalid transfer-coding parameter")` になること、`chunked; q=1` と `chunked;` の既存エラーが維持されることを確認する。
  - `tests/test_decoder/body.rs`: 圧縮コーディング (`gzip`、`GZIP`、`x-gzip`、`deflate`、`compress`、`x-compress`) のパラメータが RFC 9112 Section 7.2 のエラーになること、
    未知コーディング (`foo`) の正当な token 値 / quoted-string 値 / OWS / BWS / 複数パラメータが受理されることを確認する。
  - `tests/test_decoder/body.rs`: quoted-string 内のカンマとエスケープされた引用符 (`foo; bar="a,b", chunked`、`foo; bar="a,\"b\"", chunked`、`foo; bar="a;b", chunked`) が
    リスト区切りやパラメータ区切りとして扱われず、レスポンスが `Chunked` としてデコードできることを確認する。`, chunked` がない場合は `Other` (close-delimited) になることも確認する。
  - `tests/test_decoder/body.rs`: リクエストで `foo; bar="a,b", chunked` が `UnsupportedTransferCoding` になり、`foo; bar=baz` が framing fault になることを確認する。
    受信者向け検証では `foo; bar = baz, chunked` の BWS が受理されることも確認する (レスポンスは `Chunked`、リクエストは `UnsupportedTransferCoding` になる)。
  - `tests/test_decoder/body.rs`: HTTP/1.0 の 200 応答に `Transfer-Encoding: gzip; q` を付けた場合は、パラメータエラーより version エラーが先になることを確認する。
    HTTP/1.1 のリクエストとレスポンスで、`gzip; q` と Content-Length を併記した場合はパラメータエラーが共存エラーより先になることを確認する。
  - `tests/test_decoder/connect.rs` と `tests/test_decoder/decode_body.rs`: 既存の構文エラー優先テストに、パラメータ ABNF 違反 (`gzip; q`) と圧縮コーディングのパラメータ (`gzip; foo=bar`) のケースを追加し、
    CONNECT / HTTP/1.0 / RTSP でもパラメータエラーが unsupported coding の分類より先に返ることを確認する。正当な quoted-string パラメータを持つ `foo; bar="a,b", chunked` は、パラメータを正しく受理したうえで unsupported coding になることを確認する。
  - `tests/test_encoder/transfer_encoding.rs`: リクエストとレスポンスの各エンコード経路で、パラメータ ABNF 違反、圧縮コーディングのパラメータ、BWS が
    `InvalidHeaderValue` の `value` に固定メッセージで現れること、パラメータエラーが分類や Content-Length 共存より先に返ること、
    既存の chunked / 不正 token / 重複 chunked のメッセージが維持されることを確認する。
  - `tests/test_encoder/transfer_encoding.rs`: レスポンスエンコーダーで `foo; bar=baz, chunked` と `foo; bar="a,b", chunked` がヘッダー値を保持して chunked フレーミングで出力されること、
    `foo; bar = baz, chunked` が BWS エラーで拒否されることを確認する。リクエストエンコーダーで `foo; bar="a,b", chunked` が
    `InvalidHeaderValue` の unsupported coding メッセージになることも確認する。
  - `tests/test_encoder/transfer_encoding.rs`: `gzip; q = bad/value` は BWS よりパラメータ ABNF 違反、`gzip; foo = bar` は圧縮コーディングのパラメータより BWS、
    `gzip; foo = bar; baz` は BWS より後続パラメータの ABNF 違反、`chunked; foo = bar` は BWS より chunked のパラメータエラーを返すことを確認する。既存の version 優先テストにパラメータ ABNF 違反と BWS のケースを追加し、
    HTTP/1.0 / RTSP でも構文エラーが version エラーより先に返ることを確認する。
  - `tests/test_request.rs` と `tests/test_response.rs`: `Request::is_chunked()` / `Response::is_chunked()` が `foo; bar="a,b", chunked` と
    `foo; bar = baz, chunked` で true になり、`gzip; foo=bar, chunked` と `foo; q, chunked` で false になることを確認する。
    HTTP/1.1 の 200 応答で `foo; bar="a,b", chunked` をデコードしたとき、`BodyKind::Chunked` と `ResponseHead::is_chunked()` が true になることも `tests/test_decoder/body.rs` で確認する。
    HEAD / 304 は `BodyKind::None` のまま `is_chunked()` が true になる既存挙動を維持し、一般の一致を前提にしない。
  - 既存の Transfer-Encoding テストと PBT がすべて成功することを確認する。

## 変更対象

- `src/decoder/body.rs` (共通ヘルパー、リクエスト / レスポンスパーサー、受信者 / 送信者向け検証、doc)
- `src/decoder/head.rs` (`HttpHead::is_chunked` の共通化、doc)
- `src/decoder.rs` (送信者向けパーサーの crate 内部 re-export)
- `src/encoder.rs` (送信者向け検証、doc)
- `src/request.rs` (`is_chunked` の doc)
- `src/response.rs` (`is_chunked` の doc)
- `tests/test_decoder/body.rs`
- `tests/test_decoder/connect.rs`
- `tests/test_decoder/decode_body.rs`
- `tests/test_encoder/transfer_encoding.rs`
- `tests/test_request.rs`
- `tests/test_response.rs`
- `skills/shiguredo-http11/SKILL.md`
- `CHANGES.md`
- `issues/0193-fix-transfer-coding-parameter-validation.md` (解決方法と Completed)

## 完了条件

- `Transfer-Encoding` の各要素が quoted-string を考慮して分割され、`;` の前のベースコーディングが token として検証される
- 非 chunked のパラメータが `token BWS "=" BWS ( token / quoted-string )` と `OWS ";" OWS` の ABNF で検証され、`gzip;`、`gzip; q`、`gzip; =x`、値のない `=`、不正な token、
  閉じていない quoted-string、余分な `=`、末尾の `;`、空のパラメータ要素 (`foo;;bar=baz`、`foo; ;bar=baz`) が
  `Error::InvalidData("invalid Transfer-Encoding: invalid transfer-coding parameter")` で拒否される
- リクエストとレスポンスの両方のパーサーが同じ ABNF 検証を行い、quoted-string 内のカンマを含む `foo; bar="a,b", chunked` が正しく受理される。`, chunked` がない場合はレスポンスが `Other` (close-delimited) になる
- 受信者向け検証では、未知の transfer-coding (`foo`) の正当な token 値・quoted-string 値・OWS / BWS を含むパラメータが受理され、`foo; bar=baz, chunked` の分類が既存どおり HTTP/1.1 の非 CONNECT リクエストで `UnsupportedTransferCoding`、レスポンスで `Chunked` になる
- chunked のパラメータは既存のメッセージの `Error::InvalidData` で拒否され、`chunked; q=1` と `chunked;` の挙動が維持される
- 圧縮コーディング (`compress` / `x-compress` / `deflate` / `gzip` / `x-gzip`) のパラメータは RFC 9112 Section 7.2 の SHOULD に従って拒否される。大文字小文字は区別しない
- 圧縮コーディングのパラメータは `Error::InvalidData("invalid Transfer-Encoding: compression coding does not accept parameters (RFC 9112 Section 7.2)")` になる
- 受信者向け検証 (デコーダーと `HttpHead::is_chunked`) は `=` 前後の BWS を受理し、送信者向け検証 (エンコーダー) は BWS を
  `Error::InvalidData("invalid Transfer-Encoding: BWS is not allowed in transfer-coding parameter (RFC 9110 Section 5.6.3)")` で拒否する
- 送信者向け検証でパラメータ ABNF 違反と BWS が同時に成立する場合は ABNF 違反を先に返し、BWS は圧縮コーディングのパラメータ拒否より先に返る。chunked のパラメータは BWS より先に既存エラーになる
- パラメータの ABNF 違反、圧縮コーディングのパラメータ、BWS のエラーメッセージに、未信頼の入力値が含まれない
- 0144 の分類規則 (chunked の位置と未対応コーディングの判定) 自体は変更しない。quoted-string 内のカンマを含む値は従来の不正 token から分類可能な入力に変わり、パラメータ ABNF 違反、圧縮コーディングのパラメータ、送信者向け BWS は分類前に `Error::InvalidData` になる。パラメータエラーは分類と TE+CL 共存チェックより先に返る。リクエストデコーダーとエンコーダーでは version 検査より先、レスポンスデコーダーでは version 検査より後になる
- `HttpHead::is_chunked` が `parse_transfer_encoding_for_response` と同じ判定を行い、`foo; bar="a,b", chunked` と `foo; bar = baz, chunked` で true、`gzip; foo=bar, chunked` と `foo; q, chunked` で false になる。HTTP/1.1 の body あり 200 応答で `BodyKind::Chunked` と true が一致し、HEAD / 304 の `BodyKind::None` とは一致しなくてよい
- エンコーダーのリクエスト / レスポンスの各経路で同じ送信者向け検証が行われ、パラメータ ABNF 違反、圧縮コーディングのパラメータ、BWS が `EncodeError::InvalidHeaderValue { name: "Transfer-Encoding", value: ... }` で拒否される
- レスポンスエンコーダーは `foo; bar=baz, chunked` と `foo; bar="a,b", chunked` をヘッダー値そのままで chunked フレーミングとして出力する。リクエストエンコーダーは従来どおり chunked 以外のコーディングを `InvalidHeaderValue` で拒否し、`gzip, chunked` を生成しない
- `Error` / `EncodeError` の variant と公開 API のシグネチャを変更しない
- 既存の Transfer-Encoding のテストと PBT がすべて成功する
- `src/decoder/body.rs`、`src/decoder/head.rs`、`src/encoder.rs` の doc が、本リリース時点の RFC 9110 Section 10.1.4 / Section 5.6.3 / RFC 9112 Section 6.1 / 7.1 / 7.2 に基づくことと将来の RFC 改訂・erratum の可能性を記載し、実装と一致する。`src/request.rs` と `src/response.rs` の `is_chunked` の doc も実装と一致する
- `skills/shiguredo-http11/SKILL.md` の Transfer-Encoding の説明が実装と一致する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0144-fix-unsupported-transfer-coding.md
- issues/closed/0129-fix-empty-transfer-encoding.md
- issues/closed/0131-fix-connect-request-framing.md
- issues/closed/0133-fix-http10-transfer-encoding.md
- issues/closed/0165-fix-trailer-prohibited-field-list.md
- issues/closed/0166-fix-decoder-error-display-control-chars.md
