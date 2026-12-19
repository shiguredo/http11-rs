# Range / ContentRange の数値パースが先頭のプラス記号を受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-range-plus-sign
- Polished: {YYYY-MM-DD}

## 目的

`Range::parse` と `ContentRange::parse` は `str::parse::<u64>()` を直接使っているため、ABNF の `1*DIGIT` に反して先頭の `+` を受理する。RFC 9110 の range 構文に厳密に従い、数字だけからなる値のみを受理する。

## 根拠

- RFC 9110 Section 14.1.2 の `int-range` / `suffix-range` は `first-pos` / `last-pos` / `suffix-length` を `1*DIGIT` と定義する。
- RFC 9110 Section 14.4 の `range-resp` も `first-pos` / `last-pos` / `complete-length` を `1*DIGIT` と定義する。
- Rust の `u64::from_str` は `+1` を 1 として受理するため、ABNF 違反の入力を正規化してしまう。

## 現状

- `src/range.rs` の `parse_range_spec` は suffix length、start、end の各値に `parse::<u64>()` を使っている。
- 同じファイルの `ContentRange::parse` は complete-length、start、end に `parse::<u64>()` を使っている。
- 次の入力が受理されることを確認した。

```text
Range: bytes=+1-+5
Content-Range: bytes +1-+5/10
```

出力はそれぞれ `bytes=1-5`、`bytes 1-5/10` になり、先頭の `+` が黙って除去される。

## 設計方針

- 空でなく、すべての文字が ASCII 数字であることを検証してから `u64` へ変換する共通ヘルパーを用意し、`Range` と `ContentRange` の該当箇所すべてに適用する。
- `Content-Length` パースと同様に、`1*DIGIT` を明示的に検証する方針に揃える。
- overflow は従来どおり範囲エラーとして扱う。

## 完了条件

- `Range::parse("bytes=+1-+5")` と `ContentRange::parse("bytes +1-+5/10")` がエラーになる
- `+` を含む suffix length と complete-length も拒否される
- 正常な `bytes=1-5`、`bytes=-5`、`bytes 0-4/10`、`bytes */10` は引き続き受理される
- `Range` と `ContentRange` の単体テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
