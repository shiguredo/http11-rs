# CONNECT の authority-form で余分なコロンを受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-connect-authority-form-multiple-colons
- Polished: {YYYY-MM-DD}

## 目的

CONNECT リクエストの authority-form は `uri-host ":" port` である。現在の検証は最後のコロンで分割し、残りのホスト部分を `Host::parse` に渡すため、`Host::parse` が host:port として解釈できる余分なコロンを含む target を受理してしまう。authority-form 全体を正しく構造検証し、不正なトンネル先を受理しないようにする。

## 根拠

- RFC 9112 Section 3.2.3
  - `authority-form = uri-host ":" port`
  - authority-form は CONNECT リクエストでのみ使用し、トンネル先の host と port のみを表す。
- RFC 3986 Section 3.2.2 の host は reg-name / IPv4address / IP-literal であり、角括弧で囲まない限りコロンを含まない。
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

- authority-form の検証は target 全体を `Host::parse` に渡し、`port().is_some()` を要求する。これにより `example.com:443:80` の host 部分の余分なコロン、`[::1]:443:80` の port 内コロン、空 port をまとめて拒否できる。
- decoder と encoder で同じ authority-form 検証ヘルパーを使い、判定と検証の実装を一致させる。
- userinfo を含む target (`user@host:port`) も authority-form ではないため拒否する。
- 正当な `example.com:443`、`[::1]:443`、`example.com:80` は従来どおり受理する。

## 完了条件

- `CONNECT example.com:443:80` と `CONNECT [::1]:443:80` が decoder と encoder の両方で拒否される
- HTTP/1.0 の CONNECT でも余分なコロンを含む target をエンコードできない
- `CONNECT example.com:443` と `CONNECT [::1]:443` は受理される
- decoder と encoder の受理範囲が一致するテストがある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
