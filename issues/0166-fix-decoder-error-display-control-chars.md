# decoder の Error Display に生の制御文字が含まれるのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-decoder-error-display-control-chars
- Polished: {YYYY-MM-DD}

## 目的

デコーダーの一部のエラーメッセージは、不正な request line、status line、chunk size の生文字列をそのまま `Error::InvalidData` に埋め込む。入力に ESC などの制御文字が含まれると `Error` の `Display` にそのまま現れ、`%e` でログ出力する利用側で端末制御やログ偽造を引き起こせる。未信頼値をエスケープして表示する。

## 根拠

- 攻撃者はリクエスト行や chunk size 行に任意の UTF-8 制御文字を含めて送信できる。
- `tokio-http11/src/server.rs` と `tokio-http11/src/proxy.rs` はデコーダーエラーを tracing の `error = %e` / `debug = %e` で出力しており、`Error` の `Display` がそのままログに載る。
- CWE-117 (Improper Output Neutralization for Logs) の対策として、ログに埋め込む未信頼値の改行・ESC をエスケープする必要がある。

## 現状

- `src/decoder/request.rs` の `decode_headers` は、request line が 3 要素でない場合に `invalid request line: {}` として生の `line` を埋め込む。
- `src/decoder/response.rs` の `decode_headers` は、status line が 2 要素未満の場合に生の `line` を、status code が 3 桁数字でない場合に生の `parts[1]` を埋め込む。
- `src/decoder/body.rs` の chunk size パースは、`String::from_utf8_lossy(size_bytes)` を `invalid chunk size: {}` に埋め込む。
- 次の入力で `Error` の `Display` に生の ESC (`\x1b`) が含まれることを確認した。

```text
GET /\x1b[31m\r\n\r\n
```

表示結果は `invalid data: invalid request line: GET /` の後に生の ESC と `[31m` が続く。

## 設計方針

- エラーメッセージへ未信頼の入力断片を埋め込む場合は、制御文字を可視表現にエスケープする共通ヘルパーを使う。`Debug` 表記や `escape_default` 相当で、CR/LF/ESC/NUL などが生バイトとして出力されないようにする。
- request line、status line、status code、chunk size の全経路を対象にする。
- エラー型のバリアントや `Display` の互換性を必要以上に壊さず、メッセージの可読性とデバッグ性を維持する。

## 完了条件

- ESC、CR、LF、NUL を含む request line、status line、status code、chunk size の `Error::Display` に生の制御文字が含まれない
- 正常なエラーメッセージの内容とテストが壊れない
- 制御文字を含む不正入力の回帰テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
