# client が途中で切れた圧縮ボディを成功として受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-client-truncated-compressed-body
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11` の client は、生の HTTP ボディが完了した時点で展開器が圧縮ストリームの終端に到達したかを確認しない。そのため gzip / deflate / zstd のフレームが途中で切れていても、展開できた途中までのバイト列を成功結果として返す。展開器の終端検証を追加し、不完全な圧縮ボディをエラーにする。

## 根拠

- gzip (RFC 1952) は末尾の CRC32 と ISIZE を検証して完全性を確認する。
- zlib (RFC 1950) は末尾の Adler-32 を検証する。
- `CompressionError::UnexpectedEof` が既に定義されているが、client のボディ完了経路ではこのエラーが返らない。
- RFC 9110 Section 8.4 の展開処理では、圧縮表現の末尾まで正しくデコードできることが前提になる。

## 現状

- `tokio-http11/src/client/transport.rs` の `ResponseSession::pump_body` は、`consume_body` または `progress` が `Complete` を返すと `drain_decompressor` を呼ぶ。
- `drain_decompressor` は `produced == 0` を観測すると、展開器が `CompressionStatus::Continue` を返していても `Ok(())` で終了する。
- `tokio-http11/src/client/decompressor.rs` の `decompress_noflate` は入力が尽きた状態で `decoder.is_finished()` が false なら `Continue { consumed: 0, produced: 0 }` を返す。`ZstdDecompressor::decompress` も不完全フレームでは `Continue` を返す。
- 次の再現で、gzip 圧縮データの末尾 8 バイト (CRC32 と ISIZE) を削除し、その長さに一致する `Content-Length` を付けた応答を client に渡すと、`http_request` が `Ok` を返し、展開済みボディを保持した。

## 設計方針

- 生の HTTP ボディが完了したことを展開器へ通知する終端処理を導入する。`Decompressor` トレイトに終端通知用のメソッドを追加するか、`CompressionStatus` を拡張して「入力終端なのに未完了」を表現できるようにする。
- ボディ完了後は出力バッファが空になるまで drain し、最終状態が `Complete` でなければ `CompressionError::UnexpectedEof` を返す。
- 圧縮なし (`NoCompression`) は既存どおり空入力で `Complete` を返し、正常な空ボディを壊さない。
- gzip / deflate / zstd のすべてについて、正常な圧縮ボディは従来どおり成功し、途中で切れたボディはエラーになるようにする。

## 完了条件

- gzip / deflate / zstd の途中で切れたボディを client がエラーにする
- 正常な gzip / deflate / zstd ボディは従来どおり展開できる
- `Content-Encoding` なしの通常ボディと空ボディの挙動が壊れない
- 途中で切れた圧縮ボディの回帰テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
