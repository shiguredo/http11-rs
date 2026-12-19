# reverse proxy の 1xx 転送が Connection オプション指定ヘッダーを除去しない

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-reverse-proxy-informational-hop-by-hop
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` の `forward_informational_response` は、103 Early Hints などの 1xx 応答を転送するとき、固定の hop-by-hop ヘッダー一覧だけを除去し、受信した Connection ヘッダーの connection-option で指定されたフィールドを除去しない。
101 では `keep_upgrade` が true のため hop-by-hop フィルター自体をスキップし、upstream の Connection ヘッダーをそのまま転送する。
RFC 9110 Section 7.6.1 は、intermediary が Connection ヘッダーを解析し、connection-option と同名のヘッダー / trailer を削除し、Connection 自体を除去または自身の制御オプションに置き換えることを MUST としている。
1xx 転送経路の hop-by-hop 処理を修正する。

## 根拠

- RFC 9110 Section 7.6.1
  - "Intermediaries MUST parse a received Connection header field before a message is forwarded and, for each connection-option in this field,
    remove any header or trailer field(s) from the message with the same name as the connection-option, and then remove the Connection header field itself (or replace it with the intermediary's own control options for the forwarded message)."
  - "Hence, the Connection header field provides a declarative way of distinguishing fields that are only intended for the immediate recipient ("hop-by-hop") from those fields that are intended for all recipients on the chain"
- RFC 9110 Section 7.6.1 は、Proxy-Connection、Keep-Alive、TE、Transfer-Encoding、Upgrade などの中間者が除去または置換すべきフィールドも列挙している。

## 現状

- `tokio-http11/src/proxy.rs` の `forward_informational_response` は、非 101 の 1xx に対して `is_hop_by_hop_header(name, &[])` を呼び、固定の hop-by-hop 一覧だけを除去する。`head` から Connection ヘッダーの connection-option を収集していない。
- 101 では `keep_upgrade` が true のため、`if !keep_upgrade && is_hop_by_hop_header(...)` の条件が false になり、Content-Length / Transfer-Encoding 以外のすべてのヘッダーが転送される。Connection ヘッダーも upstream の値がそのまま下流へ届く。
- 次のような upstream の応答を考える。

```text
HTTP/1.1 103 Early Hints\r\nConnection: x-hop\r\nX-Hop: secret\r\nLink: </style.css>; rel=preload\r\n\r\n
```

reverse proxy は下流に `Link` は転送するが、`X-Hop` も転送してしまう。101 で `Connection: upgrade, x-hop` と `X-Hop: secret` があれば、`Connection` も `X-Hop` もそのまま転送される。

- `tokio-http11/src/proxy.rs` の通常応答経路は Connection オプションを解析して `is_hop_by_hop_header` に渡しているが、`forward_informational_response` はその処理を再利用していない。
- `tokio-http11/tests/proxy.rs` の 101 テストは、101 に Connection / Upgrade が含まれることを確認しているが、connection-option で指定された追加フィールドの除去は検証していない。

## 設計方針

- 1xx 応答のヘッダーから Connection ヘッダーを解析し、connection-option で指定されたヘッダーを除去する。
- 非 101 の 1xx では、Connection ヘッダー自体も除去する。hop-by-hop の既知フィールドも除去する。
- 101 では proxy 自身の制御オプションとして `Connection: upgrade` と必要な `Upgrade` を設定し、それ以外の hop-by-hop フィールドと connection-option 指定フィールドを除去する。upstream の Connection 値をそのままコピーしない。
- 1xx の Content-Length / Transfer-Encoding は RFC 9112 Section 6.3 item 1 によりボディを持たないため、転送しない方針を維持する。
- `forward_informational_response` のテストを追加し、103 と 101 の hop-by-hop 処理を検証する。

## 完了条件

- 103 Early Hints の `Connection: x-hop` と `X-Hop` が下流に転送されない
- 103 の `Link` などの end-to-end ヘッダーは転送される
- 101 の `Connection` が proxy 自身の `Connection: upgrade` に置き換わり、`Upgrade` は保持される
- 101 で connection-option に追加されたヘッダーが転送されない
- 既存の 101 / Upgrade / トンネルのテストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
