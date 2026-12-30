# chunked ボディの消費で Vec::drain による先頭 memmove が発生するのを修正する

- Created: 2026-12-30
- Completed: 2026-12-30
- Branch: feature/fix-chunked-body-drain-memmove
- Polished: 2026-12-30

## 目的

`BodyDecoder::consume_body` とチャンク行・トレーラーの処理は、内部バッファ `Vec<u8>` の先頭から `Vec::drain` でデータを削除する。バッファに多数の小さなチャンクが入っている場合、1 チャンクごとに残りの全バイトが先頭へ memmove され、O(B²/C) になる。ここで B はバッファの未消費データ長、C は 1 チャンクのフレーミング長 (チャンクサイズ行 + データ + CRLF) である。
バッファ先頭の削除を毎回行わず、消費位置を管理して一定量を超えたときだけ前詰めし、線形に近づける。同じ `consume_body` の `Vec::drain` は `BodyContentLength` と `BodyCloseDelimited` にもあるため、これらも併せて同じ方式にする。

## 根拠

- `ResponseDecoder` / `RequestDecoder` は Sans I/O で、バッファの未消費データ長 + 追加データ長が `max_buffer_size` 以下の範囲で、任意のサイズの `feed` を受理する (上限超過は `BufferOverflow`)。
- `max_buffer_size` のデフォルトは 64KB であり、その範囲でも多数の小さなチャンクを一度に feed できる。
- RFC 9112 Section 7.1 の chunk は `chunk-size [ chunk-ext ] CRLF chunk-data CRLF` であり、1 バイトのチャンクのフレーミングは 6 バイト (`1` + CRLF + データ 1 バイト + CRLF) である。
- リポジトリ外の release ビルドの検証で、`Transfer-Encoding: chunked` のレスポンスに 1 バイトのチャンクを 5,000 個 (約 30KB) 入れて一括で消費すると約 0.94 ms、10,000 個 (約 60KB) で約 3.95 ms だった。チャンク数の 2 倍で約 4 倍になり、O(B²/C) を確認した。ヘッダーを含めても 10,000 個は 64KB 未満である。

## 現状

- `src/decoder/body.rs` の `BodyDecoder::consume_body` は `DecodePhase::BodyContentLength`、`DecodePhase::BodyChunkedData`、`DecodePhase::BodyCloseDelimited` で `buf.drain(..len)` を呼ぶ。
- 同じ関数の `BodyChunkedData` はチャンクデータ終端で `buf.drain(..2)` を呼び、`DecodePhase::BodyChunkedDataCrlf` でも `buf.drain(..2)` を呼ぶ。
- `process_chunked_size` はチャンクサイズ行の処理で `buf.drain(..pos + 2)` を呼ぶ。
- `process_trailers` は終端の空行で `buf.drain(..2)` を呼び、トレーラー行ごとに `buf.drain(..pos + 2)` を呼ぶ。
- `ResponseDecoder` と `RequestDecoder` は `buf: Vec<u8>` を所有し、ヘッダー解析用の `line_scan_offset` を絶対オフセットで保持する。body phase ではこの `line_scan_offset` を使わない (0)。
- `BodyDecoder` は `&mut Vec<u8>` を受け取り、チャンクサイズ行とトレーラー行の探索用に `line_scan_offset` を絶対オフセットで保持する。
- `src/decoder/buffer.rs` の `feed` / `feed_unchecked` / `mut_buf` / `advance_buf` / `available_buf` / `remaining` は、渡されたバッファ全体を未消費データとして扱う。
- 公開の直接バッファ API (`mut_buf` / `advance_buf` / `available_buf` / `remaining`) と `peek_body` / `take_remaining` は、バッファの未消費データを前提にしている。
- `ResponseDecoder` は `mark_eof`、`close_delimited_eof_ready`、`record_response_completion`、`take_remaining` で `buf.is_empty()` を「未消費データなし」の意味に使っている。
- ヘッダー解析の `buf.drain(..pos + 2)` は body phase の外 (`buf_offset` が 0 のとき) に限られ、本 issue の対象外とする。

## 設計方針

- `buf_offset` は `BodyDecoder` が唯一の所有者として持つ。`RequestDecoder` / `ResponseDecoder` はフィールドを持たず、`BodyDecoder` の `pub(super)` アクセサと前詰めメソッドを通じて参照・更新する。
  - `buf_offset: usize` を追加する。`buf[..buf_offset]` は消費済みで、`buf[buf_offset..]` を未消費領域 (確定データ + `pending`) とする。未消費データ長は `buf.len() - buf_offset` とする。
  - `pending > 0` のとき、末尾の `pending` バイトは `mut_buf` の未確定領域で、未消費の確定データは `buf[buf_offset..buf.len() - pending]` である。`max_buffer_size` は未消費データ長 (確定データ + `pending`) に適用する。
  - `BodyDecoder::peek_body` は `buf[buf_offset..]` を対象にする。
  - `BodyDecoder::consume_body` は `Vec::drain` の代わりに `buf_offset` を進める。`buf` の長さチェックは `buf.len() - buf_offset` に対して行う。
  - `BodyDecoder` の `line_scan_offset` は `buf_offset` からの相対位置にし、`find_line_from(&buf[buf_offset..], &mut self.line_scan_offset)` を使う。
  - 前詰めは先頭の消費済み部分だけを消して未消費スライスを変えないため、相対位置は前詰めで変化しない。前詰め時に `line_scan_offset` を補正しない。
  - `buf_offset` を進める時点で `line_scan_offset` は 0 である (行探索が成功した直後に 0 に戻しているため) ことを不変条件とする。`line_scan_offset` と `find_line_from` の doc を相対位置に合わせて更新する。
  - 行の切り出し (`line_bytes`、トレーラー行の `buf[..pos]`) は `buf[buf_offset..]` から取る。
  - 消費経路 (`BodyContentLength`、チャンクサイズ行、チャンクデータ、CRLF、`BodyChunkedDataCrlf`、トレーラー行、終端の空行、`BodyCloseDelimited`) の `buf.drain` を `buf_offset` の前進に置き換える。前詰めヘルパー内の `buf.drain(..buf_offset)` は残る。
- 前詰めは `BodyDecoder` の共通ヘルパーで行い、次の 2 つの契機を区別する。
  - しきい値: `buf_offset > 0` かつ `buf_offset >= buf.len() / 2` のとき `buf.drain(..buf_offset)` して `buf_offset` を 0 に戻す。`buf_offset` を進める各処理の後に呼ぶ。純粋な消費では前詰めのコピー量が消費量 + 1 以下になり、償却線形になる。
  - しきい値前詰めは `pending` が 0 の `consume_body` 経路で呼ばれる。`pending` が 0 のとき `buf_offset == buf.len()` (長さが 1 以上) は必ずしきい値を満たすため、未消費データ長が 0 のとき物理バッファは空になる。
  - 強制: `feed` / `mut_buf` で追加後の物理長が `max_buffer_size` を超える場合と、メッセージ完了時に、`buf_offset > 0` なら必ず全前詰めする。
  - 物理バッファも `max_buffer_size` 以下に収める。`feed` の `BufferOverflow` の `size` は未消費データ長 + 追加データ長とする (`feed` は `pending` が 0 のときだけ呼ばれる)。`mut_buf` は `pending` 破棄後の未消費データ長 + `len` とし、上限を未消費データ長に適用する既存の意味を維持する。
  - 既知の制約: 未消費データが上限付近で consume と feed を交互に繰り返すと、feed ごとに強制前詰めが起こり得る。これは変更前の `consume_body` の `drain` と同程度のコストであり、本 issue では悪化させない。線形性の主張は、まとめて feed した多数のチャンクを消費する経路について行う。
- `RequestDecoder` と `ResponseDecoder` のバッファ API を `buf_offset` に対応させる。
  - `remaining` は `buf[buf_offset..]` を返す。`RequestDecoder::take_remaining` と `ResponseDecoder::take_remaining` は未消費データだけを返し (`pending` は 0 であること)、バッファを空にして `BodyDecoder` の `buf_offset` と `line_scan_offset` を 0 に戻す。release ビルドで `pending > 0` の契約違反が起きた場合の挙動は既存どおり変更しない。
  - このリセットは `BodyDecoder` の専用の `pub(super)` メソッド (仮称 `clear_buf_state`) で行い、`reset` も同メソッドを呼ぶ。`take_remaining` は `body_consumed` や trailers をクリアしない。
  - `feed` / `mut_buf` は、`buf_offset > 0` で追加後の物理長が `max_buffer_size` を超える場合 (`feed` は `buf.len() + data.len()`、`mut_buf` は `pending` 破棄後の `buf.len() + len`) に `BodyDecoder` の強制前詰めを呼んでから `buffer.rs` の既存ヘルパーを呼ぶ。`buffer.rs` のヘルパーは渡されたバッファ全体を未消費データとして扱う既存の契約を維持し、シグネチャと実装は変更しない。
  - `available_buf` は `max_buffer_size` から未消費データ長 (確定データ + `pending`) を引く (`buf[buf_offset..]` を渡す)。doc の「現在のバッファ長」を「未消費データ長」に合わせる。
  - `feed_unchecked` は上限チェックがないため強制前詰めしない。しきい値前詰めの不変条件 (`buf_offset` が 0 または `buf.len() / 2` 未満) により、物理長は未消費データ長の 2 倍未満に収まる。
  - `pending` 領域の扱いは既存どおり維持する。
  - メッセージ完了時 (`decode_headers` の `DecodePhase::Complete` 分岐と `decode()` の完了処理) は、`body_decoder.reset()` より前に強制前詰めする。`reset` は `clear_buf_state` を呼んで `buf_offset` と `line_scan_offset` を 0 にし、次のメッセージが `buf[0]` から始まるようにする。
  - `ResponseDecoder` の `mark_eof` / `close_delimited_eof_ready` / `record_response_completion` の `buf.is_empty()` は「未消費データなし」の判定に置き換える (`buf.len() == buf_offset`)。これにより前詰めの有無に依存せず、パイプラインの後続応答や EOF クリアの既存挙動を維持する。`take_remaining` の `buf.is_empty()` はバッファを空にして `buf_offset` を 0 に戻した後に判定する。
  - `RequestDecoder` / `ResponseDecoder` の `line_scan_offset` はヘッダー解析用で `buf_offset` が 0 のときだけ使う。body phase では 0 のため前詰め時の補正は不要とし、ヘッダー解析の `drain` は変更しない。
- 公開 API のシグネチャと意味は変更しない。`mut_buf` / `advance_buf` の `pending` の挙動、`remaining` / `take_remaining` が返すデータの意味を維持する。
- テストでは、次を確認する。
  - `BodyDecoder` のモジュール内テストで、`Vec<u8>` に多数の 1 バイトチャンクの列を構築して `consume_body` / `progress` で消費したとき、`buf_offset` の前進と前詰めだけが起き、物理バッファが `max_buffer_size` 以下であること。
  - 1 バイトのチャンクを多数含む入力、`BodyContentLength` の小分け消費、`BodyCloseDelimited` の消費、`buf_offset` が残った状態での `remaining` / `take_remaining` (両デコーダー) / `mut_buf` / `available_buf`、`feed` の `BufferOverflow` の `size`、チャンク完了後のパイプラインされた次のメッセージ、断片 feed のテストを追加する。
  - 物理バッファ長は非公開のため、`request.rs` / `response.rs` の `#[cfg(test)]` モジュール内テストで `feed` / `mut_buf` 後の `buf.len() <= max_buffer_size` を確認する。
  - 性能は criterion をリポジトリ外の一時クレートの dev-dependency に置いて計測する。一括 feed した多数のチャンクの消費について、5,000 個と 10,000 個の中央値の比が 2.5 倍未満であること、および修正前の develop の一時 worktree より速いことを確認する。
  - しきい値前詰めのコピー量が消費量のオーダーを超えないことは、入力サイズとしきい値から前詰め回数を計算し、モジュール内テストで `buf.len()` と `buf_offset` の遷移を確認して裏付ける (本番コードに計測用のカウンターを追加しない)。近満杯で consume と feed を交互に繰り返す強制前詰めの経路は対象外とする。

## 変更対象

- `src/decoder/body.rs` (`BodyDecoder` の `buf_offset`、`peek_body`、`consume_body` の各 `drain` 分岐 (CRLF 待ちを含む)、`process_chunked_size`、`process_trailers`、前詰めヘルパー、`clear_buf_state`、`reset`、`line_scan_offset` と `find_line_from` の doc、`pub(super)` アクセサ、モジュール内テスト)
- `src/decoder/request.rs` (`remaining`、`take_remaining`、`feed`、`feed_unchecked` の doc、`mut_buf`、`available_buf`、`decode_headers` の `DecodePhase::Complete` 分岐と `decode()` 完了時の前詰め、`reset`、モジュール内テスト)
- `src/decoder/response.rs` (`request.rs` と同じ + `mark_eof`、`close_delimited_eof_ready`、`record_response_completion` の未消費判定、モジュール内テスト)
- `tests/test_decoder/body.rs`、`tests/test_decoder/direct_buffer.rs`、`tests/test_decoder/decode_body.rs`、`tests/test_decoder/streaming.rs` (回帰テスト追加。パイプラインのテストは streaming API を通す)
- `CHANGES.md` (`## develop` の `[FIX]`)

## 完了条件

- chunked ボディの消費でチャンクごとの `Vec::drain` による先頭 memmove が発生しない。消費経路に `buf.drain` が残らない (前詰めヘルパーの `buf.drain(..buf_offset)` とヘッダー解析の `drain` は対象外)
- `BodyContentLength` と `BodyCloseDelimited` の小分け消費でも同じ方式になり、残りバイトの memmove が毎回発生しない
- `peek_body`、`consume_body`、`progress`、`remaining`、`take_remaining`、`mut_buf` / `advance_buf` の既存テストが成功する
- `feed` / `mut_buf` 後の物理バッファ長が `max_buffer_size` 以下である (モジュール内テストで確認する)
- 1 バイトのチャンクを多数含む入力、`BodyContentLength` の小分け消費、`BodyCloseDelimited` の消費、`buf_offset` が残った状態での `remaining` / `take_remaining` (両デコーダー) / `mut_buf` / `available_buf`、`BufferOverflow` の `size`、パイプラインされた次のメッセージ、断片 feed のテストが追加されている
- 性能計測 (criterion) で、まとめて feed した多数のチャンクの消費時間の 5,000 個と 10,000 個の中央値の比が 2.5 倍未満になり、修正前より速い
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0162-fix-multipart-header-reparse.md
- issues/0172-fix-zstd-decompressor-redecode.md (open)
- issues/0188-fix-multipart-buffer-physical-limit.md (open)

## 解決方法

- `src/decoder/body.rs` の `BodyDecoder` に `buf_offset: usize` を追加し、`buf[..buf_offset]` を消費済み、`buf[buf_offset..]` を未消費領域として扱うようにした。
  - `consume_prefix` で未消費領域の先頭から消費し、`buf_offset >= buf.len() / 2` のときだけ `drain_consumed_if_needed` で前詰めする。`consume_prefix` は `line_scan_offset == 0` と `buf_offset + len <= buf.len()` を `debug_assert!` で確認する。
  - `drain_consumed` で強制前詰め、`drain_consumed_before_append` で `feed` / `mut_buf` の追加後に物理長が上限を超える場合の前詰め、`take_unconsumed` で `take_remaining` 用の未消費データ返却とオフセットリセットを行う。`reset_buf_offsets` は `buf_offset` と `line_scan_offset` を 0 にする (消費バイト数と trailers は保持する)。
  - `line_scan_offset` を `buf_offset` からの相対位置にし、`find_line_from` と行の切り出しを未消費領域に対して行う。前詰めで未消費スライスが変わらないため補正は不要である。
  - `consume_body` の `BodyContentLength` / `BodyChunkedData` / `BodyChunkedDataCrlf` / `BodyCloseDelimited`、`process_chunked_size`、`process_trailers` の `Vec::drain` を `buf_offset` の前進に置き換えた。ヘッダー解析の `drain` は対象外として残した。
  - `peek_body`、`consume_body` の長さチェック、`process_chunked_size`、`process_trailers` は `unconsumed` / `unconsumed_len` を使う。
- `src/decoder/request.rs` と `src/decoder/response.rs` を `buf_offset` に対応させた。
  - `feed` / `mut_buf` は `drain_consumed_before_append` で前詰めしてから既存の `buffer.rs` ヘルパーを呼ぶ。`available_buf` / `remaining` は未消費データだけを対象にする。`take_remaining` は `BodyDecoder::take_unconsumed` に一本化した。
  - `decode_headers` の `DecodePhase::Complete` 分岐と `decode()` の完了処理で、`body_decoder.reset()` より前に `drain_consumed` する。`reset` は `buf.clear()` 後に `body_decoder.reset()` を呼ぶ。
  - `ResponseDecoder` の `mark_eof` / `close_delimited_eof_ready` / `record_response_completion` の `buf.is_empty()` を `has_unconsumed_buf()` (`unconsumed` の空判定) に置き換えた。
- テストを追加した。
  - `src/decoder/body.rs`: 1 バイトチャンク 100 個の消費、`BodyContentLength` の 1024 バイト小分け消費、`BodyCloseDelimited` の消費、`drain_consumed` の前詰め、`reset_buf_offsets` の `body_consumed` 保持と `line_scan_offset` リセット、`buf_offset > 0` での分割チャンクサイズ行 (chunk-ext 付き)・分割トレーラー行・強制前詰め中の行探索・`ChunkLineTooLong`・長さ超過エラー。
  - `src/decoder/request.rs` / `response.rs`: `buf_offset` が残る状態での `feed` / `mut_buf` の上限超過と上限内、`mut_buf` の `BufferOverflow` の `size`、pending と `buf_offset` の同時状態、`feed_unchecked`、`reset` 後に次のメッセージをデコードできること。
  - `tests/test_decoder/body.rs` / `direct_buffer.rs` / `decode_body.rs` / `streaming.rs`: 1 バイトチャンク 1000 個、Content-Length / close-delimited の小分け消費、`remaining` / `take_remaining` / `available_buf`、`BufferOverflow` の `size` を確認する。
  - 同テスト: `decode()` と streaming API のパイプライン (request / response)、断片 feed とトレーラー、行探索中の強制前詰めを確認する。
- 修正前の develop (`8393fcd`) の一時 worktree で、同じ前詰め回数上限 (11 回) を課す回帰チェックが失敗する (チャンクごとに 100 回削除される) ことを確認した。外部 API のテストは旧実装でも同じ結果になるため、性能と物理バッファ長の回帰はモジュール内テストと計測で確認する。
- 性能をリポジトリ外の一時クレートで criterion により計測した。1 バイトチャンクを 5,000 個 / 10,000 個一括 feed して消費した時間の中央値は、修正前が 932.77 µs / 3.9370 ms (約 4.22 倍)、修正後が 132.70 µs / 271.40 µs (約 2.05 倍) だった。比は 2.5 倍未満で、修正前より速い。
- 検証: `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (43 passed)、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功した。
  - `cargo test --lib` (87 passed)、`cargo test --test test_decoder` (261 passed) も成功した。nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- review-diff-code を 3 周実施し、最終確認パスを含めて致命的・重要な指摘は 0 件だった。
  - 1 周目: Request の streaming pipeline テスト、`buf_offset > 0` の分割行と長さ超過エラーのテスト、`reset_buf_offsets` の doc 契約、上限内 `feed` / `mut_buf` のテストを追加した。
  - 2 周目: 長さ超過テストの `remaining` を 20 にしてバッファ長チェックへ到達させ、行探索中の強制前詰めと pending 同時状態のテストを追加し、`drain_consumed_before_append` と `take_unconsumed` を共通化した。
  - 3 周目: 致命的・重要 0 件。doc の明確化とヘルパー集約、pending と `buf_offset` の同時状態での `BufferOverflow` テストを追加した。
