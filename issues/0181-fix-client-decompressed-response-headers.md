# client が展開済みレスポンスに元の Content-Encoding / Content-Length を残すのを修正する

- Created: 2026-12-26
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-client-decompressed-response-headers
- Polished: {YYYY-MM-DD}
- Deps-Closed: 0170

## 目的

`tokio-http11` の client は Content-Encoding を展開したボディを設定する一方で、受信したヘッダーをすべて `Response` にコピーする。そのため展開済みの `Response` が元の Content-Encoding と Content-Length を保持し、そのまま再エンコードすると Content-Length 不一致になり、下流へ転送すると圧縮済みと誤認されて二重展開やヘッダー不整合を起こす。展開後のボディと一致するヘッダー状態で返す。

## 根拠

- RFC 9110 Section 8.4 は Content-Encoding を表現に適用されたコーディングとして定義する。展開後の表現に対しては、展開済みのコーディング名を Content-Encoding として残してはならない。
- RFC 9110 Section 8.6 は Content-Length を表現のデータ長として定義する。展開によりボディ長が変わるため、圧縮後の長さを残すと Content-Length とボディが一致しない。
- RFC 9110 Section 8.6 は ABNF に合わない Content-Length の転送を禁止しており、再エンコード時の `ContentLengthMismatch` はそのまま利用者に伝播する。
- 確認結果: ローカルサーバーが `Content-Encoding: zstd`、`Content-Length: 18`、展開後 1,200 バイトのボディを返す応答を `http_request` で受信すると、返る `Response` は `body_bytes().len() == 1200`、`Content-Length: 18`、`Content-Encoding: zstd` になった。`Response::encode()` は `ContentLengthMismatch { header_value: 18, body_length: 1200 }` を返した。

## 現状

`tokio-http11/src/client/transport.rs` の `ResponseSession::try_decode_headers` は Content-Encoding から展開器を選び、`ResponseSession::pump_body` は展開済みボディを `self.body` に蓄積する。しかし `ResponseSession::finish` は次の処理をしている。

1. `head.headers()` の全ヘッダーを `Response::add_header` でコピーする
2. 展開済みの `self.body` を `Response::body` に設定する

そのため、Content-Encoding と Content-Length が元の圧縮表現のまま残る。Transfer-Encoding: chunked と Content-Encoding の組み合わせでは、再エンコード自体は成功するが Content-Encoding が残るため、受け取った側で再度展開される。gzip / deflate / zstd のいずれでも同じである。

既存の `tokio-http11/tests/nginx_streaming.rs` はボディの内容とサイズを検証しているが、返却 `Response` のヘッダー状態と再エンコードは検証していない。`tokio-http11/tests/client.rs` の `http_request_receives_response` は圧縮なしの応答だけを対象にしている。

## 設計方針

- `ResponseSession::finish` で、展開器が実際に展開した応答については、返却する `Response` のヘッダーを展開後のボディと整合させる。
- Content-Encoding はすべて除去する。[0170-fix-client-content-encoding-chain.md](0170-fix-client-content-encoding-chain.md) のチェーン対応後は、展開に成功したすべてのコーディングに対応する Content-Encoding が除去されるようにする。
- Content-Length が存在する場合は展開後の `self.body` の長さに更新する。Transfer-Encoding と Content-Length が同時に存在する状態にしない。
- Content-Encoding がない応答、および `identity` 扱いで実際に展開していない応答のヘッダーは変更しない。
- HEAD 応答などボディを持たない応答は展開しないため、Content-Encoding と Content-Length をそのまま保持する。
- [0171-fix-client-truncated-compressed-body.md](0171-fix-client-truncated-compressed-body.md) の不完全ボディ検証とは責務を分ける。

## 完了条件

- Content-Encoding 付きの圧縮応答 (gzip / deflate / zstd) を受信したとき、返却 `Response` に Content-Encoding が残らない
- Content-Length が存在する場合は展開後のボディ長と一致する
- 返却 `Response` を `Response::encode()` して成功する
- Transfer-Encoding: chunked と Content-Encoding の組み合わせでも Content-Encoding が残らない
- Content-Encoding なしの応答と HEAD 応答のヘッダーは従来どおり
- ローカルサーバーを使った回帰テストを追加する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
