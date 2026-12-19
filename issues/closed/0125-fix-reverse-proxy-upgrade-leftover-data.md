# reverse proxy の Upgrade 101 後にバッファ済みデータを欠落させない

- Created: 2026-12-18
- Completed: 2026-12-19
- Branch: feature/fix-reverse-proxy-upgrade-leftover-data
- Polished: 2026-12-18

## 目的

`examples/http11_reverse_proxy` が 101 Switching Protocols 後にトンネルへ遷移するとき、リクエスト側とレスポンス側のデコーダに残っているバッファ済みデータを転送せずに破棄している。プロトコルデータの欠落を防ぐ。

## 現状

`examples/http11_reverse_proxy/src/main.rs` では、次の 2 か所でデコーダのバッファ残りが失われる。

1. リクエスト側: `handle_client` の `RequestDecoder` はヘッダー終端後の早期 Upgrade データをバッファに保持し得るが、`take_remaining()` を呼ばずに上流へリクエストを送信し、トンネル開始後もそのデータを転送しない
2. レスポンス側: `stream_response_on_connection` が 101 のヘッダーをデコードした後、`ResponseDecoder` の `take_remaining()` を呼ばずに `tokio::io::copy_bidirectional` を開始するため、101 と同時に読み込まれたプロトコルデータが失われる

## 設計方針

- 101 Switching Protocols を検出したら、`forward_informational_response` で 101 のヘッダーをダウンストリームへ送信した後、`copy_bidirectional` を開始する前に、レスポンス側デコーダの `take_remaining()` で取得したバッファ残りデータをダウンストリームへ転送して flush する
- リクエスト側も Upgrade 要求でリクエストボディの処理を終えた後に `RequestDecoder::take_remaining()` でヘッダー終端後に残ったデータを取得し、101 を受信するまで保持する。101 を受信した場合は、101 ヘッダーをダウンストリームへ送信した後にそのデータを上流へ送信し、`copy_bidirectional` を開始する。上流が Upgrade を拒否した場合は、保持したデータを上流へ送らず破棄する (RFC 9931 Section 4.1 の Request Smuggling 対策)
- 通常の HTTP リクエスト/レスポンス転送の挙動は変えない

## 完了条件

- 101 のヘッダーと同時に届いた上流のプロトコルデータが欠落せずダウンストリームへ転送される
- 101 を受信した場合、リクエストヘッダーと同時に届いたクライアントのプロトコルデータが欠落せず上流へ転送される。101 以外の応答の場合は上流へ転送されない
- `examples/http11_reverse_proxy/tests/` に、101 のヘッダーと同時に受信した上流のプロトコルデータ、およびリクエストヘッダーと同時に受信したクライアントのプロトコルデータが欠落しないことを検証する結合テストが追加されている
- 通常の Upgrade でない HTTP リクエスト/レスポンスの転送が壊れない
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `examples/http11_reverse_proxy` の 101 処理で、101 ヘッダーと同時に受信した response decoder の残りデータをダウンストリームへ転送して flush した後に `copy_bidirectional` へ入るようにした
- リクエスト側は Upgrade 要求でデコーダに残った早期プロトコルデータを `RequestDecoder::take_remaining()` で取得し、101 を受信するまで保持する。101 を受信した場合のみ 101 ヘッダー転送後に上流へ送り、非 101 の場合は破棄する。RFC 9931 Section 4.1 の Request Smuggling を避けるため、設計方針の送信タイミングを変更した
- `is_upgrade_request` を HTTP/1.1 限定にし、`Upgrade` ヘッダーに有効な protocol が 1 つ以上あることを検証するようにした
- `examples/http11_reverse_proxy/tests/upgrade_tunnel.rs` に、101 の両方向バッファデータ、非 101 拒否、通常 HTTP の結合テストを追加した。あわせて reverse proxy に `LISTENING_PORT` 出力と tracing の stderr 出力を追加し、tokio の process feature を dev-dependencies に分離した
- `CHANGES.md` の `## develop` の `### misc` に `[FIX]` エントリを追記し、README に `--port 0` / `LISTENING_PORT` を追記した
