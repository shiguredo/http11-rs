# Trailer の未申告フィールド拒否を RFC に合わせる

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/change-trailer-undeclared-handling
- Polished: {YYYY-MM-DD}

## 目的

現在のデコーダーは `Trailer:` ヘッダーで名前が事前申告されていない trailer フィールドを受信すると、メッセージ全体をエラーにする。RFC 9110 Section 6.6.2 は `Trailer` ヘッダーの生成を SHOULD と定めており、`Trailer` ヘッダーがないこと自体は違反ではない。また RFC 9112 Section 7.1.2 は、受信者が trailer フィールドを選択的に保持または破棄できるとしている。受信側の要件に合わせ、未申告の trailer をメッセージエラーにしない扱いへ変更する。

## 根拠

- RFC 9112 Section 7.1.2
  - "A recipient that removes the chunked coding from a message MAY selectively retain or discard the received trailer fields."
  - "A recipient that retains a received trailer field MUST either store/forward the trailer field separately from the received header fields or merge the received trailer field into the header section.
    A recipient MUST NOT merge a received trailer field into the header section unless its corresponding header field definition explicitly permits and instructs how the trailer field value can be safely merged."
- RFC 9110 Section 6.5.1
  - "A sender MUST NOT generate a trailer field unless the sender knows the corresponding header field name's definition permits the field to be sent in trailers."
  - "A recipient MUST NOT merge a trailer field into a header section unless the recipient understands the corresponding header field definition and that definition explicitly permits and defines how trailer field values can be safely merged."
- RFC 9110 Section 6.6.2
  - "A sender that intends to generate one or more trailer fields in a message SHOULD generate a Trailer header field in the header section of that message to indicate which fields might be present in the trailers."
  - `Trailer` は送信者に対する SHOULD であり、受信者が申告外の trailer を拒否する根拠にはならない。
- RFC 9110 Section 6.5.2 は trailer フィールドを header フィールドと分離した name/value のデータ構造として扱ってよいとしている。

## 現状

- `src/decoder/body.rs` の `process_trailers` は、`Trailer:` ヘッダーから集めた `declared_trailers` に名前がない trailer フィールドを `Error::InvalidData("undeclared trailer field: ...")` で拒否する。
- `src/decoder/body.rs` の `collect_declared_trailers` は、`Trailer` ヘッダーがない場合に空のリストを返す。したがって `Transfer-Encoding: chunked` の trailer セクションに、`Trailer` ヘッダーなしで `X-Checksum: abc` を付けるだけでエラーになる。
- 次の入力が失敗する。

```text
POST / HTTP/1.1
Host: example.com
Transfer-Encoding: chunked

0
X-Checksum: abc

```

`BodyDecoder::Complete { trailers }` で `X-Checksum` を取得できることが RFC 9112 Section 7.1.2 の「保持または破棄」の保持に相当する現在の API 設計と矛盾している。

- 禁止フィールドの拒否 (`is_prohibited_trailer_field`) は、受信者が禁止カテゴリのフィールドを trailer として処理しないという点で一定の根拠がある。ただし RFC は禁止フィールドの受信を必ずエラーにすることまでは求めていない。
- 既存の `tests/test_decoder/body.rs` と `tests/test_decoder/decode_body.rs` の trailer テストは、未申告 trailer の拒否を成功として固定している。

## 設計方針

- `Trailer:` ヘッダーで名前が申告されていないことを理由にメッセージ全体を拒否しない。
- 未申告の trailer は、既存の `BodyProgress::Complete { trailers }` で返すか、破棄するかを選択する。保持する場合は header フィールドと分離したまま返す。
- 禁止フィールド (`Transfer-Encoding`、`Content-Length`、`Host`、認証系など) の拒否は維持するか、破棄に変えるかを決める。セキュリティ上の理由で拒否を維持する場合は、その根拠をコメントと README に明記する。
- `Trailer` ヘッダーのパース (`src/trailer.rs`) は、送信者側の事前申告を検証する API として残す。受信側の trailer 検証とは責務を分ける。
- 厳格なホワイトリストを opt-in のセキュリティモードとして残す必要がある場合は、デコーダーの設定として追加する。

## 完了条件

- `Trailer:` ヘッダーなしで trailer フィールドを送信した chunked メッセージがエラーにならない
- 未申告の trailer フィールドが `BodyProgress::Complete { trailers }` で取得できるか、仕様上の方針に従って破棄される
- 禁止フィールドの扱いが方針どおりにテストされている
- 既存の trailer の取得、CRLF 分割、上限のテストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` を追記する
