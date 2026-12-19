# CONNECT への 204 応答をトンネルへ遷移させる

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-connect-204-tunnel
- Polished: {YYYY-MM-DD}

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

## 設計方針

- `ResponseDecoder::determine_body_kind` で、CONNECT かつ 2xx の場合は 1xx / 204 / 304 の早期リターンより先に `BodyKind::Tunnel` を判定する。ただし 1xx は 2xx ではないため、100 Continue や 101 はトンネルにしない。
- CONNECT 2xx の場合は、204 でも Content-Length と Transfer-Encoding を `ResponseHead` から除去する。
- `tests/test_decoder/streaming.rs` の `test_connect_204_no_body` の期待値を RFC 9110 Section 9.3.6 に合わせて更新する。
- HEAD 応答、1xx、304 のボディなし扱いには影響を与えない。
- 関連する RFC 9931 Section 8 の proxy 側の接続終了要件は [0157-update-doc-rfc9931.md](0157-update-doc-rfc9931.md) で扱う。

## 完了条件

- CONNECT への 204 応答が `BodyKind::Tunnel` になる
- CONNECT への 204 応答に付いていた Content-Length / Transfer-Encoding が `ResponseHead` から除去される
- 204 の後続バイトが `take_remaining` で取得できる
- CONNECT への 1xx 応答はトンネルにならない
- 既存の CONNECT 2xx / 非 2xx / HEAD / 204 / 304 のテストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
