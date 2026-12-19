# reverse proxy の Expect 判定が単純一致で複数値を扱えないのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-reverse-proxy-expect-list
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` の `has_expect_100_continue` は Expect ヘッダーの値を `100-continue` と完全一致で比較している。
RFC 9110 Section 10.1.1 の Expect はカンマ区切りの expectation リストであり、`Expect: 100-continue, foo` のような値を扱えない。
リストの途中に 100-continue があると reverse proxy が 100 Continue を送らず、クライアントは 100 を待ってボディを送らないため、相互に待ち続ける。
ライブラリの `Expect` パーサーを使って判定する。

## 根拠

- RFC 9110 Section 10.1.1
  - `Expect = #expectation`
  - "The Expect field value is case-insensitive."
  - "The only expectation defined by this specification is "100-continue" (with no defined parameters)."
  - "A server that receives an Expect field value containing a member other than 100-continue MAY respond with a 417 (Expectation Failed) status code"
  - "Upon receiving an HTTP/1.1 (or later) request that has a method, target URI, and complete header section that contains a 100-continue expectation and an indication that request content will follow,
    an origin server MUST send either an immediate final response or an immediate 100 (Continue) response."
- RFC 9112 Section 7.4 の list 構文と同様に、Expect は複数メンバーをカンマで区切る。

## 現状

- `tokio-http11/src/proxy.rs` の `has_expect_100_continue` は、`headers.iter().any(|(name, value)| name == "Expect" && value.eq_ignore_ascii_case("100-continue"))` で判定している。
- `Expect: 100-continue, foo`、`Expect: foo, 100-continue`、`Expect:` の後に空白を複数入れた `100-continue` のような値は検出されない。
- `handle_client` は検出されなかった場合、`Expect` ヘッダーを upstream に転送し、下流のボディを読み取るループへ進む。クライアントが 100 Continue を待ってボディを送らないと、reverse proxy はボディを待ち続ける。
- `src/expect.rs` の `Expect::parse` と `Expect::has_100_continue` は、既に複数 expectation と大文字小文字を扱える。
- `tokio-http11/tests/proxy.rs` の結合テストに Expect のリストを送るケースはない。

## 設計方針

- `has_expect_100_continue` をライブラリの `Expect::parse` を使う形に置き換える。複数の Expect ヘッダー行がある場合は、すべてを解析して 100-continue を検出する。
- 100-continue を含む場合は、ボディを読む前に 100 Continue を返す。proxy が 100 Continue を生成した場合、upstream へ Expect を転送しない既存の処理を維持する。
- 100-continue 以外の expectation を含む場合、417 Expectation Failed を返すか、upstream に転送して upstream の判断に委ねるかを決める。RFC 9110 Section 10.1.1 の MAY を踏まえ、方針をテストで固定する。
- HTTP/1.0 リクエストの Expect を無視する要件は [0154-fix-reverse-proxy-http10-response.md](0154-fix-reverse-proxy-http10-response.md) で扱う。
- 結合テストで、`Expect: 100-continue, foo` と `Expect: foo, 100-continue` を送ったクライアントが 100 Continue を受け取るか、417 を受け取ることを検証する。

## 完了条件

- `Expect: 100-continue, foo` と `Expect: foo, 100-continue` が 100-continue を含むと判定される
- 100-continue があるリクエストでクライアントが 100 Continue を受け取る、または 417 を受け取る
- proxy が生成した 100 Continue を upstream へ転送しない既存の挙動が壊れない
- HTTP/1.0 リクエストの Expect を無視する扱いと整合する
- 結合テストで複数値の Expect を検証する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
