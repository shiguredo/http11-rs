# Cache-Control が引用符内のカンマを分割してしまうのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-cache-control-quoted-comma
- Polished: {YYYY-MM-DD}

## 目的

`CacheControl::parse` は入力全体を単純な `split(',')` で分割しているため、quoted-string の値に含まれるカンマをディレクティブの区切りとして扱う。`private="a,b", no-store` のような正しい Cache-Control を受理できず、引用符で囲まれたフィールド名リストを扱うキャッシュ制御を壊す。引用符を考慮したリスト分割に修正する。

## 根拠

- RFC 9111 Section 5.2 の `Cache-Control = #cache-directive` はカンマ区切りのリストである。
- RFC 9111 Section 5.2.2 の `private` / `no-cache` の修飾形式や `max-age` の値には quoted-string が使われ、quoted-string 内のカンマは区切りにならない。
- RFC 9110 Section 5.6.4 の quoted-string は DQUOTE で囲まれた任意の qdtext / quoted-pair を含み、カンマもそのまま含められる。

## 現状

- `src/cache.rs` の `CacheControl::parse` は `for directive in input.split(',')` で分割している。
- 引用符の状態を追跡しないため、`private="a,b"` が `private="a` と `b"` の 2 ディレクティブに分断される。
- 次の入力が `Err(InvalidFormat)` になることを確認した。

```text
private="a,b", no-store
```

2 つ目の `b"` が片側だけの引用符として解釈されるためである。`no-cache="Set-Cookie, X-Foo"` でも同様に失敗する。

## 設計方針

- `crate::validate::split_with_quotes(input, ',')` を使って、引用符内のカンマで分割しないようにする。
- 各ディレクティブ内の quoted-string と quoted-pair の検証は既存の厳格な挙動を維持する。
- 空のリスト要素は RFC 9110 Section 5.6.1.2 に従い引き続き無視する。
- 引用符が閉じられていない入力や partial quote はエラーのまま維持する。

## 完了条件

- `CacheControl::parse("private=\"a,b\", no-store")` が成功する
- `CacheControl::parse("no-cache=\"Set-Cookie, X-Foo\"")` が成功する
- `CacheControl::parse("max-age=\"3600\"")` は従来どおり成功する
- 閉じられていない引用符を含む入力はエラーになる
- 引用符内カンマの回帰テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
