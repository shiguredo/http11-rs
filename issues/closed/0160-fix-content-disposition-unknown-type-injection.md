# ContentDisposition の Unknown disposition-type によるヘッダー注入を修正する

- Created: 2026-12-19
- Completed: 2026-12-29
- Branch: feature/change-content-disposition-unknown-type-token
- Polished: 2026-12-29

## 目的

`DispositionType::Unknown` は公開 enum バリアントであり、任意の文字列を保持できる。`ContentDisposition::new` を経由した場合も、`DispositionType::Unknown` を直接構築して `Display` した場合も、トークン検証なしで CR/LF や構造文字が出力される。`Unknown` の payload を検証済みトークン型に限定し、どの構築経路でも disposition-type が安全なトークンだけになるようにする。

## 根拠

- RFC 6266 Section 4.1
  - `disposition-type = "inline" | "attachment" | disp-ext-type`
  - `disp-ext-type = token`
  - 拡張 disposition-type も token でなければならない。
- RFC 9110 Section 5.6.2
  - `token = 1*tchar` であり、空白、`;`、`=`、CR/LF は含まれない。
- RFC 9110 Section 5.5
  - field-value に CR/LF を含めてはならない。
- 既存の `ContentDisposition::parse` は `DispositionType::from_str` で `is_valid_token` を検証しているが、公開される `DispositionType::Unknown` と `ContentDisposition::new` はその検証を迂回できる。

## 現状

- `src/content_disposition.rs` の `DispositionType::Unknown(String)` は任意の文字列を保持でき、`Display for DispositionType` は `Unknown(s)` をそのまま出力する。
- `ContentDisposition::new(disposition_type)` は `DispositionType` を検証せずに保持し、`Display for ContentDisposition` がそのまま出力する。
- `ContentDisposition::parse` は未知の disposition-type を小文字化して `DispositionType::Unknown(String)` に格納する。既存のテストは `Unknown("unknown".to_string())` 形式で比較している。
- 次のコードが改行を含むヘッダー値を生成する。

```rust
let cd = ContentDisposition::new(DispositionType::Unknown("x\r\nX-Evil: 1".into()));
assert_eq!(cd.to_string(), "x\r\nX-Evil: 1");
assert_eq!(
    DispositionType::Unknown("x\r\nX-Evil: 1".into()).to_string(),
    "x\r\nX-Evil: 1"
);
```

- CR/LF を含まない場合でも、`DispositionType::Unknown("attachment; filename=\"evil\"")` は `;` と `=` を含む。この文字列は `Response::header` のフィールド値検証を通過し、追加パラメータを注入できる。`ContentDisposition::new(...).to_string()` を `Response::header` に渡す経路と、`DispositionType::Unknown(...).to_string()` を直接ヘッダー値に使う経路の両方が対象になる。
- `Response::header` と `encode()` は CR/LF をフィールド値検証で拒否するため、CR/LF 注入が成立するのは `Display` 結果を直接使う経路である。本 issue の修正はその上流に当たる `DispositionType` の構築境界で不正なトークンを拒否する。

## 設計方針

- `DispositionType::Unknown` の payload を `String` から検証済みトークン型 `DispositionTypeToken` に変更する。
  - `ContentDisposition::new` を `Result` にしても `DispositionType::Unknown(String)` の直接 `Display` 経路は残るため、`new` の戻り値変更だけでは目的を満たさない。
  - `DispositionType::Unknown` にトークン以外の値を保持できないようにすることで、`Display for DispositionType` と `Display for ContentDisposition` の disposition-type 部分を型で安全にする。
  - `ContentDisposition::new` は `Self` を返す現在のシグネチャを維持する。`DispositionType` が常に有効なトークンだけを保持するため、`new` で追加の検証は不要になる。`src/multipart.rs` の呼び出しも変更しない。
- `DispositionTypeToken` を `src/content_disposition.rs` に追加する。
  - `pub struct DispositionTypeToken(String)` とし、フィールドは非公開にする。`Debug`、`Clone`、`PartialEq`、`Eq` を derive する。
  - `pub fn new(value: &str) -> Result<Self, ContentDispositionError>` を公開する。`is_valid_token` で検証し、空文字列や tchar 以外の文字を含む場合は既存の `ContentDispositionError::InvalidDispositionType` を返す。新しいエラー variant は追加しない。
  - 入力が有効なトークンであることを検証したうえで ASCII 小文字にして保持する。`ContentDisposition::parse` の既存の小文字化挙動 (`CUSTOM-TYPE` が `custom-type` になる) と一致させる。
  - `pub fn as_str(&self) -> &str` と `Display` を実装する。`Display` は保持しているトークンだけを出力する。
- `DispositionType` の `from_str` は、既知の type を従来どおり `Inline` / `Attachment` / `FormData` に変換し、未知の type は `DispositionTypeToken::new` で構築した `Unknown` を返す。既存の `ContentDisposition::parse` の受理挙動と小文字化を維持する。
- `Display for ContentDisposition` は従来どおりパラメータのために `;`、`=`、空白を出力する。安全を保証する対象は disposition-type 部分であり、`;` や `=` の出力自体を禁止しない。
- `DispositionType::Unknown` の payload 型変更は公開 API の破壊的変更である。下流コードが `DispositionType::Unknown(String)` を構築またはパターンマッチしている場合は、`DispositionTypeToken::new` で構築したトークンを使う形へ移行する必要がある。セキュリティ修正のためこの破壊的変更を許容する。
  - `Branch` は後方互換のない変更に合わせて `feature/change-content-disposition-unknown-type-token` とする。
  - `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する。`[CHANGE]` には `DispositionType::Unknown` の payload 型変更と移行方法を、`[FIX]` にはヘッダー注入修正を記載する。
- `skills/shiguredo-http11/SKILL.md` の公開型一覧に `DispositionTypeToken` を追加する。`src/content_disposition.rs` の doc コメントも新しい型と `new` の不変条件を説明する。
- 0178 の `ContentCoding::Other(String)` も同じ種類の問題であり、公開 API の破壊的変更を許容する方針とする。本 issue では `content_disposition` モジュール内の型として実装し、0178 の実装時に同じ設計を採る。共通トークン型を抽出するかは 0178 側で判断する。

## 変更対象

- `src/content_disposition.rs` (`DispositionType`, `DispositionTypeToken`, `ContentDisposition::new`, `ContentDisposition::parse`, `Display`)
- `tests/test_content_disposition.rs` (`DispositionType::Unknown(String)` を構築している既存テストの更新と、トークン構築・`Display`・`Response::header` / `encode()` のテスト追加)
- `skills/shiguredo-http11/SKILL.md` (公開型一覧)
- `CHANGES.md` (`## develop` の `[CHANGE]` と `[FIX]`)

## 完了条件

- `DispositionType::Unknown` が `DispositionTypeToken` だけを保持し、`DispositionTypeToken::new("x\r\nX-Evil: 1")`、`DispositionTypeToken::new("attachment; filename=\"evil\"")`、空文字列、空白や `;` や `=` を含む値、非 tchar を含む値が `ContentDispositionError::InvalidDispositionType` で拒否される
- `DispositionType::Unknown(有効なトークン).to_string()` と `ContentDisposition::new(DispositionType::Unknown(有効なトークン)).to_string()` の disposition-type 部分に CR/LF、空白、`;`、`=` が含まれない
- `ContentDisposition::parse("x-custom")` と `ContentDisposition::parse("CUSTOM-TYPE")` の受理と小文字化の既存挙動が維持される
- 有効なカスタム disposition-type を `DispositionTypeToken::new` で構築し、`ContentDisposition::new` にパラメータを追加して `to_string()` した値を `Response::header` に渡し、`encode()` したヘッダーが期待どおり 1 行で出力されるテストがある。CR/LF を含む値は既存の `Response::header` / `encode()` のフィールド値検証で拒否されるため、本 issue の回帰テストはトークン構築境界と有効なカスタム type の統合経路で確認する
- `ContentDisposition::new` の 15 箇所の呼び出しはシグネチャを維持するため変更しない。`DispositionType::Unknown(String)` を構築している既存テスト 5 箇所を `DispositionTypeToken` を使う形に更新する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する

## 関連 issue

- issues/0178-fix-content-coding-other-token-validation.md
- issues/closed/0118-fix-content-disposition-param-name-injection.md
- issues/closed/0120-fix-content-disposition-ext-value-hex-validation.md
- issues/closed/0054-change-public-enums-non-exhaustive.md

## 解決方法

- `src/content_disposition.rs` に検証済みトークン型 `DispositionTypeToken` を追加し、`DispositionType::Unknown` の保持する値を `String` から `DispositionTypeToken` に変更した。
  `DispositionTypeToken::new` は RFC 9110 Section 5.6.2 の `token = 1*tchar` を `is_valid_token` で検証し、空文字列や CR/LF、空白、`;`、`=`、非 tchar を `ContentDispositionError::InvalidDispositionType` で拒否する。
  入力を ASCII 小文字化して保持し、`as_str` と `Display` を提供する。
- `DispositionType::from_str` は既知の disposition-type (`inline` / `attachment` / `form-data`) を ASCII 大文字小文字を区別せず判定し、未知の type だけ `DispositionTypeToken::new` で構築するように変更した。`ContentDisposition::parse` の受理挙動と ASCII 小文字化は維持する。`ContentDisposition::new` と `Part::new` のシグネチャは変更していない。
- `Display for DispositionType` と `Display for ContentDisposition` は検証済みトークンだけを出力するようになり、未検証の CR/LF や `;`、`=` を含むトークンを出力できない。`ContentDisposition::new` は infallible のまま、`src/multipart.rs` を含む既存の 15 箇所の呼び出しを変更していない。
- テストを追加・更新した。`tests/test_content_disposition.rs` に、トークン構築が空文字列、CR/LF、空白、`;`、`=`、HTAB、NUL、非 ASCII を拒否すること、`X-Custom` が `x-custom` に正規化されて `DispositionType` と `ContentDisposition` の `Display` が一致することを追加した。
  `parse("x-custom")` と `parse("CUSTOM-TYPE")` が従来どおり受理・小文字化されること、有効なカスタム type を `Response::header` と `encode()` に通すと 1 行で出力されることを追加した。
  `DispositionType::Unknown(String)` を比較していた既存テスト 5 箇所を `DispositionTypeToken` を使う形に更新した。
- `src/content_disposition.rs` の doc コメント、`skills/shiguredo-http11/SKILL.md` の公開型一覧と検証説明、`CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記した。`[CHANGE]` には `DispositionType::Unknown` の値の型変更、`DispositionTypeToken::new` と `as_str` への移行、ASCII 小文字化、`ContentDisposition::parse` と `Part::new` の互換性を記載した。
- `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイル単位の `prek run --files` が成功した。nginx を含む E2E テストは CI で確認する。
- `/review-diff-code` を 3 周実施し、致命的・重要な指摘は 0 件だった。1 周目と 2 周目の改善提案のうち、CHANGES の移行案内、エラー型と `as_str` の doc、テスト名と配置、`parse("x-custom")` と非 ASCII の拒否テスト、SKILL の公開型と小文字化の説明、既知 disposition-type を `Unknown` に渡す場合の doc 注意を反映した。
- 性能チェック: リポジトリ外の criterion 比較で、Content-Disposition の parse は変化なし、display は約 -1.4% (改善) だった。既知 disposition-type の parse では小文字化用の割り当てが不要になり、未知 type は従来どおり 1 回の割り当てで、保持メモリは旧 `Unknown(String)` と同じである。
