# io_uring サーバーが不正なリクエストで終了するのを修正する

- Created: 2026-12-18
- Completed: 2026-12-19
- Branch: feature/fix-io-uring-server-error-handling
- Polished: 2026-12-18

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

なお、`handle_write` や `submit_read` のエラーも `main` へ伝播するが、本 issue では `ConnectionState::Reading` ブランチのデコーダエラーのみを扱う。

## 設計方針

- クライアント入力に起因するエラーは、その接続だけを閉じてサーバーを継続する
- `handle_read` の `Reading` ブランチで `decoder.feed` と `decoder.decode` のエラーを捕捉し、`close_connection` を呼んで `Ok(())` を返す
- エラー応答 (400 Bad Request) を返す場合は、`pending_writes` に積んでから `close_connection` を呼ぶのではなく、`ConnectionState::Writing` へ遷移して `submit_write` し、書き込み完了後に `Closing` から `close_connection` を呼ぶ。ただし不正なデータで応答送出も失敗する可能性を考慮し、まず接続を確実に閉じる経路を優先する
- `handle_read` の `Reading` ブランチで捕捉したデコーダエラーを `main` のイベントループへ `?` で伝播させない

## 完了条件

- 不正な request-line、不正なヘッダー、巨大な未完了ヘッダーを送ってもサーバープロセスが終了しない
- エラーになった接続だけが閉じられ、他の接続とサーバー自体は継続する
- `handle_read` の `Reading` ブランチで `decoder.feed` / `decoder.decode` のエラーが接続単位で処理される
- エラー経路の手動確認手順 (Linux 環境でのサーバー起動、不正な request-line / ヘッダー / `DecoderLimits::max_buffer_size` を超える未完了ヘッダーの送信、接続クローズ後のプロセス継続の確認) をこの issue に追記する
- `make fmt && make clippy && make check && make test` がすべて成功する
- `examples/http11_server_io_uring` は workspace の `exclude` 対象なので、Linux 環境で `cargo fmt --check` (`examples/http11_server_io_uring` ディレクトリ) と `cargo clippy --manifest-path examples/http11_server_io_uring/Cargo.toml -- -D warnings` も成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

`examples/http11_server_io_uring` を削除したため、対象コードがなくなり本 issue は不要になった。
