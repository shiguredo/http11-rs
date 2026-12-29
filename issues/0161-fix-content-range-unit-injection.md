# ContentRange::unsatisfied の範囲単位検証不足によるヘッダー注入を修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/change-content-range-unsatisfied-unit-validation
- Polished: 2026-12-29

## 目的

`ContentRange::unsatisfied` は範囲単位を検証せずに保持し、`Display for ContentRange` がそのまま出力する。CR/LF を含む単位は `Display` を直接使う経路でヘッダー注入になり、空白やスラッシュを含む単位は Content-Range の構造を壊す。範囲単位を token として検証し、`unsatisfied` の構築境界で不正な単位を拒否する。

## 根拠

- RFC 9110 Section 14.1
  - `range-unit = token`
  - range unit は case-insensitive だが、既存実装は入力の大小文字を保持して比較時だけ無視する。
- RFC 9110 Section 14.4
  - `Content-Range = range-unit SP ( range-resp / unsatisfied-range )`
  - `unsatisfied-range = "*/" complete-length`
- RFC 9110 Section 5.6.2
  - `token = 1*tchar` であり、空白、`/`、CR/LF は含まれない。`*`、`-`、`.` などの tchar は含まれる。
- RFC 9110 Section 5.5
  - field-value に CR/LF を含めてはならない。
- 既存の `ContentRange::parse` は `is_valid_token(unit)` で検証しているが、公開コンストラクタ `ContentRange::unsatisfied` は検証を行っていない。

## 現状

- `src/range.rs` の `ContentRange` のフィールドは非公開であり、公開構築経路は `ContentRange::parse`、`ContentRange::new_bytes`、`ContentRange::unsatisfied` の 3 つだけである。`parse` は unit を検証し、`new_bytes` は unit が `"bytes"` 固定である。未検証の経路は `unsatisfied` だけである。
- `ContentRange::unsatisfied(unit, complete_length)` は `unit.to_string()` をそのまま `ContentRange` に格納する。
- `Display for ContentRange` は `write!(f, "{} */", self.unit)` のように単位を無加工で出力する。
- `ContentRange::parse` と `unsatisfied` は単位の大小文字を保持し、`unit()` と `Display` もそのまま返す。`Range::is_bytes` や `AcceptRanges::accepts_bytes` は大小文字を無視して比較する。
- 次のコードが CR/LF や空白を含む不正なヘッダー値を生成する。

```rust
let cr = ContentRange::unsatisfied("bytes\r\nX-Evil: 1", 10);
assert_eq!(cr.to_string(), "bytes\r\nX-Evil: 1 */10");

let cr = ContentRange::unsatisfied("bytes 0-1/999", 10);
assert_eq!(cr.to_string(), "bytes 0-1/999 */10");
```

- 2 つ目の値は CR/LF を含まないため `Response::header("Content-Range", cr.to_string())` を通過し、不正な Content-Range を送信できる。`Response::header` と `encode()` は CR/LF をフィールド値検証で拒否するため、CR/LF 注入が成立するのは `Display` 結果を直接使う経路である。
- `Response::header` は任意の文字列を受け取るため、`ContentRange` を経由しない生のヘッダー値の Content-Range 意味検証は本 issue の対象外とする。

## 設計方針

- `ContentRange::unsatisfied` の戻り値を `Result<Self, RangeError>` に変更し、`is_valid_token(unit)` を満たさない場合は既存の `RangeError::InvalidUnit` を返す。新しいエラー variant は追加しない。
  - 検証しないまま保持する公開経路は `unsatisfied` だけであり、`ContentRange` のフィールドは非公開で公開バリアントもない。そのため、0160 の `DispositionType::Unknown` のように公開バリアントから直接 `Display` される経路はなく、新しい公開トークン型は導入せず `Result` だけで構築境界を閉じる。
  - `ContentRange::new_bytes` は `"bytes"` 固定でプログラミングエラーを `assert!` で扱う既存方針を維持する。`unsatisfied` は任意の単位文字列を外部から受け取るため、panic ではなく `Result` で拒否する。
  - 既存の `ContentRange::parse`、`new_bytes`、`unit()` のシグネチャと挙動は変更しない。`ContentRange::parse` は従来どおり unit を検証する。
- 範囲単位の検証だけを行い、入力の大小文字は正規化せず保持する。
  - `unsatisfied("bytes", 10)` は `bytes */10`、`unsatisfied("BYTES", 10)` は `BYTES */10` になる。既存の `ContentRange::parse` が入力を保持する挙動と揃える。
  - `items` や `x-custom` などの拡張単位は受理する。`*`、`-`、`.` などの tchar も RFC 9110 Section 5.6.2 に従い受理する。`unsatisfied("*", 10)` は `* */10` を出力し、ABNF 上は range-unit と SP と unsatisfied-range の組み合わせとして妥当である。
  - 拒否するのは CR/LF、空白、`/`、空文字列、その他の非 tchar であり、「構造文字を一切出力しない」という表現は使わない。tchar の記号は範囲単位として有効である。
- `Display for ContentRange` は変更しない。`Display` は Content-Range の構文として `unit` と `unsatisfied-range` の間の SP と `*/` を出力するが、`ContentRange` の unit は検証済みの構築経路からしか設定できないため、unit の部分から CR/LF、空白、`/` が出力される経路はなくなる。
- 公開 API の破壊的変更を許容する。`ContentRange::unsatisfied` の既存呼び出しは `tests/test_range.rs` の 1 箇所と `pbt/tests/prop_range.rs` の 3 箇所の計 4 箇所で、`?` または `expect` で `Result` を処理する形に更新する。`examples`、`tokio-http11`、`src/multipart.rs`、fuzz に呼び出しはない。
  - `Branch` は後方互換のない変更に合わせて `feature/change-content-range-unsatisfied-unit-validation` とする。
  - `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する。`[CHANGE]` には戻り値の変更と `?` / `expect` への移行方法、`[FIX]` には不正な範囲単位によるヘッダー注入修正を記載する。
- `ContentRange::unsatisfied` の doc コメントに `# Errors` を追加し、`RangeError::InvalidUnit` を返す条件と RFC 9110 Section 14.1 / 14.4 の根拠、将来の RFC 改訂で規則が変わる可能性を記載する。
- 0178 の `ContentCoding::Other` は公開バリアントを持つ別構造の問題であり、本 issue では共通トークン型を導入しない。0160 の `DispositionType::Unknown` は公開バリアントの直接 `Display` 経路があったため検証済み型を導入したが、`ContentRange` はフィールド非公開なので `Result` で足りる。

## 変更対象

- `src/range.rs` (`ContentRange::unsatisfied` のシグネチャ、unit 検証、`# Errors` doc、必要なら範囲単位の検証コメント)
- `tests/test_range.rs` (既存 `unsatisfied` 呼び出しの更新、不正単位の拒否、`bytes` / `items` / `x-custom` / 大文字単位の受理、`Response::header` / `encode()` の統合テスト)
- `pbt/tests/prop_range.rs` (`ContentRange::unsatisfied` の 3 呼び出しを `Result` 対応に更新)
- `CHANGES.md` (`## develop` の `[CHANGE]` と `[FIX]`)

## 完了条件

- `ContentRange::unsatisfied` が `Result<Self, RangeError>` を返し、CR/LF、空白、スラッシュ、空文字列、その他の非 tchar を含む範囲単位が `RangeError::InvalidUnit` で拒否される
- `ContentRange::unsatisfied("bytes", 10).expect("...").to_string()` が `bytes */10` になる。`items` と `x-custom` が受理され、`BYTES` のような大文字単位も `unit()` と `Display` で入力どおり保持される
- 有効な `ContentRange::unsatisfied` を `Response::header` に渡して `encode()` すると、`Content-Range: <unit> */<complete_length>` が 1 行だけ出力されるテストがある。CR/LF を含む値の拒否は既存の `Response::header` / `encode()` のフィールド値検証で確認済みであり、本 issue の回帰テストは構築境界と有効値の統合経路で確認する
- `ContentRange::parse`、`ContentRange::new_bytes`、`Range` の既存挙動とテストが維持され、`ContentRange::unsatisfied` の既存 4 呼び出しが `Result` 対応に更新される
- `ContentRange::unsatisfied` の doc に `# Errors` と RFC 9110 Section 14.1 / 14.4 の根拠、将来変更の可能性が記載される
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する

## 関連 issue

- issues/closed/0070-fix-content-range-length-overflow.md
- issues/closed/0160-fix-content-disposition-unknown-type-injection.md
- issues/0178-fix-content-coding-other-token-validation.md
- issues/0167-fix-range-plus-sign.md
