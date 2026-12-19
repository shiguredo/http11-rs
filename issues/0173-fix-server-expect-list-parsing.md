# tokio-http11 server の Expect 解析が末尾カンマで 417 を返すのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-server-expect-list-parsing
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/server.rs` の `expect_action` は `Expect` ヘッダーを単純なカンマ分割で処理し、空のリスト要素を `ExpectAction::Unsupported` として扱う。そのため `Expect: 100-continue,` のような空要素を含む正当なリストに 417 Expectation Failed を返す。RFC 9110 Section 5.6.1.2 に従い空要素を無視する。

## 根拠

- RFC 9110 Section 10.1.1: `Expect = #expectation`。`#` ルールはカンマ区切りのリストであり、空要素を許容する。
- RFC 9110 Section 5.6.1.2: 受信者は妥当な数の空リスト要素を解析して無視しなければならない (MUST)。
- `src/expect.rs` の `Expect::parse` は既に空要素を無視し、複数 expectation と大文字小文字を扱える。

## 現状

- `tokio-http11/src/server.rs` の `expect_action` は各 `Expect` ヘッダー値を `value.split(',')` で分割し、`trim_ows` した結果が空なら `ExpectAction::Unsupported` を返す。
- 次のリクエストに対して server が 417 を返すことを確認した。

```text
POST / HTTP/1.1\r\n
Host: localhost\r\n
Expect: 100-continue,\r\n
Content-Length: 0\r\n
Connection: close\r\n
\r\n
```

応答は `HTTP/1.1 417 Expectation Failed` になる。

## 設計方針

- `expect_action` の手書き分割をやめ、`shiguredo_http11::expect::Expect::parse` を使って各 `Expect` ヘッダー値を解析する。空要素と空フィールド値は無視される。
- 複数の `Expect` ヘッダー行はすべて解析して統合し、`100-continue` が含まれるかを判定する。
- `100-continue` 以外の expectation を含む場合の 417 応答方針と、HTTP/1.0 で Expect を無視する既存方針は維持する。
- 構文エラーや不正な値の扱いも既存方針と整合させる。

## 完了条件

- `Expect: 100-continue,`、`Expect: , 100-continue`、`Expect: 100-continue, ,` が 100-continue として扱われる
- 空の `Expect:` ヘッダーで 417 を返さない
- `Expect: 100-continue, foo` は既存方針どおり処理される
- 不正な値と HTTP/1.0 の既存テストが成功する
- 空要素を含む Expect の結合テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
