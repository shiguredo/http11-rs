# client の Content-Encoding エラーメッセージに生の制御文字が含まれるのを修正する

- Created: 2026-12-30
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-client-content-encoding-error-log
- Polished: {YYYY-MM-DD}
- Deps-Closed: 0170

## 目的

`tokio-http11` の client は、未知の `Content-Encoding` を受信すると `AnyDecompressor::for_encoding` で `CompressionError::InvalidData("unsupported Content-Encoding: {encoding}")` を返す。
ヘッダー値は UTF-8 の C1 制御文字 (U+0080〜U+009F) を obs-text として受理するため、`Content-Encoding` に C1 制御文字を含む応答を受けると、エラーの `Display` に生の制御文字が現れる。呼び出し側が `%e` でログ出力すると端末制御やログ偽造が起こり得る。未信頼値をエスケープして表示する。

## 根拠

- `tokio-http11/src/client/decompressor.rs` の `AnyDecompressor::for_encoding` は `encoding.trim().to_ascii_lowercase()` の結果を `CompressionError::InvalidData` のメッセージに埋め込む。
- `shiguredo_http11` の `is_valid_field_value` は obs-text (0x80-0xFF) を許容するため、UTF-8 の C1 制御文字を含むヘッダー値が `ResponseHead` に到達する。
- 0166 で decoder の `Error` の `Display` はエスケープしたが、`tokio-http11` の client の `CompressionError` は対象外だった。
- 0170 で `Content-Encoding` のチェーン解析を変更するため、同じエラー経路の設計と整合させる必要がある。

## 現状

- `tokio-http11/src/client/decompressor.rs` の `AnyDecompressor::for_encoding` は、一致しない `encoding` を `other` として `format!("unsupported Content-Encoding: {}", other)` に埋め込む。
- `tokio-http11/src/client/transport.rs` の `ResponseSession::try_decode_headers` は、`Content-Encoding` の値を `AnyDecompressor::for_encoding` に渡す。
- `CompressionError::InvalidData` の `Display` は `invalid data: {msg}` を出力する。
- `shiguredo_http11` の `escape_for_display` は `pub(crate)` であり、`tokio-http11` から直接利用できない。

## 設計方針

- `Content-Encoding` の値をエラーメッセージに埋め込む前に、`shiguredo_http11` の `escape_for_display` と同じ方針でエスケープする。C0 / C1 制御文字、DEL、引用符、バックスラッシュ、行区切りなどを可視表現に変換する。
- `escape_for_display` を `shiguredo_http11` の公開 API にするか、`tokio-http11` 側に同等のヘルパーを置くかを決める。公開 API を追加する場合は doc と `skills/shiguredo-http11/SKILL.md` を更新する。
- 0170 のチェーン解析で各コーディングのトークンをエラーに含める場合も、同じエスケープを通す。`CompressionError` の既存の variant は変更しない。
- C1 制御文字を含む `Content-Encoding` でエラーを発生させ、`Display` に生の制御文字が含まれないことをテストする。通常の未知コーディング (`br` など) と既存の gzip / deflate / zstd のテストが成功することも確認する。

## 完了条件

- C1 制御文字を含む `Content-Encoding` のエラーメッセージの `Display` に生の制御文字が含まれない
- エスケープは `escape_for_display` と同じ方針で、制御文字を `\u{...}` などの可視表現にする
- 既存の `CompressionError` の variant と `AnyDecompressor` の公開 API は変更しない
- 0170 のチェーン解析のエラー経路でも同じエスケープが使われる
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0166-fix-decoder-error-display-control-chars.md
- issues/0170-fix-client-content-encoding-chain.md
- issues/0175-fix-proxy-upstream-url-userinfo.md
