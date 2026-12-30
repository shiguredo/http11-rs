# MultipartParser がパート先頭の空行を読み飛ばして後続をヘッダーとして受理するのを修正する

- Created: 2026-12-30
- Completed: 2026-12-30
- Branch: feature/fix-multipart-leading-blank-line
- Polished: 2026-12-30

## 目的

`MultipartParser` の `parse_part_headers` は、ヘッダー終端の `\r\n\r\n` を探した後、ヘッダー行を `\r\n` で分割し、空行を `continue` で読み飛ばす。
そのため `--<boundary>\r\n\r\nContent-Disposition: ...` のような、境界直後が空行で始まる入力を、先頭の空行を無視して後続の `Content-Disposition` をヘッダーとして受理する。
RFC 2046 Section 5.1 は body part をヘッダー領域、空行、ボディ領域からなるとし、Section 5.1.1 は boundary delimiter が 2 つの CRLF で終端する場合はヘッダー欄がないとする。RFC 7578 Section 4.2 は各パートに `Content-Disposition` ヘッダーを MUST とする。先頭の空行を読み飛ばすと、WAF や中間者とアプリケーションでパートのヘッダーとボディの境界がずれる。空行を読み飛ばさず、ヘッダーなしとして扱う。

## 根拠

- RFC 2046 Section 5.1: boundary delimiter line の後、各 body part はヘッダー領域、空行、ボディ領域からなる。Section 5.1.1: boundary delimiter は CRLF と次のパートのヘッダー欄、または 2 つの CRLF (ヘッダー欄なし) で終端する。
- RFC 7578 Section 4.2: `multipart/form-data` の各パートは `Content-Disposition` ヘッダーを含まなければならない (MUST)。Section 4.1 は boundary delimiter の構成を述べる。
- リポジトリ外の検証で、`--B\r\n\r\nContent-Disposition: form-data; name="x"\r\n\r\nvalue\r\n--B--\r\n` を `MultipartParser` に feed すると、`name = "x"`、ボディ `value` の Part として受理された。

## 現状

- `src/multipart.rs` の `parse_part_headers` は、`header_search_start` から `\r\n\r\n` を探し、`header_bytes = &self.buffer[self.pos..header_end]` とする。
- `headers_str.split("\r\n")` のループで `if line.is_empty() { continue; }` として空行を読み飛ばす。
- 境界直後が空行の場合、`header_bytes` の先頭が空行になり、その次の `Content-Disposition` がヘッダーとして解析される。
- 既存の `tests/test_multipart.rs` の `test_multipart_empty_headers_missing_content_disposition` は、境界の後に `\r\n\r\n` を置いた空ヘッダー部の入力を `MissingContentDisposition` として扱っている。
- 既存の `tests/test_multipart.rs` には、先頭が空行で後続にヘッダーが続くパートを拒否するテストがない。

## 設計方針

- `--<boundary>\r\n\r\nContent-Disposition: ...` は、ヘッダー部が空でボディが `Content-Disposition: ...` から始まるパートとして扱い、`MultipartError::MissingContentDisposition` で拒否する。
  - RFC 2046 Section 5.1 の「ヘッダー領域、空行、ボディ領域」と Section 5.1.1 の「2 つの CRLF でヘッダー欄なし」に従うと、境界の後の空行より後ろはボディであり、後続の `Content-Disposition` はヘッダーではない。
  - RFC 7578 Section 4.2 は `Content-Disposition` を MUST とするため、空のヘッダー部は `MissingContentDisposition` になる。既存の空ヘッダー部テストと同じエラー種別に揃える。
- `parse_part_headers` で、`self.buffer[self.pos..]` が `\r\n` で始まる場合はヘッダー部が空であると判定し、後続の `\r\n\r\n` を探さずに `MissingContentDisposition` を返す。この判定は `\r\n\r\n` の探索とヘッダー行のループより前に置く。先頭の空行の後ろにある `Content-Disposition` などをヘッダーとして解析せず、`header_scan_offset` も進めない。
- 境界の直後に CRLF が 1 つだけ続く入力 (`--<boundary>\r\n\r\nvalue`) は、従来 `Incomplete` だったものが空ヘッダー部の `MissingContentDisposition` になる。これは RFC 2046 Section 5.1.1 に合わせた意図的な挙動変更であり、テストで固定する。
- ヘッダー行のループから `if line.is_empty() { continue; }` を削除する。`header_end` は最初の `\r\n\r\n` で決めるため、先頭空行の早期 return 後の通常の `header_bytes` に空行は含まれない。空行が現れた場合は `split_once(':')` が失敗して `InvalidHeader` になるが、これは防御的な分岐であり通常の経路では到達しない。
- 通常のパートヘッダー、ヘッダー終端の `\r\n\r\n`、重複 `Content-Disposition` / `Content-Type` の拒否、行頭 SP / HTAB の拒否など、0163 で固定した挙動は変更しない。
- 空のヘッダー部を持つパート (境界の後に `\r\n\r\n` が続く既存テストの入力) は、既存の `MissingContentDisposition` の挙動を維持する。
- RFC 2046 Section 5.1 / 5.1.1 のヘッダー終端の解釈と RFC 7578 Section 4.2 の `Content-Disposition` 必須要件を、根拠資料名・節番号と将来の RFC 改訂や erratum で規則が変わる可能性を含めて実装コメントに明記する。
- モジュール内テストは追加せず、公開 API (`next_part`) 経由の `tests/test_multipart.rs` の回帰テストで固定する。1 バイトずつ feed するテストは、既存の `parse_byte_by_byte_parts` が `Incomplete` 以外のエラーで panic するため、`MissingContentDisposition` を捕まえる専用のループを使う。

## 変更対象

- `src/multipart.rs` (`parse_part_headers` の空行判定と空行スキップの削除、コメント)
- `tests/test_multipart.rs` (先頭が空行のパートの回帰テスト。`issues/0190-refactor-split-test-multipart.md` が先に実装された場合は、分割後の対応するサブモジュールに追加する)
- `CHANGES.md` (`## develop` の `[FIX]`)

## 完了条件

- `--<boundary>\r\n\r\nContent-Disposition: ...` が `MissingContentDisposition` で拒否され、ヘッダー付きのパートとして受理されない
- `--<boundary>\r\n\r\nContent-Type: ...` のように先頭が空行で後続に別のヘッダーが続く入力も `MissingContentDisposition` で拒否される
- 空のヘッダー部を持つパート (境界の後に `\r\n\r\n` が続く場合) は既存どおり `MissingContentDisposition` になる
- 境界の直後に CRLF が 1 つだけ続く入力 (`--<boundary>\r\n\r\nvalue`) も `MissingContentDisposition` になる
- 先頭が空行のパートを拒否する回帰テストがあり、1 バイトずつ feed した場合も同じ結果になる
- `parse_part_headers` に RFC 2046 Section 5.1 / 5.1.1 と RFC 7578 Section 4.2 の根拠、将来変更される可能性のコメントがある
- 既存のパートヘッダーのパース、重複ヘッダー拒否、行頭空白拒否、transport-padding のテストが成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0163-fix-multipart-part-header-validation.md
- issues/closed/0164-fix-multipart-initial-boundary-line-start.md
- issues/0190-refactor-split-test-multipart.md (open)

## 解決方法

- `src/multipart.rs` の `MultipartParser::parse_part_headers` で、`self.buffer[self.pos..]` が `\r\n` で始まる場合はヘッダー部が空であると判定し、`\r\n\r\n` 探索とヘッダー行ループより前に `MissingContentDisposition` を返すようにした。
  - `header_scan_offset` は進めない。後続の `Content-Disposition` や `Content-Type` をヘッダーとして解析しない。
  - 境界行の直後に CRLF が 1 つだけ続く入力 (`--<boundary>\r\n\r\nvalue`) は、従来の `Incomplete` から `MissingContentDisposition` になる。RFC 2046 Section 5.1.1 に合わせた意図的な挙動変更である。
  - RFC 2046 Section 5.1 / 5.1.1 のヘッダー終端の解釈、RFC 2046 自体は空ヘッダー部を許容すること、RFC 7578 Section 4.2 の `Content-Disposition` MUST により拒否すること、将来の RFC 改訂や erratum で規則が変わる可能性を実装コメントに明記した。
- ヘッダー行ループから `if line.is_empty() { continue; }` を削除した。`header_end` は最初の `\r\n\r\n` で決めるため、先頭空行の早期 return 後の通常の `header_bytes` に空行は含まれない。空行が現れた場合は `split_once(':')` の失敗で `InvalidHeader` になる防御的な分岐である。
- `tests/test_multipart.rs` に回帰テストを追加した。
  - 先頭の空行の後に `Content-Disposition` が続く入力 → `MissingContentDisposition`
  - 先頭の空行の後に不正な `Content-Type` が続く入力 → `MissingContentDisposition` (修正前は `InvalidHeader` で、判別可能)
  - 境界行の直後に空行が 1 つだけ続く入力 → `MissingContentDisposition` (修正前は `Incomplete`)
  - ヘッダー部が非空でボディが CRLF で始まるパート → 正常に受理し、ボディ先頭の CRLF を保持する
  - 1 バイトずつ feed した先頭空行のパート → `MissingContentDisposition`
  - 2 つ目のパートの先頭が空行の場合 → `MissingContentDisposition`
- 修正前の develop (`0bab739`) の一時 worktree で、追加した回帰テストのうち 5 件 (Content-Disposition、Content-Type、single CRLF、1 バイト feed、2 つ目のパート) が失敗することを確認した。正常系のボディ先頭 CRLF テストは修正前後とも成功する。
- 検証: `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (44 passed)、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功した。
  - `cargo test --lib multipart` (26 passed)、`cargo test --test test_multipart` (57 passed) も成功した。nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- review-diff-code を 3 周実施し、各周で致命的・重要な指摘は 0 件だった。
  - 1 周目: コメントの用語統一、テストコメントの補足、2 つ目のパートの先頭空行テスト、CHANGES の表現を反映した。
  - 2 周目: Content-Type テストを不正値にして判別可能にし、single CRLF テストの根拠と名前、CHANGES の表現、実装コメントの用語と不変条件を整えた。
  - 3 周目: CHANGES の旧挙動の表現、RFC 2046 と RFC 7578 の関係のコメント、ボディ先頭が CRLF の正常系テストを追加した。
