# reverse proxy が Max-Forwards を更新しないのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-reverse-proxy-max-forwards
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` は TRACE / OPTIONS リクエストを転送する際に Max-Forwards ヘッダーを検査・更新していない。RFC 9110 Section 7.6.2 は、Max-Forwards を含む TRACE / OPTIONS を受けた intermediary が値を更新することを MUST とし、値が 0 なら転送せず final recipient として応答することを MUST としている。reverse proxy の転送処理を修正する。

## 根拠

- RFC 9110 Section 7.6.2
  - "Max-Forwards = 1*DIGIT"
  - "Each intermediary that receives a TRACE or OPTIONS request containing a Max-Forwards header field MUST check and update its value prior to forwarding the request.
    If the received value is zero (0), the intermediary MUST NOT forward the request; instead, the intermediary MUST respond as the final recipient.
    If the received Max-Forwards value is greater than zero, the intermediary MUST generate an updated Max-Forwards field in the forwarded message with a field value that is the lesser of a) the received value decremented by one (1) or b) the recipient's maximum supported value for Max-Forwards."
  - "A recipient MAY ignore a Max-Forwards header field received with any other request methods."

## 現状

- `tokio-http11/src/proxy.rs` の `handle_client` は、hop-by-hop ヘッダーと Host / Content-Length を除くすべてのヘッダーを upstream のリクエストへコピーする。Max-Forwards の参照はソース内にない。
- 下流から `OPTIONS * HTTP/1.1` と `Max-Forwards: 0` を受けると、reverse proxy は upstream へそのまま転送する。RFC 9110 Section 7.6.2 では転送せず final recipient として応答しなければならない。
- `Max-Forwards: 2` は upstream に `Max-Forwards: 2` のまま届き、1 に減算されない。
- TRACE リクエストも同様に Max-Forwards を更新せずに転送する。
- `tokio-http11/tests/` に Max-Forwards のテストはない。

## 設計方針

- reverse proxy が TRACE または OPTIONS を転送する前に、Max-Forwards ヘッダーを `1*DIGIT` として解析する。
- 値が 0 の場合は upstream へ転送せず、reverse proxy が final recipient として応答する。OPTIONS なら許可メソッドなどの応答、TRACE なら TRACE の仕様に沿った応答を返す。reverse proxy が TRACE をサポートしない場合は 405 などのエラーを返す方法を検討する。
- 値が 1 以上の場合は 1 減らした値を upstream のリクエストに設定する。元の Max-Forwards ヘッダーが複数ある場合は、RFC 9110 Section 5.3 のフィールド結合を考慮して扱う。
- Max-Forwards が TRACE / OPTIONS 以外に付いていても、この issue では転送時に変更しない (RFC の MAY ignore)。
- Max-Forwards の値が 1*DIGIT でない場合のエラー応答を決める。
- 結合テストで、upstream が受け取る Max-Forwards の値と、Max-Forwards: 0 のとき upstream に届かないことを検証する。

## 完了条件

- `OPTIONS` と `Max-Forwards: 2` を送ると、upstream が受け取る値が 1 になる
- `Max-Forwards: 0` の `OPTIONS` / `TRACE` は upstream へ転送されない
- `Max-Forwards: 1` は 0 に減算された値で転送されない (0 の場合は転送しない)
- 不正な Max-Forwards の扱いがテストされている
- 通常の OPTIONS / TRACE 転送の既存テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
