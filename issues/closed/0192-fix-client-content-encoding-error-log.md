# `AnyDecompressor::for_encoding` の Content-Encoding エラーメッセージに生の制御文字が含まれるのを修正する

- Created: 2026-12-30
- Completed: 2027-01-01
- Branch: feature/fix-client-content-encoding-error-log
- Polished: 2027-01-01
- Deps-Closed: 0170

## 目的

`tokio-http11` の公開 API `client::decompressor::AnyDecompressor::for_encoding` は、未知の `Content-Encoding` を受けると
`CompressionError::InvalidData("unsupported Content-Encoding: {encoding}")` を返し、正規化した入力をそのままメッセージに埋め込む。
呼び出し側が未信頼の `Content-Encoding` 値を直接渡すと、C1 制御文字を含むエラーの `Display` に生の制御文字が現れ、
ログ出力で端末制御やログ偽造が起こり得る。エラーメッセージに埋め込む入力をエスケープして表示する。

## 根拠

- `AnyDecompressor::for_encoding` は `encoding.trim().to_ascii_lowercase()` の結果を `CompressionError::InvalidData` のメッセージに埋め込む。
- 公開 API は任意の `&str` を受け取るため、利用側が `Content-Encoding` ヘッダー由来の未信頼値を直接渡すことができる。`shiguredo_http11` の `is_valid_field_value` は obs-text (0x80-0xFF) を許容するため、UTF-8 の C1 制御文字を含む値が `ResponseHead` に到達し得る。
- 0166 で decoder の `Error` のメッセージ文字列の組み立て時に未信頼値がエスケープされたが、`tokio-http11` の `for_encoding` が返す
  `shiguredo_http11` の `CompressionError` は対象外だった。
- CWE-117 (Improper Output Neutralization for Logs) はログへの改行などによる偽造、CWE-150 (Improper Neutralization of Escape, Meta, or Control Sequences) は端末制御シーケンスの注入に対応する。本 issue は両方を防ぐ。
- 0170 以降、client の `ResponseSession::try_decode_headers` は `DecompressorChain::for_encoding_values` で
  `ContentEncoding::parse` を使い、検証済みの `ContentCoding` だけを `for_encoding` に渡す。`ContentEncoding::parse` は
  不正な token を生値なしの固定メッセージで拒否するため、client のレスポンス受信の内部経路では C1 制御文字が
  `for_encoding` に届かない。本 issue は公開 `for_encoding` を直接利用する経路のエラー表示を対象にする。

## 現状

- `AnyDecompressor::for_encoding` は一致しない `encoding` を `other` として `format!("unsupported Content-Encoding: {}", other)` に埋め込む。
- `CompressionError::InvalidData` の `Display` は `invalid data: {msg}` を出力する。
- `DecompressorChain::for_encoding_values` は `ContentEncoding::parse` のエラー (固定メッセージ) を `?` で早期返却し、検証済みトークンの `as_str()` を `for_encoding` に渡す。
- `shiguredo_http11` の `escape_for_display` は `src/validate.rs` に `pub(crate)` で存在し、`tokio-http11` から直接利用できない。
- `skills/shiguredo-tokio-http11/SKILL.md` の `for_encoding` の説明は単一トークン仕様、`trim()` の挙動、zstd 展開器の終端後入力には触れているが、
  エラー表示のエスケープには触れていない。

## 設計方針

- `AnyDecompressor::for_encoding` のエラーメッセージに埋め込む `other` を、`shiguredo_http11` の `escape_for_display` と同じ方針でエスケープする。`char::escape_debug` を文字単位で適用し、C0 / C1 制御文字、DEL、行区切り (`U+2028` / `U+2029`)、引用符、バックスラッシュ、結合文字などを可視表現に変換し、引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) はそのまま残す。
- `shiguredo_http11` の公開 API は追加せず、`tokio-http11` 側に同等の private ヘルパーを置く。ヘルパーの doc に `escape_for_display` と同じ方針であることと、変更時は両方を揃えることを書く。`CompressionError` の variant と `AnyDecompressor` の公開 API のシグネチャは変更しない。
- `for_encoding` の doc に、エラーメッセージへ埋め込む入力は制御文字、引用符、バックスラッシュなどをエスケープして表示することを追記する。
  `skills/shiguredo-tokio-http11/SKILL.md` にもエラー表示のエスケープを追記する。
- チェーン解析の `ContentEncoding::parse` エラーは固定メッセージで生値を含まない。`for_encoding` を経由する未対応コーディングのエラーは同じエスケープを通る。
- テスト:
  - `tokio-http11/src/client/decompressor.rs` の単体テストに、ESC、NUL、C1 制御文字 (`U+0080` / `U+009F`)、DEL、行区切り (`U+2028` / `U+2029`)、引用符、バックスラッシュ、結合文字、印字可能な ASCII、日本語 (NFC) を含む `for_encoding` のエラー `Display` を追加し、生の制御文字が含まれないこと、同じ方針の可視表現になること、引用符とバックスラッシュを除く印字可能文字が保持されることを確認する。
    - `U+2028` / `U+2029` は `trim()` で先頭・末尾から除去されるため、値の途中に含める。
  - 単体テストで、C1 制御文字を含む値を `DecompressorChain::for_encoding_values` に渡すと `ContentEncoding::parse` の固定エラーになり、その `Display` に生の制御文字が含まれないことを確認する。
  - 既存の `tokio-http11/tests/client.rs` の未知コーディング (`br`) のエラーメッセージテストと、gzip / deflate / zstd のテストが成功することを確認する。

## 変更対象

- `tokio-http11/src/client/decompressor.rs` (`for_encoding` のエラーメッセージ、private ヘルパー、doc、単体テスト)
- `skills/shiguredo-tokio-http11/SKILL.md` (`for_encoding` のエラー表示)
- `CHANGES.md` (`## develop` に `[FIX]` を追記する)

## 完了条件

- C1 制御文字を含む `AnyDecompressor::for_encoding` のエラーメッセージの `Display` に生の制御文字が含まれない
- エスケープは `escape_for_display` と同じ方針で、制御文字・引用符・バックスラッシュなどを `\u{...}`、`\"`、`\\` などの可視表現にし、引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) は保持する
- C1 制御文字を含む値を `DecompressorChain::for_encoding_values` に渡した場合も、エラーの `Display` に生の制御文字が含まれない
- 既存の `CompressionError` の variant と `AnyDecompressor` の公開 API のシグネチャは変更しない。`shiguredo_http11` に新しい公開 API を追加しない
- 既存の `tokio-http11/tests/client.rs` の未知コーディング (`br`) のエラーメッセージテストと、gzip / deflate / zstd のテストが成功する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --test client`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0166-fix-decoder-error-display-control-chars.md
- issues/closed/0170-fix-client-content-encoding-chain.md
- issues/0175-fix-proxy-upstream-url-userinfo.md

## 解決方法

- `tokio-http11/src/client/decompressor.rs` に private の `escape_for_display` を追加し、`char::escape_debug` を文字単位で適用するようにした。
  - C0 / C1 制御文字、DEL、行区切り (`U+2028` / `U+2029`)、引用符、バックスラッシュ、結合文字、variation selector などを可視表現に変換する。
  - 引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) などの印字可能な Unicode はそのまま残し、前後に引用符を付けない。
  - `str::escape_debug` は基底文字に続く結合文字を印字可能として保持するため、文字単位の `char::escape_debug` を使う。
- `AnyDecompressor::for_encoding` の未対応コーディングのエラーメッセージに埋め込む値を、`escape_for_display` を通した値に変更した。
  - 入力の `trim()` と ASCII 小文字化は従来どおり照合前に適用し、エラーメッセージには正規化後の値を埋め込む。
  - `CompressionError` の variant と `AnyDecompressor` の公開 API のシグネチャは変更していない。`shiguredo_http11` に新しい公開 API は追加していない。
  - 0170 以降、client のレスポンス受信経路は `ContentEncoding::parse` で検証済みのトークンだけを `for_encoding` に渡し、不正な token は生値を含まない固定メッセージで拒否する。この経路は変更していない。
- `for_encoding` の doc に、エラーメッセージには正規化後の値を埋め込み、制御文字、引用符、バックスラッシュなどをエスケープして表示することを追記した。
  `skills/shiguredo-tokio-http11/SKILL.md` と `CHANGES.md` の `## develop` の `[FIX]` も更新した。
- テストを追加した。
  - `tokio-http11/src/client/decompressor.rs` の単体テストで、ESC、NUL、CR/LF、タブ、C1 制御文字 (`U+0080` / `U+0085` / `U+009F`)、DEL、`U+2028` / `U+2029`、結合文字、variation selector、引用符、バックスラッシュ、印字可能な ASCII、日本語 (NFC)、`trim()` と ASCII 小文字化後の入力を検証した。
  - 同じモジュールの単体テストで、C1 制御文字と `U+2028` を含む値のチェーン解析が `invalid Content-Encoding token` になること、未対応の `br` が `for_encoding` のエスケープ済みエラーになることを検証した。
  - 既存の `tokio-http11/tests/client.rs` の `unknown_content_encoding_is_rejected` と gzip / deflate / zstd のテストは成功した。
- 検証コマンド: `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --test client`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` がすべて成功した。
  - nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- review-diff-code を 3 周実施し、致命的・重要な指摘は 0 件だった。
