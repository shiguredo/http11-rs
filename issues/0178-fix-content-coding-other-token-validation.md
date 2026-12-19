# ContentCoding::Other の未検証トークンが as_str から出力されるのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-content-coding-other-token-validation
- Polished: {YYYY-MM-DD}

## 目的

`ContentCoding::Other(String)` は公開 enum バリアントであり、`ContentCoding::parse` を経由せずに任意の文字列を保持できる。`ContentCoding::as_str` はその文字列をそのまま返すため、CR/LF や構造文字を含む未検証トークンがヘッダー値として利用される経路を許す。拡張コーディング名も安全なトークンに限定する。

## 根拠

- RFC 9110 Section 8.4.1 の content-coding は token である。
- RFC 9110 Section 5.5 の field-value に CR/LF を含めてはならない。
- 既存の `ContentCoding::parse` は `is_valid_token` を検証しているが、公開バリアントを直接構築すると検証を迂回できる。

## 現状

- `src/content_encoding.rs` の `ContentCoding` は `Other(String)` バリアントを持ち、`as_str` は `ContentCoding::Other(value) => value.as_str()` を返す。
- `ContentEncoding::parse` 経由では `parse_coding` が `is_valid_token` を呼ぶが、`ContentEncoding` に任意の `Vec<ContentCoding>` を渡す公開コンストラクタはなく、利用者が `ContentCoding::Other` を直接構築できる。
- 次のコードで CR/LF を含む値が `as_str` から返る。

```rust
let coding = ContentCoding::Other("gzip\r\nX-Evil: 1".into());
assert_eq!(coding.as_str(), "gzip\r\nX-Evil: 1");
```

## 設計方針

- `ContentCoding::Other` にトークン以外の文字列を入れられないよう、検証済みトークン型を導入するか、検証付きコンストラクタ経由に統一する。既存の公開 API の破壊的変更は許容する。
- `as_str` は常に有効なトークンだけを返すことを型または検証で保証する。
- `ContentEncoding::parse` の既存の正規化 (小文字化) と有効な拡張コーディングの受理挙動は維持する。

## 完了条件

- `ContentCoding::Other("gzip\r\nX-Evil: 1".into())` のような値が拒否される、または安全化される
- CR/LF、空白、セミコロンを含む未知コーディングを `ContentCoding::as_str` や `ContentEncoding::Display` 経由でヘッダーに出力できない
- 有効な拡張コーディング (`x-custom`) は従来どおり受理される
- `ContentEncoding::parse` の既存テストが成功する
- 未検証トークンの回帰テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
