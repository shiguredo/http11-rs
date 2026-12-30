# MultipartParser の Initial で transport-padding を断片 feed ごとに再走査するのを修正する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-initial-padding-rescan
- Polished: {YYYY-MM-DD}

## 目的

`MultipartParser` は Sans I/O として任意の断片サイズの `feed` を受理する。`Initial` 状態で最初の境界候補の直後に transport-padding (SP / HTAB) が続き、その途中でバッファが尽きた場合、現在の実装は `boundary_scan_offset` を候補位置に戻すため、次回の `next_part` が transport-padding を毎回先頭から走査する。
1 バイトずつ feed すると padding 長 P に対して O(P²) となり、`max_buffer_size` の範囲で CPU を浪費できる。padding の走査位置を保存して再走査を防ぐ。

## 根拠

- RFC 2046 Section 5.1.1: `dash-boundary transport-padding CRLF body-part`。transport-padding は `*LWSP-char` (SP / HTAB)。
- `MultipartParser` は任意の断片サイズで `feed` できる Sans I/O のパーサーである。
- 0164 で `Initial` の境界候補を行頭条件付きのループに変更したが、transport-padding が未到着の場合の再開位置は候補位置のままである。
- リポジトリ外の検証で、`--<boundary>` の直後に SP を置き、1 バイトずつ feed して各 feed 後に `next_part` を呼ぶと、5,000 個で約 2 ms、10,000 個で約 10 ms、20,000 個で約 41 ms だった。padding 長の 2 倍で約 4 倍になり、O(P²) を確認した。

## 現状

- `src/multipart.rs` の `MultipartParser::next_part` の `ParserState::Initial` は、行頭の境界候補を見つけた後、`after_delim` からバッファ末尾まで SP / HTAB をスキップする。
- スキップ後の 2 バイト (`\r\n` または `--`) を判定できない場合、`self.boundary_scan_offset = candidate` として `MultipartError::Incomplete` を返す。
- 次回の `next_part` は `search_start = self.pos.max(self.boundary_scan_offset)` から再開し、同じ候補を見つけた後に `after_delim` から transport-padding を再走査する。`AfterInnerDelimiter` は `self.pos` を padding の末尾まで進めるため同じ問題はない。
- 候補位置を保存しているため境界の再探索は定数長だが、padding の走査は feed ごとに先頭からやり直す。

## 設計方針

- `Initial` で transport-padding の途中まで走査した場合、次回の再開位置を padding の走査済み位置に保存する。候補位置と padding の走査位置を区別して保持し、次回は padding の続きから走査する。
- 候補位置、境界候補の行頭判定、`\r\n` / `--` の 2 バイト判定、`InvalidPart` の挙動は変更しない。`Incomplete` を返す条件も維持する。
- `boundary_scan_offset` の既存の意味を壊さないよう、必要なら専用のフィールドを追加する。`drain` 時のオフセット補正の対象にする。
- 既存の `Incomplete` と `feed` の再開テストが成功すること、および transport-padding の途中で feed が切れた後に続きから再開できることをテストで固定する。
- 性能は criterion などのベンチマーク基盤を必須としない。リポジトリ外の計測または既存の断片入力テストで、1 バイトずつ feed した場合に padding の走査が feed ごとに先頭から再実行されないことを確認する。

## 完了条件

- `Initial` で transport-padding が途中までの状態から 1 バイトずつ feed しても、padding を毎回先頭から走査しない
- transport-padding の途中で feed が切れた後に続きから再開し、正しく境界を受理するテストがある
- 既存の multipart の断片入力、preamble、transport-padding、バッファ上限のテストが成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0164-fix-multipart-initial-boundary-line-start.md
- issues/closed/0074-fix-multipart-transport-padding-inpart.md
- issues/closed/0035-fix-multipart-find-bytes-quadratic-rescan.md
