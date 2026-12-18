# io_uring サーバーが不正なリクエストで終了するのを修正する

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-io-uring-server-error-handling
- Polished: {YYYY-MM-DD}

## 目的

`examples/http11_server_io_uring` は `handle_read` 内のデコーダエラーを `?` で `main` のイベントループへ伝播しているため、クライアントが不正なリクエストを送るだけでサーバープロセス全体が終了する。接続単位のエラーとして処理し、サーバーを継続させる。

## 現状

`examples/http11_server_io_uring/src/main.rs` の `ConnectionState::Reading` ブランチでは、次の処理が `?` でエラーを返す。

- `conn.decoder.feed(&data)?`
- `conn.decoder.decode()?`

`main` の完了キュー処理ループは `handle_read(...)?` を呼び出しており、エラーが `main` の戻り値となってプロセスが終了する。

次の入力で再現できる。

- 不正な request-line やヘッダー
- CRLF を含まないまま `DecoderLimits::max_buffer_size` を超えるデータ (デコーダの `BufferOverflow`)

また `handle_write` や `submit_read` のエラーも同様に `main` へ伝播する。

## 設計方針

- クライアント入力に起因するエラーは、その接続だけを閉じてサーバーを継続する
- `handle_read` の `Reading` ブランチで `decoder.feed` と `decoder.decode` のエラーを捕捉し、`close_connection` を呼んで `Ok(())` を返す
- 必要であればエラー応答 (400 Bad Request) を `pending_writes` に積んでから閉じる。ただし不正なデータで応答送出も失敗する可能性を考慮し、確実に接続を閉じる経路を優先する
- `main` のイベントループで接続由来のエラーを `?` でプロセス終了にしない

## 完了条件

- 不正な request-line、不正なヘッダー、巨大な未完了ヘッダーを送ってもサーバープロセスが終了しない
- エラーになった接続だけが閉じられ、他の接続とサーバー自体は継続する
- `handle_read` の `Reading` ブランチで `decoder.feed` / `decoder.decode` のエラーが接続単位で処理される
- エラー経路のテストまたは手動確認手順が issue に記録されている
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
