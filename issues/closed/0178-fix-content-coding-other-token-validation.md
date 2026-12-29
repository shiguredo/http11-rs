# ContentCoding::Other の未検証トークンが as_str から出力されるのを修正する

- Created: 2026-12-19
- Completed: 2026-12-30
- Branch: feature/change-content-coding-other-token-validation
- Polished: 2026-12-29

## 目的

`ContentCoding::Other(String)` は公開 enum バリアントであり、`ContentEncoding::parse` を経由せずに任意の文字列を保持できる。`ContentCoding::as_str` はその文字列をそのまま返すため、CR/LF や構造文字を含む未検証トークンが `Display` を直接使う経路でヘッダー値として利用される。`Other` の payload を検証済みトークン型に限定し、どの構築経路でも拡張コーディング名が安全なトークンだけになるようにする。

## 根拠

- RFC 9110 Section 8.4.1: `content-coding = token`
- RFC 9110 Section 5.6.2: `token = 1*tchar` であり、空白、`,`、`;`、`=`、CR/LF は含まれない。
- RFC 9110 Section 5.5: field-value に CR/LF を含めてはならない。
- 既存の `ContentEncoding::parse` は非公開関数 `parse_coding` で `is_valid_token` を検証しているが、公開バリアント `ContentCoding::Other` を直接構築すると検証を迂回できる。

## 現状

- `src/content_encoding.rs` の `ContentCoding` は `Other(String)` バリアントを持ち、`as_str` は `ContentCoding::Other(value) => value.as_str()` を返す。`Display for ContentEncoding` は `as_str` の結果をカンマと空白で連結する。
- `ContentEncoding::parse` 経由では `parse_coding` が `is_valid_token` を呼び、小文字化して `Other(normalized)` を格納する。`ContentEncoding` は非公開フィールド `encodings: Vec<ContentCoding>` を持ち、任意の `Vec<ContentCoding>` を受け取る公開コンストラクタはない。
- `ContentCoding` に公開の `parse` はなく、パース入口は `ContentEncoding::parse` だけである。利用者が `ContentCoding::Other` を直接構築できる。
- 次のコードで CR/LF を含む値が `as_str` から返る。

```rust
let coding = ContentCoding::Other("gzip\r\nX-Evil: 1".into());
assert_eq!(coding.as_str(), "gzip\r\nX-Evil: 1");
```

- CR/LF を含まない場合でも、`ContentCoding::Other("gzip; q=1".into())` は `;` と `=` を含み、`Response::header` のフィールド値検証を通過する。`Response::header` と `encode()` は CR/LF を拒否するため、CR/LF 注入が成立するのは `as_str` や `Display` の結果を直接使う経路である。本 issue の修正はその上流に当たる `ContentCoding::Other` の構築境界で不正なトークンを拒否する。
- 既存テストの `tests/test_content_encoding.rs` は `ContentCoding::Other("br".to_string())` を 2 箇所で直接構築している。

## 設計方針

- `ContentCoding::Other` の payload を `String` から検証済みトークン型 `ContentCodingToken` に変更する。
  - 公開バリアントを残したまま検証付きコンストラクタを追加するだけでは、直接構築経路が閉じない。0160 の `DispositionType::Unknown` と同じく payload 型を変え、`as_str` と `Display` が未検証トークンを出力できないようにする。
  - 出力時に無効文字を置換・除去する「安全化」は採らない。目的は拡張コーディング名を型で安全なトークンに限定することであり、型に不変条件を入れる。
- `ContentCodingToken` を `src/content_encoding.rs` に追加する。
  - `pub struct ContentCodingToken(String)` とし、フィールドは非公開にする。`Debug`、`Clone`、`PartialEq`、`Eq` を derive する。
  - `pub fn new(value: &str) -> Result<Self, ContentEncodingError>` を公開する。`is_valid_token` で検証し、空文字列や tchar 以外の文字を含む場合は既存の `ContentEncodingError::InvalidEncoding` を返す。新しいエラー variant は追加しない。
  - 有効なトークンを検証したうえで ASCII 小文字にして保持する。`parse_coding` の既存の小文字化挙動と一致させる。
  - `pub fn as_str(&self) -> &str` と `Display` を実装する。
  - 0160 の `DispositionTypeToken` と共通のトークン型は抽出せず、`content_encoding` モジュール内の型として実装する。0160 で共通型の抽出は 0178 側で判断するとされた項目であり、`DispositionTypeToken` は `ContentDispositionError` を返すなどモジュール固有のエラー型と結び付いているため、共通化は別 issue とする。
- `ContentCoding::Other` の payload 型変更は公開 API の破壊的変更である。下流コードが `ContentCoding::Other(String)` を構築またはパターンマッチしている場合は、`ContentCodingToken::new` で構築したトークンを使う形へ移行する必要がある。セキュリティ修正のためこの破壊的変更を許容する。
  - `Branch` は後方互換のない変更に合わせて `feature/change-content-coding-other-token-validation` とする。
  - `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する。`[CHANGE]` には `ContentCoding::Other` の payload 型変更と移行方法、`[FIX]` には未検証トークンの出力修正を記載する。
- `parse_coding` は `ContentCodingToken::new` で検証・小文字化して `ContentCoding::Other(token)` を返す。`ContentEncoding::parse` の受理挙動 (空リスト要素の無視、小文字化、`x-custom` などの拡張コーディングの受理) は維持する。
  - 空文字列は `ContentEncoding::parse` の段階で空要素としてスキップされるため、`ContentCodingToken::new("")` は `ContentEncodingError::InvalidEncoding` を返す。既存の `ContentEncodingError::InvalidFormat` は `ContentEncoding::parse` の API 互換のため残し、`parse_coding` の空文字列分岐は削除する。
- `ContentEncoding::parse` に `ContentCodingToken` を受け取る経路は追加しない。`ContentEncoding` の構築入口は既存の `ContentEncoding::parse` だけで、`encodings()` で得た `ContentCoding` は常に検証済みトークンを持つ。`ContentCoding::Other` は `ContentCodingToken` を渡す形でのみ構築できる。
- `skills/shiguredo-http11/SKILL.md` の公開型一覧に `ContentCodingToken` を追加し、`ContentCoding::Other` が検証済みトークンだけを保持することを記載する。`src/content_encoding.rs` の doc コメントも新しい型と `new` の不変条件を説明する。

## 変更対象

- `src/content_encoding.rs` (`ContentCoding`, `ContentCodingToken`, `parse_coding`, `Display`)
- `tests/test_content_encoding.rs` (`ContentCoding::Other(String)` を構築している既存テスト 2 箇所の更新と、トークン構築・`Display`・`as_str` のテスト追加)
- `skills/shiguredo-http11/SKILL.md` (公開型一覧と不変条件)
- `CHANGES.md` (`## develop` の `[CHANGE]` と `[FIX]`)

## 完了条件

- `ContentCoding::Other` が `ContentCodingToken` だけを保持し、`ContentCodingToken::new` が空文字列、CR/LF、NUL、空白、HTAB、`,`、`;`、`=`、非 ASCII を含む値を `ContentEncodingError::InvalidEncoding` で拒否する
- `ContentCodingToken::new("X-Custom")` が `x-custom` に正規化され、`ContentCoding::Other(有効なトークン).as_str()` の出力と `ContentEncoding::Display` の各トークン部分に CR/LF、空白、`;`、`=` が含まれない。`Display` は区切りとしてカンマと空白 (`", "`) を出力する既存仕様を維持する
- `ContentEncoding::parse("x-custom")` と `ContentEncoding::parse("GZIP, X-CUSTOM")` の受理と小文字化の既存挙動が維持される。`parse` の既存テストが成功する
- 有効なカスタムコーディングを `ContentCodingToken::new` で構築し、`ContentEncoding::parse` の結果と `Display` を確認するテストがある。CR/LF を含む値は既存の `Response::header` / `encode()` のフィールド値検証でも拒否されるため、本 issue の回帰テストはトークン構築境界と有効値の `Display` で確認する
- 未検証トークンの回帰テストが `tests/test_content_encoding.rs` に追加されている
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files <変更ファイル>` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する

## 関連 issue

- issues/closed/0160-fix-content-disposition-unknown-type-injection.md
- issues/closed/0161-fix-content-range-unit-injection.md
- issues/0170-fix-client-content-encoding-chain.md
- issues/0177-fix-server-accept-encoding-parser.md

## 解決方法

- `src/content_encoding.rs` に検証済みトークン型 `ContentCodingToken` を追加し、`ContentCoding::Other` の保持する値を `String` から `ContentCodingToken` に変更した。
  - `ContentCodingToken::new` は RFC 9110 Section 5.6.2 の `token = 1*tchar` を `is_valid_token` で検証し、空文字列や CR/LF、NUL、空白、HTAB、`,`、`;`、`=`、非 ASCII を `ContentEncodingError::InvalidEncoding` で拒否する。有効なトークンは ASCII 小文字化して保持する。
  - `as_str` と `Display` を実装し、検証済みのトークンだけを出力する。フィールドは非公開であり、公開バリアントからの直接構築でも検証を迂回できない。
  - 0160 の `DispositionTypeToken` と共通の型は抽出せず、`content_encoding` モジュール内の型として実装した。
- `parse_coding` は `ContentCodingToken::new` に統一し、空文字列の到達不能な `InvalidFormat` 分岐を削除した。`ContentEncodingError::InvalidFormat` と `Empty` の variant は API 互換のため残し、現在の実装では返す経路がないことを doc に追記した。
  - `ContentEncoding::parse` の空リスト要素の無視、ASCII 小文字化、`x-custom` などの拡張コーディングの受理、既知コーディングの判定は変更していない。
- `src/content_encoding.rs` の doc と `skills/shiguredo-http11/SKILL.md` の公開型一覧・不変条件を更新した。`CHANGES.md` の `## develop` に `[CHANGE]` (payload 型変更と `ContentCodingToken::new` / `as_str` への移行方法) と `[FIX]` を追記した。
- `tests/test_content_encoding.rs` を更新した。`ContentCoding::Other(String)` を直接構築していた既存テスト 2 箇所を `ContentCodingToken::new` に変更し、トークン構築の拒否、正規化、`as_str`、`ContentEncoding::Display`、`ContentEncoding::parse` の既存挙動を確認する回帰テストを追加した。
- 修正前の develop で `ContentCoding::Other("gzip\r\nX-Evil: 1")` の `as_str` が生の CR/LF を返すことを一時 worktree で確認した。追加テストは新しい型を参照するため、修正前はコンパイルエラーになる。
- 検証:
  - `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (43 passed)、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功した。
  - `cargo test --test test_content_encoding` (16 passed)、`cargo test --lib` (53 passed) が成功した。
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- review-diff-code を 3 周実施し、各周で致命的・重要な指摘は 0 件だった。
  - 1 周目: エラー型の doc、到達不能 variant の注記、`Other` に既知のコーディング名を入れた場合の注意、テストの重複削減、tchar 記号の受理例、assert メッセージの `(実装バグ)` を改善した。
  - 2 周目: assert メッセージの `(実装バグ)` 漏れ、テスト doc の `Display` の型名、doc の限定表現、`InvalidEncoding` の用語統一、拒否テストのメッセージを改善した。
  - 3 周目: 追加の修正なし。A/B とも致命的・重要な指摘は 0 件だった。
