# ContentDisposition の Unknown disposition-type によるヘッダー注入を修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-content-disposition-unknown-type-injection
- Polished: {YYYY-MM-DD}

## 目的

`DispositionType::Unknown(String)` は公開 enum バリアントであり、任意の文字列を保持できる。`ContentDisposition::new` を経由するとトークン検証がないまま `Display` で出力されるため、CR/LF によるヘッダー注入やセミコロンによるパラメータ注入が成立する。公開コンストラクタと `Display` の両方で安全なトークンだけを扱えるようにする。

## 根拠

- RFC 6266 Section 4.1 の disposition-type は token であり、拡張タイプも token でなければならない。
- RFC 9110 Section 5.5 の field-value に CR/LF を含めてはならない。
- 既存の `ContentDisposition::parse` は `DispositionType::from_str` で `is_valid_token` を検証しているが、公開される `DispositionType::Unknown` と `ContentDisposition::new` はその検証を迂回できる。

## 現状

- `src/content_disposition.rs` の `DispositionType::Unknown(String)` は任意の文字列を保持でき、`Display for DispositionType` は `Unknown(s)` をそのまま出力する。
- `ContentDisposition::new(disposition_type)` は `DispositionType` を検証せずに保持し、`Display for ContentDisposition` がそのまま出力する。
- 次のコードが改行を含むヘッダー値を生成する。

```rust
let cd = ContentDisposition::new(DispositionType::Unknown("x\r\nX-Evil: 1".into()));
assert_eq!(cd.to_string(), "x\r\nX-Evil: 1");
```

- CR/LF を含まない場合でも、`DispositionType::Unknown("attachment; filename=\"evil\"")` は `Response::header` のフィールド値検証を通過し、追加パラメータを注入できる。

## 設計方針

- `DispositionType::Unknown` にトークン以外の文字列を入れられないよう、検証済みトークン型を導入するか、`ContentDisposition::new` を `Result` にしてトークン検証を行う。
- `Display for DispositionType` と `Display for ContentDisposition` は、どの経路で構築された場合でも CR/LF、空白、`;`、`=` などの構造文字を出力しないことを保証する。
- 既存の `ContentDisposition::parse` と `DispositionType` の有効な拡張トークン互換性は維持する。

## 完了条件

- `ContentDisposition::new(DispositionType::Unknown("x\r\nX-Evil: 1".into()))` の `Display` に改行が含まれない、または構築時にエラーになる
- 空白やセミコロンを含む Unknown 値で追加パラメータを注入できない
- 有効な拡張 disposition-type (`x-custom`) は従来どおり利用できる
- `Response::header` と `encode()` を経由したヘッダー注入の回帰テストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
