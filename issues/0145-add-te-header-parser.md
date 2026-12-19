# TE ヘッダーのパーサーと Connection: TE 検証を追加する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/add-te-header-parser
- Polished: {YYYY-MM-DD}

## 目的

`TE` ヘッダー (RFC 9110 Section 10.1.4) のパーサーが存在せず、`TE: chunked` のようなクライアントが送ってはいけない値や、`TE: trailers` の受け入れ判断をライブラリが支援できない。また、TE を送信する場合は Connection ヘッダーに `TE` コネクションオプションを含めることが MUST とされているが、エンコーダーはこれを検証しない。`Expect` / `Trailer` と同じく、TE の構文解析と送信側の検証を追加する。

## 根拠

- RFC 9110 Section 10.1.4
  - "The TE header field describes capabilities of the client with regard to transfer codings and trailer sections."
  - `TE = #t-codings`
  - `t-codings = "trailers" / ( transfer-coding [ weight ] )`
  - `transfer-coding = token *( OWS ";" OWS transfer-parameter )`
  - "A sender of TE MUST also send a "TE" connection option within the Connection header field (Section 7.6.1) to inform intermediaries not to forward this field."
- RFC 9112 Section 7.4
  - "The TE field (Section 10.1.4 of [HTTP]) is used in HTTP/1.1 to indicate what transfer codings, besides chunked, the client is willing to accept in the response and whether the client is willing to preserve trailer fields in a chunked transfer coding."
  - "A client MUST NOT send the chunked transfer coding name in TE; chunked is always acceptable for HTTP/1.1 recipients."
  - "The keyword "trailers" indicates that the sender will not discard trailer fields"
  - "Since the TE header field only applies to the immediate connection, a sender of TE MUST also send a "TE" connection option within the Connection header field"
- RFC 9110 Section 12.4.2 の q 値の構文に従う weight を解析する必要がある。

## 現状

- `src/lib.rs` の公開モジュールに `te` 相当がなく、`Expect` や `Trailer` のような専用パーサーが存在しない。`TE` は任意のヘッダーとして `Request` / `Response` に追加できる。
- `src/encoder.rs` の `encode_request` / `encode_request_headers` は `TE` ヘッダーの値や `Connection: TE` の有無を検証しない。次のコードが成功する。

```rust
let req = Request::new(Method::GET, "/")?
    .header("Host", "example.com")?
    .header("TE", "chunked")?;
encode_request(&req)?;
```

`TE: chunked` は RFC 9112 Section 7.4 でクライアントが送ってはいけない値であり、`Connection: TE` も付いていない。

- `TE: trailers, deflate;q=0.5` をパースする API がないため、trailer を受け入れるかどうかや転送コーディングの優先度を利用側が独自実装する必要がある。
- `tests/` に TE ヘッダーの専用テストはない。

## 設計方針

- `te` モジュール (または既存のヘッダーモジュールと同じ配置) に `Te` / `TeMember` などの型を追加し、`trailers` と transfer-coding + weight + parameters を解析する。
- weight は既存の `accept` モジュールの `QValue` 相当の検証と揃える。q 値の範囲 (0 から 1) と構文を検証する。
- `trailers` は特別なキーワードとして扱い、ほかの transfer-coding と区別できるようにする。
- エンコーダで `TE` ヘッダーが存在する場合、Connection ヘッダーのトークン列に `te` が含まれることを検証する。Connection は複数行をカンマ区切りで解析する。
- クライアント用途で `TE: chunked` を拒否する。`chunked` を TE に含めることが許されない理由は RFC 9112 Section 7.4 にある。
- 受信側では TE ヘッダーを解釈する API を提供するが、実際に転送コーディングのネゴシエーションを行うのはアプリケーションの責務とする。

## 完了条件

- `TE: trailers, deflate;q=0.5` をパースできる
- `TE: chunked` をクライアントの送信側で拒否する
- `TE` があり `Connection: TE` がないリクエストのエンコードがエラーになる
- `Connection: TE` のトークンが大文字小文字を区別せず、複数行でも検証される
- 空の TE 値、不正な weight、不正な transfer-parameter のテストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[ADD]` を追記する
