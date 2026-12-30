# MultipartParser がパート先頭の空行を読み飛ばして後続をヘッダーとして受理するのを修正する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-leading-blank-line
- Polished: {YYYY-MM-DD}

## 目的

`MultipartParser` の `parse_part_headers` は、ヘッダー終端の `\r\n\r\n` を探した後、ヘッダー行を `\r\n` で分割し、空行を `continue` で読み飛ばす。
そのため `--<boundary>\r\n\r\nContent-Disposition: ...` のような、境界直後が空行で始まる入力を、先頭の空行を無視して後続の `Content-Disposition` をヘッダーとして受理する。
RFC 2046 Section 5.1.1 と RFC 7578 Section 4.1 では、パートは境界の CRLF の直後から始まり、最初の空行はヘッダー部の終端である。先頭の空行を読み飛ばすと、WAF や中間者とアプリケーションでパートのヘッダーとボディの境界がずれる。空行を読み飛ばさず、ヘッダーなしとして扱うか拒否する。

## 根拠

- RFC 2046 Section 5.1.1: `dash-boundary transport-padding CRLF body-part` と `body-part` のヘッダー部とボディ部は最初の空行で区切られる。
- RFC 7578 Section 4.1: `multipart/form-data` の各パートは `Content-Disposition` ヘッダーを含まなければならない (MUST)。
- リポジトリ外の検証で、`--B\r\n\r\nContent-Disposition: form-data; name="x"\r\n\r\nvalue\r\n--B--\r\n` を `MultipartParser` に feed すると、`name = "x"`、ボディ `value` の Part として受理された。

## 現状

- `src/multipart.rs` の `parse_part_headers` は、`header_search_start` から `\r\n\r\n` を探し、`header_bytes = &self.buffer[self.pos..header_end]` とする。
- `headers_str.split("\r\n")` のループで `if line.is_empty() { continue; }` として空行を読み飛ばす。
- 境界直後が空行の場合、`header_bytes` の先頭が空行になり、その次の `Content-Disposition` がヘッダーとして解析される。
- 既存の `tests/test_multipart.rs` には、先頭が空行のパートを拒否するテストがない。

## 設計方針

- `parse_part_headers` で空行を読み飛ばさない。ヘッダー部の先頭が空行の場合は、ヘッダー部が空であるとして `Content-Disposition` なしの扱い (`MissingContentDisposition`) にするか、`InvalidHeader` で拒否する。どちらにするかを決め、テストで固定する。
- 通常のパートヘッダー、ヘッダー終端の `\r\n\r\n`、重複 `Content-Disposition` / `Content-Type` の拒否、行頭 SP / HTAB の拒否など、0163 で固定した挙動は変更しない。
- 先頭が空行のパートを拒否する回帰テストを追加する。空のヘッダー部を持つパート (境界直後に `\r\n\r\n` が続く場合) の扱いも既存の `MissingContentDisposition` と整合させる。
- RFC 7578 Section 4.1 の `Content-Disposition` 必須要件と RFC 2046 Section 5.1.1 のヘッダー終端の解釈をコメントに明記する。

## 完了条件

- `--<boundary>\r\n\r\nContent-Disposition: ...` がヘッダー付きのパートとして受理されない
- 先頭が空行のパートを拒否する回帰テストがある
- 既存のパートヘッダーのパース、重複ヘッダー拒否、行頭空白拒否、transport-padding のテストが成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0163-fix-multipart-part-header-validation.md
- issues/closed/0164-fix-multipart-initial-boundary-line-start.md
