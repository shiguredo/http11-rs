# MultipartParser の Initial で transport-padding を断片 feed ごとに再走査するのを修正する

- Created: 2026-12-30
- Completed: 2026-12-30
- Branch: feature/fix-multipart-initial-padding-rescan
- Polished: 2026-12-30

## 目的

`MultipartParser` は Sans I/O として任意の断片サイズの `feed` を受理する。`Initial` 状態で最初の境界候補の直後に transport-padding (SP / HTAB) が続き、その途中でバッファが尽きた場合、現在の実装は `boundary_scan_offset` を候補位置に戻すため、次回の `next_part` が transport-padding を毎回先頭から走査する。
1 バイトずつ feed すると padding 長 P に対して O(P²) となり、`max_buffer_size` の範囲で CPU を浪費できる。padding の走査位置を保存して再走査を防ぐ。

## 根拠

- RFC 2046 Section 5.1.1: `dash-boundary transport-padding CRLF body-part`。transport-padding は `*LWSP-char` (SP / HTAB)。
- `MultipartParser` は任意の断片サイズで `feed` できる Sans I/O のパーサーである。
- 0164 で `Initial` の境界候補を行頭条件付きのループに変更したが、transport-padding が未到着の場合の再開位置は候補位置のままである。
- リポジトリ外の release ビルドの検証で、`--<boundary>` の直後に SP を置き、1 バイトずつ feed して各 feed 後に `next_part` を呼ぶと、5,000 個で約 2 ms、10,000 個で約 10 ms、20,000 個で約 41 ms だった。padding 長の 2 倍で約 4 倍になり、O(P²) を確認した。
- RFC 2046 Section 5.1.1 は、`dash-boundary` の transport-padding について受信者が padding を扱えなければならない (MUST) としている。受理した padding を feed ごとに再走査するのはこの要件の実装として非効率である。

## 現状

- `src/multipart.rs` の `MultipartParser::next_part` の `ParserState::Initial` は、行頭の境界候補を見つけた後、`after_delim` からバッファ末尾まで SP / HTAB をスキップする。
- スキップ後の 2 バイト (`\r\n` または `--`) を判定できない場合、`self.boundary_scan_offset = candidate` として `MultipartError::Incomplete` を返す。
- 次回の `next_part` は `search_start = self.pos.max(self.boundary_scan_offset)` から再開し、同じ候補を見つけた後に `after_delim` から transport-padding を再走査する。`AfterInnerDelimiter` は `self.pos` を padding の末尾まで進めるため同じ問題はない。
- 候補位置を保存しているため境界の再探索は定数長だが、padding の走査は feed ごとに先頭からやり直す。

## 設計方針

- `Initial` で transport-padding の途中まで走査した場合、次回の再開位置を padding の走査済み位置に保存する。候補位置は既存の `boundary_scan_offset`、padding の走査位置は新しい `padding_scan_offset: Option<usize>` (絶対オフセット) に保存する。
  - `padding_scan_offset` が `Some` のときは `Initial` の候補探索と行頭判定をスキップし、`boundary_scan_offset` の候補に対する transport-padding の走査だけを続きから行う。
  - 候補直後の 2 バイトを判定できない `Incomplete` は、padding が 0 バイトの場合を含めて `padding_scan_offset = Some(padded)` を保存する。候補が見つからない `Incomplete` では `padding_scan_offset` を `None` のままにし、`boundary_scan_offset` に overlap 位置を保存する。
  - 状態遷移、`InvalidPart`、`Incomplete` 以外のエラーでは `padding_scan_offset` を `None` に戻す。
  - `drain` 時は `boundary_scan_offset` と `padding_scan_offset` の両方から drain 量を引く。
- 候補位置、境界候補の行頭判定、`\r\n` / `--` の 2 バイト判定、`InvalidPart` の挙動は変更しない。2 バイト判定の条件を padding 走査の後にまとめても、返す結果とエラーは同じにする。
- `boundary_scan_offset` の doc コメントと `Initial` の実装コメントを、`padding_scan_offset` が `Some` のときは候補探索をスキップして padding 走査だけを再開することを含む内容に更新する。
- `MultipartParser` は `Clone` を derive しているため、新しいフィールドもそのまま複製できるようにする。
- 既存の `Incomplete` と `feed` の再開テストが成功すること、および transport-padding の途中で feed が切れた後に続きから再開できることをテストで固定する。
- `src/multipart.rs` のモジュール内テストで、次を確認する。
  - 1 バイトずつ feed したときに `padding_scan_offset` が前進し、`Incomplete` 後の再開位置が padding の先頭に戻らないこと。
  - `Incomplete` の後に `parser.buffer` の走査済み padding バイトを同じ長さの非 padding かつ `\r\n` / `--` 以外のバイト (例: `X`) に書き換え、続きを feed すると境界を受理すること。再走査する実装では書き換えたバイトを padding として扱えず `InvalidPart` になるため、再走査の有無を直接検出できる。0162 の `test_parser_reuses_cached_headers_after_incomplete` と同じ方法を使う。
- 外部テストでは、長い transport-padding を 1 バイトずつ feed しても正しく境界を受理することを確認する。

## 完了条件

- `Initial` で transport-padding が途中までの状態から 1 バイトずつ feed しても、padding を毎回先頭から走査しない。モジュール内テストで `padding_scan_offset` の前進と、`Incomplete` 後に走査済み padding を非 padding に書き換えても境界を受理することを確認する
- 既存の transport-padding の途中で feed が切れた後の再開テストが成功する
- 長い transport-padding を 1 バイトずつ feed しても正しく境界を受理するテストがある
- 既存の multipart の断片入力、preamble、transport-padding、バッファ上限のテストが成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0164-fix-multipart-initial-boundary-line-start.md
- issues/closed/0074-fix-multipart-transport-padding-inpart.md
- issues/closed/0035-fix-multipart-find-bytes-quadratic-rescan.md
- issues/closed/0043-fix-multipart-delimiter-transport-padding-validation.md
- issues/closed/0162-fix-multipart-header-reparse.md
- issues/0188-fix-multipart-buffer-physical-limit.md

## 解決方法

- `src/multipart.rs` の `MultipartParser` に `padding_scan_offset: Option<usize>` を追加した。
  - `Initial` で境界候補の直後の 2 バイト判定が完了できず `Incomplete` を返す場合、padding が 0 バイトの場合も含めて `padding_scan_offset = Some(padded)` を保存する。次回の `next_part` は候補探索と行頭判定をスキップし、この位置から transport-padding の走査を続ける。
  - 候補が見つからない `Incomplete` では `padding_scan_offset` を `None` のままにし、`boundary_scan_offset` に overlap 位置を保存する。`InPart` / `Finished` への状態遷移と `InvalidPart` で `None` に戻す。
  - `drain` 時に `padding_scan_offset` から drain 量を引く補正を追加した。現状の状態遷移では到達しないが、将来 `padding_scan_offset` が `Some` のまま drain する変更に備えた防御である。
- `Initial` の 2 バイト判定を transport-padding 走査の後にまとめ、既存の候補探索、行頭判定、`\r\n` / `--` の判定、`InvalidPart` の挙動を維持した。`boundary_scan_offset` と `padding_scan_offset` の doc、`Initial` のコメントを更新し、RFC 2046 Section 5.1.1 が受信者に transport-padding の扱いを MUST としていることを明記した。
- テストを追加した。
  - `src/multipart.rs` のモジュール内テストに `test_parser_initial_padding_offset_advances`、`test_parser_initial_padding_is_not_rescanned_after_incomplete`、`test_parser_initial_padding_offset_cleared_on_invalid_part` を追加した。
  - preamble 付きの入力で候補位置と padding 再開位置を確認し、`Incomplete` 後に境界候補と走査済み padding を同じ長さの別バイトへ書き換えても受理されることで、候補の再探索と padding の再走査を直接検出できるようにした。`InvalidPart` 後に `padding_scan_offset` が `None` に戻ることも確認した。
  - `tests/test_multipart.rs` に `test_multipart_parser_dash_boundary_long_padding_byte_by_byte` を追加し、長い transport-padding を 1 バイトずつ feed しても正しく境界を受理することを確認した。既存の `test_multipart_parser_dash_boundary_incomplete_during_transport_padding` と断片入力、preamble、transport-padding、バッファ上限のテストも成功した。
- 性能をリポジトリ外の release ビルドで比較した。`--B` の直後に SP を置いて 1 バイトずつ feed した場合、padding 5,000 / 10,000 / 20,000 / 40,000 個で、修正前が 2,624 / 10,267 / 40,527 / 159,469 µs、修正後が 27 / 49 / 93 / 193 µs だった。padding 長に対して線形になった。
- 検証:
  - `make fmt`、`make clippy`、`make check`、`cargo test --test test_multipart` (51 passed)、`cargo test --lib multipart` (22 passed) が成功した。
  - `cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (43 passed)、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功した。
  - nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- review-diff-code を 3 周実施し、各周で致命的・重要な指摘は 0 件だった。
  - 1 周目: 外部テストの既存ヘルパー利用、offset テストの preamble 化、doc とコメントの正確化、RFC 2046 の MUST 引用、`§` 表記統一、drain 補正の防御コメントを反映した。
  - 2 周目: `padding_scan_offset` の doc のリセット条件と検索開始位置の条件を明確化し、再走査検出テストで境界候補のバイトも書き換えて候補探索スキップも検出するようにし、`InvalidPart` 後の解除を確認するテストを追加した。
  - 3 周目: 追加の修正なし。A/B とも致命的・重要な指摘は 0 件だった。
