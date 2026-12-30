# tests/test_multipart.rs をディレクトリモジュールに分割する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/refactor-split-test-multipart
- Polished: {YYYY-MM-DD}

## 目的

`tests/test_multipart.rs` は 1,419 行あり、`MultipartError`、`Part`、パーサーヘッダー、境界と transport-padding、断片入力、バッファ上限、builder など複数の独立したテスト群を含む。`shiguredo-rust` はテストファイルが長くなった場合にファイル内で `mod` を使って分割することを求めている。0066 で `tests/test_decoder.rs` と PBT を分割したのと同じように、読みやすさと保守性を高める。

## 根拠

- `tests/test_multipart.rs` は現在 1,419 行である。
- `shiguredo-rust` のテスト規約: テストファイルが長くなった場合はファイル内で `mod` を使って分割する。
- 0066 で `tests/test_decoder.rs` と `pbt/tests/prop_decoder/response.rs` をディレクトリモジュールへ分割した前例がある。
- `tests/test_multipart.rs` は単一ファイルで、複数の独立したテスト群を 1 つの `mod` に詰め込んでいる。

## 現状

- `tests/test_multipart.rs` は `MultipartError`、`Part`、`MultipartParser` のヘッダー検証、境界・transport-padding、断片 feed、バッファ上限、`MultipartBuilder` のテストを 1 ファイルに持つ。
- テストのヘルパー関数 (`parse_bulk_parts` / `parse_byte_by_byte_parts` など) も同じファイルに定義されている。
- `tests/test_decoder/` は `main.rs` とサブモジュールに分割済みで、Cargo の自動検出でテストバイナリとして実行されている。

## 設計方針

- `tests/test_multipart.rs` を `tests/test_multipart/main.rs` とサブモジュールに分割する。`main.rs` に `mod` 宣言と共通ヘルパーを置く。
- 分割の単位はテストの責務に合わせる。例として `parser`、`headers`、`boundary`、`fragment`、`limits`、`builder` などに分ける。ファイル名とモジュール名は英語にする。
- テスト関数名、テスト内容、アサーションメッセージは変更しない。テストの削除・統合は行わない。
- 本番コード (`src/multipart.rs`) は変更しない。既存のテストヘルパーをサブモジュールから使う必要がある場合は `use super::*` ではなく明示的なパスまたは `super::` で参照する。
- 分割後に `cargo test --test test_multipart` が同じ件数を実行し、すべて成功することを確認する。

## 完了条件

- `tests/test_multipart.rs` が `tests/test_multipart/main.rs` とサブモジュールに分割されている
- 分割前後でテスト関数の数と内容が変わっていない
- `cargo test --test test_multipart` が成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `### misc` に `[UPDATE]` を追記する

## 関連 issue

- issues/closed/0066-refactor-split-large-test-files.md
- issues/closed/0089-split-test-encoder-into-directory-module.md
- issues/closed/0162-fix-multipart-header-reparse.md
