# request-target 形式判定の encoder / decoder 非対称を修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-request-target-form-detection
- Polished: {YYYY-MM-DD}

## 目的

request-target の形式判定がメソッド非依存で、`://` を含まない target では authority-form を absolute-form より先に試す。
このため `urn:isbn:80` のような有効な absolute-URI を encoder が authority-form と誤認して拒否し、decoder は受理する。
また `foo:80` のような有効な absolute-URI を decoder が authority-form と判定し、GET では不正として拒否する。
RFC 9112 Section 3.2.3 は authority-form を CONNECT 専用としているため、メソッドを考慮した判定に統一する。

## 根拠

- RFC 9112 Section 3.2
  - "request-target = origin-form / absolute-form / authority-form / asterisk-form"
- RFC 9112 Section 3.2.2
  - "absolute-form = absolute-URI"
- RFC 9112 Section 3.2.3
  - "The "authority-form" of request-target is only used for CONNECT requests"
  - "authority-form = uri-host ":" port"
- RFC 3986 Section 3.1 の `scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )` と Section 4.3 の `absolute-URI` により、`foo:80` や `urn:isbn:80` は `://` を含まなくても absolute-URI として成立する。
- 現在の decoder と encoder が同じ `urn:isbn:80` を異なる形式として扱うことは、送信側と受信側の相互運用性を破っている。

## 現状

- `src/decoder/body.rs` の `parse_request_target_form` は、`target.contains("://")` でなければ `validate_authority_form(target).is_ok()` を先に試し、そのあとで `detect_scheme` による absolute-form を試す。
- `src/encoder.rs` の `detect_request_target_form` は `looks_like_authority_form` を `detect_scheme` より先に評価する。`looks_like_authority_form` は port が数値で u16 に収まることだけを見て、ホストの妥当性を確認しない。
- 次の encoder のコードは `InvalidRequestTargetForm` になる。

```rust
let req = Request::new(Method::GET, "urn:isbn:80")?
    .header("Host", "")?;
encode_request(&req)?;
```

一方、decoder は次を成功させる。

```text
GET urn:isbn:80 HTTP/1.1\r\nHost: \r\n\r\n
```

- `GET foo:80 HTTP/1.1\r\nHost: \r\n\r\n` は decoder が `foo:80` を authority-form と判定し、GET では authority-form が許可されないため拒否する。`foo:80` は scheme `foo`、path `80` の有効な absolute-URI である。
- 既存の encoder テストは `urn:isbn:0451450523` を使っており、port が u16 を超えるため偶然 authority-form と判定されない。`urn:isbn:80` のテストはない。
- `pbt/tests/prop_decoder/request_target.rs` の `prop_urn_absolute_form_succeeds` は decoder 側の `urn:` 受理を検証しているが、encoder 側の同じ入力は検証していない。

## 設計方針

- request-target の形式判定にメソッドを渡す。CONNECT では authority-form を優先し、CONNECT 以外では authority-form を候補にしない。
- CONNECT 以外で `://` を含まない target が `scheme ":"` で始まる場合は absolute-form として検証する。`foo:80` は absolute-URI として受理する。
- 認証情報を除き、request-target の形式判定と URI 検証を encoder / decoder で共通化する。
- `OPTIONS *` と origin-form の優先順位は既存の挙動を維持する。
- authority-form の host 検証は existing の `Host::parse` を使う。`looks_like_authority_form` だけで判定しない。
- `tests/test_encoder/main.rs`、`tests/test_decoder/head.rs`、`pbt/tests/prop_decoder/request_target.rs` に `urn:isbn:80` と `foo:80` の encoder / decoder の両方向のテストを追加する。

## 完了条件

- encoder が `GET urn:isbn:80` と `GET foo:80` を absolute-form としてエンコードできる
- decoder が `GET urn:isbn:80` と `GET foo:80` を受理する
- `CONNECT example.com:443` は authority-form として受理される
- `CONNECT foo:80` のような authority-form と absolute-form の境界がメソッドに応じて正しく判定される
- encoder と decoder の受理範囲が一致するテストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
