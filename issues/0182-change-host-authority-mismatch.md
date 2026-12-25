# absolute-form と CONNECT で Host と request-target の authority が不一致の場合の扱いを決める

- Created: 2026-12-26
- Completed: {YYYY-MM-DD}
- Branch: feature/change-host-authority-mismatch
- Polished: {YYYY-MM-DD}

## 目的

`RequestDecoder` は absolute-form と authority-form のリクエストで、Host ヘッダーが request-target の authority と一致しなくても受理する。一方でエンコーダーは同じリクエストのエンコードを拒否する。デコーダーとエンコーダーの受理範囲が揃っておらず、Host をルーティングやキャッシュキーに使う利用者が RFC 9112 Section 3.2.2 の「Host を無視して request-target の authority を使う」規定を踏み外す footgun になっている。不一致時のデコーダーの振る舞いを決め、実装・ドキュメント・テストを揃える。

## 根拠

- RFC 9112 Section 3.2: "If the target URI includes an authority component, then a client MUST send a field value for Host that is identical to that authority component, excluding any userinfo subcomponent and its '@' delimiter."
- RFC 9112 Section 3.2: "A server MUST respond with a 400 (Bad Request) status code to any HTTP/1.1 request message that lacks a Host header field and to any request message that contains more than one Host header field line or a Host header field with an invalid field value."
- RFC 9112 Section 3.2.2: "When a proxy receives a request with an absolute-form of request-target, the proxy MUST ignore the received Host header field (if any) and instead replace it with the host information of the request-target."
- RFC 9112 Section 3.2.2: "When an origin server receives a request with an absolute-form of request-target, the origin server MUST ignore the received Host header field (if any) and instead use the host information of the request-target."
- RFC 9112 Section 3.2.3: CONNECT の authority-form と、`CONNECT www.example.com:80 HTTP/1.1` に `Host: www.example.com` を付ける例。
- RFC 9112 Section 3.3: absolute-form では target URI は request-target であり、Host から再構成しない。

## 現状

- `src/decoder/request.rs` の `RequestDecoder::decode_headers` は Host の欠落 (HTTP/1.1)・重複・`Host::parse` による構文検証だけを行い、request-target の authority との一致を検証しない。
- `src/encoder.rs` の `validate_host_header` は absolute-form の Host を authority (userinfo を除く) と比較し、不一致や authority がないのに Host が非空の場合に `HostAuthorityMismatch` / `NonEmptyHostWithoutAuthority` を返す。CONNECT では host 部分と、Host に port がある場合は port も比較する。
- 次の入力はデコーダーで成功し、同じ内容を `Request` に再構築してエンコーダーで拒否される。

```text
GET http://example.com/ HTTP/1.1\r\nHost: evil.example\r\n\r\n
GET http://example.com/ HTTP/1.1\r\nHost:\r\n\r\n
CONNECT example.com:443 HTTP/1.1\r\nHost: evil.example:443\r\n\r\n
GET urn:isbn:abc HTTP/1.1\r\nHost: example.com\r\n\r\n
```

- HTTP/1.0 の Host 省略や、CONNECT で Host が port を省略する形式 (`CONNECT www.example.com:80` に `Host: www.example.com`) は RFC 9112 の例に沿うため、妥当な入力として扱う必要がある。
- `tests/test_decoder/head.rs` の `test_request_http_with_double_slash_ok` は absolute-form と一致する Host の成功を確認している。不一致を確認するテストはない。

## 設計方針

RFC 9112 Section 3.2.2 に従い、absolute-form の受信者は Host を無視して request-target の authority を使うことを前提に、次の候補を比較して方針を決める。

- 案 A: デコーダーが absolute-form と CONNECT の Host 不一致を `Error::InvalidData` として拒否する。エンコーダーと受理範囲が一致し、Host confusion を防げる。ただし RFC 9112 Section 3.2.2 の「Host を無視して target authority を使う」MUST との整合を説明する必要がある。
- 案 B: デコーダーが absolute-form と CONNECT の Host を target authority で正規化し、`RequestHead::headers` に反映する。proxy の MUST に沿うが、受信した raw ヘッダーを改変する設計変更になる。
- 案 C: raw ヘッダーは保持し、`RequestHead` に接続先を判断するための effective authority を返す API を追加し、Host を参照しないことをドキュメントで明示する。デコーダーとエンコーダーの非対称は残る。

案を決めたら、デコーダーの実装、リクエストのドキュメント、エンコーダーとの受理範囲の説明、回帰テストを更新する。CONNECT で Host の port が省略されるケースや HTTP/1.0 の Host 省略を壊さない。

## 完了条件

- Host と request-target の authority の不一致時のデコーダーの振る舞いが決まり、実装または API / ドキュメントに反映されている
- 上記 4 パターンの回帰テストが追加され、採用した方針どおりの結果になる
- CONNECT で Host の port が省略されたケース、HTTP/1.0 の Host 省略、一致する Host の既存テストが成功する
- デコーダーとエンコーダーの受理範囲の差が、方針として説明されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に方針に応じた `[CHANGE]` または `[FIX]` を追記する
