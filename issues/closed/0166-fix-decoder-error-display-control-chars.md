# decoder の Error Display に生の制御文字が含まれるのを修正する

- Created: 2026-12-19
- Completed: 2026-12-29
- Branch: feature/fix-decoder-error-display-control-chars
- Polished: 2026-12-29

## 目的

デコーダーの一部のエラーメッセージは、不正な request line、status line、chunk size の生文字列をそのまま `Error::InvalidData` に埋め込む。入力に ESC などの制御文字が含まれると `Error` の `Display` にそのまま現れ、`%e` でログ出力する利用側で端末制御やログ偽造を引き起こせる。未信頼値をエスケープして表示する。

## 根拠

- 攻撃者はリクエスト行や chunk size 行に任意の UTF-8 制御文字を含めて送信できる。
- `tokio-http11/src/server.rs` と `tokio-http11/src/proxy.rs` はデコーダーエラーを tracing の `error = %e` / `debug = %e` で出力しており、`Error` の `Display` がそのままログに載る。
- CWE-117 (Improper Output Neutralization for Logs) はログへの改行などによる偽造、CWE-150 (Improper Neutralization of Escape, Meta, or Control Sequences) は端末制御シーケンスの注入に対応する。本 issue は両方を防ぐため、ログに埋め込む未信頼値の制御文字をエスケープする。

## 現状

- `src/decoder/request.rs` の `decode_headers` は、request line が 3 要素でない場合に `invalid request line: {}` として生の `line` を埋め込む。
- `src/decoder/response.rs` の `decode_headers` は、status line が 2 要素未満の場合に生の `line` を、status code が 3 桁数字でない場合に生の `parts[1]` を埋め込む。`invalid status code: {}` の生値埋め込みは StartLine の parse 失敗時と Headers フェーズの parse 失敗時にもあるが、直前の 3 桁数字検証により通常は到達しない。
- `src/decoder/body.rs` の `process_chunked_size` は、`String::from_utf8_lossy(size_bytes)` を `invalid chunk size: {}` に埋め込む箇所が 3 つ、`size_str` を埋め込む箇所が 1 つある。`size_str` は ASCII 16 進数字のみで制御文字を含まない。
- 次の入力で `Error` の `Display` に生の ESC (`\x1b`) が含まれることを確認した。

```text
GET /\x1b[31m\r\n\r\n
```

表示結果は `invalid data: invalid request line: GET /` の後に生の ESC と `[31m` が続く。status line (`HTTP/1.1\x1b`)、status code (`HTTP/1.1 \x1b[31m OK`)、chunk size (`\x1b[31m` 行) でも同様に生の制御文字が現れる。

## 設計方針

- `src/validate.rs` に `pub(crate) fn escape_for_display(input: &str) -> String` を追加する。`char::escape_debug` を直接使い、制御文字 (C0 / C1 / DEL)、行区切り (`U+2028` / `U+2029`)、引用符 (`"` / `'`)、バックスラッシュ、結合文字や variation selector などの印字されない Unicode を Rust のエスケープ表記 (`\u{1b}`、`\0`、`\r`、`\n` など) に変換する。
  - 引用符とバックスラッシュを除く印字可能な ASCII と、日本語 (NFC) などの印字可能な Unicode はそのまま残し、前後に引用符を付けない。
  - 既存の `escape_quotes` は CTL を SP に置換し C1 を素通しするため流用しない。
- request line、status line、status code、chunk size の生値を埋め込む全箇所で、`Error::InvalidData` に渡すメッセージ文字列の組み立て時にヘルパーを通す。`invalid status code: {}` の防御的で通常到達しない 2 箇所と、制御文字を含まない `size_str` の埋め込みも含めて統一する。
- `Error` のバリアントと `Display` の枠組みは変更しない。エスケープはメッセージ文字列の組み立て時に行い、`Error` の `Display` 実装は変更しない。
- 回帰テストは `tests/test_decoder/head.rs` (request line、status line、status code) と `tests/test_decoder/body.rs` (chunk size) に追加する。
  - request line と status line の CR/LF は `contains CR/LF` の固定メッセージで先に処理されるため、request line、status line、status code では ESC、NUL、C1 制御文字、DEL を、chunk size では ESC、NUL、CR、LF、C1 制御文字、DEL を確認する。
  - 各経路で生の制御文字が `Display` に含まれないことと、引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) がそのまま残ることを確認する。

## 完了条件

- ESC、NUL、C1 制御文字、DEL、CR、LF を含む request line、status line、status code、chunk size の `Error::Display` に生の制御文字が含まれない。制御文字は `\u{1b}`、`\0`、`\r`、`\n` などの可視表現になる。
- 引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) はエスケープされず、正常なエラーメッセージの内容と既存テストが壊れない。
- 制御文字を含む不正入力の回帰テストが追加されている。
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files <変更ファイル>` が成功する。
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- `CHANGES.md` の `## develop` に `[FIX]` を追記する。

## 解決方法

- `src/validate.rs` に `pub(crate) fn escape_for_display(input: &str) -> String` を追加した。`input.chars().flat_map(char::escape_debug).collect()` で、C0 / C1 制御文字、DEL、行区切り (`U+2028` / `U+2029`)、引用符 (`"` / `'`)、バックスラッシュ、結合文字や variation selector などを Rust のエスケープ表記に変換する。前後に引用符は付けない。
  - `str::escape_debug` は基底文字に続く結合文字を印字可能として保持するため、文字単位で `char::escape_debug` を適用する。`str::escape_debug` のこの挙動は MSRV の rustc 1.95.0 で確認した。
  - 既存の `escape_quotes` は HTAB を除く CTL を SP に置換し C1 を素通しするため、ログに制御文字を残さない用途には使わず、別関数とした。
- 次の生値埋め込みで `escape_for_display` を通すようにした。
  - `src/decoder/request.rs` の `decode_headers` の `invalid request line: {}`
  - `src/decoder/response.rs` の `decode_headers` の `invalid status line: {}`、`invalid status line: invalid status code: {}` (2 箇所)、`invalid status code: {}`
  - `src/decoder/body.rs` の `process_chunked_size` の `invalid chunk size: {}` (4 箇所)
  - 防御的で通常到達しない 2 箇所と、ASCII 16 進数字のみの `size_str` の埋め込みも統一した。
  - `Error` の variant と `Display` の実装は変更していない。メッセージ文字列の組み立て時だけを変えた。
- `tests/test_decoder/head.rs` に request line、status line、status code の回帰テストを追加した。制御文字のエスケープ (ESC、NUL、C1 制御文字、DEL) と、印字可能な ASCII と日本語がそのまま残ること、引用符とバックスラッシュがエスケープされることを確認する。
- `tests/test_decoder/body.rs` に chunk size の回帰テストを追加した。ESC、NUL、CR、LF、C1 制御文字、DEL のエスケープと、印字可能な文字の保持、chunk-ext あり経路とオーバーフロー経路を確認する。
- `src/validate.rs` の単体テストに `escape_for_display` のテストを追加した。
- 追加したテストが修正前の `f662459` で失敗し、修正後に成功することを一時 worktree で確認した。
- `CHANGES.md` の `## develop` に `[FIX]` を追記した。
- 検証:
  - `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (43 passed)、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功した。
  - `cargo test --lib` (53 passed)、`cargo test --test test_decoder` (236 passed) が成功した。
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- review-diff-code を 3 周実施し、各周で致命的・重要な指摘は 0 件だった。
  - 1 周目: doc の表現と印字可能文字の保持テスト、chunk-ext とオーバーフロー経路のテスト、トピック一覧、`err.to_string()` の二重呼び出しを改善した。
  - 2 周目: chunk size の日本語保持テスト、テスト名と内容の整理、新規 assert メッセージの `(実装バグ)`、`validate.rs` の doc、`U+2029` と variation selector の単体テスト、CHANGES の引用符の扱いを改善した。
  - 3 周目: CHANGES の「日本語 (NFC)」の表現を実態に合わせた。3 周目後に A/B の最終確認を行い、指摘は 0 件だった。
- 残課題: `tokio-http11/src/client/decompressor.rs` の `unsupported Content-Encoding: {}` にも未信頼の Content-Encoding 値が埋め込まれ、C1 制御文字がログに出る経路が残る。本 issue は decoder の `Error` に限定しているため変更していない。また、method 名や trailer 名の埋め込みは検証済み token のみだが `escape_for_display` は通していない。
