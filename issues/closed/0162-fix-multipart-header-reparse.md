# MultipartParser が断片入力ごとにパートヘッダーを再パースするのを修正する

- Created: 2026-12-19
- Completed: 2026-12-29
- Branch: feature/fix-multipart-header-reparse
- Polished: 2026-12-29

## 目的

`MultipartParser::next_part` はパートヘッダー終端 `\r\n\r\n` を一度検出してヘッダーをパースした後も、パートボディの終端境界 `inner_delimiter` が見つからないと `header_scan_offset` を `pos` に戻して `Incomplete` を返す。
次の呼び出しではヘッダー終端を再探索し、UTF-8 検証、行分割、`ContentDisposition::parse`、`ContentType::parse`、その他ヘッダーの `Vec` 確保をやり直す。パース済みヘッダーをキャッシュし、ボディ境界待ちでは境界検索だけを再開する。

## 根拠

- `MultipartParser` は Sans I/O であり、任意の断片サイズの `feed` を受理する。
- `max_buffer_size` のデフォルトは 10 MB であり、その範囲でヘッダーの再探索と再パースが feed ごとに発生し得る。
- 既存の `boundary_scan_offset` は `first_delimiter` / `inner_delimiter` の検索だけを線形化しており、パートヘッダーの再パースは未対策である。
- 既存の `header_scan_offset` はヘッダー終端が未検出の間の再走査を抑えるが、終端検出後に `Incomplete` を返す経路で `pos` に戻されるため、同じヘッダーを毎回探索し直す。

## 現状

- `src/multipart.rs` の `ParserState::InPart` は `\r\n\r\n` を検出すると、`headers_str` の UTF-8 変換、`split("\r\n")`、`ContentDisposition::parse`、`ContentType::parse`、その他ヘッダーの `Vec` 確保を毎回行う。
- パートボディの `inner_delimiter` が見つからない場合、状態を `InPart` のまま `boundary_scan_offset` を overlap 付きで更新し、`header_scan_offset = self.pos` に戻して `Incomplete` を返す。
- 次の `next_part()` 呼び出しは `find_bytes(..., b"\r\n\r\n")` からヘッダーを読み直し、同じヘッダーを再パースする。
- 1 バイトずつ `feed` して各 `feed` の後に `next_part()` を呼ぶと、ヘッダー終端の検出後、ボディ境界が揃うまでこの再探索と再パースが毎回行われる。ヘッダーが大きいほど 1 回の再パース量が増える。

## 設計方針

- `MultipartParser` に private な `pending_part_headers: Option<ParsedPartHeaders>` フィールドを追加する。`ParsedPartHeaders` は次を持つ。
  - `content_disposition: ContentDisposition` (必須検証済みなので `Option` にしない)
  - `content_type: Option<ContentType>`
  - `headers: Vec<(String, String)>`
  - `body_start: usize`
- `ParserState` は `Copy` のまま維持し、所有データを enum の variant に持たせない。
- キャッシュが `None` のときだけ、現行どおり `header_scan_offset` から `\r\n\r\n` を探し、ヘッダーをパースして既存の検証をすべて行う。検証に成功したら、パース結果と `header_end + 4` を `body_start` としてキャッシュに保存する。検証に失敗した場合はキャッシュを保存しない。
- キャッシュが `Some` のときは、ヘッダー終端の `find_bytes(..., b"\r\n\r\n")` 自体を実行せず、UTF-8 検証、`split("\r\n")`、`ContentDisposition::parse`、`ContentType::parse`、その他ヘッダーの `Vec` 確保も行わない。キャッシュ済みの `body_start` から `inner_delimiter` の検索に直接入る。
- `inner_delimiter` の検索開始位置は `max(body_start, boundary_scan_offset)` とする。見つからない場合は既存の overlap 方式 (`inner_delimiter.len() - 1` バイトを残す) で `boundary_scan_offset` を更新し、キャッシュを保持したまま `Incomplete` を返す。毎回 `body_start` から再走査しない。
- `Incomplete` の間はキャッシュを保持する。`feed` はキャッシュを破棄しない。`Incomplete` は待機状態であり、エラーとしてキャッシュを捨てない。
- Part を返すときはキャッシュを clone せず Part に move する。Part の `content_disposition`、`content_type`、`headers` にそのまま移し、キャッシュの枠を `None` にする。既存のバッファ前詰め (`drain`) は Part 返却時にだけ行う。
- 次の経路ではキャッシュを `None` にする。
  - Part を返却したとき
  - `Finished` に遷移したとき
  - `next_part()` が `Incomplete` 以外のエラーを返したとき
  - `AfterInnerDelimiter` から `InPart` に戻るとき
  - 次パートのヘッダー走査を始めるとき
- 既存の `InvalidHeader` / `InvalidPart` などのエラーでは、`state` と `pos` の既存挙動を変更しない。キャッシュだけを破棄する。
- `header_scan_offset` はヘッダー終端が未検出の間の再走査を避けるために残す。キャッシュ保持中は参照しない。ボディ境界が見つからない経路で `header_scan_offset` を `pos` に戻す処理は、キャッシュ保持中には実行されないようにする。
- キャッシュ保持中は、バッファを新たに `drain` しない。既存の `drain` は Part 返却時だけで、その時点でキャッシュは Part に move 済みであるため、`body_start` はキャッシュ保持中有効な絶対オフセットとして扱える。
- ボディ境界待ちの間、生のヘッダーバイトはバッファに残り、パース済みヘッダーもキャッシュとして保持される。キャッシュは 1 回のパースで確保したデータを保持するだけで、追加の複製は行わない。Part 返却時に move してキャッシュの枠を空にするため、パートをまたいで保持されない。生バイトとパース済みデータが一時的に併存する分の増加は許容し、パート間で蓄積させない。

## 完了条件

- `InPart` でパートヘッダー終端を検出してパースした後、ボディ境界待ちの間は、ヘッダー終端の `find_bytes`、UTF-8 検証、`split("\r\n")`、`ContentDisposition::parse`、`ContentType::parse`、その他ヘッダーの `Vec` 確保を再実行しない。
- ボディ境界検索は `max(body_start, boundary_scan_offset)` から再開し、見つからない場合は既存の overlap 方式で `boundary_scan_offset` を更新する。`Incomplete` ではキャッシュを保持し、Part 返却時、`Finished`、`Incomplete` 以外のエラー、次パート開始時に破棄する。Part 返却時はキャッシュを clone せず move する。
- 既存の `tests/test_multipart.rs::test_multipart_parser_byte_by_byte_feed_matches_bulk_feed` を、body だけでなく `Part` の全フィールドを比較する形に強化する。
  - Content-Disposition の name / filename、Content-Type、その他のヘッダー、body に `\r\n\r\n` を含む入力を用意し、`Part` が `PartialEq` / `Eq` を derive しているため `Vec<Part>` を直接比較する。
  - 2 パート目までの比較で、前パートのキャッシュが次パートに漏れないことも確認する。1 バイト feed と一括 feed の両方で `is_finished()` も確認する。
- `tests/test_multipart.rs` に、1000 行程度のパートヘッダーを持つ入力を 1 バイトずつ `feed` して各 `feed` の後に `next_part()` を呼び、一括 `feed` と同じ `Vec<Part>` と `is_finished()` になることを確認する回帰テストを追加する。
- `src/multipart.rs` の `#[cfg(test)] mod tests` に、再パースが起きないことを直接確認するテストを追加する。
  - ヘッダーとボディの一部を `feed` して最初の `next_part()` を `Incomplete` にした後、`parser.buffer` 内の生ヘッダーバイトを書き換える。
  - たとえば `\r\n\r\n` を同じ 4 バイトの `\r\nX\n` に置き換え、あわせて `name` やその他ヘッダーの値も同じバイト長で書き換える。その後に残りのボディと終端境界を `feed` し、`next_part()` が書き換え前のキャッシュ済みヘッダーを持つ `Part` を返すことを確認する。
  - このテストは本修正前にはヘッダー終端を再探索して見つからず、`Incomplete` のままになるため失敗する。テストのために本番コードへカウンターなどのテスト専用計測を追加しない。
- 既存の `tests/test_multipart.rs` と `pbt/tests/prop_multipart.rs` のテストが成功する。
- fuzz は workspace 外であり、CI では fmt / check / clippy のみが実行されて fuzz 実行は行われないため、fuzz の実行は完了条件に含めない。新規 fuzz ターゲットは追加せず、既存 fuzz ターゲットも変更しない。
  - 既存の `fuzz_multipart_roundtrip` と `fuzz_multipart_boundary` のドライバは `Incomplete` も含む `Err(_)` で処理を終了するため、`Incomplete` をまたいでキャッシュを保持する経路はカバーしない。この経路はモジュール内テストと 1 バイト feed の回帰テストで確認する。
- `make fmt`、`make clippy`、`make check` が成功する。
- `cargo test --workspace --exclude shiguredo_tokio_http11` が成功する。これには multipart の単体テスト、PBT、doc テストが含まれる。
- `cargo test -p shiguredo_tokio_http11 --lib` と `cargo test -p shiguredo_tokio_http11 --no-run` が成功する。nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- 変更ファイルに対する `prek run --files <変更ファイル>` が成功する。
- `CHANGES.md` の `## develop` に `[FIX]` を追記する。

## 解決方法

- `src/multipart.rs` の `MultipartParser` に private な `pending_part_headers: Option<ParsedPartHeaders>` を追加した。
  - `ParsedPartHeaders` は検証済みの `ContentDisposition`、`Option<ContentType>`、その他のヘッダー、`body_start` を保持する。パートヘッダーを一度パースした後、ボディ境界待ちの `Incomplete` ではキャッシュを保持し、次回 `InPart` で `take()` してボディ境界検索だけを再開する。キャッシュ保持中は `\r\n\r\n` の `find_bytes` 自体を実行しない。
- ボディ境界検索は `max(body_start, boundary_scan_offset)` から再開し、見つからない場合は `inner_delimiter.len() - 1` の overlap を残して `boundary_scan_offset` を更新する。`Incomplete` 以外の戻り値へ進む経路では take 済みのキャッシュを保持しない。Part 返却時は clone せず `ParsedPartHeaders` の各フィールドを Part へ move する。`feed()` は成功・`BufferOverflow` 失敗を問わずキャッシュを破棄しない。
- ヘッダー探索・パース・必須検証を private な `parse_part_headers` に分離し、キャッシュが `None` のときだけ呼ぶようにした。`drain` 時に `header_scan_offset` を補正する既存の不変条件を維持し、キャッシュ保持中は新たに `drain` しない。
- `src/multipart.rs` の `#[cfg(test)] mod tests` に、最初の `Incomplete` 後に `parser.buffer` の生ヘッダーを同じバイト長で書き換え（`\r\n\r\n` を `\r\nX\n` に置換し、name / filename / charset / その他ヘッダーも別値に変更）、残りを `feed` して書き換え前のキャッシュ済みヘッダーを持つ Part が返ることを確認するテストを追加した。
  - このテストは修正前の develop ではヘッダー終端を再探索して `Incomplete` のまま失敗し、修正後に成功することを一時 worktree で確認した。キャッシュが `Incomplete` 時に `Some`、Part 返却後と `InvalidPart` 後に `None` になることも確認する。
- `tests/test_multipart.rs` の既存 byte-by-byte テストを `Vec<Part>` 比較に強化し、Content-Disposition の name / filename、Content-Type、その他のヘッダー、body の `\r\n\r\n` を含む 2 パートを比較する。2 パート目の各フィールドも直接検証する。1000 行程度のヘッダーを 1 バイトずつ feed する回帰テストを追加した。テストの 1 バイト feed ループは `parse_bulk_parts` / `parse_byte_by_byte_parts` に共通化した。
- `pbt/tests/prop_multipart.rs::prop_multipart_chunk_split_roundtrip` を `Vec<Part>` 比較に変更し、`file_field` を含めて filename と Content-Type も比較対象にした。
- 性能チェック: リポジトリ外の criterion で 4 KB ヘッダー + 8 KB ボディを 128 バイトずつ feed する経路を比較した。`multipart_fragmented_1part` は 202.56 µs から約 5.94〜6.02 µs (-97%) になった。単発の `multipart_bulk` は約 +1〜+4%、`multipart_preamble_boundary` は約 +6% だった。
  - 同じ条件で develop を再計測しても bulk 243.68 ns / preamble 241.89 ns に対して最終コードは約 254〜256 ns で、約 10〜14 ns の増加だった。断片入力の削減幅と比べて小さく、極端な遅延・メモリ増加はないと判断する。ヘッダーの一時保持は `Incomplete` の間だけで、Part 返却時に move する。
- 検証: `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイル単位の `prek run --files` が成功した。
- nginx を含む E2E テストはローカルで実行せず、CI で確認する。fuzz は issue の対象外方針に従い、ターゲットを変更していない。
- review-diff-code を 3 周実施し、各周 2 観点で致命的・重要な指摘は 0 件だった。2 周目の B 観点の初回レビュアーが失敗したため再実行し、最終差分は A/B の追加確認でも致命的・重要な指摘なしだった。
