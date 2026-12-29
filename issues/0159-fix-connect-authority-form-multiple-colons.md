# CONNECT の authority-form で余分なコロンを受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-connect-authority-form-multiple-colons
- Polished: 2026-12-29

## 目的

CONNECT リクエストの authority-form は `uri-host ":" port` である。現在の検証は最後のコロンで分割し、残りのホスト部分を `Host::parse` に渡すため、`Host::parse` が host:port として解釈できる余分なコロンを含む target を受理してしまう。authority-form 全体を正しく構造検証し、不正なトンネル先を受理しないようにする。

## 根拠

- RFC 9112 Section 3.2.3
  - `authority-form = uri-host ":" port`
  - authority-form は CONNECT リクエストでのみ使用し、トンネル先の host と port のみを表す。
- RFC 3986 Section 3.2.2 の host は reg-name / IPv4address / IP-literal であり、角括弧で囲まない限りコロンを含まない。
- RFC 9110 Section 9.3.6
  - "A server MUST reject a CONNECT request that targets an empty or invalid port number, typically by responding with a 400 (Bad Request) status code."
- `Host::parse` は Host ヘッダー用に `host:port` を受理するため、ホスト部分だけを渡すと余分なコロンが port として吸収される。

## 現状

- `src/decoder/body.rs` の `validate_authority_form` は `rfind(':')` で最後のコロンを探し、`&target[..colon_pos]` を `Host::parse` に渡している。
- `src/encoder.rs` の `looks_like_authority_form` と `validate_encoder_authority_form` も同じ分割方法を使っている。
- そのため次の入力が受理される。

```text
CONNECT example.com:443:80 HTTP/1.1\r\nHost: example.com\r\n\r\n
CONNECT [::1]:443:80 HTTP/1.1\r\nHost: [::1]\r\n\r\n
```

デコーダーは前者を `uri = "example.com:443:80"`、`BodyKind::Tunnel` として受理し、後者も受理する。エンコーダーでも次が成功する。

```rust
Request::with_version("CONNECT", "example.com:443:80", "HTTP/1.0")?
    .encode()?;
```

## 設計方針

- decoder の `validate_authority_form` と encoder の `looks_like_authority_form` は形式判定に使う既存のヒューリスティックとして残し、受理範囲を変更しない。メソッドに応じた形式判定の整理と非対称の解消は 0141 の範囲とする。
- CONNECT の authority-form 候補に対する厳密検証を共通ヘルパーとして実装する。target 全体を `Host::parse` に渡し、`port().is_some()` を要求する。これにより `example.com:443:80` の host 部分の余分なコロン、`[::1]:443:80` の port 内コロン、空 port をまとめて拒否できる。
- 共通ヘルパーは `src/request_target.rs` に `pub(crate)` で置き、decoder の CONNECT 検証では `Error::InvalidData`、encoder の CONNECT 検証では `EncodeError::InvalidRequestTarget` に変換して使う。公開 API の追加・変更は行わない。
- decoder は既存の形式判定で authority-form と判定された CONNECT リクエストに対して厳密検証を実行し、encoder は `validate_request_target_form` の CONNECT + authority-form 経路で同じ厳密検証を実行する。`looks_like_authority_form` は形式判定用のヒューリスティックとして残し、厳密検証には使わない。
- userinfo を含む target (`user@host:port`) は authority-form ではないため、従来どおり拒否する。
- 正当な `example.com:443`、`[::1]:443`、`example.com:80` は従来どおり受理する。

## 完了条件

- `CONNECT example.com:443:80` と `CONNECT [::1]:443:80` が decoder と encoder の両方で拒否される
- HTTP/1.0 の CONNECT でも余分なコロンを含む target をエンコードできない
- `CONNECT example.com:443` と `CONNECT [::1]:443` は受理される
- `CONNECT example.com:` (空 port) と `CONNECT user@host:443` (userinfo) が decoder と encoder の両方で拒否される
- 本 issue が対象とする CONNECT の authority-form について、decoder と encoder の受理・拒否が一致するテストがある。Host と request-target の authority の一致 (0182) と、メソッドに応じた request-target 形式判定 (0141) は本 issue の範囲外とする
- 本 issue では非 CONNECT の request-target 形式判定のロジックを変更しない。本 issue の実装時点で既存の形式判定テストが成功する (0141 による形式判定の変更は本 issue の完了条件に含めない)
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/0141-fix-request-target-form-detection.md
- issues/0142-fix-absolute-form-authority-validation.md
- issues/0182-change-host-authority-mismatch.md
- issues/closed/0131-fix-connect-request-framing.md
- issues/closed/0114-fix-uri-empty-port-host-boundary.md
- issues/closed/0130-fix-http-version-host-validation.md
