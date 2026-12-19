# CONNECT リクエストのフレーミング検証をバイパスするのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-connect-request-framing
- Polished: {YYYY-MM-DD}

## 目的

`RequestDecoder` は CONNECT リクエストを受信すると `determine_body_kind` を呼ばずに即座に `BodyKind::Tunnel` へ遷移し、Content-Length の文法検証、Transfer-Encoding と Content-Length の競合検出、HTTP/1.0 の Transfer-Encoding 検査をすべて飛ばしている。RFC 9112 Section 6.1 / 6.3 のフレーミング要件はメソッドに依存せず適用されるため、CONNECT でも不正なフレーミングヘッダーは検出しなければならない。

## 根拠

- RFC 9112 Section 6
  - "The presence of a message body in a request is signaled by a Content-Length or Transfer-Encoding header field. Request message framing is independent of method semantics."
- RFC 9112 Section 6.3 item 3
  - "If a message is received with both a Transfer-Encoding and a Content-Length header field, the Transfer-Encoding overrides the Content-Length.
    Such a message might indicate an attempt to perform request smuggling (Section 11.2) or response splitting (Section 11.1) and ought to be handled as an error."
- RFC 9112 Section 6.3 item 5
  - "If a message is received without Transfer-Encoding and with an invalid Content-Length header field, then the message framing is invalid and the recipient MUST treat it as an unrecoverable error ...
    If the unrecoverable error is in a request message, the server MUST respond with a 400 (Bad Request) status code and then close the connection."
- RFC 9112 Section 6.1
  - "A server or client that receives an HTTP/1.0 message containing a Transfer-Encoding header field MUST treat the message as if the framing is faulty, even if a Content-Length is present, and close the connection after processing the message."
- RFC 9110 Section 9.3.6 は "A CONNECT request message does not have content." としているが、不正な Content-Length ヘッダー値や TE と CL の競合を受理してよいという意味ではない。

## 現状

- `src/decoder/request.rs` の `RequestDecoder::decode_headers` は、メソッドが CONNECT の場合に `determine_body_kind` を呼ばず `BodyKind::Tunnel` を返し、`DecodePhase::Tunnel` へ遷移する。
- 次の入力がすべて成功する。

```text
CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: abc\r\n\r\n
CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nContent-Length: 3\r\n\r\nabc
CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n
CONNECT example.com:443 HTTP/1.0\r\nHost: example.com:443\r\nTransfer-Encoding: chunked\r\n\r\n
```

1 つ目は不正な Content-Length、3 つ目は TE と CL の競合、4 つ目は HTTP/1.0 の Transfer-Encoding である。いずれも現在は `BodyKind::Tunnel` になる。

- `tests/test_decoder/streaming.rs` の `test_connect_request_enters_tunnel_mode` は Content-Length や Transfer-Encoding が付いていても Tunnel になることを成功として固定している。
- `tests/test_encoder/main.rs` の `test_encode_request_connect_accepts_body_headers` は CONNECT リクエストに Content-Length やボディを付けることを成功として固定している。エンコーダが生成したメッセージを同じライブラリのデコーダがトンネルデータとして扱うため、送受信で意味が一致しない。
- サーバー側のドキュメント `src/decoder/request.rs` の `RequestDecoder::is_tunnel` は、CONNECT を受信した直後からトンネルモードになるとしており、2xx 応答後のトンネル遷移とは異なる状態を表現している。

## 設計方針

- CONNECT リクエストでも、Content-Length の ABNF 検証、Content-Length の複数値の整合性、Transfer-Encoding と Content-Length の競合検出、HTTP/1.0 の Transfer-Encoding 検査を行う。
- CONNECT リクエストに content はないため、ボディを読み取る必要はない。ヘッダーの検証後、ヘッダー終端以降のバイト列をトンネルデータとして扱う既存の挙動は維持する。
- エンコーダ側でも CONNECT リクエストの Content-Length / Transfer-Encoding / ボディの扱いをデコーダと整合させる。RFC 9110 Section 9.3.6 の "does not have content" に照らし、CONNECT にボディや Content-Length を付ける構築を拒否するか、ヘッダーとして受理するならデコーダ側の検証ルールと揃える。
- トンネル開始のタイミングは、2xx 応答を返す前に `take_remaining` で早期データを転送できる API になっているため、RFC 9931 Section 8 の proxy client 要件も踏まえて別途設計を確認する。本 issue ではフレーミングヘッダーの検証を主対象とする。

## 完了条件

- CONNECT リクエストで不正な Content-Length、Content-Length の不一致、Transfer-Encoding と Content-Length の競合、HTTP/1.0 の Transfer-Encoding がエラーになる
- 正常な CONNECT リクエスト (ヘッダーのみ、Content-Length: 0 など) のトンネル遷移が壊れない
- エンコーダとデコーダの CONNECT のフレーミング解釈が一致する
- 既存の CONNECT テストと追加テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
