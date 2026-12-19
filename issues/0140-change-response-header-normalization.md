# ResponseDecoder の obs-fold と colon 前空白の扱いを RFC に合わせる

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/change-response-header-normalization
- Polished: {YYYY-MM-DD}

## 目的

`ResponseDecoder` は `parse_header_line` を通じて、obs-fold (行頭 SP / HTAB の継続行) と field-name と colon の間の空白を一律に拒否する。
RFC 9112 Section 5.1 はプロキシが response から colon 前の空白を除去して転送することを MUST とし、Section 5.2 はユーザーエージェントが response の obs-fold を SP に置換して解釈することを MUST としている。
クライアント用途とプロキシ用途で response ヘッダーを正規化できるよう、拒否一辺倒の挙動を見直す。

## 根拠

- RFC 9112 Section 5.1
  - "No whitespace is allowed between the field name and colon."
  - "A server MUST reject, with a response status code of 400 (Bad Request), any received request message that contains whitespace between a header field name and a colon. A proxy MUST remove any such whitespace from a response message before forwarding the message downstream."
- RFC 9112 Section 5.2
  - "A proxy or gateway that receives an obs-fold in a response message that is not within a "message/http" container MUST either discard the message and replace it with a 502 (Bad Gateway) response,
    preferably with a representation explaining that unacceptable line folding was received, or replace each received obs-fold with one or more SP octets prior to interpreting the field value or forwarding the message downstream."
  - "A user agent that receives an obs-fold in a response message that is not within a "message/http" container MUST replace each received obs-fold with one or more SP octets prior to interpreting the field value."
- RFC 9112 Section 5.2 の request 側は「拒否または SP 置換」の選択肢があるため、`RequestDecoder` の現状の拒否は妥当である。問題は response 側の MUST を拒否だけで満たしていない点にある。

## 現状

- `src/decoder/body.rs` の `parse_header_line` は、行頭が SP または HTAB の場合に `invalid header line: obs-fold` で拒否する。
- 同じ関数は、`name != name.trim()` または name に SP / HTAB がある場合に `invalid header line: invalid name whitespace` で拒否する。
- `src/decoder/response.rs` の `ResponseDecoder::decode_headers` と trailer 処理はこの関数を使用している。次の応答がエラーになる。

```text
HTTP/1.1 200 OK\r\nX-A: a\r\n b\r\n\r\n
HTTP/1.1 200 OK\r\nX-A : a\r\n\r\n
```

- RFC 9112 Section 5.2 はユーザーエージェントに obs-fold の SP 置換を MUST で求める。現在の実装は、`ResponseDecoder` をユーザーエージェントとして使う場合にこの MUST を満たさない。
- RFC 9112 Section 5.1 はプロキシに response の colon 前空白の除去を MUST で求める。現在の実装は response を拒否するだけで、除去して転送する経路を提供しない。
- README の「Response Splitting 対策」は、header 行の CR/LF と obs-fold を拒否する方針を明記している。この方針はセキュリティ上妥当だが、RFC のロール別 MUST との差分として扱いを決める必要がある。
- 既存の `tests/test_decoder/` に response の obs-fold や colon 前空白を検証するテストはない。

## 設計方針

- まず、`ResponseDecoder` をどのロールで提供するかを明確にする。ユーザーエージェントとプロキシの両方で使うなら、次のいずれかを提供する。
  - response の obs-fold を SP に置換し、colon 前空白を除去する正規化モード (RFC 準拠)
  - 不正な response をエラーにして、プロキシが 502 を返すための厳格モード
- デフォルトをどちらにするかは、既存の利用者とセキュリティ方針への影響を比較して決める。RFC 準拠を優先するなら正規化モードをデフォルトにする。
- obs-fold の置換は、行頭の SP / HTAB の連続を 1 つ以上の SP に置き換え、直前の field-value に連結する。単に継続行を独立したヘッダーとして扱わない。
- colon 前空白の除去は、field-name の末尾の SP / HTAB を除いて colon の前の空白を消す。field-name の内部の不正文字は従来どおり拒否する。
- `RequestDecoder` は request の MUST に従い、obs-fold と colon 前空白を拒否する現在の挙動を維持する。
- trailer の field-line も同じ response 正規化の対象にするか、別途方針を決める。
- `tests/test_decoder/` に response の obs-fold 置換、colon 前空白の除去、strict モードのテストを追加する。

## 完了条件

- RFC のロールに応じた response ヘッダーの正規化または拒否の方針が決まり、実装とテストに反映されている
- response の obs-fold を SP に置換するテストがある
- response の colon 前空白を除去するテスト、またはプロキシが 502 を返すためのエラーになるテストがある
- request の obs-fold / colon 前空白拒否の既存テストが成功する
- README のセキュリティ説明が必要に応じて更新されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` を追記する
