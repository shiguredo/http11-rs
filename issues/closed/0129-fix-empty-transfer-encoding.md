# 空の Transfer-Encoding ヘッダーを無視するのを修正する

- Created: 2026-12-19
- Completed: 2026-12-27
- Branch: feature/fix-empty-transfer-encoding
- Polished: 2026-12-27

## 目的

Transfer-Encoding ヘッダーが存在し、値が空または空要素だけの場合、現在の実装はヘッダーが存在しないものとして扱う。
RFC 9112 Section 6.3 item 3 は Transfer-Encoding と Content-Length の共存をエラーとして扱うべき (ought to) とし、Section 6.1 はサーバーが TE + CL のリクエストを拒否してよい (MAY) としつつ、応答後の接続クローズを MUST とする。
Section 6.3 item 4 は、リクエストで Transfer-Encoding ヘッダーが存在し chunked が最終エンコーディングでない場合に 400 応答と接続クローズを MUST とする。
ヘッダーの有無を基準にこれらの判定を行うと、空の TE をヘッダー不在として扱う現在の実装はフレーミング解釈の差を生み、HTTP Request Smuggling の足場になる。
ヘッダーの存在とヘッダー値の解析結果を分けて判定するよう修正する。

## 根拠

- RFC 9112 Section 6.3 item 3
  - "If a message is received with both a Transfer-Encoding and a Content-Length header field, the Transfer-Encoding overrides the Content-Length.
    Such a message might indicate an attempt to perform request smuggling (Section 11.2) or response splitting (Section 11.1) and ought to be handled as an error."
- RFC 9112 Section 6.3 item 4
  - "If a Transfer-Encoding header field is present in a request and the chunked transfer coding is not the final encoding, the message body length cannot be determined reliably; the server MUST respond with the 400 (Bad Request) status code and then close the connection."
- RFC 9112 Section 6.1
  - "A server or client that receives an HTTP/1.0 message containing a Transfer-Encoding header field MUST treat the message as if the framing is faulty, even if a Content-Length is present, and close the connection after processing the message."
- RFC 9112 Section 6.1
  - "A server MAY reject a request that contains both Content-Length and Transfer-Encoding or process such a request in accordance with the Transfer-Encoding alone. Regardless, the server MUST close the connection after responding to such a request to avoid the potential attacks."
- RFC 9112 Section 6.3 item 1
  - "Any response to a HEAD request and any response with a 1xx (Informational), 204 (No Content), or 304 (Not Modified) status code
    is always terminated by the first empty line after the header fields, regardless of the header fields present in the message,
    and thus cannot contain a message body or trailer section."
- RFC 9112 Section 6.3 item 2
  - "Any 2xx (Successful) response to a CONNECT request implies that the connection will become a tunnel immediately after the empty line that concludes the header fields. A client MUST ignore any Content-Length or Transfer-Encoding header fields received in such a message."
- RFC 9110 Section 9.3.6
  - "A CONNECT request message does not have content."
- RFC 9110 Section 5.6.1.2 は受信者が空 list 要素を無視することを求めるが、これはフィールド値の要素に関する要件であり、Transfer-Encoding ヘッダー自体が存在しないことにはならない。

## 現状

- `src/decoder/body.rs` の `parse_transfer_encoding_for_request` と `parse_transfer_encoding_for_response` は空トークンを `continue` で読み飛ばし、有効なトークンが 0 個なら「Transfer-Encoding なし」を表す値を返す。
- `src/decoder/body.rs` の `resolve_body_headers_for_request` は `parse_transfer_encoding_for_request` の返す bool だけを見て、Content-Length との競合を判定している。`resolve_body_headers_for_response` も `TransferEncodingResult::None` を「ヘッダーなし」として扱う。
- このため次の入力がエラーにならない。

```text
POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: \r\nContent-Length: 5\r\n\r\nhello
```

`RequestDecoder::decode_headers` は `BodyKind::ContentLength(5)` を返す。RFC 9112 Section 6.3 item 3 では TE と CL の共存はエラーとして扱うべきである。

```text
POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding:\r\n\r\n
```

`RequestDecoder::decode_headers` は `BodyKind::None` を返す。RFC 9112 Section 6.3 item 4 では TE が存在して chunked が最終エンコーディングでないリクエストは 400 と close が必要である。

```text
HTTP/1.1 200 OK\r\nTransfer-Encoding: \r\nContent-Length: 5\r\n\r\nhello
```

`ResponseDecoder::decode_headers` は `BodyKind::ContentLength(5)` を返す。TE ヘッダーが存在する以上、Content-Length を採用してはならない。

- `Transfer-Encoding: ,` や `Transfer-Encoding:` の後に空白だけを入れた値も同様に「TE なし」となる。
- `tests/test_decoder/decode_body.rs` の `test_transfer_encoding_invalid_token` などには空の Transfer-Encoding のテストはないが、`pbt/tests/prop_decoder/head.rs` の `prop_transfer_encoding_empty_value_accepted` が空値の `Transfer-Encoding:` のリクエストを受理することを固定している。
  本修正により同テストは失敗するため、新しい挙動に合わせて期待値を更新する必要がある。
- `src/encoder.rs` は `parse_transfer_encoding_for_request` と `parse_transfer_encoding_for_response` を共有する。
  エンコーダのリクエスト経路 (`transfer_encoding_for_request` と `encode_request` / `encode_request_headers`) は `has_header("Transfer-Encoding")` で空の TE を既に拒否している。
  レスポンス経路 (`encode_response` / `encode_response_headers`) は空の TE を拒否しておらず、そのまま出力する。
- `RequestDecoder::decode_headers` は CONNECT リクエストで `determine_body_kind` を呼ばずに `BodyKind::Tunnel` を返し、`ResponseDecoder::determine_body_kind` は CONNECT への 2xx 応答、HEAD 応答、1xx / 204 / 304 を早期に返す。したがって空の Transfer-Encoding の判定はこれらの経路では行われない。
- 既存テストの `tests/test_decoder/streaming.rs` の `test_connect_request_enters_tunnel_mode`、`test_connect_2xx_ignores_body_headers`、`pbt/tests/prop_decoder/response/body_decoding.rs` の `prop_connect_2xx_drops_te_cl_from_head` は CONNECT の TE / CL を無視してトンネルになることを固定している。
  `tests/test_decoder/body.rs` の `test_204_ignores_invalid_te` などは bodyless レスポンスの TE を無視することを固定している。

## 設計方針

- Transfer-Encoding ヘッダーの存在確認を、トークン解析の結果から分離する。`parse_transfer_encoding_for_request` と `parse_transfer_encoding_for_response` はトークン列の解析だけを担い、シグネチャと既存の返り値の意味を維持する (encoder からも利用されるため)。
- リクエストで Transfer-Encoding ヘッダーが存在する場合は、空の値でも「TE あり」として扱う。Content-Length があればエラー、chunked が最終エンコーディングでなければエラーにする。
  ただし CONNECT リクエストは既存どおり `BodyKind::Tunnel` とし、本 issue の対象外とする (RFC 9110 Section 9.3.6 は CONNECT リクエストの TE / CL を MUST NOT としていない。CONNECT のフレーミング検証は [0131-fix-connect-request-framing.md](0131-fix-connect-request-framing.md) で扱う)。
- レスポンスで Transfer-Encoding ヘッダーが存在する場合は、Content-Length があればエラーにする。chunked が最終エンコーディングでなければ close-delimited として扱う。
  ただし HEAD 応答、1xx、204、304 (RFC 9112 Section 6.3 item 1) と CONNECT 2xx 応答 (item 2) は既存どおり `BodyKind::None` / `BodyKind::Tunnel` を維持し、bodyless レスポンスの TE / CL 検証は [0179-fix-bodyless-response-framing-validation.md](0179-fix-bodyless-response-framing-validation.md) で扱う。
  したがって本 issue のレスポンス側の対象は、メッセージボディを持ちうるレスポンスに限る。
- HTTP/1.0 のメッセージで Transfer-Encoding ヘッダーがある場合の扱いは [0133-fix-http10-transfer-encoding.md](0133-fix-http10-transfer-encoding.md) と整合させる。
- 空のリスト要素を無視する RFC 9110 Section 5.6.1.2 の要件は、トークン列の解析部分に残す。存在判定には使わない。
- encoder の受理範囲は変更しない。リクエストは既存どおり空の TE を拒否し、レスポンスは既存どおり空の TE を許可する。解析関数のシグネチャと返り値の意味を維持して encoder 側の呼び出し箇所を変更不要にする。

## 完了条件

- `Transfer-Encoding:` (空値)、`Transfer-Encoding: ,`、`Transfer-Encoding:` の後に空白だけを入れた値をリクエストとレスポンスの両方で検証するテストがある
- 空の Transfer-Encoding と Content-Length の共存がエラーになる (CONNECT リクエスト、CONNECT 2xx 応答、HEAD 応答、1xx / 204 / 304 は除く)
- 空の Transfer-Encoding だけのリクエスト (CONNECT を除く) がエラーになる
- 空の Transfer-Encoding だけのレスポンス (HEAD 応答、1xx / 204 / 304、CONNECT 2xx、HTTP/1.0 を除く) が close-delimited になる
- `pbt/tests/prop_decoder/head.rs` の `prop_transfer_encoding_empty_value_accepted` を、空の Transfer-Encoding だけのリクエストがエラーになることを検証する内容に更新する (生成するメソッドに CONNECT は含まれない)
- 既存の chunked / 非 chunked の Transfer-Encoding テスト、および CONNECT の既存テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `src/decoder/body.rs` に `has_transfer_encoding_header` を追加し、Transfer-Encoding ヘッダーの存在判定をトークン列の解析結果から分離した。`parse_transfer_encoding_for_request` と `parse_transfer_encoding_for_response` はトークン解析だけを担う形を維持し、シグネチャと encoder からの利用は変更していない。
- `resolve_body_headers_for_request` は Transfer-Encoding ヘッダーが存在し chunked が最終エンコーディングでない場合 (空または空要素だけの値を含む) に `Error::InvalidData` を返すようにした。Content-Length との共存もヘッダーの存在を基準にエラーにする。
- `resolve_body_headers_for_response` は Transfer-Encoding ヘッダーが存在し chunked が最終エンコーディングでない場合に `TransferEncodingResult::Other` を返し、close-delimited として扱うようにした。Content-Length との共存はヘッダーの存在を基準にエラーにする。
- `tests/test_decoder/body.rs` に空値・カンマ・空白だけの 3 パターンのリクエスト / レスポンステスト、Content-Length との共存エラー、空要素 + chunked、close-delimited の EOF 完了テストを追加した。
- `pbt/tests/prop_decoder/head.rs` の `prop_transfer_encoding_empty_value_accepted` を `prop_transfer_encoding_empty_value_rejected` に改名し、空の Transfer-Encoding だけのリクエストが `Error::InvalidData` になることを検証する内容に更新した。
- `BodyKind::CloseDelimited` と関連する doc コメントを、空または空要素だけの値を含む挙動に合わせて更新した。
- `CHANGES.md` の `## develop` に `[FIX]` を追記した。
