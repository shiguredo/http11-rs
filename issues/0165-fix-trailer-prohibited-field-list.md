# trailer 禁止フィールド一覧の不足を修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-trailer-prohibited-field-list
- Polished: {YYYY-MM-DD}

## 目的

`is_prohibited_trailer_field` は RFC 9110 Section 6.5.1 のカテゴリごとの代表的なフィールドだけを列挙しており、`Cookie`、`Max-Forwards`、`Location`、`Retry-After`、`Content-Language`、`Content-Location`、`Content-Disposition` などが抜けている。アプリケーションが trailer をヘッダーへマージすると、これらのフィールドが trailer 経由で上書き・注入される。禁止フィールドの判定を拡充するか、RFC の定義に基づく許可リスト方式へ切り替える。

## 根拠

- RFC 9110 Section 6.5.1
  - "A sender MUST NOT generate a trailer field unless the sender knows the corresponding header field name's definition permits the field to be sent in trailers."
  - フィールド定義で trailer が明示的に許可されていない場合、既定で trailer には置けない。
- RFC 9110 Section 6.5.2 は、受信者が trailer を header section にマージする場合、対応するフィールド定義が安全なマージ方法を明示的に許可している必要があるとする。
- RFC 9110 Section 11.6.3 / 11.7.2 は `Authentication-Info` / `Proxy-Authentication-Info` を trailer に置けると明示しているため、禁止リストに含めてはならない。

## 現状

- `src/trailer.rs` の `is_prohibited_trailer_field` は framing / routing / request modifiers / authentication / response controls / content format / connection management の一部だけを判定する。
- `src/decoder/body.rs` の `process_trailers` はこの関数で禁止フィールドを拒否しているが、`Cookie` など一覧にないフィールドは申告されていれば受理される。
- 次の chunked リクエストで `Cookie: a=b` が trailer として受理され、`trailers` に含まれることを確認した。

```text
POST / HTTP/1.1\r\n
Host: example.com\r\n
Transfer-Encoding: chunked\r\n
Trailer: Cookie\r\n
\r\n
0\r\n
Cookie: a=b\r\n
\r\n
```

## 設計方針

- RFC 9110 Section 6.5.1 の「明示的に許可されていないフィールドは trailer に置けない」という既定方針に合わせ、既知の HTTP フィールドについて禁止判定を拡充する。
- 可能であれば、trailer 利用が明示されているフィールド (`ETag`、`Accept-Ranges`、`Authentication-Info`、`Proxy-Authentication-Info` など) を許可するリスト方式に設計し直す。
- `Cookie`、`Max-Forwards`、`Location`、`Retry-After`、`Content-Language`、`Content-Location`、`Content-Disposition` など、アプリケーションの処理に影響するフィールドを少なくとも追加する。
- [0139-change-trailer-undeclared-handling.md](0139-change-trailer-undeclared-handling.md) で未申告 trailer の扱いを変更する場合も、この禁止判定は維持する。

## 完了条件

- `Cookie`、`Max-Forwards`、`Location`、`Retry-After`、`Content-Language`、`Content-Location`、`Content-Disposition` を trailer に置くと拒否される
- `Authentication-Info` / `Proxy-Authentication-Info` / `ETag` / `Accept-Ranges` など trailer 許可が明示されたフィールドは拒否されない
- `Trailer: Cookie` と `Cookie: a=b` の回帰テストが追加されている
- 既存の trailer テストと PBT が成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
