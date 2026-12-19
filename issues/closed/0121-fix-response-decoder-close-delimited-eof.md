# ResponseDecoder の close-delimited なボディで EOF 通知とバッファデータが欠落するのを修正する

- Created: 2026-12-18
- Completed: 2026-12-19
- Branch: feature/fix-response-decoder-close-delimited-eof
- Polished: 2026-12-18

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

- EOF を受け取ったことを `eof: bool` として保持し、フェーズ遷移と独立して記録する。`eof` は close-delimited の完了判定にのみ使い、Content-Length / Chunked / None / Tunnel の挙動には影響させない
- EOF 状態と close-delimited の完了判定は `ResponseDecoder` 側で行い、`RequestDecoder` と共有する `BodyDecoder` のインターフェースは変えない
- `CloseDelimited` では、`mark_eof()` 後もバッファのデータを `peek_body()` / `consume_body()` で消費できるよう `BodyCloseDelimited` の状態を維持する
- バッファが空の状態で EOF が通知された場合、またはバッファを消費し終えた後に EOF が通知されている場合に `Complete` に遷移する。`mark_eof()` 時にバッファが空なら即座に `Complete` にし、バッファが残る場合は最後の 1 バイトを消費するか `progress()` が空バッファを観測した時点で `Complete` にする
- `ResponseDecoder::consume_body()` / `ResponseDecoder::progress()` は、EOF 通知済みの close-delimited でバッファを消費し終えたときに `BodyProgress::Complete` (trailers は空) を返す
- `decode_headers()` が close-delimited を確定した時点でバッファが空かつ EOF 通知済みなら `Complete` に遷移し、ヘッダーのみの close-delimited 応答も `decode()` が `body: Some(vec![])` の `Response` を返せるようにする
- `decode()` の close-delimited 経路も、`mark_eof()` の呼び出し順に依存せずバッファ済みデータを取得できるようにする。`decode()` を先に呼んで `None` を返した後に `mark_eof()` を呼ぶ順でも、それまでに `decoded_body` へ取り込んだデータを保持して完了させる
- `mark_eof()` をヘッダー完了前に呼んだ場合も、EOF 通知を保持して後続のデコードで反映する。1xx の完了では `request_method` と同様に `eof` を保持して最終応答へ引き継ぎ、最終応答 (非 1xx) の完了時と `reset()` で `eof` をクリアする
- `is_close_delimited()` は未消費のバッファデータが残る間は `true` を維持し、`Complete` 遷移後に `false` になる
- 既存の公開ドキュメント (`ResponseDecoder::mark_eof` / `ResponseDecoder::decode` の doc コメントと `src/lib.rs` の close-delimited サンプル) を新しい契約に合わせて更新する

## 完了条件

- `feed` → `decode_headers` → `mark_eof` → `peek_body` / `consume_body` の順でバッファ済みデータを全て取得できる
- `feed` → `mark_eof` → `decode` でヘッダーとバッファ済みボディを取得できる
- ヘッダーのみの close-delimited 応答に `feed` → `mark_eof` → `decode` を行い、`body: Some(vec![])` の `Response` を取得できる
- `feed` → `decode` (`None`) → `mark_eof` → `decode` の順でも、バッファ済みボディを取得できる
- `mark_eof` 後に追加データがない場合、バッファ消費後に `Complete` へ遷移し、最終データを消費した `consume_body` / 空バッファの `progress` は `BodyProgress::Complete` を返す
- 1xx の後に最終 close-delimited 応答が続く場合でも、ヘッダー完了前に呼んだ `mark_eof` の通知が最終応答へ引き継がれる
- `reset()` と最終応答の完了後に `eof` がクリアされ、後続のレスポンスのフレーミング判定に影響しない
- close-delimited 以外の状態で `mark_eof` を呼んでも既存の挙動が壊れない
- 上記の再現ケースと状態遷移を検証する単体テストが追加されている
- `is_close_delimited()` の新しい契約に合わせて既存 PBT `prop_response_is_close_delimited` を更新し、`ResponseDecoder::mark_eof` / `ResponseDecoder::decode` の doc コメントと `src/lib.rs` の close-delimited サンプルを新しい契約に更新する
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `src/decoder/response.rs` に `eof` と `completed_response` を追加し、close-delimited の完了判定を `ResponseDecoder` 側で行うようにした。`mark_eof()` 後も未消費データがある間は `BodyCloseDelimited` を維持し、部分消費・最終消費・`progress()` で完了する
- ヘッダー完了前の `mark_eof()` や 1xx 完了後の最終応答へ EOF を引き継ぎ、非 1xx 応答の完了時はバッファが空ならクリア、後続の応答が残る場合は保持する。`reset()` と完了済み応答に紐づかない待機状態の EOF もクリアする
- `decode()` の close-delimited 経路で、EOF 通知前に読み込んだ `decoded_body` を保持し、ヘッダーのみの応答も空ボディの `Response` を返すようにした
- `take_remaining()` は EOF 済み close-delimited の残りデータ取得で完了し、`max_body_size` の検査対象外であることを doc に明記した。各公開メソッドの doc と README / SKILL.md のサンプルを新しい契約に合わせて更新した
- `tests/test_decoder/decode_body.rs` に close-delimited の状態遷移テストを追加し、PBT `prop_response_is_close_delimited` と fuzz target を更新した
- `CHANGES.md` の `## develop` に `[FIX]` エントリを追記した
