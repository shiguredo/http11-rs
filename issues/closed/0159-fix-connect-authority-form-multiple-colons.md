# CONNECT の authority-form で余分なコロンを受理するのを修正する

- Created: 2026-12-19
- Completed: 2026-12-29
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

## 解決方法

- `src/request_target.rs` に `validate_connect_authority_form` を追加し、CONNECT の authority-form 候補の target 全体を `Host::parse` に渡して port が指定されていることを要求するようにした。`example.com:443:80`、`[::1]:443:80`、`example.com::443`、`[::1]::443`、空 port、userinfo を含む target を拒否する。
  decoder では `Error::InvalidData`、encoder では `EncodeError::InvalidRequestTarget` に変換する。
- decoder の `validate_request_target_for_method` に target を渡し、CONNECT + authority-form の経路で共通ヘルパーを呼ぶようにした。encoder の旧 `validate_encoder_authority_form` を削除し、CONNECT + authority-form の経路で同じヘルパーを呼ぶようにした。既存の形式判定 (`validate_authority_form` / `looks_like_authority_form`) は変更していない。
- decoder と encoder の受理範囲が一致するテストを `tests/test_request_target.rs` に追加した。受理する target は `example.com:443`、`[::1]:443`、`example.com:80`、`127.0.0.1:443`、拒否する target は余分なコロン 4 種、空 port、userinfo の 6 種を確認する。
  `tests/test_encoder/connect.rs` には HTTP/1.0 かつ Host なしで `example.com:443:80` を拒否するテストを追加した。`src/request_target.rs` の単体テストで port 必須の契約を直接検証した。
- 各 doc コメント、`skills/shiguredo-http11/SKILL.md`、`CHANGES.md` の `## develop` の `[FIX]` を実装に合わせて更新した。
- `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイル単位の `prek run --files` が成功した。nginx を含む E2E テストは CI で確認する。
- `/review-diff-code` を 3 周実施し、致命的・重要な指摘は 0 件だった。1 周目と 2 周目の改善提案のうち、RFC の MUST 主体と前提の明記、形式判定ヘルパーとの責務分離、port 必須契約の単体テスト、テストの import・コメント・ホスト種別、SKILL の表現、helper 前提の debug 検査を反映した。
  RFC 6874 の zone ID は送出時除去 MUST との関係を考慮して一致テストの受理対象から外した。PBT 拡張、decoder エラーメッセージの詳細化、0141 の形式判定整理に合わせた二重 parse の最適化は本 issue の範囲外として見送った。
- 性能チェック: リポジトリ外の criterion 比較で、CONNECT の decode は 310.60 ns から 356.07 ns (約 +14.6%)、encode は 224.47 ns から 251.85 ns (約 +10.2%) になった。target 全体の追加検証による約 45 ns / 27 ns の増加と、decoder での一時的な host 文字列の割り当て 1 回増によるもので、入力長に応じた増加や保持メモリの増加はない。
