# body=None のレスポンスが close-delimited になるのを修正する

- Created: 2026-12-19
- Completed: 2026-12-29
- Branch: feature/fix-response-body-none-framing
- Polished: 2026-12-27

## 目的

`Response::with_status(StatusCode::OK)` のように `body` が `None` で Content-Length も Transfer-Encoding もない応答を `encode_response` / `Response::encode` でエンコードすると、`HTTP/1.1 200 OK\r\n\r\n` だけが出力される。
受信側は RFC 9112 Section 6.3 item 8 の close-delimited ボディとして扱うため、送信側が接続を閉じない限り、後続の応答やリクエストがボディとして誤解釈される。
205 の `body=None` も同様に close-delimited になる。
ボディを送らない意図のレスポンスが close-delimited にならないよう、`encode_response` / `Response::encode` で `Content-Length: 0` を自動付与する。

## 根拠

- RFC 9112 Section 6.3 item 8
  - "Otherwise, this is a response message without a declared message body length, so the message body length is determined by the number of octets received prior to the server closing the connection."
- RFC 9112 Section 9.3
  - "In order to remain persistent, all messages on a connection need to have a self-defined message length (i.e., one not defined by closure of the connection)"
- RFC 9110 Section 8.6
  - "Aside from the cases defined above, in the absence of Transfer-Encoding, an origin server SHOULD send a Content-Length header field when the content size is known prior to sending the complete header section."
- RFC 9110 Section 15.3.6 は 205 Reset Content で content を生成してはならないとし、205 は RFC 9112 Section 6.3 item 1 のボディなしステータス一覧 (HEAD 応答、1xx、204、304) に含まれない。
  205 は content を持たないが `response_status_has_body` は true を返す。
  既存実装は 205 の Content-Length を 0 に限定しており、content size が 0 と分かっている応答に `Content-Length: 0` を送ることは RFC 9110 Section 8.6 の SHOULD と整合する。
  RFC 9110 Section 8.6 に 205 固有の Content-Length 制約はない。
- 0004 は `body: None` を「ボディを送る意図がない (`Content-Length` を自動付与しない)」と定義し、`Some(vec![])` と区別する設計を採用していた。
  本 issue はレスポンスの `body=None` について、close-delimited を避けるため `encode_response` で `Content-Length: 0` を自動付与する契約へ変更する。
  リクエストの `body=None` は RFC 9112 Section 6.3 item 7 により Content-Length がなくてもボディ長 0 になるため変更しない。

## 現状

- `src/encoder.rs` の `should_auto_emit_content_length_for_response` は `body_bytes()` が `None` なら false を返す。このため `Response::with_status(StatusCode::OK)` は Content-Length も Transfer-Encoding も付かず、Connection も付かない。

```rust
let res = Response::with_status(StatusCode::OK);
let bytes = encode_response(&res).expect("エンコードは成功するはず");
```

出力は `HTTP/1.1 200 OK\r\n\r\n` になる。同じライブラリの `ResponseDecoder` でこの出力をデコードすると `BodyKind::CloseDelimited` になる。

- 205 でも `Response::with_status(StatusCode::RESET_CONTENT)` が同じく close-delimited になる。
- `encode_response_headers` はレスポンスの Content-Length を自動付与しない。0116 も `body == Some` のときだけ Content-Length を自動付与する設計であり、`body=None` では自動付与しない点で一致している。
  本 issue は新しい `encode_response` の `body=None` 自動付与とは異なり、`encode_response_headers` は従来どおり Content-Length を自動付与しない。
- `src/response.rs` の `Response` のドキュメントは `body=None` を「ボディを送る意図がない (`Content-Length` を自動付与しない)」と定義している。
  `without_body()` は「`Content-Length` 自動付与なし」、`clear_body()` は「明示的に空ボディ (`Content-Length: 0`) を設定したい場合は `set_body(Vec::new())` を使う」と説明しており、`omit_body(true)` は body が空のとき Content-Length を自動付与しないと説明している。
- `tests/test_encoder/main.rs` には 200 / 205 の `body=None` で `omit_body` を設定しない場合の Content-Length 自動付与を検証するテストはない。
  既存の `test_encode_response_205_empty_body_ok` は 205 `body=None` で `Ok` になることだけを検証し、`test_encode_response_205_with_cl_zero_ok` は Content-Length 0 を明示した場合を検証している。
  `test_encode_response_omit_body_without_content_length_does_not_add_header` と PBT `prop_encode_response_omit_body_empty_no_header` は 200 `body=None` + `omit_body(true)` で Content-Length が付かないことを検証している。
  `test_encode_response_204_no_auto_content_length_with_no_body` は 204 `body=None` で自動付与しないことを検証している。
  PBT `prop_encode_response_basic` は 200 を含む `body=None` をエンコードするが Content-Length の有無を検証しておらず、`status_code` ジェネレータは 205 を含まない (100, 101, 200, 201, 204, 301, 302, 304, 400, 401, 403, 404, 500, 502, 503)。
  `prop_response_with_status_roundtrip` は 205 を含む `body=None` をエンコードするが、Content-Length の有無を検証していない。
  PBT `prop_response_roundtrip` と `prop_decode_multiple_responses_keep_alive`、`prop_multiple_responses_same_decoder` のコメントには「body=None だと close-delimited になるため」という記述があり、新挙動と矛盾する。
- `tests/test_encoder/main.rs` の `test_encode_post_without_body_emits_no_content_length` と `test_encode_get_without_body_emits_no_content_length` はリクエストの `body=None` を対象にしており、リクエストでは RFC 9112 Section 6.3 item 7 により Content-Length がなくてもボディ長 0 になるため問題ない。

## 設計方針

- `encode_response` / `Response::encode` で、`body=None`、Transfer-Encoding なし、Content-Length なし、`omit_body` が false、かつ `response_status_has_body` が true のステータス (1xx / 204 / 304 以外。205 を含む) の場合は `Content-Length: 0` を自動付与する。
  - 205 の `body=None` も `Content-Length: 0` を自動付与し、close-delimited ではなくする。既存の 205 の `Content-Length: 0` 限定制約と整合する。
  - `Content-Length: 0` の自動付与は `should_auto_emit_content_length_for_response` の判定を変更して実現し、容量見積もり (`estimate_response_capacity`) と実際の出力で同じ判定を使う。
  - 判定は `status_has_body && !Content-Length && !Transfer-Encoding` を満たすとき、`omit_body(true)` かつ body が `None` または `Some(vec![])` なら false、それ以外は true とする。`body=None` で `omit_body(false)` は true、body が非空なら `omit_body(true)` でも body 長から Content-Length を自動付与する。
  - エラーにする方針は採用しない。`Response::with_status(StatusCode::OK).encode()` の成功結果を維持し、RFC 9110 Section 8.6 の SHOULD に従って既存呼び出しを壊さないためである。新しい `EncodeError` variant も追加しない。
  - `body=None` は「ボディを送る意図がない」のまま維持するが、レスポンスの `encode_response` ではボディを許すステータスで `Content-Length: 0` を送る。`body=Some(vec![])` は「明示的な空ボディ」として引き続き区別され、`body_bytes()` では `None` と `Some(vec![])` を区別できるが、通常ステータスのワイヤ上ではどちらも `Content-Length: 0` になる。
- `encode_response_headers` / `Response::encode_headers` は本 issue では変更しない。新しい `encode_response` の `body=None` 自動付与とは異なり、`encode_response_headers` は従来どおり Content-Length を自動付与しない。
  `body=None` 200 で Content-Length を自動付与しないことをテストで固定する。
  - 0116 で `encode_response_headers` に Content-Length 自動付与を導入する際も、`should_auto_emit_content_length_for_response` は `body=None` でも true を返すようになるため、`body == Some` のガードを維持し、`body=None` では自動付与しないガードを必ず残す (reverse proxy の close-delimited 転送経路でボディを別送するため)。
- HEAD 応答の `omit_body(true)` の既存挙動を維持する。`body=None` または `Some(vec![])` かつ `omit_body(true)` の場合は `Content-Length` を自動付与せず、body が非空の場合は従来どおり body 長から `Content-Length` を自動付与する。
  - `body=None` + 手動の `Content-Length` と `omit_body(true)` の組み合わせは HEAD の表現長として従来どおり許可する。
- 1xx / 204 は Content-Length の送信自体が禁止されているため、自動付与しない既存ルールを維持する。
  304 は Content-Length の送信自体は禁止されていない (RFC 9110 Section 8.6 は仮想的な 200 応答の表現長として許可する)。304 は `response_status_has_body` が false のため自動付与しないが、手動の Content-Length は従来どおり ABNF 検証と重複ヘッダー行の検証を受けて受理する。
- `body=None` に明示的な Content-Length や Transfer-Encoding を付けた場合の既存挙動は変更しない。
  - 明示的な `Content-Length: 0` は受理する (1xx / 204 は `ForbiddenContentLength`)。205 は既存実装の制約により 0 のみ受理する。
  - `body=None` + `Content-Length: N` (N != 0) は、1xx / 204 / 205 では `ForbiddenContentLength`、304 では ABNF 検証と重複ヘッダー行の検証のみで受理、それ以外のステータスでは `omit_body(false)` なら `ContentLengthMismatch { header_value: N, body_length: 0 }`、`omit_body(true)` なら表現長として受理する。
  - Transfer-Encoding があれば Content-Length を自動付与しない。chunked なら終端チャンクを出力し、chunked 以外の Transfer-Encoding は close-delimited のまま body を出力する。
- HEAD 応答と CONNECT 2xx 応答の再エンコードについて、エンコーダーはリクエストメソッドの情報を持たないため、呼び出し側の責務をドキュメントに明記する。
  - HEAD 応答の再エンコードでは、呼び出し側が常に `omit_body(true)` を設定する。
    `omit_body(true)` を設定しない場合の挙動は、Content-Length と Transfer-Encoding の共存 (`ConflictingTransferEncodingAndContentLength`) の検証を除き、ヘッダーとステータスによって次のように変わる。
    - Content-Length も Transfer-Encoding もない場合、ボディを許すステータス (1xx / 204 / 304 以外。205 を含む) では `Content-Length: 0` を自動付与する。
      HEAD 応答の Content-Length は GET 相当の表現長でなければならない (RFC 9110 Section 8.6) ため、表現長が 0 でない場合は誤りになる。
      1xx / 204 / 304 では `response_status_has_body` が false のため自動付与しない。
    - 既存の Content-Length N がある場合、1xx / 204 では `ForbiddenContentLength`、205 では N が 0 なら受理・N != 0 なら `ForbiddenContentLength`、304 では ABNF 検証と重複ヘッダー行の検証のみで受理する。
      それ以外のボディを許すステータスでは、N = 0 なら一致検証を通過し、N != 0 なら `omit_body(false)` の一致検証で `ContentLengthMismatch { header_value: N, body_length: 0 }` になる。
    - Transfer-Encoding がある場合、1xx / 204 / 205 では `ForbiddenTransferEncoding` になる。
      304 では `response_status_has_body` が false のため `body_will_be_encoded` が false になり、終端チャンクを出力せず、ボディなしステータスなので close-delimited にもならない。
      それ以外のボディを許すステータスでは、chunked なら終端チャンク (`0\r\n\r\n`) を出力し、chunked 以外なら close-delimited のまま body を出力しない。
      いずれも HEAD 応答にボディフレーミングや close-delimited を持ち込む危険がある。
    `omit_body(true)` を設定した場合は Content-Length の自動付与とチャンク出力が抑止される。
    ボディを許すステータスと 304 では、既存の Content-Length を保持でき、手動 Content-Length で表現長を設定できる (304 は仮想的な 200 応答の表現長)。
    ただし 1xx / 204 では Content-Length 自体が禁止、205 では 0 のみ許可、205 の Transfer-Encoding は禁止のままである。
  - CONNECT 2xx 応答は RFC 9110 Section 9.3.6 により Transfer-Encoding と Content-Length を含めてはならない (MUST NOT)。
    Content-Length については RFC 9110 Section 8.6、Transfer-Encoding については RFC 9112 Section 6.1 にも同趣旨の規定がある。
    CONNECT 2xx の `body=None` レスポンスを再エンコードする場合は、呼び出し側が `omit_body(true)` を設定するか `encode_response_headers` を使って Content-Length の自動付与を避ける。
    いずれの場合も既存の Transfer-Encoding / Content-Length ヘッダーはそのまま出力されるため、呼び出し側が両方を持たないことを保証する必要がある。
  - この注意点を `Response` と `encode_response` の doc、`skills/shiguredo-http11/SKILL.md` に記載する。
    HEAD 応答の再エンコードは Content-Length 付きの HEAD 応答をデコードして検証する。CONNECT 2xx 相当は `Response::with_status(StatusCode::OK).omit_body(true)` で検証する。ResponseDecoder は CONNECT 2xx を `BodyKind::Tunnel` にし、`decode()` がエラーになるため、公開 API ではデコード済みの CONNECT 2xx `Response` を取得して再エンコードするテストは作れない。
- ドキュメントとコメントを更新する。
  - `src/response.rs`: `Response` の型 doc の `None` / `Some(vec![])` / `Some(data)` の説明、`body()`、`set_body()`、`without_body()`、`clear_body()`、`omit_body()` の説明を新しい挙動に合わせる。`None` は「ボディを送る意図がない。`encode_response` ではボディを許すステータスで Content-Length: 0 を自動付与する (omit_body(true)、1xx / 204 / 304、CL/TE 指定時を除く)」とする。
    HEAD / CONNECT 2xx の再エンコード時の注意点も含める。
  - `src/encoder.rs`: `should_auto_emit_content_length_for_response` の doc と `encode_response` の Content-Length 自動付与コメントを更新し、`encode_response` の doc に `body=None` の自動付与と HEAD / CONNECT 2xx の再エンコードの注意点を追記する。
    `encode_response_headers` の doc にも、本関数が Content-Length を自動付与しないことを追記する。
    205 の Content-Length 0 限定に関するコメント 2 箇所は RFC 9110 Section 8.6 に帰属させず、RFC 9110 Section 15.3.6 の content 禁止と既存実装の制約として書き直す。
  - `skills/shiguredo-http11/SKILL.md`: レスポンスの `body=None` の自動 `Content-Length: 0`、`encode_response_headers` が自動付与しないこと、omit_body / 205 / 304 / HEAD / CONNECT 2xx の注意点を追記する。
  - PBT `prop_response_roundtrip`、`prop_decode_multiple_responses_keep_alive`、`prop_multiple_responses_same_decoder` の「body=None だと close-delimited になる」というコメントを新挙動に合わせて更新する。
- `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する。
  - `[CHANGE]`: ボディを許すステータス (1xx / 204 / 304 以外) で、Content-Length と Transfer-Encoding がなく、`omit_body(true)` でもない
    `body=None` レスポンスの `encode_response` 出力に `Content-Length: 0` が含まれるようになり、`body=None` と `Some(vec![])` のワイヤ上の区別がなくなる。
    `encode_response_headers` は変更しない。HEAD / CONNECT 2xx の再エンコードでは呼び出し側が `omit_body(true)` を設定する必要がある。
  - `[FIX]`: `body=None` の 200 / 205 応答が close-delimited になるのを修正する。
  - なお既存の `body=None` 200 応答を close-delimited として使っていた場合は、`encode_response_headers` を Content-Length / Transfer-Encoding なしで使うか、`Transfer-Encoding` に chunked 以外の coding を明示して close-delimited を維持する必要がある。Content-Length を明示すると length-delimited に変わる。

## 変更対象

- `src/encoder.rs`: `should_auto_emit_content_length_for_response` の変更、`encode_response` の自動付与コメントと doc、`encode_response_headers` の doc 更新、205 の Content-Length コメント 2 箇所の RFC 節の修正。
- `src/response.rs`: `Response` の型 doc、`body`、`set_body`、`without_body`、`clear_body`、`omit_body` の doc 更新 (HEAD / CONNECT 2xx の再エンコード注意を含む)。
- `skills/shiguredo-http11/SKILL.md`: レスポンスの `body=None` と `encode_response_headers` の挙動、HEAD / CONNECT 2xx の注意点を追記。
- `tests/test_encoder/main.rs`:
  - 200 `body=None` で `encode_response_headers` / `Response::encode_headers` が Content-Length を自動付与しないテストを追加する。
  - 205 `body=None` + `omit_body(true)` で Content-Length を自動付与しないテストを追加する。
    200 `body=None` + `omit_body(true)` は既存の `test_encode_response_omit_body_without_content_length_does_not_add_header` と
    PBT `prop_encode_response_omit_body_empty_no_header` で検証済みのため新規に追加せず、既存テストに CONNECT 2xx 相当の経路もカバーするコメントを追記する。
    body 非空 + `omit_body(true)` の既存テストと PBT を維持する。
  - Content-Length 100 付きの HEAD 応答 (`HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n`) を `ResponseDecoder::set_request_method("HEAD")` で
    デコードした Response (`body=None`, Content-Length 100) を追加検証する。
    `omit_body(true)` で再エンコードすると Content-Length 100 を保持しボディを出力せず成功し、
    `omit_body(false)` で再エンコードすると `ContentLengthMismatch { header_value: 100, body_length: 0 }` になることを固定する。
    Content-Length / Transfer-Encoding なしの HEAD 応答 + `omit_body(true)` は既存の omit_body テストと同じ状態になるため新規テストを作らない。
  - `test_encode_response_205_empty_body_ok` は既存のまま維持し、200 / 205 / 100 / 304 の `body=None` 自動付与有無の検証は新規 PBT に集約する。
    204 の既存の `test_encode_response_204_no_auto_content_length_with_no_body` は維持する。304 の手動 Content-Length の既存テストも維持する。
  - リクエストの `body=None` の既存テストは変更しない。
- `pbt/tests/prop_encoder.rs`: `prop_encode_response_basic` の `status_code` は 205 を含まないため、
  205 を含む明示的なステータス集合 (100 / 101 / 200 / 204 / 205 / 304 / 400 / 500 等) を使う新規 PBT `prop_encode_response_body_none_framing` を追加する。
  `body=None`、CL/TE なし、omit_body false で、`encode_response` と `Response::encode` が同じ出力を返すこと、
  1xx / 204 / 304 以外のときだけ `Content-Length: 0` が付くこと、ヘッダー終端で終わること、ボディが付かないことを検証する。
  これにより 200 / 205 / 100 / 304 の自動付与有無も検証する。
  既存の `prop_encode_response_omit_body_empty_no_header` は維持する。
- `pbt/tests/prop_decoder/response/body_decoding.rs` (`prop_response_roundtrip`) と `pbt/tests/prop_decoder/response/streaming.rs` (`prop_multiple_responses_same_decoder`、`prop_decode_multiple_responses_keep_alive`): 古い close-delimited 前提のコメントを更新する。
- `CHANGES.md`: `## develop` に `[CHANGE]` と `[FIX]` を追記する。

## 完了条件

- `encode_response` / `Response::encode` で、200 の `body=None` (CL/TE なし、omit_body false) の出力に `Content-Length: 0\r\n` が含まれ、ボディを出力しない (新規 PBT で検証する)
- 205 の `body=None` (CL/TE なし、omit_body false) でも `Content-Length: 0\r\n` が含まれ、ボディを出力しない (新規 PBT で検証する)
- 100 / 204 / 304 の `body=None` では Content-Length を自動付与しない (100 / 304 は新規 PBT、204 は既存テストと新規 PBT で確認する)。304 の手動 Content-Length は既存テストどおり受理・検証される
- `omit_body(true)` の既存挙動 (body が None または `Some(vec![])` なら Content-Length を自動付与しない、body が非空なら body 長から自動付与、手動 Content-Length は許可) が維持され、205 `body=None` + `omit_body(true)` でも自動付与されない
- `encode_response_headers` / `Response::encode_headers` は 200 の `body=None` で Content-Length を自動付与しない (0116 の契約を維持)
- Content-Length 100 付き HEAD 応答をデコードした Response の再エンコードで、`omit_body(true)` は Content-Length 100 を保持しボディを出力せず成功し、`omit_body(false)` は `ContentLengthMismatch { header_value: 100, body_length: 0 }` になる
- CONNECT 2xx 相当の `Response::with_status(StatusCode::OK).omit_body(true)` で Content-Length が自動付与されない (既存の omit_body テストで確認する)
- `body=None` + 明示 Content-Length の挙動が従来どおりである (1xx / 204 / 205 で 0 以外は `ForbiddenContentLength`、304 は受理、それ以外は `omit_body(false)` なら `ContentLengthMismatch`、`omit_body(true)` なら受理、Transfer-Encoding があれば自動付与しない)
- リクエストの `body=None` の既存挙動とテストが変わらない
- `Response` の型 doc、`body` / `set_body` / `without_body` / `clear_body` / `omit_body`、`src/encoder.rs` の doc とコメント、`skills/shiguredo-http11/SKILL.md`、PBT のコメントが新しい挙動を説明している
- 205 の Content-Length 0 限定に関するコメントが RFC 9110 Section 8.6 に誤帰属せず、Section 15.3.6 の content 禁止と既存実装の制約として説明されている
- 新規 PBT `prop_encode_response_body_none_framing` が 205 を含むステータス集合で `body=None` の Content-Length 自動付与有無を検証し、`omit_body(true)` の既存 PBT が成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[CHANGE]` と `[FIX]` を追記する

## 関連 issue

- issues/closed/0004-change-request-response-body-optional.md
- issues/0116-change-encode-headers-for-separate-body.md
- issues/closed/0134-fix-304-content-length-validation.md
- issues/closed/0135-fix-duplicate-content-length.md
- issues/0179-fix-bodyless-response-framing-validation.md
- issues/0174-fix-proxy-304-content-length.md
- issues/0148-fix-reverse-proxy-connection-close.md
- issues/0154-fix-reverse-proxy-http10-response.md
- issues/0138-fix-incomplete-message-eof.md
- issues/closed/0121-fix-response-decoder-close-delimited-eof.md

## 解決方法

- `should_auto_emit_content_length_for_response` を変更し、`body=None` でも 1xx / 204 / 304 以外のステータスで Content-Length と Transfer-Encoding がなく `omit_body(true)` でない場合に `Content-Length: 0` を自動付与するようにした。
  `encode_response` / `Response::encode` に適用し、`encode_response_headers` は従来どおり自動付与しない。容量見積もりは同じ判定を共有し、`body=None` 用の容量テストを追加した。
- HEAD / CONNECT 2xx の再エンコード注意と、`encode_response_headers` の既存 Content-Length の検証内容を `src/response.rs`、`src/encoder.rs`、`src/error.rs`、`skills/shiguredo-http11/SKILL.md`、`skills/shiguredo-tokio-http11/SKILL.md` に追記した。`EncodeError` の 205 に関する RFC 帰属も doc と `Display` を修正した。
- `shiguredo_tokio_http11` server が HEAD 応答で `omit_body(true)` を自動設定するようにし、ハンドラーが `body=None` を返しても `Content-Length: 0` を付与しないようにした。examples とテストハンドラーの冗長な `omit_body` 設定を削除し、`/head-no-content-length` の route と curl テストを追加した。
- テストを追加した。
  - `tests/test_encoder/main.rs`: `encode_response_headers` の `body=None`、205 の `body=None` + `omit_body(true)`、HEAD 応答のデコード再エンコード、`omit_body(true)` + 非空ボディ、容量見積もり、205 の `EncodeError` `Display` を固定するテスト。
  - `pbt/tests/prop_encoder.rs`: `prop_encode_response_body_none_framing` を追加し、200 / 205 / 1xx / 204 / 304 の Content-Length 自動付与、`encode_response` と `Response::encode` の一致、decoder の `BodyKind` を検証した。
  - `tokio-http11/src/server.rs`: HEAD 応答のボディ抑止と Content-Length 非付与を確認する unit test。
  - 既存 PBT の close-delimited 前提コメントと `CHANGES.md` の `## develop` の `[CHANGE]` / `[FIX]` を更新した。
- `/review-diff-code` を 4 周実施し、致命的・重要の指摘が 0 件になるまで修正した。
- `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`prek run --all-files` が成功した。nginx を含む E2E テストは CI で確認する。
- 性能チェック: リポジトリ外の criterion 比較で、`body=None` 200 は約 30.2 ns から 32.4 ns (約 +6.2%)、`body=None` 205 は約 34.2 ns から 36.0 ns (約 +5.3%)、`body=Some` 経路は変化なし。`Content-Length: 0` の出力増によるもので、追加の割り当てや走査はない。
