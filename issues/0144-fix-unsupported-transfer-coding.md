# chunked 以外の Transfer-Encoding の 400 / 501 を区別できるようにする

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-unsupported-transfer-coding
- Polished: {YYYY-MM-DD}

## 目的

現在、`Transfer-Encoding: gzip, chunked` のリクエストは「未対応の転送コーディング」として一律 `Error::InvalidData` になる。RFC 9112 Section 6.1 は、サーバーが理解できない転送コーディングを受けた場合に 501 (Not Implemented) を SHOULD するとしている。一方、Section 6.3 item 4 は chunked が最終エンコーディングでないリクエストに 400 と close を MUST としている。この 2 つをアプリケーションが区別できるようにする。

## 根拠

- RFC 9112 Section 6.1
  - "If any transfer coding other than chunked is applied to a request's content, the sender MUST apply chunked as the final transfer coding to ensure that the message is properly framed."
  - "A server that receives a request message with a transfer coding it does not understand SHOULD respond with 501 (Not Implemented)."
- RFC 9112 Section 6.3 item 4
  - "If a Transfer-Encoding header field is present in a request and the chunked transfer coding is not the final encoding, the message body length cannot be determined reliably; the server MUST respond with the 400 (Bad Request) status code and then close the connection."
- RFC 9112 Section 7.2 は `gzip` / `deflate` / `compress` などの転送コーディングを定義している。本ライブラリは chunked 以外の転送コーディングの展開を実装していないため、`gzip, chunked` のリクエストを 501 相当として扱える必要がある。

## 現状

- `src/decoder/body.rs` の `parse_transfer_encoding_for_request` は、chunked 以外のトークンをすべて `Error::InvalidData("invalid Transfer-Encoding: unsupported coding")` で拒否する。
- `src/decoder/request.rs` の `determine_body_kind` はこのエラーをそのまま返す。呼び出し側は「chunked 以外の coding が含まれる」と「chunked が最終でない」を区別できない。
- `Transfer-Encoding: gzip, chunked` は chunked が最終エンコーディングなので、フレーミング自体は成立する。しかし現在はエラーになり、アプリケーションが 501 を返す根拠を Error から得られない。
- `Transfer-Encoding: chunked, gzip` は chunked が最終でないため、RFC 9112 Section 6.3 item 4 の 400 MUST の対象である。現在も `Error::InvalidData` になるが、上記の `gzip, chunked` と同じエラー種別になる。
- `src/encoder.rs` の `transfer_encoding_for_request` も同じ解析関数を使うため、`gzip, chunked` を生成できない。エンコーダの対応方針は別途決める。
- `tests/test_decoder/decode_body.rs` の `test_transfer_encoding_invalid_token` などは chunked 以外の拒否を検証しているが、エラー種別と 501 の区別はない。

## 設計方針

- Transfer-Encoding の解析結果を、少なくとも次の 3 つに分ける。
  - chunked が最終エンコーディングで、それ以外のコーディングも含まれる (未対応コーディング)
  - chunked が最終エンコーディングでない (framing fault)
  - 構文エラー
- 未対応コーディングの場合は専用の `Error` バリアントを追加し、アプリケーションが 501 を返せるようにする。chunked が最終でない場合は 400 に対応する別のバリアントまたは `InvalidData` にする。
- レスポンス側では、chunked が最終なら chunked フレーミングをデコードでき、chunked を除去した後の内容は呼び出し側にそのまま渡す。未対応の転送コーディングを展開する責務はライブラリにない。
- エンコーダは、少なくとも chunked が最終の `gzip, chunked` を生成できるようにするか、未対応コーディングとして明示的なエラーにする。どちらにするかを決める。
- `gzip, chunked` リクエストを 501 相当、`chunked, gzip` リクエストを 400 相当として扱えるテストを追加する。

## 完了条件

- `Transfer-Encoding: gzip, chunked` のリクエストと `Transfer-Encoding: chunked, gzip` のリクエストで、返るエラー種別またはメッセージが区別できる
- `gzip, chunked` が「未対応の転送コーディング」であることをアプリケーションが判定できる
- `chunked` が最終でないリクエストは 400 相当のエラーになる
- レスポンスの `gzip, chunked` は chunked フレーミングとしてデコードできる
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
