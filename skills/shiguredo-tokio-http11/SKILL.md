---
name: shiguredo-tokio-http11
description: |
    Rust ライブラリ shiguredo_tokio_http11 を利用または変更するためのリポジトリ固有ガイド。
    Tokio ベースの HTTP/1.1 クライアント、Keep-Alive / TLS 対応の HTTP サーバー、リバースプロキシ、URL 解析を扱う。
    shiguredo_tokio_http11、tokio-http11、HTTP クライアント・サーバー・プロキシの実装や利用に関する質問・変更時に使用する。
license: Apache-2.0
compatibility: Rust 1.95 以降と Cargo が必要。
metadata:
    github-repo: https://github.com/shiguredo/http11-rs
    github-path: skills/shiguredo-tokio-http11
---

# shiguredo_tokio_http11

`shiguredo_tokio_http11` の実際の API とリポジトリ構造に基づいて作業する。
一般的な HTTP クライアントやサーバーの知識から、このクレートの API や挙動を推測しない。

## ライブラリの前提

- `shiguredo_http11` の Sans I/O なエンコーダー・デコーダーと Tokio の TCP / TLS を組み合わせる
- HTTP/1.1 を扱う。HTTP/2 や HTTP/3 は扱わない
- TLS には rustls と rustls-platform-verifier、圧縮には noflate (gzip / deflate) と shiguredo_zstd (zstd) を使う
- `Error` はクレートルートの `Box<dyn std::error::Error + Send + Sync>` エイリアス
- `#![forbid(unsafe_code)]` を設定している
- 公開モジュールは `client`、`server`、`proxy`、`url`。ルートから `ParsedUrl` と `parse_url` を再公開する

## モジュールの選択

| 目的 | 使うもの |
| --- | --- |
| HTTP / HTTPS を 1 回だけ送受信する | `client::http_request()` / `client::https_request()` |
| 総時間上限を設定して HTTP / HTTPS を 1 回だけ送受信する | `client::ClientConfig`、`client::http_request_with_config()` / `client::https_request_with_config()` |
| HTTP / HTTPS サーバーを立てる | `server::Handler`、`server::serve_http()` / `server::serve_https()` |
| リバースプロキシを立てる | `proxy::ProxyConfig`、`proxy::serve_proxy()` |
| URL を接続先と Host に分解する | `parse_url()`、`ParsedUrl` |
| サーバーで Content-Encoding を扱う | `server::compression` |
| TLS 証明書からアクセプターを作る | `server::tls::load_tls_acceptor()` |
| HTTP-date を整形する | `server::date::format_http_date()` |
| クライアントの展開器を選ぶ | `client::decompressor` |

## クライアント

`client::http_request()` / `client::https_request()` は、1 接続で 1 リクエストを送信して 1 レスポンスを受信する。Keep-Alive は使わない。

```rust
use shiguredo_http11::{Method, Request};
use shiguredo_tokio_http11::client::http_request;

// 送信するリクエストを構築してバイト列に変換する
let request = Request::new(Method::GET, "/")?
    .header("Host", "example.com")?;
let request_bytes = request.encode()?;

// ParsedUrl の connect_host() と port() を渡す。IPv6 は角括弧なしのホスト
let response = http_request("example.com", 80, "GET", &request_bytes).await?;
assert_eq!(response.status_code(), 200);
```

- HTTPS は `client::https_request()` を使う。証明書検証にはプラットフォーム標準の証明書ストアを使う
- 第 3 引数のメソッドは `ResponseDecoder` に渡す。HEAD と CONNECT の応答を正しく判定するため、送信したリクエストのメソッドを必ず渡す
- 応答の Content-Encoding は gzip / deflate / zstd を自動で展開する。`client::decompressor::supported_encodings()` が返す値を `Accept-Encoding` に使う
- すべての Content-Encoding ヘッダーを受信順に結合し、カンマ区切りのチェーンを適用順の逆に展開する。`identity` はスキップし、未知のコーディングはエラーになる。クライアントのヘッダー解析は ASCII OWS (SP / HTAB) のみを受理する
- 100 Continue や 103 Early Hints は読み飛ばし、101 Switching Protocols は最終応答として扱う
- 接続、TLS ハンドシェイク、1 回の write_all / flush / read の個別タイムアウトは 30 秒
- リクエスト送信の開始からレスポンスのボディ完了までの総時間上限は既定 300 秒 (`ClientConfig::total_timeout`)。connect と TLS ハンドシェイクはこの上限に含まれない
- 総時間上限を変える場合は `ClientConfig` を渡して `client::http_request_with_config()` / `client::https_request_with_config()` を使う。期限を超えると `total timeout exceeded` で失敗する
- `ClientConfig::total_timeout` が 0 の場合は `total_timeout must be greater than zero`、期限を計算できない場合は `total_timeout is too large` で接続前に失敗する
- 展開後のボディサイズは 64 MiB が上限。Content-Encoding のチェーンでは各段で保持する未消費データと各段の累積入力が 64 MiB、チェーン全体で同時に保持するデータ (各段の未消費データと各展開器の内部バッファ) が 128 MiB、全体で受け入れる累積データが 128 MiB、非 identity のコーディング数は 16 が上限
- 展開器単体を使う場合は `client::decompressor::AnyDecompressor::for_encoding()` を使う。単一トークン専用で、未知のエンコーディングはエラーになる。`for_encoding()` は入力を従来どおり `trim()` (Unicode 空白も除去) と ASCII 小文字化してから照合する。zstd 展開器はストリーム終端後の非空入力をエラーにする
  - エラーメッセージには正規化後の値を埋め込み、制御文字、引用符、バックスラッシュなどをエスケープして表示する。引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) などの印字可能な Unicode は保持する
- チェーンを扱う場合は `shiguredo_http11::content_encoding::ContentEncoding::parse` でリストを解析し、`identity` を除いた各コーディングについて `for_encoding` を使って適用順の逆に並べる (上限と終端検証は呼び出し側で必要)

## サーバー

`server::Handler` を実装し、`server::serve_http()` または `server::serve_https()` に渡す。

```rust
use shiguredo_http11::{Request, Response, StatusCode};
use shiguredo_tokio_http11::server::{Handler, ServerConfig, serve_http};
use tokio::net::TcpListener;

struct AppHandler;

impl Handler for AppHandler {
    async fn handle(&self, request: Request) -> Result<Response, shiguredo_tokio_http11::Error> {
        // リクエストヘッダーとボディはサーバーが読み取った状態で渡される
        Ok(Response::with_status(StatusCode::OK)
            .header("Content-Length", "5")?
            .body(b"hello".to_vec()))
    }
}

let listener = TcpListener::bind("127.0.0.1:8080").await?;
let config = ServerConfig::default();
// shutdown_signal() は CTRL+C などの完了で終了する Future に置き換える
serve_http(listener, AppHandler, shutdown_signal(), config).await?;
```

- `serve_http()` / `serve_https()` は `shutdown` の Future が完了するまで接続を受け付ける。完了後は実行中のタスクを `shutdown_timeout` まで待つ
- Keep-Alive、`Connection: close`、リクエストボディの読み取り、`Expect: 100-continue` はサーバーが処理する
- 受理された CONNECT (ヘッダーのみ / `Content-Length: 0`) はサーバーが 501 Not Implemented を返し、接続を閉じる。受理されない CONNECT (content を宣言する場合や Content-Length / Transfer-Encoding が不正な場合) はデコードエラーになり接続を閉じる (HTTP 400 応答は未実装)
- リクエストのヘッダー受信開始から完了までは `request_header_timeout`、ヘッダー完了からボディ完了までは `request_body_timeout`、すべての書き込みは `write_timeout` で打ち切る。パイプラインされた次リクエストは処理開始時点からヘッダーの上限を計測する。`keep_alive_timeout` は接続直後とリクエスト完了後に次のリクエストの先頭バイトを待つアイドル待機にだけ適用する
- `ServerConfig` のデフォルト値
  - `keep_alive_timeout`: 60 秒 (接続直後と次のリクエストの先頭バイトを待つアイドル待機)
  - `request_header_timeout`: 30 秒
  - `request_body_timeout`: 300 秒
  - `write_timeout`: 30 秒
  - `max_requests`: 1 接続あたり 1000
  - `max_connections`: 1024
  - `shutdown_timeout`: 30 秒
  - `tls_handshake_timeout`: 10 秒
- HTTPS では `TlsAcceptor` を渡す。`server::tls::load_tls_acceptor(cert_path, key_path)` で PEM 形式の証明書と秘密鍵から構築できる
- レスポンスの圧縮は自動では行われない。`server::compression` の関数をハンドラー内で使い、`Content-Encoding` とエンコード済みボディを設定する
  - `select_encoding()` は Accept-Encoding の q 値と `identity` / `*` を解釈し、q 値が同じ場合は zstd > gzip > deflate の順で選ぶ
  - `compress_body()` は zstd / gzip / deflate の一括圧縮を行う
  - `encoding_header()` は `x-gzip` などを正規化する
  - 対応するエンコーディングがない場合は `EncodingChoice::NotAcceptable` になる。406 を返すかはハンドラー側で決める
- HTTP-date の整形には `server::date::format_http_date(timestamp)` を使う。値は Unix 時刻の秒
- HEAD リクエストへの応答では、サーバーが `omit_body(true)` を自動設定してボディ送信を抑止する。`body=None` の HEAD 応答では `Content-Length` を自動付与しないため、GET と同じヘッダーを返す場合はハンドラーが `Content-Length` を設定する

## リバースプロキシ

`proxy::serve_proxy()` は downstream の平文 HTTP を受け付け、`ProxyConfig::upstream_url` の upstream へ転送する。upstream は `http://` と `https://` に対応する。

```rust
use shiguredo_tokio_http11::proxy::{ProxyConfig, serve_proxy};
use tokio::net::TcpListener;

let listener = TcpListener::bind("127.0.0.1:8888").await?;
let config = ProxyConfig {
    upstream_url: "https://example.com".to_string(),
    ..ProxyConfig::default()
};
// shutdown_signal() は CTRL+C などの完了で終了する Future に置き換える
serve_proxy(listener, config, shutdown_signal()).await?;
```

- `ProxyConfig` のデフォルト値は upstream URL が `https://example.com`、`max_connections` が 1024、`request_header_timeout` が 30 秒、`request_body_timeout` が 300 秒、`response_header_timeout` が 30 秒、`response_body_timeout` が 300 秒、`read_timeout` が 30 秒、`write_timeout` が 30 秒、`shutdown_timeout` が 30 秒
- `max_connections` は 1 から `Semaphore::MAX_PERMITS` の範囲。範囲外は起動時にエラーになる
- downstream の接続数は `max_connections` で制限する。upstream 接続プールはホストあたり最大 10 接続、アイドル 60 秒、最大生存 300 秒
- リクエストヘッダー、リクエストボディ、upstream のレスポンスヘッダー、upstream のレスポンスボディはそれぞれの `*_timeout` の総時間上限で打ち切る。各 read には `read_timeout` と期限までの残り時間の短い方を、`write_all` / `flush` による書き込みには `write_timeout` を適用する
  - 101 後のトンネル転送では、`read_timeout` を接続全体のアイドルタイムアウトとして適用する。downstream / upstream のいずれかでデータを受信したとき、または書き込みが完了したときに期限を更新し、データの受信も書き込み処理の実行もない状態が `read_timeout` の間続くと閉じる。書き込み処理の実行中は `write_timeout` で有界なため、反対方向の read のアイドルタイムアウトでは打ち切らない。片方向だけが活性のトンネルも維持する
  - 101 後のトンネル転送の `write_all` / `flush` と、EOF 時およびタイムアウト・エラー時の shutdown には `write_timeout` を適用する。片方向が EOF になった場合は書き込み先を shutdown し、逆方向の転送を継続する。タイムアウト時は HTTP エラー応答を送らず、書き込み先を shutdown してから両接続を閉じる。upstream 接続は正常終了・タイムアウトを問わずプールへ返さない
- 以下はプロキシが処理する
  - hop-by-hop ヘッダーの除去と Via ヘッダーの付与
  - absolute-form から origin-form への request-target 変換
  - `Expect: 100-continue` の応答
  - Upgrade リクエストと 101 Switching Protocols 後のトンネル転送
- 受理された CONNECT (ヘッダーのみ / `Content-Length: 0`) はリバースプロキシの対象外で 405 を返して接続を閉じる。受理されない CONNECT (content を宣言する場合や Content-Length / Transfer-Encoding が不正な場合) はデコードエラーになり接続を閉じる (HTTP 400 応答は未実装)
- 起動時の `upstream_url` はスキーム、ホスト、ポートを解析する。不正な URL はエラーになる
- graceful shutdown では新規接続を止め、実行中のタスクと接続プールを待ってから終了する

## URL

`parse_url()` は `http://` / `https://` の URL をパースし、接続用ホスト、Host ヘッダー値、ポート、origin-form のパスを返す。

```rust
use shiguredo_tokio_http11::parse_url;

let url = parse_url("https://example.com:8443/path?q=1")?;
assert_eq!(url.scheme(), "https");
assert_eq!(url.connect_host(), "example.com");
assert_eq!(url.host_header(), "example.com:8443");
assert_eq!(url.port(), 8443);
assert_eq!(url.path(), "/path?q=1");
```

- scheme は必須。省略時や `http` / `https` 以外はエラーになる
- ポート省略時は http が 80、https が 443 になる。パス省略時は `/` になる
- IPv6 リテラルは `connect_host()` が角括弧なし、`host_header()` が角括弧付きになる
- Host ヘッダー値から userinfo を除去する。fragment は `path()` に含めない
- 接続用ホストと Host ヘッダー値を別々に組み立てず、`ParsedUrl` の値をそのまま使う

## 実装時に維持する不変条件

- HTTP の判定は `shiguredo_http11` のエンコーダー・デコーダーに任せ、Tokio 側で独自に再実装しない
- `ResponseDecoder` には必ず送信したリクエストのメソッドを伝える。HEAD / CONNECT の判定が変わる
- クライアント、サーバー、プロキシの接続管理と graceful shutdown は、キャンセルとタイムアウトを含めてテストする
- TLS 設定は rustls の証明書検証を弱めず、テストでも実際の TLS 接続を確認する
- プロキシの hop-by-hop ヘッダー処理、Upgrade、リクエストターゲット変換を変更した場合は、`tokio-http11/tests/proxy*.rs` を更新する
- 圧縮実装を変更した場合は、gzip / deflate / zstd のすべてと、分割入力・小さい出力バッファ・不正データを確認する
- `#![forbid(unsafe_code)]` を維持する

## ソースコードの対応関係

- `tokio-http11/src/client.rs` / `tokio-http11/src/client/transport.rs`: 1 リクエストの送受信と応答デコード
- `tokio-http11/src/client/decompressor.rs`: gzip / deflate / zstd の展開器、`AnyDecompressor`、Content-Encoding のチェーン展開器
- `tokio-http11/src/server.rs`: accept ループ、Keep-Alive、同時接続数、graceful shutdown、`Handler`
- `tokio-http11/src/server/compression.rs`: Accept-Encoding の選択と一括圧縮
- `tokio-http11/src/server/date.rs`: HTTP-date の整形
- `tokio-http11/src/server/tls.rs`: PEM からの TLS アクセプター構築
- `tokio-http11/src/proxy.rs`: 接続プール、転送、Upgrade、同時接続数、graceful shutdown
- `tokio-http11/src/timeout.rs`: server と proxy で共有する期限計算とタイムアウト付き書き込みヘルパー
- `tokio-http11/src/url.rs`: URL 解析、`ParsedUrl`
- `examples/`: `client` / `server` / `proxy` の CLI サンプル
- `tokio-http11/tests/`: コア API を使う結合テストと nginx を使う E2E テスト
- `skills/shiguredo-http11/SKILL.md`: 土台となる Sans I/O ライブラリのガイド

## テストの選択

変更箇所に対応するテストを先に実行する。

- ライブラリ全体: `cargo test -p shiguredo_tokio_http11 --lib`
- クライアント: `cargo test -p shiguredo_tokio_http11 --test client`
- サーバー: `cargo test -p shiguredo_tokio_http11 --test 'server_*'`
- プロキシ: `cargo test -p shiguredo_tokio_http11 --test proxy --test proxy_connection_lifecycle --test proxy_connection_timeout`
- nginx を使う E2E: `cargo test -p shiguredo_tokio_http11 --test 'nginx_*'`
  - Docker (macOS では Apple Container) と curl が必要
- 例のビルド: `cargo build -p examples`
- 全体の確認: `prek run --all-files`

公開 API や挙動を変更した場合は、`CHANGES.md` の `develop` に変更種別を記載する。ドキュメントだけの変更は記載しない。

## 完了前の確認

Rust コードを変更した場合は、リポジトリの `AGENTS.md` と `shiguredo-rust` スキルにも従う。

```bash
cargo fmt --all --check
cargo test -p shiguredo_tokio_http11
cargo test --workspace --exclude shiguredo_tokio_http11
prek run --all-files
```
