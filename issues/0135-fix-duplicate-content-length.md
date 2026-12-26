# 同一値の Content-Length を重複行で送信しない

- Created: 2026-12-19
- Completed: 2026-12-27
- Branch: feature/fix-duplicate-content-length
- Polished: 2026-12-27

## 目的

エンコーダは CONNECT リクエストを除き、同一値の Content-Length を複数行で生成できる。受信側が同一値の重複を許容するのは RFC 9112 Section 6.3 item 5 の例外であり、送信側は RFC 9110 Section 5.3 で同名フィールド行の重複生成を禁止されている。
また Content-Length の値を誤って複数行にすると、下流の受信者によってフレーミング解釈が割れる原因になる。送信側で重複を拒否または 1 行に正規化する。
本 issue では送信側 (エンコーダー) で重複ヘッダー行を拒否し、受信側 (デコーダー) の同一値許容は維持する。

## 根拠

- RFC 9110 Section 5.3
  - "a sender MUST NOT generate multiple field lines with the same name in a message (whether in the headers or trailers) or append a field line when a field line of the same name already exists in the message,
    unless that field's definition allows multiple field line values to be recombined as a comma-separated list"
  - Content-Length の定義 (RFC 9110 Section 8.6) は `1*DIGIT` であり、カンマ区切りリストを許さない。したがって送信者は同じ値でも Content-Length ヘッダー行を複数生成してはならない。
- RFC 9110 Section 8.6
  - "Content-Length = 1*DIGIT"
  - "a sender MUST NOT forward a message with a Content-Length header field value that does not match the ABNF above, with one exception:
    a recipient of a Content-Length header field value consisting of the same decimal value repeated as a comma-separated list (e.g, "Content-Length: 42, 42")
    MAY either reject the message as invalid or replace that invalid field value with a single instance of the decimal value"
    この例外は「受信者」が拒否または 1 つの値に置換してよいという規定であり、送信者が複数行やカンマ区切りリストを生成してよい根拠にはならない。
- RFC 9112 Section 6.3 item 5
  - Transfer-Encoding がなく Content-Length が不正なメッセージを受信した場合、受信者は回復不能エラーとして扱わなければならない (MUST)。ただし、フィールド値が comma-separated list として正常に解釈でき、すべての値が有効で、すべての値が同一の場合は、単一の値として処理する。
  - 本ライブラリの受信側は、この例外の範囲で同一値の複数ヘッダー行とカンマ区切りリストを受理している。送信側は RFC 9110 Section 5.3 に従って重複行を拒否する。

## 現状

- `src/encoder.rs` の `validate_content_length_headers` は全 Content-Length ヘッダーを走査し、各行の値を `1*DIGIT` と u64 で検証する。
  値の異なる重複は `DuplicateContentLength` にするが、同じ値の Content-Length が複数ある場合は `Some(parsed)` をそのまま返して受理する。
- CONNECT リクエストだけは、0131 で追加した `validate_connect_request_framing` の重複行カウントが同じ値の重複も `DuplicateContentLength` で拒否している。
  そのため「エンコーダは同一値の Content-Length を複数行で生成できる」は CONNECT 以外のリクエストとレスポンスに当てはまる。
- `encode_request` / `encode_response` / `encode_request_headers` / `encode_response_headers` はヘッダー一覧をそのまま出力するため、次のコードが成功する。

```rust
let req = Request::new(Method::POST, "/")?
    .header("Host", "example.com")?
    .header("Content-Length", "5")?
    .header("Content-Length", "5")?
    .body(b"hello".to_vec());
encode_request(&req)?;
```

出力は `Content-Length: 5\r\nContent-Length: 5\r\n` の 2 行になる。
Response でも `Response::new(200, "OK")` に `Content-Length: 5` を 2 行付け、`body(b"hello".to_vec())` を設定すると、
`encode_response` / `encode_response_headers` が成功する。

- `tests/test_encoder/main.rs` の `test_encode_request_duplicate_content_length_same_value` はこの挙動を成功として固定している。
  Response の同一値重複テストはなく、304 は値の異なる重複だけを拒否するテスト (`test_encode_response_304_duplicate_content_length_with_different_values_rejected`) がある。0134 では 304 の同一値重複は従来どおり受理され、0135 で拒否すると明記した。
- `tests/test_encoder/connect.rs` の `test_encode_request_connect_framing_header_errors` は、CONNECT の同一値重複、重複行の片方が文法違反の場合 (`InvalidContentLengthValue`)、値の不一致を固定している。
  カンマ区切り `0, 0` は 1 行のため従来どおり `InvalidContentLengthValue` になる。
- `src/encoder.rs` の `validate_response_content_length` doc には「同一値の重複ヘッダー行は現在受理する (RFC 9110 Section 5.3 の送信者制約への対応は別途行う)」とあり、`src/error.rs` の `DuplicateContentLength` doc は「値の不一致は全メソッドで返し、CONNECT リクエストでは同じ値の重複行も拒否する」と CONNECT 限定の記述になっている。
- `skills/shiguredo-http11/SKILL.md` にも「値の異なる重複」だけを検証対象とする記述と、同一値重複の送信側拒否を CONNECT 限定とする記述がある。

## 設計方針

- `src/encoder.rs` の `validate_content_length_headers` を変更し、Content-Length ヘッダー行が 2 行以上ある場合は値の一致・不一致に関係なく `EncodeError::DuplicateContentLength` で拒否する。
  新しい `EncodeError` variant は追加せず、既存の `DuplicateContentLength` を使う。
- 行ごとの ABNF 検証と重複拒否の順序は、既存の優先順位を維持する。
  1. 各 Content-Length ヘッダーを出現順に走査し、その行の値を OWS 除去後に `1*DIGIT` と u64 で検証する。違反は `InvalidContentLengthValue { value }` を返す。
  2. すでに有効な Content-Length ヘッダー行を処理済みなら、その値が同じでも異なっても `DuplicateContentLength` を返す。
  3. 最初の有効な値を `Some(parsed)` として保持し、走査終了後に返す。
  これにより、`Content-Length: 0` と `Content-Length: abc` の組み合わせは `InvalidContentLengthValue`、`Content-Length: 5` と `Content-Length: 5` や `5` と `10` は `DuplicateContentLength`、`Content-Length: 0, 0` の 1 行は `InvalidContentLengthValue` になる。3 行以上ある場合も同じ走査順で判定する。
- 4 関数の検証順序は既存のまま維持する。どちらも `validate_content_length_headers` または `validate_response_content_length` を通る。
  - リクエスト: Transfer-Encoding の構文検証 → Transfer-Encoding と Content-Length の共存検証 → Content-Length の ABNF 検証と重複行の拒否 → CONNECT の content 禁止判定 → Transfer-Encoding の version 検査。
  - レスポンス: Transfer-Encoding の構文検証 → Transfer-Encoding と Content-Length の共存検証 → 1xx / 204 の Transfer-Encoding 禁止 → 1xx / 204 の Content-Length 禁止 → 205 の制約 → Content-Length の ABNF 検証と重複行の拒否 → Transfer-Encoding の version 検査。
  - 304、205、1xx / 204 の既存の制約と CONNECT の content 禁止、TE + CL 共存 (`ConflictingTransferEncodingAndContentLength`)、TE 構文違反 (`InvalidHeaderValue`)、0133 の version 検査の優先順位を維持する。
- `validate_connect_request_framing` の `content_length_header_count > 1` による重複行カウントは、`validate_content_length_headers` が先に重複行を拒否するため到達不能になる。このチェックを削除し、`validate_connect_request_framing` の doc とコメントを「呼び出し側で Content-Length の ABNF 検証と重複行の拒否が済んでいる前提」に更新する。
  CONNECT の同一値重複は `validate_content_length_headers` が `DuplicateContentLength` を返し、既存の CONNECT テストの期待結果は変わらない。
- 受信側 (デコーダー) の同一値許容は変更しない。`src/decoder/body.rs` の `parse_content_length` と関連テストはそのまま維持する。
- ドキュメントを新しい送信側の挙動に合わせて更新する。
  - `src/encoder.rs`: `validate_content_length_headers` doc の検証内容、`validate_response_content_length` doc の「同一値の重複ヘッダー行は現在受理する」の削除と重複拒否の明記、`validate_connect_request_framing` doc とコメント、`encode_request` / `encode_request_headers` の CONNECT doc (重複行の扱い) を更新する。
  - `src/error.rs`: `DuplicateContentLength` doc を「全メッセージで、値の一致・不一致を問わず Content-Length ヘッダー行の重複を拒否する」に更新する。`ConnectRequestWithContent` doc の「重複 Content-Length ヘッダー行の値の不一致と CONNECT の重複行」を「重複 Content-Length ヘッダー行 (値の同一・不一致を問わない)」に更新する。
  - `src/response.rs`: 304 の注記を「Content-Length の ABNF 検証と重複ヘッダー行の検証が行われる」に更新する。
  - `skills/shiguredo-http11/SKILL.md`: エンコーダーの Content-Length 検証、エラー一覧の検証内容、送信側と受信側の非対称の記述を更新し、同一値の重複行も送信側で拒否されることを明記する。
  - すべての RFC 由来コメントに既存方針どおり将来変更の可能性の注記を入れる。
- `CHANGES.md` の `## develop` に `[FIX]` を追記する。

## 変更対象

- `src/encoder.rs`: `validate_content_length_headers` の重複拒否、`validate_connect_request_framing` の重複行カウント削除、関連 doc とコメント更新。
- `src/error.rs`: `DuplicateContentLength` と `ConnectRequestWithContent` の doc 更新。
- `src/response.rs`: 304 の Content-Length 注記更新。
- `skills/shiguredo-http11/SKILL.md`: 送信側の重複行拒否と受信側の同一値許容の非対称を反映。
- `tests/test_encoder/main.rs`:
  - `test_encode_request_duplicate_content_length_same_value` を `test_encode_request_duplicate_content_length_same_value_rejected` に改名し、`encode_request` / `encode_request_headers` / `Request::encode` / `Request::encode_headers` の 4 経路で `DuplicateContentLength` を検証する。
  - Response 側の `test_encode_response_duplicate_content_length_same_value_rejected` を追加し、200 と 205 (`Content-Length: 0` の重複) について `encode_response` / `encode_response_headers` / `Response::encode` / `Response::encode_headers` の 4 経路で `DuplicateContentLength` を検証する。
  - 304 の重複テストを、値の異なる 2 行 (`5` と `10`) と同一値の 2 行 (`5` と `5`) の両方を 4 経路で検証するよう拡張する (または同一値用のテストを追加する)。
  - 値の異なる重複テストは維持する。片方が文法違反の重複行とカンマ区切り `0, 0` の既存 CONNECT テストは変更しない。
  - 受信側の同一値許容テストと PBT は変更しない。
- `CHANGES.md`: `## develop` に `[FIX]` を追記する。

## 完了条件

- 同一値の Content-Length を 2 行付けた Request が、`encode_request` / `encode_request_headers` / `Request::encode` / `Request::encode_headers` のすべてで `EncodeError::DuplicateContentLength` になる
- 同一値の Content-Length を 2 行付けた Response (200、205 の `Content-Length: 0` 重複、304) が、`encode_response` / `encode_response_headers` / `Response::encode` / `Response::encode_headers` のすべてで `EncodeError::DuplicateContentLength` になる
- 値の異なる Content-Length の重複は、これまでどおり 4 経路で `EncodeError::DuplicateContentLength` になる
- Content-Length の重複行の片方が ABNF 違反の場合は `EncodeError::InvalidContentLengthValue` が優先され、1 行のカンマ区切り `0, 0` は従来どおり `EncodeError::InvalidContentLengthValue` になる
- CONNECT の既存テスト (同一値重複、値の不一致、片方が文法違反、カンマ区切り `0, 0`)、1xx / 204 / 205 の既存エラー、0133 の version 検査、0134 の 304 の既存テストが成功する
- 受信側 (デコーダー) の同一値許容テスト (複数ヘッダー行とカンマ区切り) と PBT が変更なしで成功する
- `src/encoder.rs` / `src/error.rs` / `src/response.rs` の doc コメントと `skills/shiguredo-http11/SKILL.md` が、送信側で同一値の重複行も拒否する挙動を説明している
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0131-fix-connect-request-framing.md
- issues/closed/0133-fix-http10-transfer-encoding.md
- issues/closed/0134-fix-304-content-length-validation.md
- issues/0179-fix-bodyless-response-framing-validation.md
- issues/0174-fix-proxy-304-content-length.md
- issues/0116-change-encode-headers-for-separate-body.md

## 解決方法

- `src/encoder.rs` の `validate_content_length_headers` を、Content-Length ヘッダーを出現順に走査して OWS 除去後の値を `1*DIGIT` と
  u64 で検証した後、すでに有効な Content-Length ヘッダー行を処理済みなら値の一致・不一致を問わず
  `EncodeError::DuplicateContentLength` を返すよう変更した。新しい `EncodeError` variant は追加していない。
  行ごとの ABNF 検証を重複判定より先に行うため、`Content-Length: 5` と `abc` のような組み合わせは `InvalidContentLengthValue`、
  2 行目に有効な重複がある場合は 3 行目の不正値より先に `DuplicateContentLength` になる。
  1 行のカンマ区切り `0, 0` は従来どおり `InvalidContentLengthValue` になる。
- 4 関数 (`encode_request` / `encode_request_headers` / `encode_response` / `encode_response_headers`) はすべて
  `validate_content_length_headers` または `validate_response_content_length` を通るため、同一値の重複 Content-Length は
  Request / Response の 200 / 205 / 304 と wrapper 4 経路すべてで `DuplicateContentLength` になる。
  Transfer-Encoding と Content-Length の共存、1xx / 204 の Content-Length 禁止、205 の `Content-Length: 0` 制約、
  Transfer-Encoding の version 検査、CONNECT の `ConnectRequestWithContent` の既存優先順位は維持した。
- CONNECT 固有だった `validate_connect_request_framing` の Content-Length 重複行カウントは、
  `validate_content_length_headers` が先に重複を拒否するため到達不能になった。このチェックを削除し、`validate_connect_request_framing` と
  `encode_request` / `encode_request_headers` の CONNECT doc を共通検証に合わせて更新した。既存の CONNECT テストの期待結果は変わっていない。
- `src/error.rs` の `DuplicateContentLength` / `ConnectRequestWithContent` / `InvalidContentLengthValue` の doc と
  `InvalidContentLengthValue` の Display を、u64 オーバーフローを含む内容と実際の検証順に合わせて更新した。
  `src/encoder.rs` の各 doc とインラインコメント、`src/response.rs` の 304 注記、`skills/shiguredo-http11/SKILL.md` の
  Content-Length 検証・エラー優先順位・送信側と受信側の非対称の記述も更新した。`CHANGES.md` の `## develop` に `[FIX]` を追記し、
  0134 エントリの重複表現も最終状態に合わせた。
- `tests/test_encoder/main.rs` では、`test_encode_request_duplicate_content_length_same_value` を
  `test_encode_request_duplicate_content_length_same_value_rejected` に改名し、Request 4 経路で `DuplicateContentLength` を
  検証するようにした。Response 4 経路で 200 と 205 (`Content-Length: 0` の重複) を検証する
  `test_encode_response_duplicate_content_length_same_value_rejected` を追加し、0134 の 304 重複テストを同じ値 (`5` と `5`) と
  異なる値 (`5` と `10`) の両方を 4 経路で検証するよう拡張した。
  境界テスト `test_encode_duplicate_content_length_syntax_error_priority` を追加し、2 行目の ABNF 違反・u64 オーバーフローが
  `InvalidContentLengthValue`、3 行の `[5, 5, abc]` が `DuplicateContentLength`、3 行の `[5, abc, 5]` が
  `InvalidContentLengthValue` になることを 4 経路で固定した。`InvalidContentLengthValue` の Display テストも追加した。
- `pbt/tests/prop_encoder.rs` に `prop_encode_request_duplicate_content_length_always_error` と
  `prop_encode_response_duplicate_content_length_always_error` を追加した。2〜4 行の Content-Length を生成し、
  同一値のケース (`all_same`) と独立値のケースの両方で 4 経路すべてが `DuplicateContentLength` になることを検証する。
  受信側の同一値許容テストと PBT は変更していない。
- `/review-diff-code` は 3 周と最終確認を 2 レビュアーずつ実施し、致命的・重要の指摘が 0 件になるまで修正した。
- `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace --exclude shiguredo_tokio_http11` (test_encoder 130 件、test_decoder 224 件、PBT を含む)、
  `cargo test -p shiguredo_tokio_http11 --lib` (41 件)、`prek run --files <変更ファイル>` が成功した。
  Docker / nginx が必要な nginx 結合テストはローカル環境では実行できないため CI で確認する。
