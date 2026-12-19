# reverse proxy が 304 応答の Content-Length を落とすのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-proxy-304-content-length
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` の `stream_response_on_connection` は、元の `Content-Length` ヘッダーを一律に除外した後、`BodyKind::ContentLength` または HEAD 応答の場合にだけ再生成する。そのため GET の 304 Not Modified 応答では、上流の `Content-Length` が下流へ転送されない。304 の Content-Length は選択表現の長さを示すメタデータであり、プロキシは検証のうえ保持する必要がある。

## 根拠

- RFC 9110 Section 8.6: 304 応答では仮想的な 200 応答の表現長として Content-Length を送信できる。
- RFC 9112 Section 6.3 item 1: 304 はメッセージボディを持たないため受信側はフレーミングに使わないが、フィールド自体は end-to-end のメタデータとして転送対象になる。
- RFC 9110 Section 7.6.1: 中間者は hop-by-hop フィールドを除き、接続固有でないフィールドを保持する。

## 現状

- `tokio-http11/src/proxy.rs` の `stream_response_on_connection` は、`body_kind` が `BodyKind::ContentLength(len)` のときだけ `content_length` を設定し、`BodyKind::None` では HEAD の場合だけ `resp_head.content_length()` を呼ぶ。
- ヘッダー転送ループは `name == "content-length"` と `name == "transfer-encoding"` を常にスキップする。
- 304 は `BodyKind::None` で `is_head == false` のため、元の Content-Length が捨てられ、再追加もされない。
- 次の上流応答を GET で受けた場合、下流への応答から Content-Length が消えることを確認した。

```text
HTTP/1.1 304 Not Modified\r\n
Content-Length: 123\r\n
ETag: "x"\r\n
Connection: close\r\n
\r\n
```

下流への応答は `HTTP/1.1 304 Not Modified`、`Via`、`ETag` のみになる。

## 設計方針

- 304 応答 (および必要なら HEAD 応答) では、`ResponseHead::content_length()` で ABNF と重複値の一致を検証し、有効な値を下流の Content-Length として再生成する。ボディ長との一致比較は行わない。
- 1xx / 204 など Content-Length を送ってはならないステータスの扱いは維持する。
- 不正な Content-Length を持つ 304 を上流から受けた場合は、[0149-fix-tokio-http11-decoder-error-responses.md](0149-fix-tokio-http11-decoder-error-responses.md) の方針に従い 502 を返せるようにする。
- 上流の Content-Length と下流のフレーミングが二重にならないよう、ヘッダー再生成の順序を整理する。

## 完了条件

- 上流の 304 に有効な Content-Length がある場合、下流の 304 にも同じ値が転送される
- 304 に Content-Length がない場合は下流にも追加されない
- 不正な Content-Length や値の異なる重複 Content-Length を持つ 304 がエラーになる
- 204 と 1xx の既存ヘッダー処理が壊れない
- proxy の結合テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
