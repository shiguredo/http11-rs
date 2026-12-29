# http11-rs

[![crates.io](https://img.shields.io/crates/v/shiguredo_http11.svg)](https://crates.io/crates/shiguredo_http11)
[![docs.rs](https://docs.rs/shiguredo_http11/badge.svg)](https://docs.rs/shiguredo_http11)
[![License](https://img.shields.io/badge/License-Apache%202.0-blue.svg)](https://opensource.org/licenses/Apache-2.0)
[![GitHub Actions](https://github.com/shiguredo/http11-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/shiguredo/http11-rs/actions/workflows/ci.yml)
[![Discord](https://img.shields.io/badge/Discord-%235865F2.svg?logo=discord&logoColor=white)](https://discord.gg/shiguredo)

## About Shiguredo's open source software

We will not respond to PRs or issues that have not been discussed on Discord. Also, Discord is only available in Japanese.

Please read <https://github.com/shiguredo/oss> before use.

## 時雨堂のオープンソースソフトウェアについて

利用前に <https://github.com/shiguredo/oss> をお読みください。

## 概要

Rust で実装された依存 0 かつ Sans I/O な HTTP/1.1 スタイルのテキストプロトコルライブラリです。

## 特徴

- Sans I/O
- no_std 対応
- 依存ライブラリ 0
- unsafe 0
- 構築型によるコンパイル時検査
- 圧縮/展開トレイトの提供

## 使い方

### クライアント

```rust
use shiguredo_http11::{Method, Request, ResponseDecoder};

// リクエストを作成して送信バイト列に変換する
let request = Request::new(Method::GET, "/")?
    .header("Host", "example.com")?
    .header("Connection", "close")?;
let bytes = request.encode()?;

// 受信したレスポンスをデコードする
let mut decoder = ResponseDecoder::new();
decoder.feed(&response_bytes)?;
if let Some(response) = decoder.decode()? {
    println!("{}", response.status_code());
}
```

### サーバー

```rust
use shiguredo_http11::{RequestDecoder, Response, StatusCode};

// 受信したリクエストをデコードする
let mut decoder = RequestDecoder::new();
decoder.feed(&request_bytes)?;
if let Some(request) = decoder.decode()? {
    let response = Response::with_status(StatusCode::OK)
        .header("Content-Type", "text/plain")?
        .body(b"Hello, World!".to_vec());
    let bytes = response.encode()?;
}
```

### ストリーミング

```rust
use shiguredo_http11::ResponseDecoder;

// 受信データをデコーダーの内部バッファへ直接書き込む
let mut decoder = ResponseDecoder::new();
let buf = decoder.mut_buf(8192)?;
let n = stream.read(buf)?;
decoder.advance_buf(n);

// ヘッダーをデコードし、ボディを断片ごとに処理する
if decoder.decode_headers()?.is_some() {
    while let Some(data) = decoder.peek_body() {
        let len = data.len();
        // ボディデータを処理する
        decoder.consume_body(len)?;
    }
}
```

### ストリーミング送信

```rust
use shiguredo_http11::{Response, StatusCode, encode_chunk};

// ヘッダーを先に送信する
let response = Response::with_status(StatusCode::OK)
    .header("Transfer-Encoding", "chunked")?;
let headers = response.encode_headers()?;

// ボディをチャンクごとに送信する
let chunk = encode_chunk(b"Hello, ");
let last = encode_chunk(b"");
```

### ヘッダー / ボディの変更

```rust
// 受信したリクエストのヘッダーを書き換える
request.set_header("Host", "example.com")?;
request.add_header("X-Example", "value")?;

// ボディを差し替える
request.set_body(b"new body".to_vec());
```

### 圧縮 / 展開

```rust
use shiguredo_http11::{ResponseDecoder, ResponseEncoder};

// 展開器を組み込んだデコーダー
let decoder = ResponseDecoder::with_decompressor(MyDecompressor::new());

// 圧縮器を組み込んだエンコーダー
let encoder = ResponseEncoder::with_compressor(MyCompressor::new());
```

## HTTP/1.1

- Transfer-Encoding (chunked、トレーラー)
- Content-Length
- Connection (Keep-Alive / close)
- ボディ処理 (1xx / 204 / 304 / HEAD / CONNECT)
- ヘッダー (大文字小文字を区別しない比較、複数値、サイズ制限)
- キャッシュ (Cache-Control / Age / Expires)
- 条件付きリクエスト (ETag / If-Match / If-None-Match / If-Modified-Since / If-Unmodified-Since / If-Range)
- Range リクエスト (Range / Content-Range / Accept-Ranges)
- 認証 (Basic / Digest / Bearer)
- URI (RFC 3986 のパース、パーセントエンコーディング、正規化)
- その他のヘッダー (Content-Type / Content-Encoding / Content-Disposition / Cookie / Host / Multipart / Trailer / Expect / Upgrade / Digest / Accept-Query)
- コンテントネゴシエーション (Accept / Accept-Encoding / Accept-Language / Vary)
- セキュリティ (Response Splitting / Request Smuggling 対策)
- 制限 (DoS 対策)
  - 最大バッファサイズ 64 KB、最大ヘッダー数 100、最大ヘッダー行長 8 KB、最大ボディサイズ 10 MB、最大チャンクサイズ行長 64 bytes
  - 上限はデコーダーごとに変更可能
- 既知の制限事項
  - obs-text の非 UTF-8 バイト列はヘッダー値として拒否
  - multipart のパートヘッダーは folding (行頭 SP / HTAB の継続行) を展開せず拒否し、field-name と colon の間の空白も拒否する (RFC 5322 Section 2.2.3 の folding と Section 4.5.8 の obsolete syntax を受理しない意図的な厳格化)
  - multipart の field-name は RFC 9110 Section 5.6.2 の token として検証し、RFC 5322 Section 3.6.8 の ftext では許容される一部の文字を拒否する
  - multipart の Content-Type / Content-Disposition / 限定的に認められる Content-Transfer-Encoding 以外のパートヘッダーも `Part::headers` に保持して公開する (RFC 7578 Section 4.8 の MUST ignore との既知の差分)。`MultipartBuilder` は `Part::headers` をそのまま再出力する

## Tokio 統合ライブラリ

`tokio-http11/` に Tokio ベースの HTTP/1.1 クライアント / サーバー / リバースプロキシを実装するためのクレートがあります。パッケージ名は `shiguredo_tokio_http11` です。

- HTTP / HTTPS クライアント
- Keep-Alive、TLS、圧縮に対応した HTTP サーバー
- 接続プールと Upgrade に対応したリバースプロキシ

## サンプル

`examples/` に CLI サンプルがあります。使い方は [examples/README.md](examples/README.md) を参照してください。

## 規格書

本リポジトリが準拠している RFC 一覧です。

- RFC 3986 - Uniform Resource Identifier (URI): Generic Syntax
  - <https://datatracker.ietf.org/doc/html/rfc3986>
- RFC 6265 - HTTP State Management Mechanism
  - <https://datatracker.ietf.org/doc/html/rfc6265>
- RFC 6266 - Use of the Content-Disposition Header Field in the Hypertext Transfer Protocol (HTTP)
  - <https://datatracker.ietf.org/doc/html/rfc6266>
- RFC 6750 - The OAuth 2.0 Authorization Framework: Bearer Token Usage
  - <https://datatracker.ietf.org/doc/html/rfc6750>
- RFC 7578 - Returning Values from Forms: multipart/form-data
  - <https://datatracker.ietf.org/doc/html/rfc7578>
- RFC 7616 - HTTP Digest Access Authentication
  - <https://datatracker.ietf.org/doc/html/rfc7616>
- RFC 7617 - The 'Basic' HTTP Authentication Scheme
  - <https://datatracker.ietf.org/doc/html/rfc7617>
- RFC 8187 - Indicating Character Encoding and Language for HTTP Header Field Parameters
  - <https://datatracker.ietf.org/doc/html/rfc8187>
- RFC 9110 - HTTP Semantics
  - <https://datatracker.ietf.org/doc/html/rfc9110>
- RFC 9111 - HTTP Caching
  - <https://datatracker.ietf.org/doc/html/rfc9111>
- RFC 9112 - HTTP/1.1
  - <https://datatracker.ietf.org/doc/html/rfc9112>
- RFC 9530 - Digest Fields
  - <https://datatracker.ietf.org/doc/html/rfc9530>
- RFC 9651 - Structured Field Values for HTTP
  - <https://datatracker.ietf.org/doc/html/rfc9651>
- RFC 10008 - The HTTP QUERY Method
  - <https://datatracker.ietf.org/doc/html/rfc10008>

## ライセンス

Apache License 2.0

```text
Copyright 2026 Shiguredo Inc.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```
