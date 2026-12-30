# ボディを持たないレスポンスの Content-Length / Transfer-Encoding を検証する

- Created: 2026-12-26
- Completed: 2026-12-30
- Branch: feature/fix-bodyless-response-framing-validation
- Polished: 2026-12-30

## 目的

CONNECT への 2xx 応答を除く HEAD 応答、1xx、204、304 のレスポンスはメッセージボディを持たないため、現在のデコーダーはヘッダーの内容に関わらず `BodyKind::None` を返して終了する。その結果、Content-Length の ABNF 違反や値の異なる重複、Transfer-Encoding と Content-Length の競合、1xx / 204 に対する Content-Length / Transfer-Encoding の付与といったフレーミング違反を検出しない。ボディを持たないレスポンスでもヘッダーの妥当性を検証し、不正なフレーミングヘッダーが下流へ転送される経路を塞ぐ。

## 根拠

- RFC 9112 Section 6.3 item 1 は、HEAD 応答、1xx、204、304 のメッセージボディ長がヘッダー終了時点で 0 になると定める。これはボディ長の決定規則であり、次に示すヘッダー値の妥当性検証を免除する規定ではない。
- RFC 9112 Section 6.3 item 5 は、Transfer-Encoding がなく Content-Length が不正なメッセージを受信した場合、同一値のカンマ区切りリストとして解釈できる場合を除き、メッセージフレーミングを不正として回復不能エラーとして扱うことを MUST とする。
- RFC 9112 Section 6.3 item 3 は、Transfer-Encoding と Content-Length が同時に存在するメッセージは request smuggling / response splitting の兆候であり、エラーとして扱うべき (ought to) とする。
- RFC 9110 Section 8.6 は Content-Length を `1*DIGIT` と定め、ABNF に合わない Content-Length を転送してはならないと定める。また 1xx / 204 には Content-Length を送ってはならない (MUST NOT)。
- RFC 9112 Section 6.1 は、1xx / 204 に Transfer-Encoding を送ってはならない (MUST NOT) と定める。HEAD 応答と 304 では、GET なら適用されたであろう転送コーディングを示すために Transfer-Encoding を送ってもよい。
- RFC 9112 Section 6.3 item 2 は、CONNECT への 2xx 応答では Content-Length と Transfer-Encoding を無視することを MUST とする。
- 1xx / 204 の Content-Length / Transfer-Encoding 拒否は、RFC 9110 Section 8.6 と RFC 9112 Section 6.1 の送信側 MUST NOT を受信側で厳格に扱う本ライブラリの方針である。エンコーダー側の禁止と対称にし、下流への転送を遮断する。

## 現状

`src/decoder/response.rs` の `ResponseDecoder::determine_body_kind` は、HTTP/1.1 以外の Transfer-Encoding 検査、CONNECT 2xx 判定の後、HEAD 応答または `status_has_body` が false のステータスで `BodyKind::None` を早期に返す。そのため、その後の `resolve_body_headers_for_response` による次の検証に到達しない。

- Transfer-Encoding の構文検証
- Content-Length の ABNF 検証と、値の異なる重複 Content-Length の検出
- Transfer-Encoding と Content-Length の競合検出

HTTP/1.1 以外の Transfer-Encoding の検査は完了済みの 0133 で `determine_body_kind` の先頭に置かれており、bodyless 応答と CONNECT 2xx 応答でも version 検査が先に実行される (既存テスト `test_response_non_http11_transfer_encoding_bodyless_and_connect_error` が固定している)。本 issue では version 検査と CONNECT 2xx 判定の後、bodyless 早期 return の位置に検証を追加する。

次のレスポンスはすべて `ResponseDecoder::decode_headers` が成功する。

```text
HTTP/1.1 304 Not Modified\r\nContent-Length: abc\r\n\r\n
HTTP/1.1 304 Not Modified\r\nContent-Length: 5\r\nContent-Length: 10\r\n\r\n
HTTP/1.1 304 Not Modified\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n
HTTP/1.1 204 No Content\r\nContent-Length: abc\r\n\r\n
HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\n
HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n
HTTP/1.1 100 Continue\r\nTransfer-Encoding: gzip\r\n\r\n
HTTP/1.1 200 OK\r\nContent-Length: abc\r\n\r\n   (set_request_method("HEAD"))
HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n   (set_request_method("HEAD"))
```

`304 Not Modified` に `Content-Length: abc` を付けた応答は、完了済みの 0134 によりエンコーダー側 (`encode_response` / `Response::encode` など) では `EncodeError::InvalidContentLengthValue` になる。本 issue はデコーダー側がその応答を受理する問題を扱う。

既存テストでは、次のテストが現在の無視挙動を成功として固定している。方針変更に合わせて期待値を更新する必要がある。

- `tests/test_decoder/body.rs`
  - `test_204_ignores_invalid_te`: 204 + `Transfer-Encoding: gzip` を成功として固定。新仕様ではエラーになる。
  - `test_204_ignores_te_and_cl`: 204 + `Transfer-Encoding: chunked` + `Content-Length: 100` を成功として固定。新仕様ではエラーになる。
  - `test_head_ignores_invalid_cl`: HEAD + 値の異なる Content-Length 2 行を成功として固定。新仕様ではエラーになる。
  - `test_304_ignores_invalid_te` と `test_head_ignores_invalid_te`: `Transfer-Encoding: gzip` は構文上有効な TE であり、304 と HEAD では TE の存在が許可されるため、新仕様でも成功のまま。テスト関数名は英語のまま内容に合わせて変更し、コメントを「有効な TE を受理する」に更新する。
- `tests/test_decoder/streaming.rs`
  - `test_connect_non_2xx_normal_body`: ステータス 100 / 101 に `Content-Length: 5` を付けて成功を期待している。1xx は新仕様でエラーになるため、1xx を別扱いにするか、1xx のケースを分ける。
- `pbt/tests/prop_decoder/response/body_decoding.rs`
  - `prop_1xx_ignores_invalid_te`: 1xx + `Transfer-Encoding: gzip` を成功として固定。新仕様ではエラーになる。
- `pbt/tests/prop_decoder/response/status_line.rs`
  - `prop_status_1xx_no_body`: 1xx + Content-Length を成功として固定。新仕様ではエラーになる。
  - `prop_status_204_no_body`: 204 + Content-Length を成功として固定。新仕様ではエラーになる。
  - `prop_head_response_with_transfer_encoding`: 200..400 の全ステータスに `Transfer-Encoding: chunked` を付けており、204 が新仕様でエラーになる。
  - `prop_status_code_boundary_200`: 200..300 の全ステータスに `Content-Length: 0` を付けており、204 が新仕様でエラーになる。
  - `prop_response_decode_headers_twice_returns_none`: 200..600 の全ステータスに `Content-Length: 0` を付けており、204 が新仕様でエラーになる。
  - `prop_status_304_no_body`: 304 + 有効な Content-Length を成功として固定しており、新仕様でも成功のまま。コメントを更新する。
- `pbt/tests/prop_decoder/response/streaming.rs`
  - `prop_response_decode_headers_multiple_no_body_messages`: 200..400 のステータスに `Content-Length: 0` を付けており、204 が新仕様でエラーになる。
  - `prop_streaming_decode_response`: 全ステータスに Content-Length 付きの応答を送っており、1xx / 204 が新仕様でエラーになる。1xx / 204 はエラーを期待する分岐にし、304 は `BodyKind::None` を期待する。
  - `prop_streaming_decode_response` の `no_body_seen` は 1xx / 204 / 304 の全 bodyless ケースを数えるようにする。304 だけを数えると、`status_code()` の分布では 304 が 1/45 でしか選ばれず、256 ケースで一度も引かない確率が約 0.32% になってフレーキーになる。確率コメントも実際の分布 (`1/5 + 1/35 + 1/45 = 79/315`) に合わせて更新する。

`tests/test_decoder/streaming.rs` の `test_connect_2xx_tunnel_mode` と PBT の CONNECT 2xx テストは、CONNECT 2xx 応答が本検証の対象外であるため成功のままである。

## 設計方針

- CONNECT への 2xx 応答は RFC 9112 Section 6.3 item 2 により Content-Length と Transfer-Encoding を無視するため、本検証の対象外とする。CONNECT 2xx 判定は既存どおり bodyless 早期 return より前にあり、204 を含む 2xx はトンネルになる (完了済みの 0132 で実装済み)。
- `ResponseDecoder::determine_body_kind` の検証順序は、既存の version 検査 (0133 で導入済み) → CONNECT 2xx 判定 → bodyless フレーミング検証 → `BodyKind::None` の返却とする。
  - bodyless 応答は、HEAD 応答、1xx、204、304 を指す。HEAD リクエストへの応答でも、ステータスが 1xx または 204 の場合は 1xx / 204 の禁止を優先する。
- bodyless フレーミング検証は次のとおりとする。
  - ステータスが 1xx または 204 の場合、`Transfer-Encoding` または `Content-Length` のヘッダー行が存在する時点で `Error::InvalidData` を返す。値の妥当性や HEAD かどうかに関係なく拒否する。`Content-Length: 0` や空の `Transfer-Encoding` も存在として拒否する。
    - 1xx / 204 の禁止ヘッダー存在チェックは構文検証より先に行う。両方が存在する場合は `Transfer-Encoding` のエラーを先に返す。
    - メッセージは英語で、エンコーダーの既存メッセージに合わせてステータスコードと RFC の節番号を含める。`Transfer-Encoding not allowed for {status_code} response (RFC 9112 Section 6.1)` と `Content-Length not allowed for {status_code} response (RFC 9110 Section 8.6)` とする。
    - テストでは `Error::InvalidData(msg)` の `msg` を確認する (`Error` の `Display` は `invalid data:` と空白を前置する)。
    - エンコーダーは既存の検証順序 (TE 構文検証 → TE と CL の共存検証 → 1xx / 204 の TE 禁止 → 1xx / 204 の CL 禁止) のため、CONNECT 2xx を除く HTTP/1.1 の 1xx / 204 + 不正 TE 構文ではエンコーダーが TE 構文エラー、デコーダーが禁止ヘッダーエラーになる。どちらもエラーであり、この優先順位の差は意図的なものとする。TE が付いている場合、HTTP/1.0 と RTSP ではデコーダーの version 検査が先にエラーになる。
  - ステータスが 1xx / 204 以外の HEAD 応答と 304 の場合は、`resolve_body_headers_for_response` で Transfer-Encoding の構文、Content-Length の ABNF、値の異なる重複 Content-Length、Transfer-Encoding と Content-Length の共存を検証する。検証結果のボディ種別は使わず、`BodyKind::None` を返す。
    - `Content-Length: 5, 5` のような同一値のカンマ区切りと、同一値の Content-Length 重複ヘッダー行は既存の `parse_content_length` の挙動どおり受理する。値の異なるカンマ区切りと重複ヘッダー行は拒否する。
    - `Transfer-Encoding: gzip` や `Transfer-Encoding: chunked` のような構文上有効な TE は受理する。空の `Transfer-Encoding` も既存の `parse_transfer_encoding_for_response` の挙動どおり受理する。不正なトークン、重複した `chunked`、パラメータ付き `chunked` は拒否する。
    - Transfer-Encoding と Content-Length が共存する場合は拒否する。
    - Content-Length の値が仮想的な 200 応答の表現長と一致するかは検証しない。`max_body_size` も適用しない。
  - 検証は `Error::InvalidData` を返し、新しい `Error` variant は追加しない。構文エラーは既存の `parse_content_length` と `parse_transfer_encoding_for_response` のメッセージをそのまま使う。
- 検証後に `BodyKind::None` を返す既存の bodyless 判定は維持する。HEAD 応答と 304 で受理した Content-Length / Transfer-Encoding はボディ長の計算に使わない。
- ドキュメントを更新する。
  - `determine_body_kind` の doc コメントの判定順序に bodyless フレーミング検証を追加する。
  - `ResponseDecoder::set_request_method` の doc コメントの「Content-Length / Transfer-Encoding の値に関わらずボディなしとして扱う」を、値の検証結果に応じてエラーになることを含む記述に更新する。
  - `determine_body_kind` 内の「将来追加する bodyless フレーミング検証」と「ヘッダーフィールドの内容に関わらず」のコメントを実装に合わせて更新する。
  - `skills/shiguredo-http11/SKILL.md` の bodyless 応答の説明 (HEAD / 1xx / 204 / 304 の `BodyKind::None`、HEAD 応答の CL / TE の扱い) を、1xx / 204 の禁止と HEAD / 304 の検証を反映した内容に更新する。
  - `tests/test_decoder/body.rs` のセクションコメント「1xx/204/304/HEAD で TE/CL を無視」と、モジュール doc コメント、PBT のモジュール doc コメントの「1xx の TE 無視」を実装に合わせて更新する。

## 変更対象

- `src/decoder/response.rs` (`determine_body_kind` の bodyless 検証、`determine_body_kind` と `set_request_method` の doc コメント、インラインコメント)
- `tests/test_decoder/body.rs` (既存の無視挙動テストの更新、セクションコメントとモジュール doc コメントの更新、bodyless フレーミング検証の回帰テスト追加)
- `tests/test_decoder/streaming.rs` (`test_connect_non_2xx_normal_body` の 1xx の扱い)
- `pbt/tests/prop_decoder/response/body_decoding.rs` (`prop_1xx_ignores_invalid_te` とモジュール doc コメントの更新)
- `pbt/tests/prop_decoder/response/status_line.rs` (bodyless の PBT の更新)
- `pbt/tests/prop_decoder/response/streaming.rs` (bodyless の PBT の更新)
- `skills/shiguredo-http11/SKILL.md` (bodyless 応答の説明)
- `CHANGES.md` (`## develop` の `[FIX]`)

## 完了条件

- CONNECT への 2xx 応答を除く bodyless レスポンス (HEAD 応答、1xx、204、304) で、不正な Content-Length と値の異なる重複 Content-Length がエラーになる
- 1xx / 204 以外の HEAD 応答と 304 で、構文不正な Transfer-Encoding (不正なトークン、重複した `chunked`、パラメータ付き `chunked` など) がエラーになる
- Transfer-Encoding と Content-Length が共存する bodyless レスポンス (CONNECT 2xx を除く) がエラーになる
- CONNECT への 2xx 応答を除く 1xx / 204 に Content-Length または Transfer-Encoding が付いている場合にエラーになる。HEAD リクエストへの 1xx / 204 応答も、禁止ヘッダーが付いている場合は拒否される
- HTTP/1.1 では、1xx / 204 以外の HEAD 応答と 304 の構文上有効な Content-Length または Transfer-Encoding (`gzip`、`chunked`、空の Transfer-Encoding など) は受理される
- 1xx / 204 以外の HEAD 応答と 304 では、同一値のカンマ区切り Content-Length (`Content-Length: 5, 5`) と同一値の Content-Length 重複ヘッダー行が受理される
- CONNECT への 2xx 応答の既存の動作が変わらない
- 既存の無視挙動を固定しているテストと PBT の期待値を更新し、回帰テストを追加する
- `skills/shiguredo-http11/SKILL.md` と `src/decoder/response.rs` の doc コメント、インラインコメント、テストのモジュール doc コメントとセクションコメントが実装に合わせて更新される
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files <変更ファイル>` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/closed/0129-fix-empty-transfer-encoding.md
- issues/closed/0132-fix-connect-204-tunnel.md
- issues/closed/0133-fix-http10-transfer-encoding.md
- issues/closed/0134-fix-304-content-length-validation.md
- issues/closed/0135-fix-duplicate-content-length.md
- issues/closed/0136-fix-response-body-none-framing.md
- issues/0144-fix-unsupported-transfer-coding.md
- issues/0147-change-101-switching-protocols-state.md
- issues/0149-fix-tokio-http11-decoder-error-responses.md
- issues/0174-fix-proxy-304-content-length.md

## 解決方法

- `src/decoder/response.rs` の `determine_body_kind` で、bodyless 早期 return の前に `validate_bodyless_framing_headers` を呼ぶようにした。検証順序は version 検査 → CONNECT 2xx 判定 → bodyless フレーミング検証 → `BodyKind::None` の返却で、CONNECT 2xx は既存どおり Tunnel とヘッダー除去を維持する。
  - 1xx / 204 は `Transfer-Encoding`、`Content-Length` の順にヘッダー行の存在を確認し、存在する時点で `Error::InvalidData` を返す。HEAD リクエストへの 1xx / 204 応答でも同じ。version は問わず、エンコーダーと対称に拒否する。
  - 1xx / 204 以外の HEAD 応答と 304 は `resolve_body_headers_for_response` で Transfer-Encoding の構文と Content-Length の ABNF、値の異なる重複、Transfer-Encoding と Content-Length の共存を検証し、結果のボディ種別を使わずに `BodyKind::None` を返す。
  - 引用は Transfer-Encoding の構文が RFC 9112 Section 6.1 / RFC 9110 Section 10.1.4 / RFC 9112 Section 7.1、Content-Length が RFC 9110 Section 8.6 / RFC 9112 Section 6.3 item 5、共存が RFC 9112 Section 6.3 item 3 に基づく。
  - `Content-Length: 5, 5` のような同一値のカンマ区切りと同一値の Content-Length 重複ヘッダー行、空の Transfer-Encoding は受理する。HEAD / 304 の Content-Length が表現長と一致するかは検証せず、`max_body_size` も適用しない。
  - エラーメッセージは `Transfer-Encoding not allowed for {status_code} response (RFC 9112 Section 6.1)` と `Content-Length not allowed for {status_code} response (RFC 9110 Section 8.6)` で、エンコーダーの既存文言と揃えた。新しい `Error` variant は追加しない。
- `src/decoder/response.rs` の `set_request_method`、`determine_body_kind`、`validate_bodyless_framing_headers` の doc コメントとインラインコメントを更新した。`skills/shiguredo-http11/SKILL.md` の bodyless 応答の説明と framing fault 時の接続クローズ責務を追記し、`CHANGES.md` の `## develop` に `[FIX]` を追記した。
- 既存テストを更新した。
  - `tests/test_decoder/body.rs` の `test_204_ignores_invalid_te`、`test_204_ignores_te_and_cl`、`test_head_ignores_invalid_cl` を新仕様のエラー期待に変更し、`test_304_ignores_invalid_te` と `test_head_ignores_invalid_te` は有効な TE を受理するテストに整理した。
  - `tests/test_decoder/streaming.rs` の `test_connect_non_2xx_normal_body` から 1xx のケースを分離し、`pbt/tests/prop_decoder/response/body_decoding.rs`、`status_line.rs`、`streaming.rs` の bodyless 前提の PBT を更新した。
- 回帰テストを追加した。
  - 1xx / 204 の Content-Length と Transfer-Encoding の拒否 (構文不正な TE では禁止ヘッダーのエラーを優先)、HEAD + 1xx / 204 の禁止、304 / HEAD の不正な Content-Length と値の異なる重複 (カンマ区切りと重複ヘッダー行)、304 / HEAD の構文不正な Transfer-Encoding と共存。
  - 同一値 Content-Length と空の Transfer-Encoding の受理、`max_body_size` 非適用、HTTP/1.0 と RTSP/1.0 の 1xx / 204 + Content-Length の拒否、CONNECT + 1xx のエラーと非トンネル確認。
- 修正前の develop (`8c83bee`) の一時 worktree にテスト差分を適用したところ、追加したエラー期待テストのうち decoder 10 件と PBT 5 件が失敗することを確認した。修正後は `cargo test --test test_decoder` 248 passed、`cargo test -p pbt --test prop_decoder` 206 passed だった。
- 検証:
  - `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (43 passed)、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルに対する `prek run --files` が成功した。
  - nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- review-diff-code を 3 周実施し、各周で致命的・重要な指摘は 0 件だった。
  - 1 周目: 重複テストの削除、1xx / 204 の TE 構文不正と優先順位、HEAD + 1xx / 204 + TE、304 / HEAD の重複 Content-Length、`max_body_size` 非適用、非 HTTP/1.1 の 1xx / 204 + Content-Length、CONNECT + 1xx テストの分離、CHANGES / SKILL.md の CONNECT 2xx 除外、PBT の確率コメントを改善した。
  - 2 周目: RFC 引用を Section 6.1 / 10.1.4 / 7.1 に分けて明記、重複していた HEAD の重複 Content-Length テストの整理、テスト名と doc の修正、HEAD + 1xx / 204 と非 HTTP/1.1 の 101 追加、PBT の 204 置換を bodyless な 304 に変更、新規 assert / panic メッセージの `(実装バグ)`、helper doc の補足、HEAD + 205 のコメント修正、SKILL.md の framing fault 注記を改善した。
  - 3 周目: framing fault の RFC 引用の範囲、CONNECT + 101 (禁止ヘッダーなし) の非トンネル確認、テストモジュール doc を改善した。
- 残課題: HEAD / 304 で有効な Transfer-Encoding と不正な Content-Length が共存する場合、デコーダーは既存 resolver の順序で Content-Length の構文エラー、エンコーダーは共存エラーを返す。どちらもエラーであり、既存の検証順序による差として残している。非 chunked の transfer-coding パラメータの ABNF 検証は既存の `parse_transfer_encoding_for_response` の範囲外であり、本 issue では変更していない。
