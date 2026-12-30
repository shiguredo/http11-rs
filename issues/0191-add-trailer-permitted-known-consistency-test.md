# trailer 許可フィールドと既知フィールド一覧の整合を検証するテストを追加する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/add-trailer-permitted-known-consistency-test
- Polished: {YYYY-MM-DD}

## 目的

`src/trailer.rs` は trailer 利用が明示的に許可されたフィールドの一覧 (`TRAILER_PERMITTED_FIELDS`) と、本ライブラリが既知とする HTTP フィールドの一覧 (`KNOWN_HTTP_FIELDS`) を別々に持つ。`is_prohibited_trailer_field` は許可一覧を先に判定するため、許可フィールドが既知一覧から漏れても戻り値は変わらない。一覧の更新時に許可フィールドが既知一覧に含まれていることを保証するテストがないため、一覧の整合性をテストで固定する。

## 根拠

- `src/trailer.rs` の `TRAILER_PERMITTED_FIELDS` は 6 フィールド (`accept-ranges`、`authentication-info`、`content-digest`、`etag`、`proxy-authentication-info`、`repr-digest`) を持つ。
- `KNOWN_HTTP_FIELDS` は既知の HTTP フィールド 64 件を持ち、`is_prohibited_trailer_field` は `TRAILER_PERMITTED_FIELDS` に一致すれば `false`、そうでなければ `KNOWN_HTTP_FIELDS` に一致するかで判定する。
- `tests/test_trailer.rs` は公開 API の挙動を確認するが、2 つの非公開一覧の包含関係を直接確認するテストはない。

## 現状

- `src/trailer.rs` に `#[cfg(test)]` のモジュール内テストはない。
- `tests/test_trailer.rs` は `Trailer::parse` と `is_prohibited_trailer_field` の公開挙動をテストしている。
- 許可一覧に新しいフィールドを追加して既知一覧への追加を忘れた場合、公開挙動のテストは通る。

## 設計方針

- `src/trailer.rs` に `#[cfg(test)] mod tests` を追加し、`TRAILER_PERMITTED_FIELDS` のすべての要素が `KNOWN_HTTP_FIELDS` に含まれることを確認する。
- 両方の一覧に重複した要素がないこと、要素が ASCII 小文字であること、`*` と `close` が既知一覧に含まれることを確認する。
- 公開 API のシグネチャと挙動は変更しない。`tests/test_trailer.rs` の既存テストは変更しない。
- テストは実装の内部一覧を直接検証するため、モジュール内に配置する。

## 完了条件

- `TRAILER_PERMITTED_FIELDS` のすべての要素が `KNOWN_HTTP_FIELDS` に含まれることを検証するテストがある
- 両方の一覧の重複と大文字小文字の検証がある
- `cargo test --lib` と `cargo test --test test_trailer` が成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- `CHANGES.md` の `### misc` に `[UPDATE]` を追記する

## 関連 issue

- issues/closed/0165-fix-trailer-prohibited-field-list.md
- issues/0139-change-trailer-undeclared-handling.md
