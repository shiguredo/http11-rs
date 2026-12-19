# 非 http absolute-form の authority を構造検証する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-absolute-form-authority-validation
- Polished: {YYYY-MM-DD}

## 目的

`validate_absolute_form` は http / https の absolute-form だけ `Host::parse` で authority の host と port を厳密に検証し、その他の scheme は文字種の検証しかしない。
このため `foo://host:abc/path` や `rtsp://host:abc/path` のような不正な port を decoder が受理し、encoder の `Uri::parse` は拒否する。
RFC 9112 Section 3.2.2 と RFC 3986 の authority 構文に従い、scheme によらず host / port / IP-literal を構造検証する。

## 根拠

- RFC 9112 Section 3.2.2
  - "absolute-form = absolute-URI"
- RFC 3986 Section 3.2
  - `authority = [ userinfo "@" ] host [ ":" port ]`
  - `host = IP-literal / IPv4address / reg-name`
  - `port = *DIGIT`
- RFC 3986 Section 3.2.2 の `IP-literal = "[" ( IPv6address / IPvFuture ) "]"` は、`foo://[abc]/path` のような不正な IP-literal を拒否する。
- 現在の decoder は `validate_absolute_form` の http / https 分岐だけで `Host::parse` を呼び、それ以外の scheme は `validate_authority_chars` の文字種検証だけを行っている。

## 現状

- `src/decoder/body.rs` の `validate_absolute_form` は、scheme が `http` または `https` のときだけ `Host::parse(authority)` を呼ぶ。
- それ以外の scheme では `validate_absolute_uri_parts` 内の `validate_authority_chars` が呼ばれ、英数字、`%`、予約文字、`:`、`@`、`[`、`]` の文字種だけを検証する。port が数字であること、port が u16 に収まること、IP-literal が妥当であることは検証しない。
- 次の入力が成功する。

```text
GET foo://host:abc/path HTTP/1.1\r\nHost: host\r\n\r\n
GET rtsp://host:abc/path HTTP/1.1\r\nHost: host\r\n\r\n
GET foo://[abc]/path HTTP/1.1\r\nHost: host\r\n\r\n
```

同じ target を encoder に渡すと、`src/encoder.rs` の `validate_request_target_form` が `Uri::parse` を呼ぶため拒否される。decoder と encoder の受理範囲が一致していない。

- `tests/test_decoder/head.rs` の HTTP の不正 port テストは http の target だけを対象にしており、非 http scheme の authority テストはない。

## 設計方針

- `validate_absolute_form` で scheme によらず、authority から userinfo を除いた host と port を `Host::parse` などの共通の authority 検証で確認する。
- userinfo の扱いは scheme ごとに異なる。http / https では RFC 9110 Section 4.2.4 に従い userinfo を拒否する現在の挙動を維持する。それ以外の scheme では userinfo を許可しつつ、host と port の構造検証を行う。
- `validate_authority_chars` の文字種検証は残すが、それだけに頼らない。
- `src/uri.rs` の `Uri::parse` と decoder の検証範囲を可能な限り共通化し、encoder / decoder の受理範囲を一致させる。
- `tests/test_decoder/head.rs` と `tests/test_encoder/main.rs` に、非 http scheme の不正 port、空 port、不正 IP-literal、正常な IPv6 literal のテストを追加する。

## 完了条件

- decoder が `foo://host:abc/path`、`rtsp://host:abc/path`、`foo://[abc]/path` を拒否する
- http / https の既存の authority 検証と userinfo 拒否が成功する
- 正常な IPv6 literal と IPvFuture の absolute-form が受理される
- encoder と decoder の非 http scheme の受理範囲が一致するテストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
