# reverse proxy が trailer の Connection オプション指定フィールドを除去しない

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-reverse-proxy-trailer-hop-by-hop
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` は、リクエストとレスポンスの trailer を再フレーミングして転送するとき、Connection ヘッダーの connection-option で指定された trailer フィールドや既知の hop-by-hop フィールドを除去していない。RFC 9110 Section 7.6.1 は、intermediary が connection-option と同名の header / trailer フィールドを削除することを MUST としている。trailer 経路の hop-by-hop 処理を修正する。

## 根拠

- RFC 9110 Section 7.6.1
  - "Intermediaries MUST parse a received Connection header field before a message is forwarded and, for each connection-option in this field,
    remove any header or trailer field(s) from the message with the same name as the connection-option, and then remove the Connection header field itself (or replace it with the intermediary's own control options for the forwarded message)."
- RFC 9110 Section 6.5.1 は trailer フィールドの制約を定め、RFC 9112 Section 7.1.2 は trailer フィールドを header フィールドと分離して保持することを求めている。
- RFC 9110 Section 7.6.1 は、Proxy-Connection、Keep-Alive、TE、Transfer-Encoding、Upgrade などの hop-by-hop フィールドも中間者が除去または置換すべき対象として挙げている。

## 現状

- `tokio-http11/src/proxy.rs` のリクエスト転送では、`request_trailers` を収集して chunked の終端チャンク後にそのまま書き出す。`connection_headers` によるフィルターは trailer に適用されない。
- レスポンス転送では、upstream の trailer を `write_last_chunk` でそのまま下流へ書き出す。`connection_headers` フィルターは適用されない。
- リクエスト / レスポンスの `Trailer` ヘッダー名も、trailer から除去した後の名前リストに更新されない。
- 次のリクエストを考える。

```text
POST / HTTP/1.1\r\nHost: example.com\r\nConnection: x-hop\r\nTrailer: X-Hop\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nX-Hop: secret\r\n\r\n
```

reverse proxy は `X-Hop: secret` を trailer として upstream に転送する。

- `tokio-http11/tests/` に trailer の hop-by-hop 除去を検証するテストはない。

## 設計方針

- リクエストとレスポンスの trailer を転送する前に、Connection ヘッダーの connection-option と既知の hop-by-hop フィールド名で trailer をフィルターする。
- trailer から除去したフィールド名は、再送する `Trailer` ヘッダーの名前リストからも削除する。名前リストが空になった場合は `Trailer` ヘッダーを送らない。
- trailer の値や名前の検証は、デコーダーが既に終端空行までパースした結果を使う。
- header の hop-by-hop 除去と trailer の hop-by-hop 除去で同じ判定ロジックを使い、二重実装を避ける。
- リクエストとレスポンスの両方で、`X-Hop` のような connection-option 指定 trailer が upstream / downstream に届かないことを結合テストで検証する。

## 完了条件

- connection-option で指定された trailer フィールドが転送されない
- 既知の hop-by-hop フィールドが trailer として転送されない
- `Trailer` ヘッダーの名前リストがフィルター後の trailer と一致する
- header の既存の hop-by-hop 処理が壊れない
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
