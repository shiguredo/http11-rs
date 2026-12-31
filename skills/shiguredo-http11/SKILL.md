---
name: shiguredo-http11
description: |
    Rust ライブラリ shiguredo_http11 を利用または変更するためのリポジトリ固有ガイド。
    HTTP/1.1 のリクエストとレスポンスのエンコード・デコード、ストリーミング処理、ヘッダーパース、圧縮トレイト、DecoderLimits、RFC 準拠と制限を扱う。
    shiguredo_http11、http11-rs、HTTP/1.1 の実装や利用に関する質問・変更時に使用する。
license: Apache-2.0
compatibility: Rust 1.95 以降と Cargo が必要。
metadata:
    github-repo: https://github.com/shiguredo/http11-rs
    github-path: skills/shiguredo-http11
---

# shiguredo_http11

`shiguredo_http11` の実際の API とリポジトリ構造に基づいて作業する。
一般的な HTTP/1.1 ライブラリの知識から API や挙動を推測しない。

## ライブラリの前提

- ルートクレートは `#![no_std]` で、ヒープ割り当てに `alloc` を使用する
- 通常依存は 0 で、`#![forbid(unsafe_code)]` により unsafe 0
- MSRV は Rust 1.95、エディションは Rust 2024
- Sans I/O。ソケットなどの I/O は扱わず、バイト列の供給と取り出しは呼び出し側が行う
- HTTP/1.1 を主対象とし、RTSP/1.0 / RTSP/2.0 などのテキストプロトコルにも利用できる
- 公開 enum に `#[non_exhaustive]` は付いていない
- バージョンは 2026.7.0-canary.4

## API の選択

- メッセージ全体をエンコードする: `Request` / `Response` の builder と `encode()` / `encode_headers()`
- 全体をまとめてエンコードする関数は `encode_request()` / `encode_response()` で、ヘッダーだけなら `encode_request_headers()` / `encode_response_headers()`、チャンクなら `encode_chunk()` / `encode_chunks()` を使う
- 受信データをまとめてデコードする: `RequestDecoder` / `ResponseDecoder` の `feed()` と `decode()`
- 大きなボディを逐次処理する: `decode_headers()` 後の `peek_body()` / `consume_body()` / `progress()`
- デコーダーの内部バッファへ直接読み込む: `mut_buf()` / `advance_buf()` / `available_buf()`
- 個別のヘッダー値を解析する: 各ヘッダーモジュールの型
- 圧縮・展開を組み込む: `compression` の `Compressor` / `Decompressor` 実装

## エンコード

```rust
use shiguredo_http11::{Method, Request, Response, StatusCode};

// リクエストを構築して送信バイト列に変換する
let request = Request::new(Method::GET, "/")?
    .header("Host", "example.com")?
    .header("Connection", "close")?;
let bytes = request.encode()?;

// レスポンスを構築して送信バイト列に変換する
let response = Response::with_status(StatusCode::OK)
    .header("Content-Type", "text/plain")?
    .body(b"Hello, World!".to_vec());
let bytes = response.encode()?;
```

- メソッドは `Method` の定数、ヘッダー名は `HeaderName` を渡す。リテラルは `'static str` / `'static [u8]` から `Method` / `HeaderName` へ変換できる
- 動的なメソッド名・ヘッダー名は `Method::new` / `HeaderName::new` で構築し、`Result` を処理する。`from_static` は `const fn` で、不正な入力は panic するためランタイム入力には使わない
- HTTP/1.1 リクエストには Host ヘッダーが必要。HTTP/1.0 では Host は任意だが、存在する場合の重複と不正値は拒否する
- absolute-form の authority と Host の不一致、CONNECT の authority と Host の不一致、http/https URI の userinfo、空 host はエラーになる
- CONNECT の authority-form は `uri-host ":" port` であり、host 部や port 部の余分なコロン、空 port、userinfo を含む target はデコーダーとエンコーダーの両方で拒否する
- `Transfer-Encoding` と `Content-Length` の同時指定は拒否する
- 送信側 (エンコーダー) は Content-Length を出現順に検証し、重複を検出するまでの行に ABNF 違反または
  u64 として解釈できない値がある場合は `InvalidContentLengthValue`、他の検証エラーが先行する場合を除き、
  2 行目以降の有効な Content-Length は同じ値でも `DuplicateContentLength` にする (304 でも検証する)。
  304 の Content-Length は仮想的な 200 応答の表現長として設定できるが、ボディ長との一致検証は行わない
- HTTP/1.1 の非 CONNECT リクエストでは、有効な Transfer-Encoding が chunked 以外のコーディングを含む場合の扱いを 400 / 501 で区別する (デコーダーはエラー種別、エンコーダーは `InvalidHeaderValue` の value で区別する)
  - デコーダーは chunked が最終で他のコーディングを含む場合 (`gzip, chunked`) に `Error::UnsupportedTransferCoding` (RFC 9112 Section 6.1 の 501 相当)、chunked がないか最終でない場合 (`gzip` / `chunked, gzip`) に `Error::InvalidData("invalid Transfer-Encoding: chunked must be the final coding")` (RFC 9112 Section 6.3 item 4 の 400 相当) を返す
  - CONNECT リクエストと HTTP/1.1 以外のリクエストでは `UnsupportedTransferCoding` を返さず、chunked 以外のコーディングを既存の `Error::InvalidData("invalid Transfer-Encoding: unsupported coding")` にする
  - 構文エラー (不正 token、パラメータ ABNF 違反、chunked のパラメータ、圧縮コーディングのパラメータ、重複 chunked) は分類より先に返る。デコーダーでは `Error::InvalidData`、エンコーダーでは `InvalidHeaderValue` の value になる。送信者向けの BWS も分類より先に返る。混在入力では CONNECT リクエストと HTTP/1.1 以外のリクエストでも構文エラーが優先される
  - パラメータは RFC 9110 Section 10.1.4 の ABNF で検証し、quoted-string 内のカンマとセミコロンを考慮してリストとパラメータを分割する
    - 未知の transfer-coding の正当な token / quoted-string パラメータは受信者とレスポンスエンコーダーで受理する (リクエストエンコーダーは分類結果に応じて unsupported coding または framing fault として拒否する)
    - chunked は RFC 9112 Section 7.1、圧縮コーディング (compress / x-compress / deflate / gzip / x-gzip) は RFC 9112 Section 7.2 に従ってパラメータを拒否する
  - 受信者 (デコーダーと `HttpHead::is_chunked`) は RFC 9110 Section 5.6.3 の BWS (`=` 前後の OWS) を受理する。送信者 (エンコーダー) は BWS を生成してはならない (MUST NOT) ため、パラメータの `=` 前後の OWS を拒否する
    - 送信者向け検証では、同一の transfer-coding 要素内でパラメータ ABNF 違反と chunked のパラメータエラーが BWS より先、BWS が圧縮コーディングのパラメータ拒否より先に返る。要素をまたぐ場合はトークン順のエラー優先に従う
  - `HttpHead::is_chunked()` はヘッダー値だけを判定し、パラメータ ABNF 違反や圧縮コーディングのパラメータでは false、受信者の BWS は受理する。version 検査、HEAD / 304 の bodyless 判定、Transfer-Encoding と Content-Length の共存チェックは行わず、`BodyKind` と一般に一致しない
  - 空または空要素だけの Transfer-Encoding は、CONNECT と HTTP/1.1 以外も含めて、Content-Length と共存すれば共存エラー、なければ既存の `Error::InvalidData("invalid Transfer-Encoding: empty or no final chunked coding")` になる
  - 未対応コーディングや framing fault はヘッダー段階で返り、リクエストボディを読み切らないため、呼び出し側は応答後に接続を閉じる (RFC 9112 Section 9.3)
  - リクエストのエンコーダーは chunked 以外の Transfer-Encoding と chunked が最終でない値を `InvalidHeaderValue` で拒否し、`gzip, chunked` を生成しない
    - HTTP/1.1 非 CONNECT リクエストの `InvalidHeaderValue` の value は、`gzip, chunked` が `unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)`、`gzip` / `chunked, gzip` が `invalid data: invalid Transfer-Encoding: chunked must be the final coding` になる
    - CONNECT と HTTP/1.1 以外は既存の `invalid data: invalid Transfer-Encoding: unsupported coding`、空の TE は既存の `empty or unsupported Transfer-Encoding` を維持する
  - chunked 指定時は body の有無に関係なく chunked フレーミングと終端チャンクを生成する
- Transfer-Encoding は HTTP/1.1 完全一致以外の version では送信側 (`encode_request` / `encode_request_headers` / `encode_response` / `encode_response_headers`) も受信側 (レスポンスの HEAD / 1xx / 204 / 304 と CONNECT 2xx を含む) も拒否する
  - version 検査で拒否する場合のエンコーダーのエラーは `InvalidHeaderValue`、デコーダーは `InvalidData` を返し、空の Transfer-Encoding も拒否する。デコーダーで version 検査より先に chunked 以外のコーディングを検出した場合は、既存の unsupported coding の `InvalidData` になる
  - エンコーダーでは version 検査より先に Transfer-Encoding の構文検証 (パラメータ ABNF 違反、BWS など) を行い、エラー時は `InvalidHeaderValue` を返す
  - エンコーダーでは、TE 構文検証が通った入力に対して version 検査より先に既存の検証が該当する場合はそのエラーを返す
    - CONNECT は `ConnectRequestWithContent`、1xx / 204 / 空ボディの 205 は `ForbiddenTransferEncoding`、TE と CL の共存は `ConflictingTransferEncodingAndContentLength`、205 の非空ボディは `encode_response` で `ForbiddenBodyFor205`、リクエストの空 TE は `InvalidHeaderValue` の既存 value
  - 受信側で version 検査のエラーになった場合は framing fault であり、呼び出し側が接続を閉じる責務を持つ (RFC 9112 Section 6.1)
- エンコーダーの HTTP/1.1 レスポンスでは、1xx / 204 / 205 を除く空の Transfer-Encoding を受理する (304 と HEAD はボディを抑止する)。1xx / 204 と空ボディの 205 の空の Transfer-Encoding は `ForbiddenTransferEncoding` になる (205 の非空ボディは `encode_response` が `ForbiddenBodyFor205`、`encode_response_headers` が `ForbiddenTransferEncoding` を返す)
- デコーダーの HTTP/1.1 レスポンスでは、HEAD 応答と 304 は Content-Length と Transfer-Encoding の構文・重複・共存を検証したうえで `BodyKind::None` を返す。1xx / 204 は CONNECT 2xx を除き Content-Length と Transfer-Encoding を拒否する。CONNECT 2xx は `BodyKind::Tunnel` になる。205 を含むそれ以外の空の Transfer-Encoding は close-delimited として受理する
  - 1xx / 204 の禁止ヘッダーや HEAD / 304 の不正なフレーミングヘッダーのエラーは framing fault であり、呼び出し側が接続を閉じる責務を持つ
- エンコーダーは CONNECT リクエストでヘッダーのみ、単一の `Content-Length: 0`、空ボディだけを受理する
- エンコーダーは CONNECT リクエストの 0 以外の Content-Length、空でないボディ、有効な Transfer-Encoding を `ConnectRequestWithContent` で拒否する
- CONNECT リクエストの Content-Length カンマ区切り `0, 0` は `InvalidContentLengthValue`、
  重複ヘッダー行は同じ値でも `DuplicateContentLength` (重複を検出するまでの行に ABNF 違反または u64 として解釈できない値がある場合は `InvalidContentLengthValue`)、
  Transfer-Encoding の構文違反と未対応 coding は `InvalidHeaderValue`、
  有効な `Transfer-Encoding: chunked` と Content-Length の共存は `ConflictingTransferEncodingAndContentLength` を優先して返す。
  未対応 coding や framing fault は共存エラーより先に `InvalidHeaderValue` になる
- デコーダーは CONNECT リクエストでヘッダーのみと `Content-Length: 0` を受理する。RFC 9112 Section 6.3 item 5 の受信者向け例外として同一値の複数 Content-Length ヘッダー行とカンマ区切り `0, 0` も受理し、Transfer-Encoding と 0 以外の Content-Length を拒否する。
  - Transfer-Encoding の構文エラーがない場合、chunked 以外のコーディングを含む場合は `invalid Transfer-Encoding: unsupported coding` の `InvalidData` になり、`UnsupportedTransferCoding` は返さない
  - 重複 Content-Length の受理は送信側 (エンコーダー) が RFC 9110 Section 5.3 に従って拒否するのと非対称だが意図的である
- HTTP/1.1 のレスポンスでは、構文エラーがない場合、chunked 以外の Transfer-Encoding を close-delimited として扱い、body を生のまま送る。1xx / 204 は Transfer-Encoding と Content-Length を拒否し、205 は非空ボディと Transfer-Encoding を拒否する (エンコーダーでは Transfer-Encoding の構文検証が通った後に拒否する)
- 空の reason phrase は `Response::new` / `Response::with_version` で許容する
- レスポンスの `body=None` は `encode_response` / `Response::encode` で、ボディを許すステータス (1xx / 204 / 304 以外。205 を含む) かつ Content-Length / Transfer-Encoding なし、
  `omit_body(true)` でない場合に `Content-Length: 0` を自動付与する。`body=None` は「ボディを送る意図がない」のまま維持され、`body_bytes()` では `Some(vec![])` と区別できるが、
  ボディを許すステータスのワイヤ上はどちらも `Content-Length: 0` になる
- `encode_response_headers` / `Response::encode_headers` は Content-Length を自動付与しない。`body=None` 200 でも Content-Length を付与しない点が `encode_response` と異なる。既存の Content-Length は `encode_response` と同じ検証を受ける (1xx / 204 の禁止、205 の 0 以外の禁止と 304 の例外を含む)
- 205 は RFC 9110 Section 15.3.6 で content 生成が禁止されており、既存実装は Content-Length を 0 に限定する。
  Content-Length / Transfer-Encoding がなく `omit_body(true)` でない `body=None` では、205 でも `Content-Length: 0` を自動付与する。
  1xx / 204 / 304 は自動付与しない (1xx / 204 は Content-Length 禁止、304 は手動 Content-Length を仮想的な 200 応答の表現長として受理する)
- `omit_body(true)` は body が `None` または `Some(vec![])` のとき Content-Length の自動付与と chunked 終端チャンク出力を抑止し、既存の Content-Length の保持と手動設定を許可する。
  body が非空なら Content-Length は body 長から自動付与される。1xx / 204 / 205 / 304 の既存の禁止・制限は優先される
- HEAD 応答で body を送らない場合は `omit_body(true)` を使う。1xx / 204 / 304 の body はエンコーダーが自動的に抑止する。
  HEAD 応答をデコードして再エンコードする場合は呼び出し側が常に `omit_body(true)` を設定する。
  未設定時の挙動は次のとおり (1xx / 204 / 205 / 304 の既存の検証と制限は優先される)。
  Content-Length / Transfer-Encoding がなければボディを許すステータス (1xx / 204 / 304 以外。205 を含む) では `Content-Length: 0` を自動付与し、1xx / 204 / 304 では付与しない。
  既存の Content-Length N は 1xx / 204 なら `ForbiddenContentLength`、205 なら前後の OWS を除いた値が `0` なら受理・それ以外は `ForbiddenContentLength`、304 なら ABNF / 重複ヘッダー行の検証のみで受理する。
  それ以外のボディを許すステータスで N != 0 の場合は `ContentLengthMismatch` になる。
  Transfer-Encoding の構文検証が通った場合、1xx / 204 / 205 なら `ForbiddenTransferEncoding`、304 なら終端チャンクを出力せず、それ以外のボディを許すステータスでは chunked なら終端チャンクを出力する (chunked 以外は close-delimited のまま body を出力しない)。
  `omit_body(true)` なら chunked 終端チャンク出力を抑止し、body が空なら Content-Length の自動付与も抑止し、body が非空なら body 長から自動付与する。
  ボディを許すステータスと 304 では既存の Content-Length を保持でき、手動で表現長を設定できる (1xx / 204 / 205 / 304 の既存の禁止・制限は優先される)
- CONNECT 2xx 応答は RFC 9110 Section 9.3.6 により Transfer-Encoding / Content-Length を送信できない。
  再エンコードでは `encode_response_headers` を使うか、body が空 (`None` または `Some(vec![])`) の場合は `omit_body(true)` で自動付与を避け、呼び出し側が両ヘッダーを持たないことを保証する

### 共通の型

- `HeaderName` / `Method` / `Scheme` は構築時に検証する型。`from_static()` は `const fn`、`new()` は `Result` を返す
- `Method` は `GET`、`POST`、`PUT`、`DELETE`、`HEAD`、`OPTIONS`、`CONNECT`、`TRACE`、`PATCH`、`QUERY` の定数を持つ
- `StatusCode` は IANA 登録済みのステータスコードを定数で提供する。`StatusClass` は 1xx から 5xx のクラス分類を扱う
- `Scheme` は `HTTP`、`HTTPS`、`WS`、`WSS`、`RTSP` の定数を持つ

## デコード

```rust
use shiguredo_http11::{RequestDecoder, ResponseDecoder};

// リクエストをまとめてデコードする
let request_bytes = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
let mut decoder = RequestDecoder::new();
decoder.feed(request_bytes)?;
let request = decoder.decode()?.expect("リクエストが揃っている");

// レスポンスをまとめてデコードする
let response_bytes = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
let mut decoder = ResponseDecoder::new();
decoder.feed(response_bytes)?;
let response = decoder.decode()?.expect("レスポンスが揃っている");
assert_eq!(response.status_code(), 200);
```

- `decode()` はメッセージが揃うまで `Ok(None)` を返す。ストリーミング API と混在使用するとエラーになる
- `RequestDecoder` / `ResponseDecoder` は `NoCompression` をデフォルトの展開器として持つ。展開器を差し替える場合は `with_decompressor()` を使う
- `decode_headers()` はヘッダーのみをデコードし、`(RequestHead または ResponseHead, BodyKind)` を返す
- `BodyKind` は `ContentLength(u64)` / `Chunked` / `CloseDelimited` / `Tunnel` / `None`
- `BodyProgress` は `Advanced` / `NeedData` / `Complete { trailers }`。`Advanced` の直後は `peek_body()` / `consume_body()` / `progress()` を続けて呼び、`NeedData` なら追加の `feed()` が必要になる
- `RequestHead` はメソッド・URI・バージョン、`ResponseHead` はステータスコード・reason phrase・バージョンとヘッダーを保持する。`HttpHead` トレイトはヘッダー参照と接続判定を共通化する
- `RequestHead` は `into_method()` / `into_uri()` / `into_version()` / `into_headers()` / `into_parts()`、`ResponseHead` は `into_version()` / `into_reason_phrase()` / `into_headers()` / `into_parts()` を持つ。大きなヘッダーを保持したくない場合はこれらで所有権を取り出す

### ストリーミング

```rust
use shiguredo_http11::ResponseDecoder;

// 受信データをデコーダーの内部バッファへ直接読み込む
// 受信とデコードは完了するまで繰り返す
let mut decoder = ResponseDecoder::new();
let want = decoder.available_buf().min(8192);
let buf = decoder.mut_buf(want)?;
let n = stream.read(buf)?;
decoder.advance_buf(n);

// ヘッダーをデコードしてから、ボディを取得できた分だけ処理する
if let Some((_head, _body_kind)) = decoder.decode_headers()? {
    while let Some(data) = decoder.peek_body() {
        let len = data.len();
        // ここで data を処理する
        decoder.consume_body(len)?;
    }
}

```

- ソケットから直接 read する場合は `mut_buf()` / `advance_buf()` を使う。既にメモリ上にある `&[u8]` を投入する場合は `feed()` を使う
- `feed_unchecked()` は `max_buffer_size` の検査をスキップする。信頼済み入力かテスト用途にだけ使う
- `decode()` でまとめてデコードする場合は、`Ok(Some(...))` が返るまで `feed()` または `mut_buf()` / `advance_buf()` でデータを追加する
- `decode_headers()` 後に `decode()` を呼ぶとエラーになる。まとめてデコードするかストリーミング API のどちらか一方に統一する

### HEAD と CONNECT

- HEAD 応答をデコードする場合は、`ResponseDecoder::set_request_method("HEAD")` を設定する。HTTP/1.1 の HEAD 応答では Content-Length と Transfer-Encoding の構文・重複・共存を検証し、有効なら `BodyKind::None` になる。不正な値はエラーになり、1xx / 204 に Content-Length や Transfer-Encoding が付いている場合もエラーになる。HTTP/1.1 以外の version で Transfer-Encoding が付いている場合はエラーになる
- CONNECT の 2xx 応答では `set_request_method("CONNECT")` を設定する。HTTP/1.1 の CONNECT 2xx 応答では Transfer-Encoding と Content-Length を無視して `BodyKind::Tunnel` になる。HTTP/1.1 以外の version で Transfer-Encoding が付いている場合はエラーになる
- トンネルモードでは `decode()` を使えない。`is_tunnel()` を確認し、`take_remaining()` でバッファの残りデータを取り出してトンネルへ転送する

### close-delimited ボディ

`ResponseDecoder` で Content-Length がなく、Transfer-Encoding がないか chunked で終わらない、ボディを持つ非 CONNECT 2xx レスポンスは `BodyKind::CloseDelimited` になる。CONNECT 2xx は `BodyKind::Tunnel`、HEAD 応答と 1xx / 204 / 304 は `BodyKind::None` になる。
ただし 1xx / 204 は Content-Length を拒否し、HTTP/1.1 では Transfer-Encoding も拒否する。HEAD 応答と 304 は Content-Length と Transfer-Encoding の構文・重複・共存を検証する。HTTP/1.1 以外の version で Transfer-Encoding が付いている場合は version 検査のエラーになる。

- 接続が閉じたら `mark_eof()` を呼ぶ。EOF 後も未消費のバッファデータは `peek_body()` / `consume_body()` で取得でき、すべて消費すると完了する
- `decode()` で close-delimited 応答を処理している途中で接続が閉じた場合は `mark_eof()` を呼び、再度 `decode()` を呼ぶ
- EOF は 1xx の完了を経て最終応答へ引き継がれる。完了済みの非 1xx 応答の後に後続データがない待機状態で通知された EOF は、次の応答へ持ち越さない
- 未消費データが残る間は `is_close_delimited()` が true を維持する。`reset()` で EOF をクリアする
- `take_remaining()` で待機状態の残留バッファを破棄した場合は EOF もクリアされる

## ヘッダーパース

各ヘッダー値は専用の型でパースできる。

| モジュール | 主な型 | RFC |
| --- | --- | --- |
| `accept` | `Accept`, `AcceptCharset`, `AcceptEncoding`, `AcceptLanguage`, `QValue` | RFC 9110 |
| `accept_query` | `AcceptQuery`, `MediaRangeItem`, `AcceptQueryError` | RFC 10008, RFC 9651 |
| `auth` | `BasicAuth`, `DigestAuth`, `DigestChallenge`, `BearerToken`, `BearerChallenge`, `WwwAuthenticate`, `Authorization`, `AuthChallenge`, `ProxyAuthorization`, `ProxyAuthenticate` | RFC 7617, 7616, 6750 |
| `cache` | `CacheControl`, `Age`, `Expires` | RFC 9111 |
| `conditional` | `IfMatch`, `IfNoneMatch`, `IfModifiedSince`, `IfUnmodifiedSince`, `IfRange` | RFC 9110 |
| `content_disposition` | `ContentDisposition`, `DispositionType`, `DispositionTypeToken`, `ContentDispositionError` | RFC 6266 |
| `content_encoding` | `ContentEncoding`, `ContentCoding`, `ContentCodingToken`, `ContentEncodingError` | RFC 9110 |
| `content_language` | `ContentLanguage` | RFC 9110 |
| `content_location` | `ContentLocation` | RFC 9110 |
| `content_type` | `ContentType` | RFC 9110 |
| `cookie` | `Cookie`, `SetCookie`, `SameSite` | RFC 6265 |
| `date` | `HttpDate`, `DateError` | RFC 9110 |
| `digest_fields` | `ContentDigest`, `ReprDigest`, `WantContentDigest`, `WantReprDigest` | RFC 9530 |
| `etag` | `EntityTag`, `ETagList` | RFC 9110 |
| `expect` | `Expect`, `Expectation` | RFC 9110 |
| `host` | `Host` | RFC 9110 |
| `multipart` | `MultipartParser`, `MultipartBuilder`, `Part` | RFC 7578 |
| `range` | `Range`, `RangeSpec`, `ContentRange`, `AcceptRanges` | RFC 9110 |
| `request_target` | `RequestTargetForm` | RFC 9112 |
| `trailer` | `Trailer` | RFC 9110, 9112 |
| `upgrade` | `Upgrade`, `Protocol` | RFC 9110 |
| `uri` | `Uri`, `UriError`, `percent_encode()`, `percent_decode()`, `resolve()`, `normalize()` | RFC 3986 |
| `vary` | `Vary` | RFC 9110 |

- `ContentType::new` / `ContentType::with_parameter`、`Part::file`、`MultipartBuilder::file_field`、`SetCookie::with_domain` / `SetCookie::with_path` は入力を検証して `Result` を返す
- `DispositionType::Unknown` は検証済みの `DispositionTypeToken` だけを保持する。`DispositionTypeToken::new` は空文字列や tchar 以外の文字を含む値を `ContentDispositionError::InvalidDispositionType` で拒否し、ASCII 大文字は小文字化して保持する
- `ContentCoding::Other` は検証済みの `ContentCodingToken` だけを保持する。`ContentCodingToken::new` は空文字列や tchar 以外の文字を含む値を `ContentEncodingError::InvalidEncoding` で拒否し、ASCII 大文字は小文字化して保持する
- rfc850-date を扱う `HttpDate::parse_rfc850`、`SetCookie::parse`、`Expires::parse`、`IfModifiedSince::parse`、`IfUnmodifiedSince::parse`、`IfRange::parse` は `reference_year: u16` を受け取る。現在年は呼び出し側が渡す
- `SetCookie::parse` などの日付を含むヘッダーは、内部で `HttpDate::parse` が返す `DateError::Rfc850Date` を検知して `parse_rfc850` にフォールバックする
- `UriError::InvalidCharacter` は存在しない。URI の文字種ごとのエラーは `InvalidPathCharacter` / `InvalidQueryCharacter` / `InvalidFragmentCharacter` などになる

## 圧縮トレイト

`shiguredo_http11` 本体は圧縮実装を含まない。`compression` モジュールの `Compressor` / `Decompressor` トレイトを実装して組み込む。

- `Compressor` は `compress()`、`finish()`、`reset()` を持つ
- `Decompressor` は `decompress()`、`reset()` を持つ。空入力でもエラーを返してはならず、内部バッファの出力や終端通知に使われる
- `CompressionStatus` は `Continue` / `Complete` / `OutputFull` と `consumed` / `produced` を持ち、`consumed()` / `produced()` / `is_complete()` / `is_output_full()` を提供する
- `CompressionError` は `BufferTooSmall { required, available }` / `InvalidData(String)` / `Internal(String)` / `UnexpectedEof` / `AlreadyFinished`
- デコーダーは Keep-Alive のメッセージ境界で `Decompressor::reset()` を自動的に呼ぶ
- `RequestEncoder` / `ResponseEncoder` は `Compressor` を保持し、`compress_body()` / `finish()` / `reset()` を提供する。圧縮器なしの `RequestEncoder::new()` / `ResponseEncoder::new()` は `NoCompression` を使う
- リポジトリ内では `shiguredo_tokio_http11` が `noflate` (gzip / deflate) と `shiguredo_zstd` (zstd) の実装を持つ。`examples` は最小の HTTP/HTTPS デモに縮小しており、圧縮実装を持たない
- 圧縮付きデコードでは `peek_body_decompressed()` を使い、返された `CompressionStatus::consumed()` の分だけ `consume_body()` で消費する

## 制限

`DecoderLimits` のデフォルト値は次のとおり。

| フィールド | デフォルト値 | 説明 |
| --- | --- | --- |
| `max_buffer_size` | 64 KB | デコーダーの内部バッファ上限 |
| `max_headers_count` | 100 | 最大ヘッダー数 |
| `max_header_line_size` | 8 KB | 最大ヘッダー行長 |
| `max_start_line_size` | 8 KB | 最大 start-line 長 |
| `max_body_size` | 10 MB | 最大ボディサイズ |
| `max_chunk_line_size` | 64 bytes | 最大チャンクサイズ行長 |

```rust
use shiguredo_http11::{DecoderLimits, RequestDecoder};

// ボディサイズの上限だけを変更する
let limits = DecoderLimits {
    max_body_size: 100 * 1024 * 1024,
    ..DecoderLimits::default()
};
let mut decoder = RequestDecoder::with_limits(limits);

// 上限なしは信頼済み入力かテスト用途にだけ使う
let decoder = RequestDecoder::with_limits(DecoderLimits::unlimited());
```

- 上限超過は `Error::BufferOverflow`、`TooManyHeaders`、`HeaderLineTooLong`、`StartLineTooLong`、`BodyTooLarge`、`ChunkLineTooLong` になる
- `DecoderLimits::unlimited()` はボディ上限を `u64::MAX`、それ以外を `usize::MAX` に設定する。未信頼入力ではメモリ使用量を制限できず OOM の原因になる

## エラー

`Error` はデコードと実行時のエラー、`EncodeError` はエンコード時の検証エラーを表す。

- `Error`: `InvalidData(String)` / `UnsupportedTransferCoding` / `BufferOverflow { size, limit }` / `TooManyHeaders { count, limit }` / `HeaderLineTooLong { size, limit }` / `StartLineTooLong { size, limit }` / `BodyTooLarge { size, limit }` / `ChunkLineTooLong { size, limit }` / `Compression(CompressionError)`
- `EncodeError` は次の検証エラーを持つ
  - メソッド・バージョン・request-target: `InvalidMethod { method }` / `InvalidRequestTarget { uri }` / `InvalidVersion { version }` / `InvalidRequestTargetForm { method, uri }`
  - ヘッダー: `InvalidHeaderName { name }` / `InvalidHeaderValue { name, value }` / `InvalidContentLengthValue { value }` / `DuplicateContentLength`
  - Host: `MissingHostHeader` / `DuplicateHostHeader` / `InvalidHostHeader { value }` / `HostAuthorityMismatch { host, authority }` / `NonEmptyHostWithoutAuthority { host, uri }` / `EmptyHostInHttpUri { uri }` / `UserinfoInHttpUri { uri }`
  - ステータスとボディ: `InvalidStatusCode { code }` / `InvalidReasonPhrase { phrase }` / `ForbiddenBodyFor205` / `ForbiddenContentLength { status_code }` / `ForbiddenTransferEncoding { status_code }` / `ContentLengthMismatch { header_value, body_length }`
  - フレーミング: `ConflictingTransferEncodingAndContentLength` / `ConnectRequestWithContent`

`encode_request()` / `encode_response()` は Host の有無、Transfer-Encoding と Content-Length の競合、
Content-Length の ABNF と重複ヘッダー行 (同じ値でも拒否、304 を含む)、レスポンスでは 1xx / 204 / 304 を除くステータスでの
Content-Length とボディ長の一致 (HEAD 応答で `omit_body(true)` かつ body が空の場合はスキップ)、
Transfer-Encoding の version 制約 (HTTP/1.1 完全一致以外は拒否)、request-target とメソッドの組み合わせ、
CONNECT の content 禁止、1xx / 204 / 205 の制約を検証する。
エラー種別を追加・変更した場合は、この一覧と `src/error.rs` を同時に更新する。

## 実装時に維持する不変条件

- `#![no_std]`、通常依存 0、`#![forbid(unsafe_code)]` を維持する
- 公開 API のうち enum は `#[non_exhaustive]` を付けず、利用側が網羅的な `match` を書ける状態を保つ
- ヘッダー値は CR/LF/NUL を拒否する。RFC 9112 の UTF-8 以外のバイト列 (obs-text を含む) は `String` として扱えないため拒否する
- 受信側で先頭に空行がある request-line は受理しない。RFC 9112 Section 2.2 の SHOULD に対する意図的な制限である
- request-target は origin-form / absolute-form / authority-form / asterisk-form を区別し、CONNECT は authority-form、OPTIONS の `*` は asterisk-form に限定する
- Host ヘッダーの検証は HTTP/1.0 にも適用する。HTTP/1.0 で Host がないこと自体は許可する
- 1xx / 204 / 304 は body なし、CONNECT の 2xx はトンネルモードを優先する。1xx / 204 は CONNECT 2xx を除き Content-Length を拒否し、HTTP/1.1 では Transfer-Encoding も拒否する
  - HEAD 応答と 304 は Content-Length と Transfer-Encoding の構文・重複・共存を検証する
  - HEAD 応答では `set_request_method("HEAD")` が body の解釈を決める。ただし HTTP/1.1 完全一致以外の version で Transfer-Encoding が付いている場合は version 検査が先にエラーになる
- CONNECT リクエストは content を持たないため、デコーダーとエンコーダーは Transfer-Encoding と 0 以外の Content-Length を拒否する。デコーダーは受理した CONNECT (ヘッダーのみ / `Content-Length: 0`) をトンネルモードに遷移させ、エンコーダーはこれらの CONNECT (ヘッダーのみ / `Content-Length: 0` / 空ボディ) を受理する
- デコーダーの `decode()` とストリーミング API は混在使用させない
- エンコーダーとデコーダーで request-target 形式、Host、Transfer-Encoding、Content-Length の判定が食い違わないようにする
  - Content-Length は、受信側が RFC 9112 Section 6.3 item 5 の例外として同一値の複数ヘッダー行と同一値のカンマ区切りリストを受理し、送信側が RFC 9110 Section 5.3 と 8.6 に従って重複ヘッダー行とカンマ区切りを拒否する意図的な非対称がある
  - Transfer-Encoding は、受信者が RFC 9110 Section 5.6.3 の BWS (`=` 前後の OWS) を受理し、送信者が BWS を拒否する意図的な非対称がある

## ソースコードの対応関係

- `src/request.rs` / `src/response.rs`: `Request` / `Response` の構築、ヘッダーとボディの参照・変更
- `src/encoder.rs`: `encode_request()` / `encode_response()`、ヘッダーだけのエンコード、chunked エンコード、バリデーション
- `src/decoder/request.rs` / `src/decoder/response.rs`: リクエスト・レスポンスデコーダーとストリーミング API
- `src/decoder/body.rs`: `BodyKind`、`BodyProgress`、チャンク・Content-Length・close-delimited のボディ処理
- `src/decoder/head.rs`: `RequestHead` / `ResponseHead`、`HttpHead`
- `src/header_name.rs` / `src/method.rs` / `src/uri.rs`: 構築型と URI パース
- `src/accept.rs` から `src/vary.rs` までの各ファイル: ヘッダー値のパース
- `src/compression.rs`: 圧縮・展開トレイト
- `src/limits.rs` / `src/error.rs`: 制限とエラー型
- `tests/`: コアのユニットテストと統合テスト
- `pbt/`: プロパティベーステスト、`fuzz/`: fuzz ターゲット
- `refs/`: RFC と draft の一次資料
- `tokio-http11/`: Tokio 統合ライブラリ。詳細は `skills/shiguredo-tokio-http11/SKILL.md` を参照する
- `examples/`: HTTP/HTTPS クライアント、サーバー、リバースプロキシの CLI サンプル

## テストの選択

変更箇所に対応するテストを先に実行する。

- コア全体: `cargo test -p shiguredo_http11`
- ヘッダーパース: 対応する `tests/test_*.rs`
- エンコーダー / デコーダー: `tests/test_encoder/`、`tests/test_decoder/`、`tests/test_request.rs`、`tests/test_response.rs`
- 制限と close-delimited の境界: `tests/test_limits.rs` と該当するデコーダーのテスト
- プロパティベーステスト: `cargo test -p pbt`
- Tokio 統合と nginx を使う結合テスト: `cargo test -p shiguredo_tokio_http11`
  - nginx を使うテストには Docker (macOS では Apple Container) と curl が必要
- 変更全体の確認: `prek run --all-files`

公開 API や挙動を変更した場合は、`CHANGES.md` の `develop` に変更種別を記載する。ドキュメントだけの変更は記載しない。

## 完了前の確認

Rust コードを変更した場合は、リポジトリの `AGENTS.md` と `shiguredo-rust` スキルにも従う。

```bash
cargo fmt --all --check
cargo test --workspace --exclude shiguredo_tokio_http11
prek run --all-files
```
