# client が複数ヘッダーとチェーンの Content-Encoding を正しく扱わないのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-client-content-encoding-chain
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11` の client は最初の `Content-Encoding` ヘッダーだけを参照し、カンマ区切りのチェーンも単一トークンとしてしか扱わない。RFC 9110 Section 8.4 は複数のコーディングと複数ヘッダー行を許しており、2 つ目以降のヘッダーを無視すると展開されていない本文を成功結果として返す。すべての Content-Encoding を順序どおりに解釈して逆順に展開する。

## 根拠

- RFC 9110 Section 8.4: `Content-Encoding` は表現に適用したコーディングの順序付きリストであり、受信者は逆順に適用して展開する。
- RFC 9110 Section 5.3: 複数のフィールド行はフィールド定義に従って結合される。`Content-Encoding` はカンマ区切りリストである。
- client は `Accept-Encoding: gzip, deflate, zstd` を送信するため、サーバーは合法に複数コーディングを返せる。

## 現状

- `tokio-http11/src/client/transport.rs` の `ResponseSession::try_decode_headers` は `head.headers().iter().find(|(name, _)| name == "Content-Encoding")` で最初のヘッダーだけを取得し、その値を `AnyDecompressor::for_encoding` に渡す。
- `tokio-http11/src/client/decompressor.rs` の `AnyDecompressor::for_encoding` は単一トークンしか受理せず、`"gzip, deflate"` を `CompressionError::InvalidData` にする。また `encoding.trim()` は Unicode 空白も除去する。
- 次の 2 つの応答で問題を確認した。
  - `Content-Encoding: identity` と `Content-Encoding: gzip` を別々のヘッダーで送り、本文を gzip 圧縮した場合、client は 2 つ目を無視し、gzip のままの本文を展開済みとして返す。
  - `Content-Encoding: gzip, deflate` の単一ヘッダーに gzip(deflate(body)) を入れると、`unsupported Content-Encoding: gzip, deflate` で失敗する。

## 設計方針

- すべての `Content-Encoding` ヘッダー値を受信順に結合し、ASCII OWS のみ除去してカンマ区切りリストとして解析する。Unicode 空白を OWS として除去しない。
- `identity` は展開なしとしてスキップし、残りのコーディングを逆順に適用する展開器チェーンを構築する。各展開器は出力を次の展開器へ渡す。
- 未知のコーディングは明示的なエラーにし、本文をそのまま展開済みとして返さない。
- ヘッダーがない場合は従来どおり展開なしとする。

## 完了条件

- 複数の `Content-Encoding` ヘッダーが受信順に結合されて解析される
- `Content-Encoding: identity` + `Content-Encoding: gzip` の応答が正しく 1 回展開される
- `Content-Encoding: gzip, deflate` の応答が逆順に展開される
- 未知のコーディングはエラーになる
- Unicode 空白を OWS として受理しないテストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
