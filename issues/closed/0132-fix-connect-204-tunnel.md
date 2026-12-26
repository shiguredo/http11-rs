# CONNECT への 204 応答をトンネルへ遷移させる

- Created: 2026-12-19
- Completed: 2026-12-27
- Branch: feature/fix-connect-204-tunnel
- Polished: 2026-12-27

## 目的

`ResponseDecoder` は HEAD 応答、1xx、204、304 を最優先で `BodyKind::None` にしてから CONNECT 2xx の判定を行うため、CONNECT リクエストへの 204 応答がトンネルにならない。
RFC 9110 Section 9.3.6 は "Any 2xx (Successful) response indicates ... switch to tunnel mode immediately after the response header section" とし、RFC 9112 Section 6.3 item 2 も CONNECT への任意の 2xx 応答でトンネルになると定めている。
204 は 2xx であり、ヘッダー終端後にトンネルへ移行させる必要がある。

## 根拠

- RFC 9110 Section 9.3.6
  - "Any 2xx (Successful) response indicates that the sender (and all inbound proxies) will switch to tunnel mode immediately after the response header section; data received after that header section is from the server identified by the request target."
  - "A client MUST ignore any Content-Length or Transfer-Encoding header fields received in a successful response to CONNECT."
- RFC 9112 Section 6.3 item 2
  - "Any 2xx (Successful) response to a CONNECT request implies that the connection will become a tunnel immediately after the empty line that concludes the header fields. A client MUST ignore any Content-Length or Transfer-Encoding header fields received in such a message."
- RFC 9112 Section 6.3 item 1 は 204 応答がメッセージボディを持たないことを定める。これはヘッダー終端で HTTP メッセージのボディが終わることを意味するが、CONNECT 2xx のヘッダー終端後にトンネルが始まることと矛盾しない。
- RFC 9112 Section 6.1
  - "A server or client that receives an HTTP/1.0 message containing a Transfer-Encoding header field MUST treat the message as if the framing is faulty, even if a Content-Length is present, and close the connection after processing the message."
  - HTTP/1.0 の CONNECT 2xx に Transfer-Encoding が付いている場合は、この MUST と RFC 9112 Section 6.3 item 2 の両方に該当するため、[0133-fix-http10-transfer-encoding.md](0133-fix-http10-transfer-encoding.md) の version 検査を CONNECT 2xx 判定より先に実行してエラーを優先する。本 issue の受理対象は HTTP/1.1 の CONNECT 2xx とする。

## 現状

- `src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` は、最初に `HEAD` メソッドまたは `status_has_body` が false のステータス (1xx / 204 / 304) を `BodyKind::None` で返す。
- CONNECT 2xx 判定はその後にあり、Transfer-Encoding / Content-Length をヘッダーから除去する処理もこの分岐内にある。204 は item 1 で早期リターンするため、`BodyKind::None`、`is_tunnel() == false`、ヘッダーに Content-Length が残る。
- 再現:

```text
CONNECT example.com:443 HTTP/1.1
Host: example.com:443
```

への応答として次を受信する。

```text
HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\nhello
```

`ResponseDecoder::set_request_method("CONNECT")` を設定して `decode_headers` を呼ぶと、`BodyKind::None` になり、`head.get_header("Content-Length")` は `Some("5")` のまま残る。後続の `hello` は次の HTTP 応答として解釈される。

- `tests/test_decoder/streaming.rs` の `test_connect_204_no_body` は `BodyKind::None` と `!is_tunnel()` を成功として固定している。テストコメントは RFC 9112 Section 6.3 の優先順位を理由にしているが、トンネル状態の遷移はメッセージボディ長の決定とは別に RFC 9110 Section 9.3.6 の "Any 2xx" で決まる。
- `tests/test_decoder/streaming.rs` の `test_connect_2xx_tunnel_mode` と `src/decoder/response.rs` の `determine_body_kind` のコメントも、204 を除く旧解釈になっている。
- `pbt/tests/prop_decoder/response/body_decoding.rs` の `prop_connect_all_2xx_tunnel`、`prop_response_decode_tunnel_error`、`prop_connect_2xx_drops_te_cl_from_head` は、204 を除外して「CONNECT + 204 は `BodyKind::None`」という旧仕様のコメントと棄却処理を持つ。実装を変えてもこれらの PBT は除外条件のため成功し、旧解釈を検出できない。
- `CHANGES.md` の 2026.4.0 に「`determine_body_kind` の判定順序を RFC 9112 Section 6.3 の優先順位に合わせる (CONNECT + 204 の挙動が Tunnel → None に変わる)」と記録されている。これは 0016 で意図的に行われた変更である。

## 関連する既存判断

- issues/closed/0016-change-unify-expect-no-body-into-request-method.md は、`determine_body_kind` の判定順序を RFC 9112 Section 6.3 の優先順位に合わせ、CONNECT + 204 の挙動を Tunnel → None に変更した。
- 本 issue はこの判断を意図的に反転し、CONNECT + 204 を None → Tunnel に戻す。理由は、RFC 9112 Section 6.3 item 1 が定めるのはメッセージボディ長であり、item 2 の CONNECT 2xx のトンネル遷移を否定しないためである。RFC 9110 Section 9.3.6 の "Any 2xx" と RFC 9112 Section 6.3 item 2 の MUST ignore に従う。
- issues/closed/0045-change-response-decoder-connect-2xx-drop-te-cl.md が確立した CONNECT 2xx で Transfer-Encoding / Content-Length を物理除去する方針を 204 にも拡張する。
- issues/0179-fix-bodyless-response-framing-validation.md は CONNECT 2xx を bodyless フレーミング検証の対象外としている。CONNECT 2xx 判定を 0179 の検証より前に置く。
- issues/closed/0131-fix-connect-request-framing.md は CONNECT リクエスト側のフレーミング検証であり、本 issue (レスポンス側) とは独立している。
- issues/0133-fix-http10-transfer-encoding.md の設計方針と完了条件には、CONNECT 2xx 判定と bodyless 早期リターンの両方より前に version 検査を行い、HTTP/1.0 の CONNECT 2xx + Transfer-Encoding をエラーにすることを追記した。

## 設計方針

### 判定順序

- `ResponseDecoder::determine_body_kind` で、`request_method == "CONNECT"` かつ status が 2xx (200..=299) の場合は、HEAD / 1xx / 204 / 304 の bodyless 早期リターンより先に `BodyKind::Tunnel` を判定する。1xx は 2xx ではないため、100 Continue や 101 はトンネルにしない。
- 0133 の HTTP/1.0 Transfer-Encoding 検査は CONNECT 2xx 判定より先に実行する前提とし、HTTP/1.0 の CONNECT 2xx + Transfer-Encoding はエラーにする。
  本 issue の実装時点では 0133 未実装のため、この境界ケースは本 issue のテストに含めない。0133 の設計方針と完了条件に、version 検査を bodyless 早期リターンと CONNECT 2xx 判定の両方より前に置いて HTTP/1.0 の CONNECT 2xx + Transfer-Encoding をエラーにすることを追記済みである。
- 0179 の bodyless フレーミング検証は CONNECT 2xx 判定より後に置き、CONNECT 2xx は 0179 の検証対象外とする。HEAD 応答、1xx、304、および CONNECT 以外の 204 のボディなし扱いは維持する。
- CONNECT 2xx の場合は、204 でも Content-Length と Transfer-Encoding を `ResponseHead` から除去する (HTTP/1.1 の CONNECT 2xx + TE を含む。RFC 9112 Section 6.3 item 2 の MUST ignore)。
- `decode()` は Tunnel を扱えないため、CONNECT + 204 では `decode()` がトンネルモードエラーになる。ストリーミング API の `is_tunnel()` / `take_remaining()` を使う既存契約と同じである。

### 変更対象

- `src/decoder/response.rs`: `determine_body_kind` の判定順序とコメントを更新する。CONNECT 2xx 判定を bodyless 早期リターンより前に移動し、204 でも TE/CL を除去して `BodyKind::Tunnel` を返す。
- `tests/test_decoder/streaming.rs`: `test_connect_204_no_body` を `test_connect_204_tunnel` に改名し、204 の受理条件を検証する。
  - 入力に `Content-Length`、`Transfer-Encoding: chunked`、後続バイト `hello` を含め、`BodyKind::Tunnel`、`is_tunnel() == true`、Content-Length / Transfer-Encoding の除去、`take_remaining() == b"hello"`、トンネルモードの `decode_headers()` エラーを検証する。
  - `test_connect_2xx_tunnel_mode` のコメントとループに 204 を追加し、CONNECT + 1xx (100 Continue) の後に 204 が来るケースでも最終応答が Tunnel になることを検証する。
  - 既存の CONNECT 2xx / 非 2xx / HEAD / 204 / 304 のテストは新仕様に合わせて更新する。
- `pbt/tests/prop_decoder/response/body_decoding.rs`: 次の 3 テストから 204 の除外と旧仕様コメントを削除し、204 を検証対象に含める。
  - `prop_connect_all_2xx_tunnel`: CONNECT + 2xx の全ステータスコード (204 を含む) で Tunnel になることを検証する。
  - `prop_response_decode_tunnel_error`: CONNECT + 2xx (204 を含む) の後で `decode()` がエラーになることを検証する。
  - `prop_connect_2xx_drops_te_cl_from_head`: 生成範囲に 204 を含め、TE/CL が除去されることを検証する。
- `CHANGES.md`: `## develop` に `[CHANGE]` と `[FIX]` を追記する。
  - `[CHANGE]`: CONNECT + 204 応答の `BodyKind` を `None` から `Tunnel` に戻し、`ResponseHead` から Content-Length / Transfer-Encoding を除去する。`decode()` がトンネルモードエラーになる。2026.4.0 の意図的な挙動変更を再変更する。
  - `[FIX]`: RFC 9110 Section 9.3.6 の "Any 2xx" と RFC 9112 Section 6.3 item 2 の MUST ignore に合わせ、CONNECT への 204 応答をトンネルへ遷移させる。

## 完了条件

- CONNECT への HTTP/1.1 204 応答が `BodyKind::Tunnel` になり、`is_tunnel()` が true で、`ResponseHead` から Content-Length / Transfer-Encoding が除去される
- CONNECT への 204 応答の後続バイトが `take_remaining()` で取得でき、トンネルモードの `decode_headers()` がエラーになる (単に取得できるだけでなく、`is_tunnel()` が true であることを含む)
- CONNECT への 204 応答で `decode()` がトンネルモードエラーを返す
- CONNECT への 1xx 応答 (100 Continue / 101) はトンネルにならず、1xx の後に 204 が来るケースでは最終応答が Tunnel になる
- CONNECT への 204 応答で Content-Length / Transfer-Encoding を除去することを PBT (`prop_connect_all_2xx_tunnel`、`prop_response_decode_tunnel_error`、`prop_connect_2xx_drops_te_cl_from_head`) でも検証する
- 更新後の `test_connect_204_tunnel` と既存の CONNECT 2xx / 非 2xx / HEAD / 204 / 304 のテストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する

## 解決方法

- `src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` で、CONNECT 2xx (200..=299、204 を含む) の判定を
  HEAD / 1xx / 204 / 304 の bodyless 早期リターンより前に移動した。CONNECT 2xx では従来どおり Transfer-Encoding / Content-Length を
  `ResponseHead` から除去し、204 でも `BodyKind::Tunnel` を返す。1xx は 2xx ではないため `BodyKind::None` のままである。
  HEAD / CONNECT 以外の 204 / 304 / 205 / 通常 2xx の挙動は変えていない。doc コメントも実装順序と
  RFC 9112 Section 6.3 item 2 / RFC 9110 Section 9.3.6 の根拠に合わせて更新した。
- HTTP/1.0 の CONNECT 2xx + Transfer-Encoding は、`determine_body_kind` の version 検査を CONNECT 2xx 判定と
  bodyless 早期リターンの両方より前に置く必要があるため、0133 の設計方針と完了条件に追記した
  (本 issue の実装時点では 0133 未実装のためテスト対象外とし、コードコメントにも明記した)。
  0179 の bodyless 検証は CONNECT 2xx 判定より後に置く前提とし、CONNECT 2xx を検証対象外とする既存方針と整合させた。
- `tests/test_decoder/streaming.rs` の `test_connect_204_no_body` を `test_connect_204_tunnel` に改名し、
  `Content-Length: 5`、`Transfer-Encoding: chunked`、後続バイト `hello` を含む 204 応答で、`BodyKind::Tunnel`、
  `is_tunnel()`、Content-Length / Transfer-Encoding の除去、`take_remaining()`、トンネルモードの `decode_headers()`
  再呼び出しエラー、`decode()` のトンネルモードエラーを検証するようにした。
  `test_connect_2xx_tunnel_mode` のループとコメントに 204 を追加し、`test_response_decoder_preserves_request_method_after_1xx_connect` を
  100 Continue 後の 200 / 204 の両方を検証するように更新した (1xx 後の 204 は新規テストを追加せず既存テストを拡張した)。
  CONNECT 関連の英語アサーションメッセージも日本語化した。
- `pbt/tests/prop_decoder/response/body_decoding.rs` の `prop_connect_all_2xx_tunnel`、`prop_response_decode_tunnel_error`、
  `prop_connect_2xx_drops_te_cl_from_head` から 204 の除外・棄却と旧仕様コメントを削除し、204 を生成範囲に含めた。
  ケース棄却が 0 件であることの検証を追加し、`decode()` エラーは `InvalidData` かつメッセージに "tunnel" を含むことを必須にした。
  `prop_connect_non_2xx_keeps_cl_in_head` の doc から生成対象外の 1xx を削除し、`prop_1xx_ignores_invalid_te` の英語メッセージを日本語化した。
- `CHANGES.md` の `## develop` に `[CHANGE]` (CONNECT + 204 の判定結果を `BodyKind::None` から `BodyKind::Tunnel` に変更し、
  `ResponseHead` から Content-Length / Transfer-Encoding を除去、`decode()` がトンネルモードエラーになる) と
  `[FIX]` (CONNECT への 204 応答が bodyless 判定に吸収されてトンネルにならないのを修正する) を追記した。
- `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --exclude shiguredo_tokio_http11`
  (test_decoder / pbt を含む)、`cargo test -p shiguredo_tokio_http11 --lib`、`prek run --files <変更ファイル>` が成功した。
  Docker / nginx が必要な nginx 結合テストはローカル環境では実行できないため、CI で確認する。
