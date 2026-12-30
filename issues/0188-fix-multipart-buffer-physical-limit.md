# MultipartParser の物理バッファが max_buffer_size の約 2 倍まで増えるのを修正する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-buffer-physical-limit
- Polished: 2026-12-30

## 目的

`MultipartParser::feed` のバッファ上限は未消費データ長 (`buffer.len() - pos`) に対して判定している。物理バッファ長 `buffer.len()` は消費済みの `pos` を含むため、`pos` が残っている間に未消費データを上限まで追加すると、`buffer.len()` は `max_buffer_size` を超えて最大で約 2 倍まで増える。`with_max_buffer_size` をメモリ使用量の目安として使った場合に想定の 2 倍のバッファ長になるため、`buffer.len()` も上限以下に収める。

`Vec::drain` は `capacity` を縮小せず、`Vec` の伸長は `len` 以上の容量を確保することがある。本 issue が対象とするのは `buffer.len()` (物理バッファ長) であり、割り当て済みメモリ量 (`capacity`) の厳密な上限は対象外とする。

## 根拠

- `src/multipart.rs` の `MultipartParser::feed` は `effective = self.buffer.len() - self.pos`、`new_size = effective.saturating_add(data.len())` を `max_buffer_size` と比較する。
- `buffer` の前詰め (`drain`) は Part 返却時に `self.pos > self.buffer.len() / 2` の場合だけ行われる。したがって Part 返却直後は `pos <= buffer.len() / 2` または `pos == 0` であり、その状態から feed すると `buffer.len() <= 2 * max_buffer_size` まで増え得る。
- 既定の `max_buffer_size` は 10MB であり、`buffer.len()` が約 20MB になる。`with_max_buffer_size` は呼び出し側がバッファ長の上限を設定する API として使われる。
- `MultipartParser` は `pos` のほかに絶対オフセットとして `header_scan_offset`、`boundary_scan_offset`、`padding_scan_offset`、`pending_part_headers.body_start` を保持する。前詰め時にこれらを補正する (現状の状態遷移では `padding_scan_offset` は `Some` のまま `pos > 0` にならないが、共通ヘルパーで補正する)。
- 0184 の decoder でも同じ問題を `drain_consumed_before_append` で解決した。ただし 0184 は `BufferOverflow` 時にも先に前詰めするのに対し、本 issue はエラー時にバッファとオフセットを変更しない順序にする。

## 現状

- `MultipartParser` は `buffer: Vec<u8>`、`pos: usize`、`max_buffer_size: usize`、`pending_part_headers`、`header_scan_offset`、`boundary_scan_offset`、`padding_scan_offset` を持つ。
- `feed` は `buffer.len() - pos` に `data.len()` を `saturating_add` した値が `max_buffer_size` を超える場合に `BufferOverflow` を返す。`buffer.len()` 自体は上限判定に含めない。`feed` は前詰めを行わない。
- `next_part` は Part を返すときに `pos > buffer.len() / 2` なら `buffer.drain(..pos)` で前詰めし、`pos`、`boundary_scan_offset`、`header_scan_offset`、`padding_scan_offset` を補正する。この処理は `next_part` にインラインで書かれている。
- `pending_part_headers` は `InPart` でボディ境界待ちの `Incomplete` を返すときのパース済みヘッダーのキャッシュで、`body_start` を絶対オフセットとして保持する。現在の doc は「キャッシュ保持中はバッファを前詰めしないため `body_start` は有効なまま」としているが、`feed` で前詰めする変更では `body_start` の補正が必要になる。
- `max_buffer_size` を超えない未消費データでも、`pos` が残っている間は `buffer.len()` が上限を超える。
- `src/multipart.rs` のモジュール内テスト `test_feed_buffer_limit_uses_unconsumed_length` は `pos` を直接設定して `feed` の上限判定を確認している。

## 設計方針

- 前詰め処理を `MultipartParser` の private ヘルパー (例: `drain_consumed`) に集約し、`next_part` のしきい値前詰めと `feed` の強制前詰めの両方から呼ぶ。
  - `pos > 0` のとき `buffer.drain(..pos)` し、`pos` を 0 に戻す。
  - 絶対オフセットの `boundary_scan_offset` と `header_scan_offset` から drain 量を引く (`saturating_sub`)。
  - `padding_scan_offset` が `Some` なら同じだけ引く。現状の状態遷移では `padding_scan_offset` が `Some` のときに `pos > 0` にはならないが、共通ヘルパーとして補正する。
  - `pending_part_headers` が `Some` なら `body_start` からも drain 量を引く。これにより `feed` の前詰め後もキャッシュ済みヘッダーの `body_start` が有効なままになる。
  - `pos`、`pending_part_headers`、`feed`、`with_max_buffer_size` の doc を、前詰めが `next_part` と `feed` の両方で起きる内容に更新する。
- `feed` の処理順を次のようにする。
  - 先に `effective = buffer.len() - pos`、`new_size = effective.saturating_add(data.len())` を計算し、`new_size > max_buffer_size` なら `BufferOverflow { size: new_size, limit: max_buffer_size }` を返す。このときバッファとオフセットは変更しない。
  - 上限を超えない場合に限り、追加後の物理バッファ長 `buffer.len().saturating_add(data.len())` が `max_buffer_size` を超えるときは `drain_consumed` してから追加する。`new_size <= max_buffer_size` なので、前詰め後の物理バッファ長は `max_buffer_size` 以下になる。
- `max_buffer_size` の意味は、`BufferOverflow` の判定と `size` については従来どおり未消費データ長 + 追加データ長とする。`buffer.len()` も、成功した `feed` の後と `next_part` の後で `max_buffer_size` 以下になるようにする。
- `next_part` の前詰めしきい値 `pos > buffer.len() / 2` は変更しない。しきい値前詰めと強制前詰めは同じ `drain_consumed` を使う。
- 既知の制約: 未消費データが上限付近で `next_part` と小さな `feed` を交互に繰り返すと、feed ごとに強制前詰めが起き、1 回の前詰めでほぼ `max_buffer_size` バイトを移動する。これは `buffer.len()` を `max_buffer_size` 以下に保つためのコストであり、変更前のしきい値前詰めだけの実装より追加のコピーが発生する。
- 0184 と同様に、線形性の主張はまとめて feed した多数のパートを消費する経路について行い、この近満杯の交互 feed 経路は既知の制約として扱う。将来この経路を改善するには ring buffer などのバッファ表現の変更が必要であり、本 issue の範囲外とする。
- `with_max_buffer_size` の doc に、未消費データ長の上限と `buffer.len()` の上限の関係、`feed` が `buffer.len()` を超えないように前詰めすること、`Vec` の `capacity` は対象外であることを明記する。
- テストでは、次を確認する。
  - `src/multipart.rs` のモジュール内テストで、`feed` の成功後に `buffer.len() <= max_buffer_size` であること、`BufferOverflow` のときはバッファとオフセットが変化しないことを確認する。既存の `test_feed_buffer_limit_uses_unconsumed_length` を更新して確認する。
  - パートを 1 つ返して `pos > 0` になった状態から、未消費データ長は上限以内だが物理バッファ長が上限を超える `feed` を行い、前詰めが起きて `buffer.len() <= max_buffer_size` になること、後続のパートが正しく取れることを確認する。
  - `InPart` で `pending_part_headers` が `Some` かつ `pos > 0` の状態から、`feed` の前詰めが起きても `body_start` が補正され、次の `next_part` でパートボディが正しく取れることを確認する。
  - `drain_consumed` で `pos`、`boundary_scan_offset`、`header_scan_offset`、`padding_scan_offset`、`pending_part_headers.body_start` が補正されることを確認する。`padding_scan_offset` は現状の状態遷移では `pos > 0` にならないため、モジュール内テストでフィールドを直接設定して確認する。
  - 多数のパートを一括 feed して消費したとき、前詰め回数が一括 feed 後の `buffer.len()` のビット数 + 1 以下で、各 Part 返却後に `buffer.len() <= max_buffer_size` であることを確認する。前詰め回数は本番コードに計測用のカウンターを追加せず、`buffer.len()` の減少回数から数える。
  - 性能はリポジトリ外の一時クレートで criterion を用いて計測し、一括 feed した 1,000 / 2,000 パート (1 パートのボディ 100 バイト、`max_buffer_size` は入力全体長) の消費時間の中央値比が 2.5 倍未満で、修正前の develop より遅くならないことを確認する (近満杯の交互 feed 経路は既知の制約として対象外)。
  - 既存の `test_parser_drain_keeps_buffer_small`、部分 feed、transport-padding、`padding_scan_offset` のテストが成功することも確認する。

## 変更対象

- `src/multipart.rs` (`feed`、`next_part` の前詰め、`drain_consumed` ヘルパー、`with_max_buffer_size` / `pos` / `pending_part_headers` / `feed` の doc、モジュール内テスト)
- `CHANGES.md` (`## develop` の `[FIX]`)

## 完了条件

- `feed` の成功後に `MultipartParser` の物理バッファ長 (`buffer.len()`) が `max_buffer_size` を超えない
- `BufferOverflow` の `size` は未消費データ長 + 追加データ長のままで、エラー時にバッファとオフセットが変化しない
- `pending_part_headers` の `body_start` と `padding_scan_offset` が前詰め時に補正される
- まとめて feed した多数のパートを消費する経路で、しきい値前詰めの回数とコピー量が既存の O(N) を維持する。近満杯で `feed` と `next_part` を交互に繰り返す経路で強制前詰めが追加コピーを生むことは既知の制約として実装コメントと issue に明記する
- `with_max_buffer_size` の doc に、`buffer.len()` と未消費データの上限の関係、および `Vec` の `capacity` が対象外であることが明記されている
- 既存の multipart のバッファ上限、断片入力、transport-padding、drain のテストが成功する
- 性能計測 (criterion) で、一括 feed した多数のパート (1 パートのボディ 100 バイト、`max_buffer_size` は入力全体長) の消費時間の 1,000 個と 2,000 個の中央値の比が 2.5 倍未満になり、修正前より遅くない
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0001-bug-multipart-parser-buffer-limit.md
- issues/closed/0162-fix-multipart-header-reparse.md
- issues/closed/0164-fix-multipart-initial-boundary-line-start.md
- issues/closed/0183-fix-multipart-initial-padding-rescan.md
- issues/closed/0184-fix-chunked-body-drain-memmove.md
