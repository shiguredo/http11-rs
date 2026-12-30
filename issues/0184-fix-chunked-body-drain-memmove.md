# chunked ボディの消費で Vec::drain による先頭 memmove が発生するのを修正する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-chunked-body-drain-memmove
- Polished: {YYYY-MM-DD}

## 目的

`BodyDecoder::consume_body` とチャンク行・トレーラーの処理は、内部バッファ `Vec<u8>` の先頭から `Vec::drain` でデータを削除する。バッファに多数の小さなチャンクが入っている場合、1 チャンクごとに残りの全バイトが先頭へ memmove され、O(B²/C) になる。バッファ先頭の削除を毎回行わず、消費位置を管理するか一定量を超えたときだけ前詰めして線形に近づける。

## 根拠

- `ResponseDecoder` / `RequestDecoder` は Sans I/O で、任意のサイズの `feed` を受理する。
- `max_buffer_size` のデフォルトは 64KB であり、その範囲でも多数の小さなチャンクを一度に feed できる。
- リポジトリ外の検証で、`Transfer-Encoding: chunked` のレスポンスに 1 バイトのチャンクを 5,000 個 (約 25KB) 入れて一括で消費すると約 0.94 ms、10,000 個 (約 50KB) で約 3.95 ms だった。チャンク数の 2 倍で約 4 倍になり、O(B²/C) を確認した。

## 現状

- `src/decoder/body.rs` の `BodyDecoder::consume_body` は `DecodePhase::BodyContentLength` と `DecodePhase::BodyChunkedData` で `buf.drain(..len)` を呼ぶ。
- 同じ関数の `BodyChunkedData` はチャンクデータ終端で `buf.drain(..2)` を呼び、`process_chunked_size` はチャンクサイズ行の処理で `buf.drain(..pos + 2)` を呼ぶ。
- `process_trailers` もトレーラー行ごとに `buf.drain(..pos + 2)` を呼ぶ。
- `ResponseDecoder` と `RequestDecoder` は `buf: Vec<u8>` を所有し、`line_scan_offset` などの走査位置を絶対オフセットで保持する。`BodyDecoder` は `&mut Vec<u8>` を受け取る。
- 公開の直接バッファ API (`mut_buf` / `advance_buf` / `available_buf` / `remaining`) と `peek_body` / `take_remaining` は、バッファの未消費データを前提にしている。

## 設計方針

- デコーダーまたは `BodyDecoder` に消費済み位置 (読み取りオフセット) を持たせ、`consume_body` では `Vec::drain` を毎回呼ばずに消費位置だけ進める。または、消費量が一定のしきい値を超えたときだけ前詰めする。
- `peek_body` は未消費データのスライスを返し、`remaining` / `take_remaining` は未消費データだけを返すようにする。`line_scan_offset`、`boundary_scan_offset` などの絶対オフセットと前詰め時の補正を整合させる。
- `mut_buf` / `advance_buf` / `available_buf` は `pending` 領域と未消費データを正しく扱う。公開 API のシグネチャと意味は変更しない。
- チャンクサイズ行、チャンクデータ、CRLF、トレーラー行のすべてで同じ方式を使い、一部の経路だけに `drain` が残らないようにする。
- 1 バイトのチャンクを多数含む入力と、断片 feed の既存テストで正しさを確認する。性能はリポジトリ外の計測で、チャンク数に対する時間が二次にならないことを確認する。

## 完了条件

- chunked ボディの消費でチャンクごとの `Vec::drain` による先頭 memmove が発生しない
- `BodyContentLength` の小分け消費でも同じ方式になり、残りバイトの memmove が毎回発生しない
- `peek_body`、`consume_body`、`progress`、`remaining`、`take_remaining`、`mut_buf` / `advance_buf` の既存テストが成功する
- 1 バイトのチャンクを多数含む入力と断片 feed のテストが追加されている
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0162-fix-multipart-header-reparse.md
- issues/0172-fix-zstd-decompressor-redecode.md
- issues/0116-change-encode-headers-for-separate-body.md
