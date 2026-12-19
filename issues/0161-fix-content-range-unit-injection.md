# ContentRange::unsatisfied の範囲単位検証不足によるヘッダー注入を修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-content-range-unit-injection
- Polished: {YYYY-MM-DD}

## 目的

`ContentRange::unsatisfied` は範囲単位を検証せずに保持し、`Display for ContentRange` がそのまま出力する。CR/LF を含む単位によるヘッダー注入や、空白・スラッシュを含む単位による Content-Range 構造の破壊が成立するため、範囲単位をトークンとして検証する。

## 根拠

- RFC 9110 Section 14.1 の range-unit は token である。
- RFC 9110 Section 14.4 の unsatisfied-range は `"*/" complete-length` であり、先頭の range-unit と空白で区切る。
- `ContentRange::parse` は `is_valid_token(unit)` で検証しているが、公開コンストラクタ `ContentRange::unsatisfied` は検証を行っていない。

## 現状

- `src/range.rs` の `ContentRange::unsatisfied(unit, complete_length)` は `unit.to_string()` をそのまま `ContentRange` に格納する。
- `Display for ContentRange` は `write!(f, "{} */", self.unit)` のように単位を無加工で出力する。
- 次のコードが CR/LF や空白を含む不正なヘッダー値を生成する。

```rust
let cr = ContentRange::unsatisfied("bytes\r\nX-Evil: 1", 10);
assert_eq!(cr.to_string(), "bytes\r\nX-Evil: 1 */10");

let cr = ContentRange::unsatisfied("bytes 0-1/999", 10);
assert_eq!(cr.to_string(), "bytes 0-1/999 */10");
```

- 2 つ目の値は CR/LF を含まないため `Response::header("Content-Range", cr.to_string())` を通過し、不正な Content-Range を送信できる。

## 設計方針

- `ContentRange::unsatisfied` で `is_valid_token(unit)` による検証を行い、不正な単位を拒否する。既存 API の破壊的変更を許容し、`Result` を返すか、検証済みの単位型を受け取る形にする。
- あるいは単位を検証済みの型として保持し、`Display` から構造文字が出力されないことを型で保証する。
- 有効な範囲単位 (`bytes`、`items`、`x-custom` など) の既存挙動は維持する。

## 完了条件

- CR/LF、空白、スラッシュ、空文字列を含む範囲単位が拒否される、または安全化される
- `ContentRange::unsatisfied("bytes", 10).to_string()` が `bytes */10` になる
- `Response::header` と `encode()` を経由した不正な Content-Range の回帰テストがある
- 有効な範囲単位の既存テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
