# CONNECT リクエストのフレーミング検証をバイパスするのを修正する

- Created: 2026-12-19
- Completed: 2026-12-27
- Branch: feature/fix-connect-request-framing
- Polished: 2026-12-27

## 目的

`RequestDecoder` は CONNECT リクエストを受信すると `determine_body_kind` を呼ばずに即座に `BodyKind::Tunnel` へ遷移し、Content-Length の文法検証、Transfer-Encoding の検証、Transfer-Encoding と Content-Length の競合検出、HTTP/1.1 完全一致以外の Transfer-Encoding 検査をすべて飛ばしている。
RFC 9112 Section 6 はリクエストのメッセージフレーミングがメソッド意味論から独立しているとし、Section 6.3 は不正な Content-Length や Transfer-Encoding と Content-Length の競合をエラーとして扱う方針を示している。
また RFC 9110 Section 9.3.6 は `"A CONNECT request message does not have content."` としており、CONNECT リクエストに content を宣言するフレーミング (0 以外の Content-Length や Transfer-Encoding) を無視してヘッダー終端以降をトンネルデータとして扱うことはできない。
CONNECT でもフレーミングヘッダーを検証し、content を宣言する CONNECT をエラーにする。あわせてエンコーダでも同じ方針を適用し、送受信のフレーミング解釈を一致させる。

## 根拠

- RFC 9112 Section 6
  - "The presence of a message body in a request is signaled by a Content-Length or Transfer-Encoding header field. Request message framing is independent of method semantics."
- RFC 9112 Section 6.1
  - "A client MUST NOT send a request containing Transfer-Encoding unless it knows the server will handle HTTP/1.1 requests (or later minor revisions); such knowledge might be in the form of specific user configuration or by remembering the version of a prior received response."
  - "A server MAY reject a request that contains both Content-Length and Transfer-Encoding or process such a request in accordance with the Transfer-Encoding alone. Regardless, the server MUST close the connection after responding to such a request to avoid the potential attacks."
  - "A server or client that receives an HTTP/1.0 message containing a Transfer-Encoding header field MUST treat the message as if the framing is faulty, even if a Content-Length is present, and close the connection after processing the message."
- RFC 9112 Section 6.3 item 3
  - "If a message is received with both a Transfer-Encoding and a Content-Length header field, the Transfer-Encoding overrides the Content-Length. Such a message might indicate an attempt to perform request smuggling (Section 11.2) or response splitting (Section 11.1) and ought to be handled as an error."
- RFC 9112 Section 6.3 item 5
  - "If a message is received without Transfer-Encoding and with an invalid Content-Length header field, then the message framing is invalid and the recipient MUST treat it as an unrecoverable error ..."
  - "If the unrecoverable error is in a request message, the server MUST respond with a 400 (Bad Request) status code and then close the connection."
- RFC 9112 Section 6.3 item 6
  - "If a valid Content-Length header field is present without Transfer-Encoding, its decimal value defines the expected message body length in octets."
- RFC 9110 Section 9.3.6
  - "A CONNECT request message does not have content. The interpretation of data sent after the header section of the CONNECT request message is specific to the version of HTTP in use."
- RFC 9110 Section 8.6
  - "Content-Length = 1*DIGIT"
  - "A user agent SHOULD NOT send a Content-Length header field when the request message does not contain content and the method semantics do not anticipate such data."
- RFC 9110 Section 5.3
  - "a sender MUST NOT generate multiple field lines with the same name in a message (whether in the headers or trailers) or append a field line when a field line of the same name already exists in the message,
    unless that field's definition allows multiple field line values to be recombined as a comma-separated list"
- RFC 9931 Section 8
  - proxy client は 2xx 応答を待つか `Connection: close` を送る MUST があり、proxy server は CONNECT を拒否した場合に接続を閉じる MUST がある。これは送信側 client と拒否側 server の要件であり、`RequestDecoder` のトンネル遷移タイミングとは別に扱う (ドキュメントは 0157 で扱う)。
- 関連する既存判断:
  - issues/closed/0030-change-request-decoder-connect-tunnel-api.md が CONNECT 受信直後の `BodyKind::Tunnel` / `is_tunnel` / `take_remaining` API を確立した。
  - issues/closed/0129-fix-empty-transfer-encoding.md が CONNECT リクエストのフレーミング検証を本 issue に委ねた。
  - CHANGES.md の 2026.1.1 と issues/closed/0045-change-response-decoder-connect-2xx-drop-te-cl.md は、当時「CONNECT リクエストの Content-Length / Transfer-Encoding は RFC の MUST NOT ではない」として受理する方針を採った。本 issue は、その方針が RFC 9112 Section 6.3 のフレーミング規則を無視して有効な Content-Length / Transfer-Encoding をトンネルデータとして扱い、送受信の意味不一致を生むため、方針を変更する。
  - issues/closed/0075-fix-encode-headers-content-length-validation.md は `encode_request_headers` の Content-Length 検証で CONNECT をスキップした。本 issue はこのスキップも見直す。
  - issues/closed/0046-fix-transfer-encoding-only-http11.md は Transfer-Encoding を HTTP/1.1 完全一致以外で受理しない方針を定めた。CONNECT では Transfer-Encoding 自体を拒否するため、この方針と衝突しない。

## 現状

- `src/decoder/request.rs` の `RequestDecoder::decode_headers` は、メソッドが CONNECT の場合に `determine_body_kind` を呼ばず `BodyKind::Tunnel` を返し、`DecodePhase::Tunnel` へ遷移する。Host 検証の後、フレーミングヘッダーの検証は一切行われない。
- 次の入力がすべて現在は成功する。

```text
CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: abc\r\n\r\n
CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 3\r\n\r\nabc
CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n
CONNECT example.com:443 HTTP/1.0\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\n\r\n
```

1 つ目は不正な Content-Length、3 つ目は Transfer-Encoding と Content-Length の競合、4 つ目は HTTP/1.0 の Transfer-Encoding である。いずれも現在は `BodyKind::Tunnel` になる。
2 つ目の `Content-Length: 3` は RFC 9112 Section 6.3 item 6 では 3 バイトのメッセージボディを定めるが、現在は後続の `abc` をトンネルデータとして `take_remaining()` で返す。RFC 9110 Section 9.3.6 の「CONNECT に content はない」と RFC 9112 のフレーミング規則の両方に矛盾する。

- `tests/test_decoder/streaming.rs` の `test_connect_request_enters_tunnel_mode` は、`Content-Length: 3` + `abc`、`Content-Length: 0`、`Transfer-Encoding: chunked`、ヘッダーのみの 4 ケースすべてで `BodyKind::Tunnel` を返し、`Content-Length: 3` の後続 `abc` を `take_remaining()` で取得できることを成功として固定している。
- `src/encoder.rs` の `encode_request` は CONNECT でも Content-Length と body 長の一致を検証し、一致していれば body を出力する。`Transfer-Encoding: chunked` も受理し、chunked フレーミングを出力する。エンコーダが出力した body や chunk のバイト列を、同じライブラリのデコーダはトンネルデータとして扱う。
- `src/encoder.rs` の `encode_request_headers` は `request.method() != "CONNECT"` の条件で Content-Length の ABNF 検証と body 長検証をスキップするため、CONNECT では `Content-Length: abc` や body なしの `Content-Length: 10` も出力できる。
- `src/encoder.rs` の `validate_content_length_headers` は同じ値の複数 Content-Length ヘッダー行を受理し、カンマ区切りの `0, 0` は `InvalidContentLengthValue` で拒否する。デコーダの `parse_content_length` は同じ値の複数ヘッダー行とカンマ区切りを受理する。
- CHANGES.md 2026.1.1 で `EncodeError::ConnectRequestWithContent` が削除され、CONNECT の Content-Length / Transfer-Encoding を拒否しない方針になった。
- `tests/test_encoder/main.rs` の `test_encode_request_connect_accepts_body_headers` は CONNECT に Content-Length、body、Transfer-Encoding を付けることを成功として固定している。`test_encode_request_headers_connect_accepts_content_length` は `Content-Length: 0` と body なしの `Content-Length: 10` を成功として固定している。
- `src/decoder/request.rs` の `RequestDecoder::is_tunnel` は CONNECT 受信直後からトンネルモードになるとしている。トンネル開始タイミングと RFC 9931 のドキュメントは 0157 で扱う。
- 再現: 上記 4 入力を `RequestDecoder` に feed して `decode_headers` を呼ぶと、すべて `Ok((RequestHead, BodyKind::Tunnel))` になる。

## 設計方針

### 基本方針

- RFC 9110 Section 9.3.6 の「CONNECT リクエストは content を持たない」を優先し、CONNECT リクエストで content を宣言するフレーミングを受理しない。Content-Length が 0 以外の場合と Transfer-Encoding ヘッダーが存在する場合はエラーにする。
- RFC 9112 Section 6.3 item 4 / item 6 が有効な Transfer-Encoding や 0 以外の Content-Length にメッセージボディ長を定めている以上、それらを無視してヘッダー終端以降をトンネルデータとして扱うことはしない。CONNECT の content 禁止と RFC 9112 のフレーミング規則を両立させるため、content を宣言する CONNECT をヘッダー検証の時点で拒否する。
- `Content-Length: 0` はゼロ長のメッセージボディであり content を持たないため受理する。RFC 9110 Section 8.6 の Content-Length は SHOULD NOT であり MUST NOT ではないが、本ライブラリは CONNECT の content 禁止とフレーミング整合を優先し、0 以外の Content-Length と Transfer-Encoding を拒否する独自ポリシーとする。
- これは CHANGES.md 2026.1.1 の方針 (CONNECT の Content-Length / Transfer-Encoding を reject しない) を意図的に変更する。理由は、有効なフレーミングヘッダーを無視することが RFC 9112 Section 6.3 に反し、エンコーダとデコーダの意味を不一致にするためである。
- 受理した CONNECT のトンネル遷移タイミングは変更しない。ヘッダー終端で `BodyKind::Tunnel` / `DecodePhase::Tunnel` に遷移し、ヘッダー終端以降のバイト列は `take_remaining()` でトンネルデータとして取得できる既存の API 契約を維持する。`is_tunnel()`、`reset()`、トンネルモードでの `decode_headers()` / `decode()` のエラーも変更しない。
- 拒否した CONNECT はトンネルモードに入らず、`Error::InvalidData` を返す。HTTP 400 応答と接続クローズは呼び出し側の責務とする。proxy server が CONNECT を拒否する場合は RFC 9931 Section 8 により接続を閉じる MUST があるため、`reset()` して後続リクエストを処理してはならない。`reset()` は proxy server 以外の文脈での既存の復帰経路として維持する (詳細は 0157)。これは既存のリクエストフレーミングエラーと同じ扱いである。
- RFC 9931 Section 8 の proxy client 要件 (CONNECT を送信するクライアントが 2xx を待つか `Connection: close` を送る MUST) は `RequestDecoder` (サーバー側受信 API) のトンネル遷移タイミングとは別である。`is_tunnel` ドキュメントと RFC 9931 の記載は 0157 に委ね、本 issue ではトンネル API とその doc を変更しない。
- `max_body_size` は CONNECT には適用しない。受理する CONNECT の Content-Length は 0 のみであり、0 以外は `BodyTooLarge` ではなく CONNECT の content 禁止エラーとして拒否する。ボディは読み取らない。

### デコーダの受理・拒否

`RequestDecoder::decode_headers` の CONNECT 分岐で、`resolve_body_headers_for_request` による TE 構文・空 TE・chunked 以外・重複 chunked・chunked パラメータ・TE と Content-Length の競合検出と、Content-Length の検証 (ABNF、オーバーフロー、空、複数ヘッダー / カンマ区切りの一致) を行ったうえで、CONNECT 固有の content 禁止を検査する。
CONNECT 分岐では `determine_body_kind` の TE version 検査と `max_body_size` 検査は実行しない。

| 入力 | 結果 |
| --- | --- |
| ヘッダーのみ (Content-Length / Transfer-Encoding なし) | `BodyKind::Tunnel`。ヘッダー終端以降はトンネルデータ |
| `Content-Length: 0` (単一、同一値の複数ヘッダー、`0, 0`) | `BodyKind::Tunnel`。ヘッダー終端以降はトンネルデータ (デコーダは RFC 9112 Section 6.3 item 5 の受信者向け例外として同一値の重複を受理する) |
| `Content-Length` が 0 以外 (後続バイトの有無を問わない) | `Error::InvalidData`。トンネルモードに遷移しない |
| 不正な `Content-Length` (数値でない、空、オーバーフロー、値の不一致) | `Error::InvalidData` (既存の Content-Length 検証エラー) |
| `Transfer-Encoding` が不正 (空、token 違反、chunked 以外、重複 chunked、chunked パラメータ) | `Error::InvalidData` (既存の Transfer-Encoding 検証エラー) |
| HTTP/1.1 の `Transfer-Encoding: chunked` | `Error::InvalidData` (CONNECT の content 禁止) |
| HTTP/1.0 / HTTP/0.9 / RTSP などの `Transfer-Encoding` (構文が有効) | `Error::InvalidData` (CONNECT の content 禁止。TE version 検査より先に判定する) |
| Transfer-Encoding と Content-Length の共存 (`Content-Length: 0` を含む) | `Error::InvalidData` (既存の競合検出) |
| CONNECT かつ HTTP/1.1 で Host なし | 既存どおり Host 必須エラー (フレーミング検証より前) |

- `resolve_body_headers_for_request` の TE / Content-Length 検証と TE + CL 競合検出の後、CONNECT 固有の content 禁止を判定する。
  CONNECT では構文が有効な Transfer-Encoding を version に関係なく拒否するため、`determine_body_kind` の TE version 検査は CONNECT では使用しない。HTTP/1.0 の Transfer-Encoding も CONNECT の content 禁止エラーになる。非 CONNECT 経路の TE version 検査は既存のまま維持する。
- 検証順序は Host 検証 → CONNECT のフレーミング検証 → `BodyKind::Tunnel` 遷移とする。エラー時はトンネルモードに遷移せず、接続クローズ (proxy server では RFC 9931 Section 8 の MUST) または proxy server 以外での `reset()` は呼び出し側の責務とする。
- `take_remaining()`、`is_tunnel()`、`reset()`、`decode_headers()` / `decode()` のトンネルモードエラーは変更しない。受理された CONNECT のヘッダー終端以降のバイト列は、Content-Length の値 (0 またはヘッダーなし) にかかわらずトンネルデータとして扱う。

### エンコーダの受理・拒否

- `EncodeError` に `ConnectRequestWithContent` を再導入する (CHANGES.md 2026.1.1 で削除された variant)。CONNECT リクエストに content を宣言する入力 (0 以外の Content-Length、Transfer-Encoding、空でないボディ) に対して返す。
- `DuplicateContentLength` の doc と Display を、値の不一致だけでなく Content-Length ヘッダー行の重複全般を表す内容に更新する。0135 で全メソッドの送信側重複拒否に拡張する前提だが、本 issue では CONNECT の重複行を先行して拒否する。
- `encode_request` と `encode_request_headers` の両方で同じ CONNECT 制約を適用する。`encode_request_headers` の `request.method() != "CONNECT"` による Content-Length 検証スキップを削除し、CONNECT でも Content-Length の ABNF・値の一致検証を行う。
- 検証順序は、既存のフィールド / Host 検証 → Transfer-Encoding の構文検証 → Transfer-Encoding と Content-Length の競合検出 → Content-Length の ABNF・値の一致検証 → CONNECT 判定 → (CONNECT 以外の) Content-Length とボディ長の一致検証とする。
  CONNECT 判定は 0133 で追加する HTTP/1.1 完全一致以外の TE version 検査より先に行い、CONNECT + HTTP/1.0 Transfer-Encoding (構文が有効) は `ConnectRequestWithContent` を返す。
- CONNECT の Content-Length は単一の `Content-Length: 0` ヘッダー行のみ受理する。Content-Length ヘッダー行が 2 行以上ある場合は、同じ値でも `DuplicateContentLength` で拒否する。カンマ区切りの `0, 0` は `InvalidContentLengthValue` で拒否する (RFC 9110 Section 8.6 の `Content-Length = 1*DIGIT` と Section 5.3 に従う)。
- 受理する CONNECT: ヘッダーのみ (Content-Length / Transfer-Encoding なし)、単一の `Content-Length: 0` ヘッダー、ボディが `None` または空 (`Some(vec![])`)。`encode_request` で空ボディを指定した場合の既存の Content-Length 自動付与は変更しない (結果は `Content-Length: 0` になる)。
- 拒否する CONNECT: 空でないボディ、0 以外の Content-Length (後続ボディの有無を問わない)、Transfer-Encoding ヘッダー (構文が有効)。いずれも `EncodeError::ConnectRequestWithContent` を返す。
  ただし Content-Length の文法違反は既存の `InvalidContentLengthValue`、値の不一致と重複ヘッダー行は `DuplicateContentLength`、Transfer-Encoding の文法違反は既存の `InvalidHeaderValue`、Transfer-Encoding と Content-Length の共存は既存の `ConflictingTransferEncodingAndContentLength` を優先して返す。
- `encode_request_headers` でも空でないボディを持つ CONNECT は拒否する。ヘッダーのみを出力する API でも、CONNECT に content を持たせる呼び出しを許さない。
- デコーダは RFC 9112 Section 6.3 item 5 の受信者向け例外として、同じ値の複数 Content-Length ヘッダー行とカンマ区切り `0, 0` を受理する。エンコーダは RFC 9110 Section 5.3 の送信者規則に従い、重複行とカンマ区切りを拒否する。この送受信の非対称は意図的である。
- エンコーダの HTTP/1.1 完全一致以外の Transfer-Encoding 拒否は 0133 の範囲とする。本 issue では CONNECT 固有の制約として Transfer-Encoding を version に関係なく拒否するため、CONNECT + HTTP/1.0 Transfer-Encoding も `ConnectRequestWithContent` で拒否される。0133 実装時は CONNECT 判定を version 検査より先に実行し、この結果を維持する。
- `skills/shiguredo-http11/SKILL.md` の `EncodeError` 一覧に `ConnectRequestWithContent` を追加し、CONNECT リクエストのフレーミング制約を記載する。`src/error.rs` の variant doc と Display も更新する (`ConnectRequestWithContent` の再導入と `DuplicateContentLength` の重複全般への対応)。

### 変更対象

- `src/decoder/request.rs`: `RequestDecoder::decode_headers` の CONNECT 分岐でフレーミング検証を呼ぶ。CONNECT 用の検証ヘルパーを追加し、TE 構文・Content-Length 検証・TE + CL 競合検出の後に CONNECT の content 禁止を判定する。
  `determine_body_kind` の TE version 検査は非 CONNECT 用として維持する。`is_tunnel` / `take_remaining` の doc とトンネル API は変更しない (0157 が doc を更新する)。公開 API のシグネチャは変更しない。
- `src/encoder.rs`: CONNECT の content 禁止を検証する共通ヘルパーを追加し、`encode_request` / `encode_request_headers` の両方から呼ぶ。CONNECT の単一 `Content-Length: 0` 制約、重複ヘッダー行の `DuplicateContentLength`、カンマ区切りの `InvalidContentLengthValue` を実装する。`encode_request_headers` の CONNECT Content-Length スキップを削除する。doc コメントを更新する。
- `src/error.rs`: `EncodeError::ConnectRequestWithContent` を再導入し、doc と Display を追加する。`DuplicateContentLength` の doc と Display を重複全般に合わせて更新する。
- `skills/shiguredo-http11/SKILL.md`: `EncodeError` の一覧と CONNECT リクエストの制約を更新する。
- `tests/test_decoder/streaming.rs`: `test_connect_request_enters_tunnel_mode` を新しい受理・拒否に合わせて更新し、上表の拒否ケースと受理ケース (同一値の複数 Content-Length とカンマ区切り `0, 0` を含む) を追加する。`take_remaining` / `is_tunnel` / `reset` の既存テストを維持する。
- `tests/test_encoder/main.rs`: `test_encode_request_connect_accepts_body_headers` と `test_encode_request_headers_connect_accepts_content_length` を新しい方針に合わせて更新し、
  `encode_request` / `encode_request_headers` の両方で、単一 `Content-Length: 0` の受理、空ボディの受理、0 以外の Content-Length / 空でないボディ / 有効な Transfer-Encoding の `ConnectRequestWithContent`、重複ヘッダー行の `DuplicateContentLength`、カンマ区切りの `InvalidContentLengthValue`、および既存エラーの優先順位を検証する。
- `pbt/tests/prop_decoder/request.rs` の既存 CONNECT テスト (ヘッダーのみ) は維持する。CONNECT フレーミングの受理・拒否は固定の境界ケースのため単体テストで網羅する。
- 0132 (CONNECT 2xx 応答の 204 トンネル) は独立。
- 0133 は非 CONNECT の HTTP/1.1 以外の Transfer-Encoding 検査を扱い、CONNECT の TE は本 issue の content 禁止判定を version 検査より先に実行して拒否する。
- 0135 は送信側の同一値重複 Content-Length を含む重複拒否を全メソッドに拡張するが、本 issue は CONNECT の単一 Content-Length: 0 制約として重複行を先行して拒否する。受信側の同一値許容は維持する。
- 0116 は `encode_request_headers` のボディ分離を扱うが、実装時も CONNECT の content 禁止を維持する。
- 0157 は RFC 9931 と `is_tunnel` ドキュメントを扱い、本 issue では `is_tunnel` doc を変更しない。
- いずれも依存関係は設けない。
- `CHANGES.md` の `## develop` に `[CHANGE]` (EncodeError::ConnectRequestWithContent の再導入、CONNECT に content を含むエンコード拒否、DuplicateContentLength の doc / Display 更新) と `[FIX]` (CONNECT リクエストのフレーミング検証バイパス修正) を追記する。
  ブランチは `feature/fix-` だが、公開 enum の variant 再導入を含むため `[CHANGE]` も併記する。2026.1.1 の方針を変更する旨を sub-bullet で明記する。

## 完了条件

- CONNECT リクエストで、不正な Content-Length、Content-Length の複数値の不一致、0 以外の Content-Length、Transfer-Encoding (不正値、空、chunked 以外、重複 chunked、chunked パラメータ、HTTP/1.1 の chunked、HTTP/1.0 の chunked、TE と Content-Length の共存) が `Error::InvalidData` になり、トンネルモードに遷移しない
- ヘッダーのみの CONNECT と `Content-Length: 0` の CONNECT (単一、同一値の複数ヘッダー行、カンマ区切り `0, 0` を含む) が `BodyKind::Tunnel` になり、`is_tunnel()` が true で、`take_remaining()` がヘッダー終端以降のバイト列を取得できる
- CONNECT かつ HTTP/1.1 で Host なしの既存のエラーが壊れない
- `encode_request` / `encode_request_headers` の両方で、ヘッダーのみ・単一の `Content-Length: 0`・空ボディの CONNECT が成功し、空でないボディ・0 以外の Content-Length・有効な Transfer-Encoding が `EncodeError::ConnectRequestWithContent` になる
- `encode_request` / `encode_request_headers` の両方で、CONNECT の Content-Length 文法違反とカンマ区切り `0, 0` が `InvalidContentLengthValue`、値の不一致と重複 Content-Length ヘッダー行 (同じ値の 2 行を含む) が `DuplicateContentLength`、Transfer-Encoding 文法違反が `InvalidHeaderValue`、TE + CL 共存が `ConflictingTransferEncodingAndContentLength` になる
- `encode_request` / `encode_request_headers` の両方で、CONNECT + HTTP/1.0 Transfer-Encoding (構文が有効) が `ConnectRequestWithContent` になる
- `EncodeError::ConnectRequestWithContent` が `src/error.rs` と `skills/shiguredo-http11/SKILL.md` に記載され、`ConnectRequestWithContent` と `DuplicateContentLength` の doc / Display が更新され、Display が英語メッセージを返す
- `test_connect_request_enters_tunnel_mode`、`test_encode_request_connect_accepts_body_headers`、`test_encode_request_headers_connect_accepts_content_length` が新しい方針に合わせて更新され、既存の CONNECT トンネル API テストと PBT が成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する

## 解決方法

- `src/decoder/request.rs` に `RequestDecoder::validate_connect_request_framing` を追加し、`decode_headers` の CONNECT 分岐で
  `resolve_body_headers_for_request` による Transfer-Encoding の構文・Content-Length の ABNF と複数値の一致・Transfer-Encoding と
  Content-Length の競合検出を行ったうえで、Transfer-Encoding ヘッダーの存在または 0 以外の Content-Length を `Error::InvalidData` で拒否するようにした。
  受理するのはヘッダーのみと `Content-Length: 0` (単一、同一値の複数ヘッダー行、カンマ区切り `0, 0`) だけで、`BodyKind::Tunnel` に遷移し
  `is_tunnel()` が true、`take_remaining()` でヘッダー終端以降のバイト列を取得できる。CONNECT 分岐では `determine_body_kind` の
  TE version 検査と `max_body_size` 検査は実行しない。Host 必須検証は従来どおりフレーミング検証より前に行う。
- `src/encoder.rs` に `validate_connect_request_framing` を追加し、`encode_request` と `encode_request_headers` の両方で CONNECT の制約を適用した。
  受理するのはヘッダーのみ、単一の `Content-Length: 0`、空ボディだけで、空でないボディ・0 以外の Content-Length・
  有効な Transfer-Encoding (`Transfer-Encoding: chunked`) は `EncodeError::ConnectRequestWithContent` で拒否する。
  Content-Length の文法違反とカンマ区切り `0, 0` は `InvalidContentLengthValue`、値の不一致と重複 Content-Length ヘッダー行
  (同じ値の 2 行を含む) は `DuplicateContentLength`、Transfer-Encoding の構文違反・空値・chunked 以外は `InvalidHeaderValue`、
  Transfer-Encoding と Content-Length の共存は `ConflictingTransferEncodingAndContentLength` を優先する。
  `encode_request_headers` の CONNECT Content-Length 検証スキップを削除した。
- `src/error.rs` に `EncodeError::ConnectRequestWithContent` を再導入し、doc と英語の Display を追加した。
  `DuplicateContentLength` の doc と Display を、値の不一致だけでなく Content-Length ヘッダー行の重複も表す内容に更新した。
- `src/decoder/body.rs` の `has_transfer_encoding_header` を `pub(crate)` にして CONNECT 検証で再利用し、
  `RequestDecoder::is_tunnel` の doc を「受理した CONNECT のみトンネルモードになる」に修正した。
  あわせて `BodyKind::Tunnel` と `DecodePhase::Tunnel` の doc に content を持たない CONNECT リクエストも対象であることを追記した。
  RFC 9931 と `reset()` の記述は 0157 に残している。
- `skills/shiguredo-http11/SKILL.md` に CONNECT の受理・拒否、`ConnectRequestWithContent`、エラー優先順位、送受信の意図的な非対称を記載した。
  `tokio-http11/src/server.rs`、`tokio-http11/src/proxy.rs`、`skills/shiguredo-tokio-http11/SKILL.md` は、受理された CONNECT は 501 / 405、
  受理されない CONNECT はデコードエラーで接続クローズ (HTTP 400 応答は未実装) と明記した。tokio-http11 のコードの挙動は変更していない。
- `tests/test_decoder/connect.rs` を新設し、受理 (ヘッダーのみ、`Content-Length: 0` の単一・同一値の複数行・カンマ区切り、後続バイトの
  `take_remaining()`、`max_body_size: 0` でも受理)、拒否 (不正な Content-Length、0 以外の Content-Length、Transfer-Encoding の構文違反・
  未対応 coding・重複 chunked・chunked パラメータ・HTTP/1.0 / HTTP/0.9 / RTSP、既存エラー優先順位、`decode()` API) を検証するテストを追加した。
  `test_connect_request_enters_tunnel_mode` は新方針に合わせて更新して `tests/test_decoder/streaming.rs` から分割し、
  `tests/test_decoder/main.rs` に `mod connect;` を追加した。
- `tests/test_encoder/connect.rs` を新設し、ヘッダーのみ・単一の `Content-Length: 0`・空ボディの受理と出力バイト列の一致、
  空でないボディ・0 以外の Content-Length・有効な Transfer-Encoding・エラー優先順位・Display のテストを追加した。
  `tests/test_encoder/main.rs` に `mod connect;` を追加した。
  旧 `test_encode_request_connect_accepts_body_headers` と `test_encode_request_headers_connect_accepts_content_length` は、
  旧名が新しい拒否挙動と矛盾するため削除し、`test_encode_request_connect_accepts_without_content` と
  `test_encode_request_connect_rejects_content`、`test_encode_request_connect_framing_header_errors` に置き換えた。
- `pbt/tests/prop_request.rs` の Tunnel に関するコメントを、content を持たない CONNECT リクエストでも発生する実態に合わせて更新した。
  既存の PBT テストと CONNECT トンネル API のテストは維持し、すべて成功する。
- `CHANGES.md` の `## develop` に `[CHANGE]` (`EncodeError::ConnectRequestWithContent` の再導入、
  CONNECT で content を宣言する入力を拒否する方針への変更、`DuplicateContentLength` のエラーメッセージ更新) と
  `[FIX]` (CONNECT リクエストのフレーミング検証バイパス修正、受理条件、受信者向け例外) を追記した。
- `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --exclude shiguredo_tokio_http11`、
  `cargo test -p shiguredo_tokio_http11 --lib`、`prek run --files <変更ファイル>` が成功した。
  Docker / nginx が必要な nginx 結合テスト 5 件はローカル環境では実行できないため、CI で確認する。
