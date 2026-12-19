# 101 Switching Protocols 後のプロトコル移行状態を API で表現する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/change-101-switching-protocols-state
- Polished: {YYYY-MM-DD}

## 目的

`ResponseDecoder` は 101 Switching Protocols を通常の 1xx として `BodyKind::None` で返し、トンネル状態を持たない。101 の後のバイト列は HTTP メッセージではなく新しいプロトコルのデータであり、RFC 9110 Section 7.8 は 101 の empty line 直後からプロトコルが切り替わるとしている。現在は利用者がステータスコードを確認して手動で decoder の使用を止めない限り、後続データを次の HTTP 応答として解釈してしまう。101 の遷移状態を API で明示する。

## 根拠

- RFC 9110 Section 7.8
  - "A server that sends a 101 (Switching Protocols) response MUST send an Upgrade header field to indicate the new protocol(s) to which the connection is being switched"
  - "immediately after sending the 101 (Switching Protocols) response, the server is expected to continue responding to the original request as if it had received its equivalent within the new protocol"
  - "A client cannot begin using an upgraded protocol on the connection until it has completely sent the request message"
- RFC 9110 Section 15.2.2 は 101 を "the server ... will switch to ... immediately after the empty line that terminates the 101 response" としている。
- RFC 9112 Section 6.3 item 1 は 101 応答をボディなしとする。
- RFC 9931 Section 4.1 は、クライアントが 101 の確認前に新しいプロトコルのデータを楽観的に送ると Request Smuggling のリスクがあるとしている。ライブラリの利用者に、101 後は HTTP パーサーを使わないことを明確に伝える必要がある。

## 現状

- `src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` は 1xx を `BodyKind::None` で返す。101 も同じ扱いになる。
- `ResponseDecoder::is_tunnel` は `DecodePhase::Tunnel` のときだけ true を返す。トンネル状態へ遷移するのは CONNECT 2xx の経路だけであり、101 では false のままである。
- `ResponseDecoder::decode_headers` で 101 を受け取った後、もう一度 `decode_headers` または `decode` を呼ぶと、decoder は Complete から StartLine へ遷移し、新しいプロトコルのバイト列を HTTP レスポンスとして解釈しようとする。
- `tokio-http11/src/proxy.rs` の `stream_response_on_connection` は `head.status_code() == 101` を独自に判定し、`decoder.take_remaining()` で残りを取り出してトンネルへ移る。同じ処理を利用者へ委ねているが、ライブラリのドキュメントに 101 後の `take_remaining` の使用は明記されていない。
- `tokio-http11/src/client/transport.rs` の `ResponseSession::try_decode_headers` は 101 を HTTP の最終応答として扱い、Upgrade 後のトンネルデータを読まないとコメントしている。101 の扱いが利用箇所ごとに異なる。
- `tests/test_decoder/streaming.rs` に 101 の遷移状態を検証するテストはない。

## 設計方針

- 101 の受信時に、`BodyKind` またはデコーダーの状態として「プロトコルが切り替わった」ことを表現する。CONNECT 2xx の `BodyKind::Tunnel` と同様に扱うか、`BodyKind::Upgrade` のような別の状態にするかを決める。
- `BodyKind` を公開 enum に追加する場合は、既存利用者の `match` への影響を確認する。必要なら `is_protocol_switched()` のような専用メソッドを追加する。
- 101 後に `decode_headers` / `decode` / `peek_body` / `consume_body` を呼ぶと、HTTP メッセージとして解釈せずエラーまたは「トンネルデータは `take_remaining` で取得」という明確な状態にする。
- `take_remaining()` のドキュメントに 101 の後の残りデータ取得を追記する。
- `tokio-http11/src/proxy.rs` の 101 判定と `take_remaining` の処理をライブラリの API に寄せられるか検討する。
- `tests/test_decoder/streaming.rs` に 101 受信後の状態遷移と残りデータ取得のテストを追加する。

## 完了条件

- 101 を受信したことが `BodyKind` またはデコーダーのメソッドで判別できる
- 101 の後に `decode_headers` / `decode` が新しい HTTP レスポンスとしてデータを解釈しない
- `take_remaining()` で 101 後の残りデータを取得できる
- CONNECT 2xx の既存のトンネル挙動が壊れない
- `tokio-http11/src/proxy.rs` と `tokio-http11/tests/proxy.rs` の 101 処理が新しい API に合わせて更新される
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` を追記する
