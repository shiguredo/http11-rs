# Content-Disposition の filename* のパーセントデコードが不正な 16 進表記を受理するのを修正する

- Created: 2026-12-18
- Completed: 2026-12-19
- Branch: feature/fix-content-disposition-ext-value-hex-validation
- Polished: 2026-12-18

## 目的

RFC 8187 の ext-value は `%` の後に 2 桁の `HEXDIG` が続く形式のみを許容するが、現在の実装は `u8::from_str_radix` を使っているため先頭の `+` を受理してしまう。不正なエンコードを受理しないようにする。

## 現状

`src/content_disposition.rs` の `percent_decode` は `%` の後 2 文字を `u8::from_str_radix(&hex, 16)` で解析している。`from_str_radix` は先頭の `+` を許容するため、次の入力が受理される。

- `ContentDisposition::parse("attachment; filename*=UTF-8''%+A")`
- `filename_ext()` が `Some("\n")` を返す (0x0A としてデコードされる)

## 設計方針

- `%` の後 2 文字が ASCII の `HEXDIG` 2 文字であることを明示的に検証する
- 検証後は `src/uri.rs` の `from_hex_char` と同等の変換で 1 バイトを組み立てる
- `+` や `-` を含むパーセント表記を `ContentDispositionError::InvalidExtValue` で拒否する

## 完了条件

- `ContentDisposition::parse("attachment; filename*=UTF-8''%+A")` が `InvalidExtValue` を返す
- `%+1`、`%-A` などの不正な表記を拒否する
- 通常の `%E6%97%A5%E6%9C%AC%E8%AA%9E` などの有効なパーセントエンコーディングは従来どおり受理される
- 不正な 16 進表記の単体テストが追加され、既存の正常系単体テスト (`tests/test_content_disposition.rs` の `test_parse_filename_ext`) が成功する
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `src/content_disposition.rs` の `percent_decode` で、`%` の後 2 バイトを `from_hex_char` により ASCII の `HEXDIG` として検証するようにした。`+` や `-` を含む不正な表記は `ContentDispositionError::InvalidExtValue` で拒否する
- `u8::from_str_radix` を使わないことで、先頭の `+` を 16 進表記として受理する問題を解消した
- 16 進 1 文字の変換を `src/validate.rs` の `from_hex_char` に集約し、`src/uri.rs` の既存実装と共有するようにした
- `tests/test_content_disposition.rs` に不正な 16 進表記、high / low ニブル、大文字小文字、生の非 ASCII の単体テストを追加した
- `CHANGES.md` の `## develop` に `[FIX]` エントリを追記した
