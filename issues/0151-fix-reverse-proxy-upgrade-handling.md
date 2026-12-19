# reverse proxy の 101 検証と 426 の Upgrade ヘッダー処理を修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-reverse-proxy-upgrade-handling
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/proxy.rs` は upstream が 101 を返した時点で、下流のリクエストが Upgrade を要求していたか、upstream が選んだプロトコルが下流の Upgrade リストに含まれるかを検証せずにトンネルへ移行する。また、426 Upgrade Required のレスポンスから Upgrade ヘッダーを hop-by-hop として剥がし、下流に Upgrade のない 426 を返す。RFC 9110 Section 7.8 の 101 / 426 の要件に合わせて修正する。

## 根拠

- RFC 9110 Section 7.8
  - "A server that sends a 101 (Switching Protocols) response MUST send an Upgrade header field to indicate the new protocol(s) to which the connection is being switched"
  - "A server MUST NOT switch to a protocol that was not indicated by the client in the corresponding request's Upgrade header field."
  - "A server that sends a 426 (Upgrade Required) response MUST send an Upgrade header field to indicate the acceptable protocols, in order of descending preference."
- RFC 9931 Section 4.1 は、クライアントが 101 の確認前に新しいプロトコルのデータを楽観的に送ると、101 が拒否された場合に Request Smuggling になるとして、101 を受信するまで早期データを転送しないことを求めている。reverse proxy は早期データを保持する実装になっているが、101 の受け入れ判断も必要である。

## 現状

- `tokio-http11/src/proxy.rs` の `stream_response_on_connection` は、`head.status_code() == 101` だけで 101 を下流へ転送し、`copy_bidirectional` でトンネルへ入る。
- 下流リクエストが Upgrade を要求していない場合でも 101 をトンネル化する。`is_upgrade_request` は `handle_client` で計算され、早期データの保持に使われるが、`stream_response_on_connection` に渡されていない。
- upstream が `Upgrade: h2c` を返し、下流が `Upgrade: websocket` だけを提示していた場合でも、そのまま下流へ転送する。
- 101 に Upgrade ヘッダーがなくても 101 を下流へ送る。
- `stream_response_on_connection` の最終応答ヘッダーループは `is_hop_by_hop_header` で `upgrade` を常に除去する。`forward_informational_response` は 101 のときだけ `keep_upgrade` で保持するが、426 の通常応答では Upgrade が剥がれる。

```text
HTTP/1.1 426 Upgrade Required\r\nUpgrade: TLS/1.2\r\nContent-Length: 0\r\n\r\n
```

を upstream が返すと、下流には Upgrade ヘッダーのない 426 が届く。

- 既存の `tokio-http11/tests/proxy.rs` には、101 の妥当性 (リクエストの Upgrade と一致するか) や 426 の Upgrade 保持を検証するテストはない。

## 設計方針

- 101 を下流へ転送する前に、次を検証する。
  - 下流リクエストが HTTP/1.1 の Upgrade 要求であり、Connection に `upgrade` があり、Upgrade に有効なプロトコルが含まれている。
  - upstream の 101 に Upgrade ヘッダーがあり、そのプロトコルが下流の Upgrade リストに含まれている。
- 条件を満たさない 101 は下流へ転送せず、upstream 接続を閉じて 502 Bad Gateway を返すか、101 として扱わずにエラーにする。どちらにするかを決める。
- 426 の最終応答では Upgrade ヘッダーを保持または proxy 自身の値で置換して下流へ送る。その他の hop-by-hop フィールドは従来どおり除去する。
- 101 の `Connection` と `Upgrade` の送信は [0150-fix-reverse-proxy-informational-hop-by-hop.md](0150-fix-reverse-proxy-informational-hop-by-hop.md) と整合させる。
- 下流の `is_upgrade_request` の判定結果を `stream_response_on_connection` に渡し、101 の検証に使う。
- `tokio-http11/tests/proxy.rs` に、Upgrade 要求でない GET への 101、提示していないプロトコルへの 101、Upgrade ヘッダーなしの 101、426 + Upgrade のテストを追加する。

## 完了条件

- Upgrade を要求していない下流リクエストへの 101 をトンネル化しない
- 下流が提示していないプロトコルへの 101 を拒否する
- Upgrade ヘッダーがない 101 を拒否する
- 426 応答に Upgrade ヘッダーが含まれる
- 正常な Upgrade 101 と早期データの既存テストが成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
