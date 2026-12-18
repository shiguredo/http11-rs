# ResponseDecoder の close-delimited なボディで EOF 通知とバッファデータが欠落するのを修正する

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-response-decoder-close-delimited-eof
- Polished: {YYYY-MM-DD}

## 目的

`ResponseDecoder::mark_eof()` が close-delimited ボディの状態と正しく連携しておらず、EOF 通知が無視されたり、バッファに残ったボディデータが欠落したりする。Sans I/O の呼び出し側が EOF を通知する契約を満たせるようにする。

## 現状

`src/decoder/response.rs` の `ResponseDecoder::mark_eof` は、`self.phase` が `DecodePhase::BodyCloseDelimited` のときだけ `DecodePhase::Complete` に遷移する。

そのため次の問題がある。

1. ヘッダーをまだデコードしていない `StartLine` / `Headers` の状態で `mark_eof()` を呼ぶと、通知が無視される。その後 `decode()` を呼んでも `CloseDelimited` の完了が観測できず、`None` のままになる
2. `BodyCloseDelimited` でバッファにボディデータが残っている状態で `mark_eof()` を呼ぶと、`phase` が即座に `Complete` になる。`BodyDecoder::peek_body()` は `Complete` に対して `None` を返すため、バッファに残っているデータへアクセスできなくなる

再現結果:

- `feed("HTTP/1.1 200 OK\r\n\r\nhello")` → `mark_eof()` → `decode()` が `None` を返す
- `decode_headers()` が `CloseDelimited` を返した後、データを消費せず `mark_eof()` を呼ぶと `peek_body()` が `None` になり、`remaining()` に `hello` が残ったままになる

## 設計方針

- EOF を受け取ったことを `eof: bool` のような状態として保持し、フェーズ遷移と独立して記録する
- `CloseDelimited` では、バッファのデータを `peek_body()` / `consume_body()` で消費できる状態を維持する
- バッファを消費し終えた後、かつ EOF が通知されている場合に `Complete` に遷移する
- `decode()` の close-delimited 経路も、`mark_eof()` の呼び出し順に依存せずバッファ済みデータを取得できるようにする
- `mark_eof()` をヘッダー完了前に呼んだ場合も、EOF 通知を保持して後続のデコードで反映する

## 完了条件

- `feed` → `decode_headers` → `mark_eof` → `peek_body` / `consume_body` の順でバッファ済みデータを全て取得できる
- `feed` → `mark_eof` → `decode` でヘッダーとバッファ済みボディを取得できる
- `mark_eof` 後に追加データがない場合、バッファ消費後に `Complete` へ遷移する
- close-delimited 以外の状態で `mark_eof` を呼んでも既存の挙動が壊れない
- 上記の状態遷移を検証する単体テストが追加されている
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
