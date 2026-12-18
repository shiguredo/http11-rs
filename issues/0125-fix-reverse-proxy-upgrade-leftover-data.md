# reverse proxy の Upgrade 101 後にバッファ済みデータを欠落させない

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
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
- リクエスト側も Upgrade 要求でリクエストボディの処理を終えた後に `RequestDecoder::take_remaining()` でヘッダー終端後に残ったデータを取得し、上流へのリクエスト送信に続けてそのデータを送信する。101 を受信した場合は、その後に `copy_bidirectional` を開始する
- 通常の HTTP リクエスト/レスポンス転送の挙動は変えない

## 完了条件

- 101 のヘッダーと同時に届いた上流のプロトコルデータが欠落せずダウンストリームへ転送される
- リクエストヘッダーと同時に届いたクライアントのプロトコルデータが欠落せず上流へ転送される
- `examples/http11_reverse_proxy/tests/` に、101 のヘッダーと同時に受信した上流のプロトコルデータ、およびリクエストヘッダーと同時に受信したクライアントのプロトコルデータが欠落しないことを検証する結合テストが追加されている
- 通常の Upgrade でない HTTP リクエスト/レスポンスの転送が壊れない
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
