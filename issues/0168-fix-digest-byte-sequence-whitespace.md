# Content-Digest の Byte Sequence 内の空白を受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-digest-byte-sequence-whitespace
- Polished: {YYYY-MM-DD}

## 目的

`parse_byte_sequence` は共通の `base64::decode` を呼び出しており、この関数は Basic / Digest 認証の互換性のために SP / HTAB / CR / LF を無視する。そのため Structured Fields の Byte Sequence 内に空白を含む不正な Content-Digest を受理する。Content-Digest では Byte Sequence の `:` 間に空白を許さないよう検証する。

## 根拠

- RFC 9530 の Content-Digest は RFC 9651 の Dictionary および Byte Sequence 構文を使う。
- RFC 9651 の Byte Sequence は `:` と `:` の間に base64 文字だけを置く。base64 内の空白は Structured Fields のトークン区切りとして扱われ、Byte Sequence の一部にはならない。
- `src/base64.rs` の `decode` は認証用途の空白許容を意図しており、その挙動自体は変更しない。

## 現状

- `src/digest_fields.rs` の `parse_byte_sequence` は `:` で囲まれた `encoded` を `base64::decode(encoded)` に渡している。
- `base64::decode` は空白文字を除去してからデコードする。
- そのため次の入力が成功し、値が `abc` として解釈されることを確認した。

```text
sha-256=:YW Jj:
```

## 設計方針

- `parse_byte_sequence` で `encoded` に空白や base64 アルファベット外の文字が含まれていないことを検証してから `base64::decode` に渡す。あるいは Digest 用の空白を許さないデコード経路を用意する。
- 標準アルファベット、`+`、`/`、末尾パディング `=` の既存 strict 検証は維持する。
- Basic 認証や Digest 認証の資格情報パースには影響を与えない。

## 完了条件

- `ContentDigest::parse("sha-256=:YW Jj:")` がエラーになる
- `ContentDigest::parse("sha-256=:YWJj:")` は成功し、値が `abc` になる
- タブ、改行、先頭・末尾空白を含む Byte Sequence も拒否される
- 既存の Digest および認証テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
