# ボディを持たないレスポンスの Content-Length / Transfer-Encoding を検証する

- Created: 2026-12-26
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-bodyless-response-framing-validation
- Polished: {YYYY-MM-DD}

## 目的

HEAD 応答、1xx、204、304 のレスポンスはメッセージボディを持たないため、現在のデコーダーはヘッダーの内容に関わらず `BodyKind::None` を返して終了する。その結果、Content-Length の ABNF 違反や値の異なる重複、Transfer-Encoding と Content-Length の競合、1xx / 204 に対する Content-Length / Transfer-Encoding の付与といったフレーミング違反を検出しない。ボディを持たないレスポンスでもヘッダーの妥当性を検証し、不正なフレーミングヘッダーが下流へ転送される経路を塞ぐ。

## 根拠

- RFC 9112 Section 6.3 item 1 は、HEAD 応答、1xx、204、304 のメッセージボディ長がヘッダー終了時点で 0 になると定める。これはボディ長の決定規則であり、次に示すヘッダー値の妥当性検証を免除する規定ではない。
- RFC 9112 Section 6.3 item 5 は、Transfer-Encoding がなく Content-Length が不正なメッセージを受信した場合、同一値のカンマ区切りリストとして解釈できる場合を除き、メッセージフレーミングを不正として回復不能エラーとして扱うことを MUST とする。
- RFC 9112 Section 6.3 item 3 は、Transfer-Encoding と Content-Length が同時に存在するメッセージは request smuggling / response splitting の兆候であり、エラーとして扱うべきとする。
- RFC 9110 Section 8.6 は Content-Length を `1*DIGIT` と定め、ABNF に合わない Content-Length を転送してはならないと定める。1xx / 204 には Content-Length を送ってはならない。
- RFC 9112 Section 6.1 は、1xx / 204 に Transfer-Encoding を送ってはならないと定める。HEAD 応答と 304 では、GET なら適用されたであろう転送コーディングを示すために Transfer-Encoding を送ってもよい。
- RFC 9112 Section 6.3 item 2 は、CONNECT への 2xx 応答では Content-Length と Transfer-Encoding を無視することを MUST とする。

## 現状

`src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` は、HEAD 応答または `status_has_body` が false のステータスで `BodyKind::None` を早期に返す。そのため `resolve_body_headers_for_response` による次の検証に到達しない。

- Transfer-Encoding の構文検証
- Content-Length の ABNF 検証と、値の異なる重複 Content-Length の検出
- Transfer-Encoding と Content-Length の競合検出

また、`determine_body_kind` の後半にある HTTP/1.1 以外の Transfer-Encoding 検査も早期 return で到達しない。このうち HTTP/1.0 の Transfer-Encoding の検査は [0133-fix-http10-transfer-encoding.md](0133-fix-http10-transfer-encoding.md) で扱う。

次のレスポンスはすべて `ResponseDecoder::decode_headers` が成功する。

```text
HTTP/1.1 304 Not Modified\r\nContent-Length: abc\r\n\r\n
HTTP/1.1 304 Not Modified\r\nContent-Length: 5\r\nContent-Length: 10\r\n\r\n
HTTP/1.1 304 Not Modified\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n
HTTP/1.1 204 No Content\r\nContent-Length: abc\r\n\r\n
HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\n
HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n
HTTP/1.1 100 Continue\r\nTransfer-Encoding: gzip\r\n\r\n
HTTP/1.1 200 OK\r\nContent-Length: abc\r\n\r\n   (set_request_method("HEAD"))
HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n   (set_request_method("HEAD"))
```

`304 Not Modified` に `Content-Length: abc` を付けた応答は、デコード後の `Response::encode()` でも `Content-Length: abc` のまま出力される。ただし 304 の Content-Length 検証をエンコーダー側で行う問題は [0134-fix-304-content-length-validation.md](0134-fix-304-content-length-validation.md) の対象であり、本 issue ではデコーダー側の受理を扱う。

既存テストでは、次のテストが現在の無視挙動を成功として固定している。方針変更に合わせて期待値を更新する必要がある。

- `tests/test_decoder/body.rs`: `test_204_ignores_invalid_te`、`test_304_ignores_invalid_te`、`test_head_ignores_invalid_te`、`test_head_ignores_invalid_cl`、`test_204_ignores_te_and_cl`
- `pbt/tests/prop_decoder/response/body_decoding.rs`: `prop_1xx_ignores_invalid_te`

## 設計方針

- CONNECT への 2xx 応答は RFC 9112 Section 6.3 item 2 により Content-Length と Transfer-Encoding を無視するため、本検証の対象外とする。CONNECT への 204 応答のトンネル遷移は [0132-fix-connect-204-tunnel.md](0132-fix-connect-204-tunnel.md) で扱う。
- `ResponseDecoder::determine_body_kind` の bodyless 早期 return より前に、`resolve_body_headers_for_response` 相当のフレーミングヘッダー検証を行う。
- Content-Length は `parse_content_length` で検証し、不正な値と値の異なる重複を `Error::InvalidData` にする。`Content-Length: 5, 5` のような同一値のカンマ区切りは RFC 9112 Section 6.3 item 5 の例外に従い受理する。
- Transfer-Encoding は `parse_transfer_encoding_for_response` で構文検証する。Transfer-Encoding と Content-Length が共存する場合は拒否する。
- 1xx / 204 に Content-Length または Transfer-Encoding が存在する場合は拒否する。
- HEAD 応答と 304 では Content-Length と Transfer-Encoding の存在を許可し、それぞれの構文検証だけ行う。ボディは持たないため、ボディ長の計算には使わない。
- HTTP/1.1 以外の Transfer-Encoding 検査は [0133-fix-http10-transfer-encoding.md](0133-fix-http10-transfer-encoding.md) と重複しないよう、既存の検査順序と整合させる。
- 検証後に `BodyKind::None` を返す既存の bodyless 判定は維持する。

## 完了条件

- CONNECT への 2xx 応答を除く HEAD 応答、1xx、204、304 で、不正な Content-Length と値の異なる重複 Content-Length がエラーになる
- Transfer-Encoding と Content-Length が共存する bodyless レスポンスがエラーになる
- 1xx / 204 に Content-Length または Transfer-Encoding が付いている場合にエラーになる
- HEAD 応答と 304 の正当な Content-Length と Transfer-Encoding は受理される
- 同一値のカンマ区切り Content-Length は受理される
- CONNECT への 2xx 応答の既存の動作が変わらない
- 既存の無視挙動を固定しているテストと PBT の期待値を更新し、回帰テストを追加する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
