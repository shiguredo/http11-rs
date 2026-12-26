# HTTP/1.0 の Transfer-Encoding の送受信チェックを揃える

- Created: 2026-12-19
- Completed: 2026-12-27
- Branch: feature/fix-http10-transfer-encoding
- Polished: 2026-12-27

## 目的

RFC 9112 Section 6.1 は、Transfer-Encoding を含む HTTP/1.0 メッセージを framing fault として扱い、Content-Length があっても接続を閉じることを求めている。
現在、デコーダはリクエストとボディのあるレスポンスでは HTTP/1.1 以外の Transfer-Encoding を拒否するが、レスポンスの bodyless 応答 (HEAD / 1xx / 204 / 304) と CONNECT 2xx 応答では version 検査より先に判定が返るため検出しない。
また、エンコーダは `encode_request` / `encode_request_headers` / `encode_response` / `encode_response_headers` のいずれも HTTP/1.0 / RTSP/1.0 などのメッセージに Transfer-Encoding を生成できる。
送信側と受信側で判定を揃える。

## 根拠

- RFC 9112 Section 6.1
  - "A client MUST NOT send a request containing Transfer-Encoding unless it knows the server will handle HTTP/1.1 requests (or later minor revisions)"
  - "A server MUST NOT send a response containing Transfer-Encoding unless the corresponding request indicates HTTP/1.1 (or later minor revisions)."
  - "A server or client that receives an HTTP/1.0 message containing a Transfer-Encoding header field MUST treat the message as if the framing is faulty, even if a Content-Length is present, and close the connection after processing the message."
- RFC 2326 Section 5 は RTSP/1.x で Transfer-Encoding を定義していない。本ライブラリは RTSP 対応を意図しているため、RTSP に Transfer-Encoding を生成・受理しない方針が必要である。
- HTTP/1.1 完全一致以外を拒否する方針は、issues/closed/0046-fix-transfer-encoding-only-http11.md と issues/closed/0130-fix-http-version-host-validation.md で定めた version 判定を踏襲する。

## 現状

- issues/closed/0129-fix-empty-transfer-encoding.md で `has_transfer_encoding_header` が導入され、空の Transfer-Encoding もヘッダー存在として扱う実装が完了している。
  `RequestDecoder::determine_body_kind` は `resolve_body_headers_for_request` で空や未対応 coding の Transfer-Encoding を拒否したうえで、chunked の場合は `version != "HTTP/1.1"` で拒否する。
  CONNECT リクエストでは 0131 の `validate_connect_request_framing` が Transfer-Encoding の存在を拒否する。
  したがってリクエストデコーダは、通常リクエスト・空の Transfer-Encoding・CONNECT リクエストのいずれについても、HTTP/1.0 / RTSP などの Transfer-Encoding を既に拒否している。
- `src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` は、0132 の変更後も CONNECT 2xx 判定 → bodyless 早期リターン (HEAD / 1xx / 204 / 304) → HTTP/1.1 以外の Transfer-Encoding 検査の順で判定する。
  そのため次の入力がすべて成功する (CONNECT 2xx は Tunnel、bodyless は None になる)。

```text
HTTP/1.0 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n
HTTP/1.0 304 Not Modified\r\nTransfer-Encoding: chunked\r\n\r\n
HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n   (set_request_method("HEAD"))
HTTP/1.0 100 Continue\r\nTransfer-Encoding: chunked\r\n\r\n
HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n   (set_request_method("CONNECT"))
HTTP/1.0 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n   (set_request_method("CONNECT"))
```

- `src/encoder.rs` の `encode_request`、`encode_request_headers`、`encode_response`、`encode_response_headers` は Transfer-Encoding の構文検証を行うが、メッセージの version が HTTP/1.1 完全一致かどうかを確認していない。
  `Request::with_version(Method::POST, "/", "HTTP/1.0")` や `Response::with_version("HTTP/1.0", 200, "OK")` に `Transfer-Encoding: chunked` を付けてエンコードできる。
  ただし既存の検証により、CONNECT リクエストの有効な Transfer-Encoding は 0131 の `ConnectRequestWithContent`、
  1xx / 204 と空ボディの 205 の Transfer-Encoding は `ForbiddenTransferEncoding`、Transfer-Encoding と Content-Length の共存は
  `ConflictingTransferEncodingAndContentLength` で先行して拒否される。非空ボディの 205 では `encode_response` の
  `ForbiddenBodyFor205` が先行する。
- 0129 の設計方針は、当時「encoder の受理範囲は変更しない。レスポンスは既存どおり空の Transfer-Encoding を許可する」としていた。
  本 issue は、HTTP/1.1 完全一致以外の通常レスポンス (1xx / 204 / 205 を除く) では空の Transfer-Encoding も version 検査で拒否するよう上書きする。
  HTTP/1.1 の通常レスポンス (1xx / 204 / 205 を除く) で空の Transfer-Encoding を受理する既存挙動は維持する。
  HTTP/1.1 の 1xx / 204 と空ボディの 205 の空の Transfer-Encoding は既存どおり `ForbiddenTransferEncoding` で拒否される。
  非空ボディの 205 + Transfer-Encoding は `encode_response` で `ForbiddenBodyFor205` が先行し、`encode_response_headers` は
  ボディを見ないため `ForbiddenTransferEncoding` になる。
- `tests/test_encoder/main.rs` の `test_encode_request_transfer_encoding_chunked_with_body` などは HTTP/1.1 のみを対象にしており、通常リクエスト・レスポンスの送信側で HTTP/1.0 / RTSP の Transfer-Encoding を拒否するテストはない。
  `tests/test_encoder/connect.rs` の `test_encode_request_connect_rejects_content` は HTTP/1.0 CONNECT + Transfer-Encoding が `ConnectRequestWithContent` になることを固定している。
  RTSP/1.0 CONNECT + Transfer-Encoding のケースは追加する。
- `tests/test_decoder/body.rs` と `tests/test_decoder/decode_body.rs` はボディのある HTTP/1.0 レスポンスとリクエスト、および HTTP/1.1 以外の version の Transfer-Encoding 拒否を固定している。
  `tests/test_decoder/body.rs` の `test_204_ignores_invalid_te`、`test_204_ignores_te_and_cl`、PBT `prop_1xx_ignores_invalid_te` は HTTP/1.1 の bodyless 応答の既存挙動であり、本 issue では変更しない。

## 設計方針

### エンコーダ

- `encode_request`、`encode_request_headers`、`encode_response`、`encode_response_headers` の 4 関数すべてで、Transfer-Encoding ヘッダーが存在し、version が `"HTTP/1.1"` 完全一致でない場合は `EncodeError::InvalidHeaderValue` を返す。
  `name` は `"Transfer-Encoding"`、`value` は `"Transfer-Encoding is only defined for HTTP/1.1"` とする。
  `Request::encode` / `Request::encode_headers` / `Response::encode` / `Response::encode_headers` はそれぞれ対応する関数を呼ぶため、同じ挙動になる。
  ただし CONNECT + 有効な Transfer-Encoding は `ConnectRequestWithContent`、1xx / 204 / 空ボディの 205 + 有効な Transfer-Encoding は
  `ForbiddenTransferEncoding`、非空ボディの 205 + 有効な Transfer-Encoding は `encode_response` で `ForbiddenBodyFor205` が先行する。
  Transfer-Encoding と Content-Length の共存は `ConflictingTransferEncodingAndContentLength`、
  Transfer-Encoding の構文違反は `InvalidHeaderValue` (version エラーとは異なる value) が version 検査より先に返る。
- 新しい `EncodeError` variant は追加しない。Transfer-Encoding の構文検証・空値・未対応 coding も既存どおり `InvalidHeaderValue` を使っており、公開 enum の後方互換のない変更を避けるためである。`CHANGES.md` は `[FIX]` のみとする。
- ヘッダー存在判定は `has_header("Transfer-Encoding")` (エンコーダ) を使い、空の Transfer-Encoding も存在として扱う。
  HTTP/1.1 以外の通常レスポンス (1xx / 204 / 205 を除く) では空の Transfer-Encoding も version 検査で拒否する。
  HTTP/1.1 の通常レスポンス (1xx / 204 / 205 を除く) の空の Transfer-Encoding は 0129 の既存挙動を維持する。
  1xx / 204 と空ボディの 205 の空の Transfer-Encoding は既存どおり `ForbiddenTransferEncoding` で拒否される。
  非空ボディの 205 + Transfer-Encoding は `encode_response` で `ForbiddenBodyFor205` が先行し、`encode_response_headers` は
  `ForbiddenTransferEncoding` になる。
  リクエストの空の Transfer-Encoding は既存どおり `InvalidHeaderValue` (`value = "empty or unsupported Transfer-Encoding"`) で拒否される。
- 検証順序は、既存のエラー優先順位を維持するため、4 関数とも既存の検証の後ろに version 検査を置く。
  - リクエスト: Transfer-Encoding の構文検証 → Transfer-Encoding と Content-Length の共存検証 → Content-Length の ABNF 検証 → CONNECT の content 禁止判定 → version 検査。
    CONNECT + HTTP/1.0 / RTSP + 有効な Transfer-Encoding は 0131 の `ConnectRequestWithContent` のままにする。TE の構文違反・TE + CL 共存のエラーも従来どおり優先する。
  - レスポンス: Transfer-Encoding の構文検証 → Transfer-Encoding と Content-Length の共存検証 → 1xx / 204 の Transfer-Encoding 禁止 → 1xx / 204 の Content-Length 禁止 → 205 の制約 → Content-Length の ABNF 検証 → version 検査。
    HTTP/1.0 / RTSP の 1xx / 204 / 空ボディの 205 + Transfer-Encoding は従来どおり `ForbiddenTransferEncoding`、TE + CL 共存は
    `ConflictingTransferEncodingAndContentLength` を優先する。非空ボディの 205 は `encode_response` で `ForbiddenBodyFor205` が先行する。
- version 判定は `version != "HTTP/1.1"` の完全一致とし、HTTP/1.0、HTTP/0.9、RTSP/1.0、RTSP/2.0、独自プロトコル、および将来の HTTP/1.2 以降を対象にする。HTTP/1.2 が将来定義された場合の扱いは別途決定する (将来変更される可能性がある)。
- `encode_request`、`encode_request_headers`、`encode_response`、`encode_response_headers` の doc コメントに、Transfer-Encoding は HTTP/1.1 完全一致以外で拒否することを追記する。

### デコーダ

- `RequestDecoder` は変更しない。HTTP/1.0 / RTSP の通常リクエスト・空の Transfer-Encoding・CONNECT リクエストの既存の拒否挙動とエラー優先順位 (0131 の CONNECT content 禁止を含む) を維持する。
- `ResponseDecoder::determine_body_kind` の先頭で、version が `"HTTP/1.1"` 完全一致でなく `has_transfer_encoding_header` が true の場合は `Error::InvalidData("Transfer-Encoding is only defined for HTTP/1.1".to_string())` を返す。
  この version 検査は 0132 の CONNECT 2xx 判定と bodyless 早期リターン (HEAD / 1xx / 204 / 304) の両方より前に置く。0179 の bodyless フレーミング検証もこの version 検査より後に置く前提とする。
  したがって HTTP/1.0 / RTSP などの HEAD 応答、1xx、204、304、CONNECT 2xx に Transfer-Encoding が付いている場合は、0179 や status ごとの拒否より先に version 検査のエラーになる。空の Transfer-Encoding も拒否する。
- HTTP/1.1 の bodyless 応答・CONNECT 2xx 応答・通常レスポンスの既存挙動は変更しない。HTTP/1.1 の CONNECT 2xx では 0132 のとおり Transfer-Encoding と Content-Length を除去して `BodyKind::Tunnel` を返し、HTTP/1.1 の bodyless 応答では 0179 の対応まで従来どおり `BodyKind::None` を返す。
- `ResponseDecoder::determine_body_kind` の doc コメントの判定順序を「1. HTTP/1.1 以外の Transfer-Encoding は framing fault、2. CONNECT 2xx はトンネル、3. HEAD / 1xx / 204 / 304 はボディなし、4. item 3〜8 の解析」に更新し、0133 未実装を前提としたコメントを削除する。

### ドキュメント

- `skills/shiguredo-http11/SKILL.md` に、Transfer-Encoding は HTTP/1.1 完全一致以外の version では送信側 (4 関数) と受信側 (レスポンスの bodyless / CONNECT 2xx を含む) で拒否されることを記載する。
  HTTP/1.1 の通常レスポンス (1xx / 204 / 205 を除く) の空の Transfer-Encoding は既存どおり受理され、
  1xx / 204 と空ボディの 205 の空の Transfer-Encoding は `ForbiddenTransferEncoding` で拒否されることも明記する。
  非空ボディの 205 + Transfer-Encoding は `encode_response` で `ForbiddenBodyFor205` が先行する (公開 doc では `encode_response` と
  `encode_response_headers` の差も説明する)。
  既存の「レスポンスでは chunked 以外の Transfer-Encoding を close-delimited として扱う」「HEAD 応答は Transfer-Encoding に関係なく `BodyKind::None` になる」「CONNECT 2xx は Transfer-Encoding を無視して `BodyKind::Tunnel` になる」「close-delimited ボディ」の節と `encode_request()` / `encode_response()` の検証一覧にも、HTTP/1.1 完全一致以外の Transfer-Encoding はエラーになる条件を追記し、無条件記述を残さない。
- `src/encoder.rs` の 4 関数、`src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` / `ResponseDecoder::set_request_method` / `ResponseDecoder::is_tunnel`、`src/decoder/body.rs` の `BodyKind::CloseDelimited` / `BodyKind::Tunnel` の doc コメントを更新する。
- `CHANGES.md` の `## develop` に `[FIX]` を追記する。新しい variant を追加しないため `[CHANGE]` は追記しない。

### 変更対象

- `src/encoder.rs`: Transfer-Encoding の version 検証ヘルパーを追加し、`encode_request`、`encode_request_headers`、`encode_response`、`encode_response_headers` の既存検証の後ろから呼ぶ。4 関数の doc コメントを更新する。
- `src/decoder.rs`: `has_transfer_encoding_header` を encoder から再利用できるよう `pub(crate)` の re-export に追加する (必要に応じて)。
- `src/decoder/response.rs`: `ResponseDecoder::determine_body_kind` の version 検査を先頭へ移動し、`has_transfer_encoding_header` を使う。doc コメントとインラインコメントを更新する。
  `ResponseDecoder::set_request_method` と `ResponseDecoder::is_tunnel` の doc も、HTTP/1.1 完全一致以外で Transfer-Encoding が付く場合は version 検査でエラーになる条件に合わせて更新する。
- `src/decoder/body.rs`: `BodyKind::CloseDelimited` と `BodyKind::Tunnel` の doc に、HTTP/1.1 完全一致以外で Transfer-Encoding が付く場合は version 検査でエラーになる条件を反映する。
- `skills/shiguredo-http11/SKILL.md`: Transfer-Encoding の version 制約 (送信側 4 関数、受信側 bodyless / CONNECT 2xx、空の Transfer-Encoding の扱い) を記載する。
- `tests/test_encoder/main.rs`: 次のテストを追加する。
  - 既存のエラーが先行しない通常のリクエスト / レスポンス
    (CONNECT リクエスト、1xx / 204 / 205 レスポンス、Transfer-Encoding の構文違反、Transfer-Encoding と Content-Length の共存、
    リクエストの空 Transfer-Encoding を除く) で、HTTP/1.0 / RTSP/1.0 / HTTP/0.9 などの Transfer-Encoding が
    4 関数と `Request::encode` / `Request::encode_headers` / `Response::encode` / `Response::encode_headers` のすべてで
    `InvalidHeaderValue { name: "Transfer-Encoding", value: "Transfer-Encoding is only defined for HTTP/1.1" }` になることを検証する。
  - 上記の例外 (CONNECT は `ConnectRequestWithContent`、1xx / 204 / 空ボディの 205 + 有効な Transfer-Encoding は `ForbiddenTransferEncoding`、
    非空ボディの 205 + Transfer-Encoding の `encode_response` は `ForbiddenBodyFor205`、Transfer-Encoding と Content-Length の共存は
    `ConflictingTransferEncodingAndContentLength`、リクエストの空 Transfer-Encoding は `InvalidHeaderValue` の既存 value) が従来どおり優先されることを検証する。
  - HTTP/1.1 の既存受理、HTTP/1.0 / RTSP の通常レスポンスの空 Transfer-Encoding 拒否、HTTP/1.1 の通常レスポンスの空 Transfer-Encoding 受理、
    HTTP/1.1 の 1xx / 204 / 空ボディの 205 の空 Transfer-Encoding 拒否を検証する。
- `tests/test_decoder/body.rs`: HTTP/1.0 / RTSP の HEAD 応答、1xx、204、304、CONNECT 2xx (200 / 204) に Transfer-Encoding (chunked と空) が付いている場合に `Error::InvalidData` と `"Transfer-Encoding is only defined for HTTP/1.1"` になるテストを追加する。HTTP/1.1 の既存テストと PBT の既存挙動は維持する。
- `tests/test_encoder/connect.rs`: 既存の `test_encode_request_connect_rejects_content` を維持し、RTSP/1.0 CONNECT + 有効な Transfer-Encoding も `encode_request` / `encode_request_headers` で `ConnectRequestWithContent` になるケースを追加する。
- `tests/test_decoder/connect.rs`: 0131 の CONNECT + HTTP/1.0 / RTSP + Transfer-Encoding 拒否テストが維持されることを確認する (既存テストを変更しない)。
- PBT: `pbt/tests/prop_decoder/response/status_line.rs` の `prop_response_te_rejected_for_non_http11` (status 200)、
  `pbt/tests/prop_decoder/head.rs` の `prop_transfer_encoding_empty_value_rejected` など、`pbt/tests/prop_decoder/request.rs`、
  `pbt/tests/prop_decoder/response/body_decoding.rs`、`pbt/tests/prop_encoder.rs` の既存 HTTP/1.1 と version 拒否の PBT が成功することを確認する。
  HTTP/1.0 + Transfer-Encoding を成功として固定している PBT がないことを、Transfer-Encoding を扱う全 PBT ファイルで確認する。
- `CHANGES.md`: `## develop` に `[FIX]` を追記する。

### 関連 issue

- 0131 は CONNECT リクエストの content 禁止で、本 issue のエンコーダ version 検査より先に `ConnectRequestWithContent` を返す契約を維持する。
- 0132 は HTTP/1.1 の CONNECT 2xx (204 を含む) のトンネル遷移と TE/CL 除去を扱う。本 issue の version 検査は 0132 の CONNECT 2xx 判定より先に置く。
- 0134 はエンコーダの 304 Content-Length 検証、0135 はエンコーダの重複 Content-Length 検証であり、本 issue の Transfer-Encoding version 検査とは独立している。検証順序は既存エラーを優先する方針で整合させる。
- 0179 は HTTP/1.1 を含む bodyless レスポンスのフレーミング検証を扱う。本 issue の version 検査を 0179 の検証より先に置く。
- 0157 は RFC 9931 と `is_tunnel` ドキュメントを扱う。本 issue の変更とは独立している。

## 完了条件

- 既存のエラーが先行しない通常のリクエスト / レスポンス
  (CONNECT リクエスト、1xx / 204 / 205 レスポンス、Transfer-Encoding の構文違反、Transfer-Encoding と Content-Length の共存、
  リクエストの空 Transfer-Encoding を除く) で、HTTP/1.0 / RTSP/1.0 / HTTP/0.9 などの Transfer-Encoding が
  `encode_request` / `encode_request_headers` / `encode_response` / `encode_response_headers` のすべてで
  `EncodeError::InvalidHeaderValue { name: "Transfer-Encoding", value: "Transfer-Encoding is only defined for HTTP/1.1" }` になる
- `Request::encode` / `Request::encode_headers` / `Response::encode` / `Response::encode_headers` のすべてでも、対応する関数と同じ結果になる
  (CONNECT + Transfer-Encoding は `ConnectRequestWithContent`、1xx / 204 / 空ボディの 205 + Transfer-Encoding は
  `ForbiddenTransferEncoding`、非空ボディの 205 + Transfer-Encoding の `Response::encode` は `ForbiddenBodyFor205` を含む)
- HTTP/1.0 / RTSP/1.0 の通常レスポンス (1xx / 204 / 205 を除く) の空の Transfer-Encoding は version の `InvalidHeaderValue` でエラーになる。HTTP/1.1 の通常レスポンス (1xx / 204 / 205 を除く) の空の Transfer-Encoding は既存どおり受理され、HTTP/1.1 の 1xx / 204 と空ボディの 205 の空の Transfer-Encoding は既存どおり `ForbiddenTransferEncoding` になる
- CONNECT + HTTP/1.0 / RTSP/1.0 + 有効な Transfer-Encoding が `encode_request` / `encode_request_headers` / `Request::encode` / `Request::encode_headers` で `EncodeError::ConnectRequestWithContent` のままになる (0131 の優先順位)
- 構文が有効な Transfer-Encoding を持つ HTTP/1.0 / RTSP の 1xx / 204 / 205 (205 は空ボディ) が `ForbiddenTransferEncoding`、Transfer-Encoding と Content-Length の共存が `ConflictingTransferEncodingAndContentLength` のままになる
- HTTP/1.0 / RTSP のリクエストの空 Transfer-Encoding が `InvalidHeaderValue` の既存 value で拒否され、HTTP/1.1 のリクエスト / レスポンスの Transfer-Encoding (chunked、close-delimited、空値) の既存挙動 (1xx / 204 / 205 の拒否を含む) が壊れない
- HTTP/1.0 / RTSP/1.0 の HEAD 応答、1xx、204、304、CONNECT 2xx (200 / 204) に Transfer-Encoding (chunked と空) が付いている場合に、`ResponseDecoder::decode_headers` が `Error::InvalidData("Transfer-Encoding is only defined for HTTP/1.1")` を返す
- HTTP/1.0 の CONNECT リクエスト + Transfer-Encoding と空の Transfer-Encoding の既存の拒否挙動、および HTTP/1.1 の既存の bodyless / CONNECT 2xx / 通常レスポンスのテストが成功する
- `src/encoder.rs` の 4 関数、`src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` / `ResponseDecoder::set_request_method` / `ResponseDecoder::is_tunnel`、`src/decoder/body.rs` の `BodyKind::CloseDelimited` / `BodyKind::Tunnel` の doc、`skills/shiguredo-http11/SKILL.md` が新しい version 制約を説明し、無条件の記述が残っていない
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `src/encoder.rs` に `validate_transfer_encoding_version` を追加し、`encode_request`、`encode_request_headers`、`encode_response`、`encode_response_headers` の既存検証の後ろから呼ぶようにした。Transfer-Encoding ヘッダーの存在判定には decoder の `has_transfer_encoding_header` を `pub(crate)` で共有し、空の Transfer-Encoding もヘッダー存在として扱う。
  HTTP/1.1 完全一致以外の version で Transfer-Encoding が存在する場合は `EncodeError::InvalidHeaderValue { name: "Transfer-Encoding", value: "Transfer-Encoding is only defined for HTTP/1.1" }` を返す。新しい `EncodeError` variant は追加していない。
- 検証順序は既存のエラー優先順位を維持した。リクエストは TE 構文 → TE と CL の共存 → CL の ABNF → CONNECT の content 禁止 → version 検査、レスポンスは TE 構文 → TE と CL の共存 → 1xx / 204 の TE 禁止 → 1xx / 204 の CL 禁止 → 205 の制約 → CL の ABNF → version 検査である。
  CONNECT + HTTP/1.0 / RTSP + 有効な TE は `ConnectRequestWithContent`、1xx / 204 と空ボディの 205 + 有効な TE は
  `ForbiddenTransferEncoding`、非空ボディの 205 + TE は `encode_response` が `ForbiddenBodyFor205` で
  `encode_response_headers` が `ForbiddenTransferEncoding`、TE と CL の共存は
  `ConflictingTransferEncodingAndContentLength`、リクエストの空 TE は既存の `InvalidHeaderValue` value が優先される。
- `src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` で、version を引数として受け取り、先頭で HTTP/1.1 完全一致以外かつ Transfer-Encoding ヘッダー存在時に `Error::InvalidData("Transfer-Encoding is only defined for HTTP/1.1")` を返すようにした。
  これにより CONNECT 2xx 判定と HEAD / 1xx / 204 / 304 の bodyless 早期リターンより前に version 検査が実行され、HTTP/1.0 / RTSP などの bodyless 応答と CONNECT 2xx 応答に付いた TE (chunked と空の両方) も拒否される。HTTP/1.1 の既存挙動と `RequestDecoder` の挙動は変更していない。
- `src/decoder/response.rs` の `determine_body_kind` doc の判定順序と接続クローズ責務、`set_request_method` / `is_tunnel` doc、
  `src/decoder/body.rs` の `BodyKind::CloseDelimited` / `Tunnel` doc、`src/decoder/body.rs` の `has_transfer_encoding_header` doc、
  `src/error.rs` の `InvalidHeaderValue` doc、`src/encoder.rs` の 4 関数と wrapper
  (`Request::encode` / `encode_headers`、`Response::encode` / `encode_headers`) の doc を実装に合わせて更新した。
  `skills/shiguredo-http11/SKILL.md` には version 制約、空 TE の扱い、エンコーダーとデコーダーの bodyless / CONNECT 2xx / close-delimited の差、既存エラー優先順位、受信側の接続クローズ責務を記載し、`CHANGES.md` の `## develop` に `[FIX]` を追記した。
- `tests/test_encoder/transfer_encoding.rs` を追加し、HTTP/1.0 / HTTP/0.9 / RTSP/1.0 / RTSP/2.0 / FOO/1.1 / HTTP/1.2 の
  リクエスト・レスポンスで 4 関数と wrapper 4 経路が version エラーになること、空 TE の version 制約、HTTP/1.1 の空 TE と 304 の受理、
  1xx / 204 / 205 + 空 TE の既存エラー、省略ボディ (`omit_body(true)`) の version 検査、CONNECT の優先順位、TE と CL の共存、
  リクエストとレスポンスの TE 構文違反が version 検査より先になることを検証した。
  `tests/test_encoder/connect.rs` の既存 HTTP/1.0 CONNECT + TE テストを HTTP/1.0 と RTSP/1.0 の 4 経路検証に拡張した。
  `tests/test_decoder/body.rs` では HTTP/1.0 と RTSP/1.0 の HEAD / 100 / 101 / 204 / 304 / CONNECT 200 / CONNECT 204 に chunked と空 TE を付けた 28 ケース、HTTP/0.9 と HTTP/1.2 の HEAD 代表ケースで `Error::InvalidData` と `!is_tunnel()` を検証した。
- `/review-diff-code` は 3 周と最終確認を 2 レビュアーずつ実施し、致命的・重要の指摘が 0 件になるまで修正した。
- `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace --exclude shiguredo_tokio_http11` (test_decoder 224 件、test_encoder 123 件、PBT を含む)、
  `cargo test -p shiguredo_tokio_http11 --lib` (41 件)、`prek run --files <変更ファイル>` が成功した。
  Docker / nginx が必要な nginx 結合テストはローカル環境では実行できないため CI で確認する。
