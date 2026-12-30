# MultipartParser の物理バッファが max_buffer_size の約 2 倍まで増えるのを修正する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-buffer-physical-limit
- Polished: {YYYY-MM-DD}

## 目的

`MultipartParser::feed` のバッファ上限は未消費データ長 (`buffer.len() - pos`) に対して判定している。物理バッファ `buffer.len()` は消費済みの `pos` を含むため、`pos` が残っている間に未消費データを上限まで追加すると、物理バッファは `max_buffer_size` を超えて最大で約 2 倍まで増える。`with_max_buffer_size` がメモリ上限として使われた場合に想定の 2 倍のメモリを消費するため、物理バッファも上限以下に収める。

## 根拠

- `src/multipart.rs` の `MultipartParser::feed` は `effective = self.buffer.len() - self.pos`、`new_size = effective + data.len()` を `max_buffer_size` と比較する。
- `buffer` の前詰め (`drain`) は Part 返却時に `self.pos > self.buffer.len() / 2` の場合だけ行われる。したがって Part 返却直後は `pos <= buffer.len() / 2` または `pos == 0` であり、その状態から feed すると `buffer.len() <= 2 * max_buffer_size` まで増え得る。
- 既定の `max_buffer_size` は 10MB であり、物理バッファが約 20MB になる。`with_max_buffer_size` は呼び出し側がメモリ上限を設定する API として使われる。

## 現状

- `MultipartParser` は `buffer: Vec<u8>`、`pos: usize`、`max_buffer_size: usize` を持つ。
- `feed` は `buffer.len() - pos + data.len() > max_buffer_size` の場合に `BufferOverflow` を返す。`buffer.len()` 自体は上限判定に含めない。
- `next_part` は Part を返すときに `pos > buffer.len() / 2` なら `buffer.drain(..pos)` で前詰めし、`pos` と走査オフセットを補正する。
- `max_buffer_size` を超えない未消費データでも、`pos` が残っている間は物理バッファが上限を超える。

## 設計方針

- `feed` で物理バッファが `max_buffer_size` を超える場合、`pos` を先に `drain` してから追加する。前詰め後も `buffer.len() + data.len() > max_buffer_size` なら `BufferOverflow` を返す。
- 前詰めは必要なときだけ行い、毎回の feed でコピーが発生しないようにする。`pos` と走査オフセット (`boundary_scan_offset`、`header_scan_offset`) の補正を既存の前詰め処理と共通化する。
- 未消費データ長の上限という既存の `max_buffer_size` の意味は維持し、物理バッファも上限以下になるようにする。`with_max_buffer_size` の doc に物理バッファの上限を明記する。
- `src/multipart.rs` のモジュール内テストで、`feed` 後の `buffer.len() <= max_buffer_size` を確認する。既存の `test_parser_drain_keeps_buffer_small` と断片入力のテストが成功することも確認する。

## 完了条件

- `feed` の成功後に `MultipartParser` の物理バッファ長が `max_buffer_size` を超えない
- 多数のパートを feed した場合の前詰めの回数とコピー量が、既存の O(N) のオーダーを維持する
- `with_max_buffer_size` の doc に、物理バッファと未消費データの上限の関係が明記されている
- 既存の multipart のバッファ上限、断片入力、transport-padding、drain のテストが成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0001-bug-multipart-parser-buffer-limit.md
- issues/closed/0162-fix-multipart-header-reparse.md
- issues/closed/0164-fix-multipart-initial-boundary-line-start.md
