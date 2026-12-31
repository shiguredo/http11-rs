# chunked 以外の Transfer-Encoding の 400 / 501 を区別できるようにする

- Created: 2026-12-19
- Completed: 2027-01-01
- Branch: feature/fix-unsupported-transfer-coding
- Polished: 2027-01-01

## 目的

現在、`Transfer-Encoding: gzip, chunked` のリクエストは「未対応の転送コーディング」として一律 `Error::InvalidData` になる。RFC 9112 Section 6.1 は、サーバーが理解できない転送コーディングを受けた場合に 501 (Not Implemented) を SHOULD するとしている。一方、Section 6.3 item 4 は chunked が最終エンコーディングでないリクエストに 400 と close を MUST としている。この 2 つをアプリケーションが区別して応答できるようにする。

## 根拠

- RFC 9112 Section 6.1
  - `Transfer-Encoding = #transfer-coding` で、各コーディングは適用順に列挙される。
  - "If any transfer coding other than chunked is applied to a request's content, the sender MUST apply chunked as the final transfer coding to ensure that the message is properly framed."
  - "A server that receives a request message with a transfer coding it does not understand SHOULD respond with 501 (Not Implemented)."
  - "A server or client that receives an HTTP/1.0 message containing a Transfer-Encoding header field MUST treat the message as if the framing is faulty, even if a Content-Length is present, and close the connection after processing the message."
- RFC 9112 Section 6.3 item 4
  - "If a Transfer-Encoding header field is present in a request and the chunked transfer coding is not the final encoding, the message body length cannot be determined reliably; the server MUST respond with the 400 (Bad Request) status code and then close the connection."
  - したがって、TE ヘッダーが存在して chunked が最終でない場合は、未対応コーディングを含むかどうかに関係なく 400 を優先する。
- RFC 9112 Section 7.2 は gzip / deflate / compress などの圧縮用の transfer coding を定義している。本ライブラリは chunked 以外の転送コーディングの展開を実装していないため、chunked が最終の `gzip, chunked` のリクエストを 501 相当として扱える必要がある。
- RFC 9112 Section 9.3 は、サーバーが応答を送った後に接続を再利用するならリクエストボディ全体を読み切ることを MUST とする。ヘッダー段階でエラーを返してボディを読み切らない本ライブラリでは、応答後に接続を閉じる必要がある。
- RFC 9110 Section 5.6.1.2 は空のリスト要素を無視する MUST を定めるが、Transfer-Encoding ヘッダー自体の存在は否定しない。空または空要素だけの TE ヘッダーは「chunked が最終でない」リクエストとして 400 の対象になる。

## 現状

- `src/decoder/body.rs` の `parse_transfer_encoding_for_request` は `Result<bool, Error>` を返し、chunked 以外のトークンを出現時点で即座に `Error::InvalidData("invalid Transfer-Encoding: unsupported coding")` で拒否する。
  - そのため `gzip, chunked` と `chunked, gzip` はどちらも同じ「未対応 coding」エラーになり、`chunked, gzip` が RFC 9112 Section 6.3 item 4 の 400 対象であることを区別できない。`gzip` (chunked なし) も同じ未対応エラーになる。
- `src/decoder/body.rs` の `resolve_body_headers_for_request` は次の順で処理する: Transfer-Encoding の解析 → Content-Length の解析 → TE と CL の共存エラー → TE ヘッダーが存在して chunked でない場合の `Error::InvalidData("invalid Transfer-Encoding: empty or no final chunked coding")`。
  - non-chunked token がある場合はパーサーが先に未対応エラーを返すため、最後の分岐は空または空要素だけの TE ヘッダーでしか使われていない。`max_body_size` の検査はこの関数ではなく、`determine_body_kind` の Content-Length 経路とボディデコーダーの chunked 経路で行う。
- `src/decoder/body.rs` の `parse_transfer_encoding_for_response` は `TransferEncodingResult` を返し、有効なトークンが 0 個なら `None`、chunked が最終なら `Chunked`、有効なトークンがあり chunked が最終でなければ `Other` にする。
  - `resolve_body_headers_for_response` は TE ヘッダーが存在して有効トークンがない場合、Content-Length が共存しなければ `Other` を返し、共存すれば共存エラーを先に返す。TE ヘッダーがない場合は `Content-Length` を返す。
  - `ResponseDecoder::determine_body_kind` は `Chunked` なら `BodyKind::Chunked`、`Other` なら `CloseDelimited`、`None` なら Content-Length または CloseDelimited にする。`gzip, chunked` は `Chunked`、`chunked, gzip` は `Other` になるテストが `tests/test_decoder/body.rs` に既にある。
- `src/encoder.rs` は `parse_transfer_encoding_for_request` / `parse_transfer_encoding_for_response` を共有している。リクエストのエンコードは non-chunked coding を `EncodeError::InvalidHeaderValue` で拒否し、`gzip, chunked` を生成できない。
  - レスポンスのエンコードは chunked が最終ならヘッダー値を保持したまま chunked フレーミングでボディを書き、chunked が最終でなければ raw ボディを書く。レスポンスの `gzip, chunked` は生成できるが、gzip 圧縮自体は呼び出し側が済ませたボディを渡す前提である。
- `src/error.rs` の `Error` は公開の enum で、`#[non_exhaustive]` が付いていない。variant を追加すると、全ての variant を網羅的にマッチしている利用者にとって後方互換のない変更になる。`tests/test_encoder/transfer_encoding.rs` は request の未対応 coding のエラーメッセージを `"invalid data: invalid Transfer-Encoding: unsupported coding"` として固定している。
- CONNECT リクエストは `validate_connect_request_framing` が `resolve_body_headers_for_request` を呼び、HTTP/1.1 以外のリクエストは `determine_body_kind` が `resolve_body_headers_for_request` を呼んでから version を検査する。
  - 0131 と 0133 の完了条件では、CONNECT の不正な Transfer-Encoding と HTTP/1.0 / RTSP の Transfer-Encoding が `Error::InvalidData` になる既存挙動を維持している。現行パーサーは version と method を受け取らないため、HTTP/1.0 / RTSP / CONNECT の `gzip` も `invalid Transfer-Encoding: unsupported coding` になる。

## 設計方針

- `Error` に `UnsupportedTransferCoding` variant を追加する。
  - doc に RFC 9112 Section 6.1 の 501 相当であること、本リリース時点の RFC に基づき将来改訂で変わる可能性があること、HTTP/1.1 の非 CONNECT リクエストで chunked が最終かつ他のコーディングがある場合にだけ返すことを書く。`Display` は `"unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)"` とする。
  - 呼び出し側は 501 などの応答を返した後に接続を閉じること。このエラーはヘッダー段階で返し、ライブラリはリクエストボディを読み切らないため、RFC 9112 Section 9.3 に従って接続を再利用しない。
  - CONNECT リクエストと HTTP/1.1 以外の通常リクエストではこの variant を返さない (0131 / 0133 の既存挙動を維持する)。
  - 公開 enum への variant 追加なので、`CHANGES.md` の `## develop` に `[CHANGE]` を追加する。`[FIX]` には 400 / 501 の区別を追加する (順序は CHANGE → FIX)。
- リクエスト用の Transfer-Encoding 解析はすべてのヘッダー値とトークンを構文検証してから分類する。出現時点で未対応コーディングをエラーにせず、最後のコーディングと chunked の位置を記録する。
  - パーサーは構文エラーだけを `Error::InvalidData` として返し、正常に走査できた場合は内部の分類結果 (有効トークンなし / chunked / 未対応コーディング / framing fault) を返す。公開 Error への変換は `determine_body_kind`、`validate_connect_request_framing`、エンコーダーの呼び出し側がバージョンとメソッドを見て行う。
  - 構文エラー (token 不正、chunked のパラメータ、重複 chunked) は既存どおり `Error::InvalidData` で返す。非 chunked コーディングのパラメータ ABNF 検証は本 issue では追加せず、0193 の範囲とする。
  - 有効なトークンがない場合 (TE ヘッダーなし、または空・空要素だけの TE ヘッダー) は分類を「有効トークンなし」とし、パーサーからエラーを返さない。空または空要素だけの TE ヘッダーは、TE と Content-Length の共存チェックの後に `Error::InvalidData("invalid Transfer-Encoding: empty or no final chunked coding")` を返す (Content-Length を伴う場合は既存どおり共存エラーが先)。この既定は HTTP/1.1 以外と CONNECT でも維持する。
  - ヘッダー値が複数行に分かれている場合も、すべてのトークンを連結した順序で最後のコーディングを判定する。
  - HTTP/1.1 の非 CONNECT リクエストでは、最後のコーディングが chunked でない場合 (`gzip` や `chunked, gzip`) に framing fault として `Error::InvalidData("invalid Transfer-Encoding: chunked must be the final coding")` を返す。
  - 最後のコーディングが chunked で、それ以外のコーディングが含まれる場合 (`gzip, chunked`、`gzip, deflate, chunked`) は `Error::UnsupportedTransferCoding` を返す。
  - CONNECT リクエストと HTTP/1.1 以外の通常リクエストでは、有効な non-chunked コーディングを含む場合 (framing fault と未対応コーディングのどちらでも)、`Error::InvalidData("invalid Transfer-Encoding: unsupported coding")` を返す。単純な `gzip` / `chunked, gzip` / `gzip, chunked` のエラー種別・メッセージは 0131 / 0133 の既存挙動を維持する。
  - 構文検証はすべてのトークンに対して分類より先に行うため、`gzip, bad/token` や `gzip, chunked; q=1` のような混在入力では、CONNECT / HTTP/1.1 以外でも構文エラーが先に返る。これは従来の unsupported coding 早期返却からの意図的な変更 (エラー種別は `InvalidData` のまま) であり、テストで固定する。
  - HTTP/1.0 の chunked は既存どおり version 検査の `Error::InvalidData("Transfer-Encoding is only defined for HTTP/1.1")`、CONNECT の chunked は既存どおり `Error::InvalidData("CONNECT request must not have content")` になる。これらは Content-Length が共存しない場合の順序であり、共存する場合は既存どおり TE+CL 共存エラーが先になる。
  - 上記の判定順により、HTTP/1.1 の非 CONNECT リクエストでは `chunked, gzip` が framing fault の `InvalidData`、`gzip, chunked` が `UnsupportedTransferCoding` になり、アプリケーションがエラー種別で 400 / 501 を分けられる。CONNECT と HTTP/1.1 以外では新しい variant を返さず、従来の `InvalidData` を維持する。
- 既存の検証順序を維持する。`resolve_body_headers_for_request` は TE の構文検証と分類を行い、非空 TE が framing fault / 未対応コーディングの場合は Content-Length の解析と TE+CL 共存チェックより前に分類結果を返す。`max_body_size` は扱わない。
  - 空 TE (TE ヘッダーは存在するが有効トークンなし) の場合は Content-Length を解析し、共存があれば共存エラー、なければ既存の空 TE framing エラーを返す。Chunked または TE なしの場合は Content-Length を解析し、共存があれば共存エラーにする。
  - 呼び出し側は返された分類を version / method に応じて Error に変換する。これにより `gzip` + Content-Length や `gzip` + 不正な Content-Length では TE の framing fault が先に返り、空 TE + Content-Length と chunked + Content-Length では共存エラーが先になる既存の順序を維持する。
  - `max_body_size` は `determine_body_kind` の Content-Length 経路と、chunked ボディのデコード経路で検査する。`determine_body_kind` は `validate_connect_request_framing` とは別の経路であり、CONNECT では `max_body_size` を適用しない。
  - `resolve_body_headers_for_request` の戻り値を分類結果付きに変更する必要があるが、crate 内部 API なので公開 API には影響しない。
- レスポンス受信側の挙動は変更しない。有効なトークンが 0 個なら `TransferEncodingResult::None`、chunked が最終なら `Chunked` として chunked フレーミングをデコードし、他のコーディングの内容は展開せずそのまま呼び出し側へ渡す。
  - 有効なトークンがあり chunked が最終でない場合は `Other` (close-delimited) とする。空 TE と Content-Length が共存する場合は既存どおり共存エラーが先になる。
  - `gzip, chunked` の chunked ボディを実際にデコードして内容が壊れないこと、`chunked, gzip` が close-delimited になることをテストで確認する。
- エンコーダの対応方針を次のとおり固定する。
  - リクエストのエンコードは、既存どおり chunked 以外のコーディングと chunked が最終でない値を `EncodeError::InvalidHeaderValue` で拒否し、`gzip, chunked` を生成しない。`EncodeError` の新しい variant は追加しない。
  - リクエストのエンコードでも、HTTP/1.1 の非 CONNECT リクエストは新しい分類を `InvalidHeaderValue` の `value` に使う。framing fault は `"invalid data: invalid Transfer-Encoding: chunked must be the final coding"`、未対応コーディングは `"unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)"` になる。
  - CONNECT と HTTP/1.1 以外のリクエストのエンコードは既存の `"invalid data: invalid Transfer-Encoding: unsupported coding"` を維持する。空の TE は既存の `"empty or unsupported Transfer-Encoding"` を維持する。
  - レスポンスのエンコードは、chunked が最終の `gzip, chunked` をヘッダーどおり出力し、ボディを chunked フレーミングで書く既存挙動を維持する。gzip 圧縮は行わず、呼び出し側が圧縮済みボディを渡す。chunked が最終でない場合は close-delimited として raw ボディを書く既存挙動も維持する。
  - `estimate_request_capacity` は分類結果が chunked の場合だけ chunked の容量を加算する。エラー時は容量見積もりをせず、実際のエンコード時にエラーになる。
  - リクエストエンコーダーもパーサーの分類を得て、非空 TE の framing fault / 未対応コーディングを TE+CL 共存チェックより先に `InvalidHeaderValue` へ変換する。空 TE は既存の空 TE エラー、chunked + Content-Length は共存エラーになる既存の順序を維持する。
- `tokio-http11` の server / proxy は本 issue の対象外である。`UnsupportedTransferCoding` を 400 / 501 のどちらに写像するかは 0149 で扱う。0149 の issue に `Deps-Open: 0144` を追加し、400 固定の記述を 0144 完了後に 400 / 501 を判断する旨へ更新する。
  - 0193 も `Deps-Open: 0144` を持つため、0144 を closed にする際に 0149 と 0193 の `Deps-Open: 0144` を `Deps-Closed: 0144` に更新する。
- テストとドキュメントを更新する。
  - `tests/test_decoder/body.rs`: HTTP/1.1 の非 CONNECT リクエストで、`gzip, chunked` が `Error::UnsupportedTransferCoding`、`chunked, gzip` と `gzip` が framing fault の `InvalidData("invalid Transfer-Encoding: chunked must be the final coding")` になることを確認する。
  - `tests/test_decoder/body.rs`: `chunked` が成功し、空 TE が既存の `InvalidData`、既存の構文エラー (不正 token、chunked パラメータ、重複 chunked) が `InvalidData` で維持されることを確認する。
  - `tests/test_decoder/body.rs`: TE を複数ヘッダー行に分けた場合も最後のコーディングで判定されること、空 TE と Content-Length の共存が既存どおり `both Transfer-Encoding and Content-Length` になることを確認する。
  - `tests/test_decoder/body.rs`: HTTP/1.1 の `gzip` + Content-Length と `gzip` + 不正な Content-Length で、framing fault が Content-Length のエラーより先に返ることを確認する。
  - `tests/test_decoder/body.rs`: HTTP/1.1 の非 CONNECT リクエストで、混在入力 (`gzip, bad/token`、`gzip, chunked; q=1`) は構文エラーが先になることを確認する。
  - `tests/test_decoder/body.rs`: レスポンスの `gzip, chunked` で chunked ボディを実際にデコードし、`gzip` 内容がそのまま得られることを確認する。`chunked, gzip` が close-delimited のままであることも確認する。
  - `tests/test_decoder/decode_body.rs`: HTTP/1.0 / RTSP の `gzip, chunked` / `chunked, gzip` / `gzip` が新しい variant を返さず、既存どおり `InvalidData("invalid Transfer-Encoding: unsupported coding")` になることを確認する。
  - `tests/test_decoder/decode_body.rs`: HTTP/1.0 / RTSP の `chunked` が新しい variant を返さず既存どおり version エラーになること、Content-Length 共存時は共存エラーが先になることも確認する。
  - `tests/test_decoder/decode_body.rs`: HTTP/1.0 / RTSP の混在入力 (`gzip, bad/token`、`gzip, chunked; q=1`) では構文エラーが先になることを確認する。
  - `tests/test_decoder/connect.rs`: CONNECT の `gzip, chunked` / `chunked, gzip` / `gzip` が新しい variant を返さず、既存どおり `InvalidData("invalid Transfer-Encoding: unsupported coding")` になること、chunked / TE+CL / 構文エラーの優先順位が維持されることを確認する。
  - `tests/test_decoder/connect.rs`: CONNECT の `gzip` + Content-Length は unsupported coding が共存エラーより先になり、`gzip, bad/token` のような混在入力では構文エラーが先になることを確認する。
  - `tests/test_encoder/transfer_encoding.rs`: HTTP/1.1 の request で `gzip` は framing fault のメッセージ、`gzip, chunked` は `UnsupportedTransferCoding` のメッセージが `InvalidHeaderValue` の `value` に入ることを確認する。
  - `tests/test_encoder/transfer_encoding.rs`: HTTP/1.0 / RTSP の request `gzip` は既存の `"invalid data: invalid Transfer-Encoding: unsupported coding"` を維持し、CONNECT でも新 variant を返さないことを確認する。
  - `tests/test_encoder/transfer_encoding.rs`: HTTP/1.1 の request `gzip` + Content-Length は framing fault の `InvalidHeaderValue` が `ConflictingTransferEncodingAndContentLength` より先になることを確認する。
  - `tests/test_encoder/transfer_encoding.rs`: HTTP/1.1 の request で混在入力 (`gzip, bad/token`、`gzip, chunked; q=1`) は構文エラーが先になることを確認する。
  - `tests/test_encoder/transfer_encoding.rs`: request のエンコーダが `gzip, chunked` を拒否し、response のエンコーダが `gzip, chunked` を chunked フレーミングで出力することを確認する。既存の空 TE・構文エラー・version エラーの優先順位は維持する。
  - `tests/test_encoder/connect.rs` など、未対応 coding のエラーを検証している既存テストを新しい分類に合わせる。
  - `skills/shiguredo-http11/SKILL.md`: Transfer-Encoding のリクエスト分類と 400 / 501 の区別、CONNECT / HTTP/1.1 以外では新しい variant を返さないこと、接続を閉じる利用者責務、エンコーダの方針、`Error` の variant 一覧を更新する。`src/error.rs` の doc と `Display`、`src/decoder/body.rs` と `src/decoder/request.rs` の解析・フレーミング説明も更新する。

## 変更対象

- `src/decoder/body.rs` (`parse_transfer_encoding_for_request` の分類変更、`resolve_body_headers_for_request` の分類返却と既存エラー順序維持、関連 doc)
- `src/decoder/request.rs` (`determine_body_kind` と `validate_connect_request_framing` の文脈別変換、doc)
- `src/error.rs` (`Error::UnsupportedTransferCoding` の追加と `Display`・doc)
- `src/encoder.rs` (request の分類に応じたエラーメッセージ、doc とテスト)
- `tests/test_decoder/body.rs`、`tests/test_decoder/decode_body.rs`、`tests/test_decoder/connect.rs`、`tests/test_encoder/transfer_encoding.rs`、`tests/test_encoder/connect.rs`
- `skills/shiguredo-http11/SKILL.md`
- `issues/0149-fix-tokio-http11-decoder-error-responses.md` (`Deps-Open: 0144` と 400 / 501 の扱いの注記。0144 完了時に `Deps-Open: 0144` を `Deps-Closed: 0144` に更新する)
- `issues/0193-fix-transfer-coding-parameter-validation.md` (0144 完了時に `Deps-Open: 0144` を `Deps-Closed: 0144` に更新する)
- `CHANGES.md` (`## develop` に `[CHANGE]` と `[FIX]` を追記する)

## 完了条件

- HTTP/1.1 の非 CONNECT リクエストで、`Transfer-Encoding: gzip, chunked` が `Error::UnsupportedTransferCoding` になり、アプリケーションが未対応の転送コーディングとして判定できる
- HTTP/1.1 の非 CONNECT リクエストで、`Transfer-Encoding: chunked, gzip` と `Transfer-Encoding: gzip` が `Error::InvalidData("invalid Transfer-Encoding: chunked must be the final coding")` になる
- HTTP/1.1 の非 CONNECT リクエストで、`Transfer-Encoding: chunked` が chunked ボディとして成功する
- 空または空要素だけの Transfer-Encoding ヘッダーは Content-Length なしでは既存の framing fault の `InvalidData` になり、Content-Length を伴う場合は既存の共存エラーが先になる
- 不正 token、chunked のパラメータ、重複 chunked の構文エラーは既存どおり `InvalidData` になる
- CONNECT リクエストと HTTP/1.1 以外の通常リクエストでは、`gzip, chunked` / `chunked, gzip` / `gzip` が新しい variant を返さず `Error::InvalidData("invalid Transfer-Encoding: unsupported coding")` になる。既存の CONNECT の chunked / HTTP/1.0 の version エラーの優先順位が維持される
- 混在入力 (`gzip, bad/token`、`gzip, chunked; q=1`) では CONNECT / HTTP/1.1 以外でも構文エラーが先になることがテストで固定される
- `Transfer-Encoding: gzip, chunked` のレスポンスが chunked フレーミングとしてデコードでき、gzip 内容がそのまま得られる。`chunked, gzip` のレスポンスは close-delimited のままである。空 TE と Content-Length の共存は既存どおり共存エラーになる
- リクエストのエンコーダは HTTP/1.1 の非 CONNECT で `gzip` を framing fault のメッセージ、`gzip, chunked` を `UnsupportedTransferCoding` のメッセージで `InvalidHeaderValue` にし、HTTP/1.0 / RTSP / CONNECT では既存の `unsupported coding` メッセージを維持する。レスポンスのエンコーダは `gzip, chunked` を chunked フレーミングで出力する
- 混在入力を除き、既存の空 TE・構文エラー・version エラーの優先順位が維持される
- `Error::UnsupportedTransferCoding` の `Display` が `"unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)"` であり、doc に 501 相当、HTTP/1.1 の非 CONNECT 限定、ボディを読み切らないため応答後に接続を閉じる責務、将来の RFC 改訂の可能性が記載されている
- `skills/shiguredo-http11/SKILL.md` の `Error` 一覧と Transfer-Encoding の説明が実装と一致する
- 0149 に `Deps-Open: 0144` と `UnsupportedTransferCoding` の 400 / 501 の扱いを 0144 完了後に決める旨が追記され、0144 を closed にする際に 0149 と 0193 の `Deps-Open: 0144` を `Deps-Closed: 0144` に更新する
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_http11`、`cargo test -p shiguredo_tokio_http11 --lib --test client`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルを引数に渡した `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[CHANGE]` (公開 `Error` variant 追加) と `[FIX]` (400 / 501 の区別) を追記する (CHANGE を FIX より前に置く)

## 関連 issue

- issues/0193-fix-transfer-coding-parameter-validation.md (open。0144 の完了後に着手。非 chunked のパラメータ ABNF 検証を追加する)
- issues/0149-fix-tokio-http11-decoder-error-responses.md (open。0144 の完了を前提に、tokio-http11 の server / proxy で `UnsupportedTransferCoding` を 400 / 501 のどちらに写像するかを決める)
- issues/closed/0129-fix-empty-transfer-encoding.md (空の Transfer-Encoding の扱い)
- issues/closed/0131-fix-connect-request-framing.md (CONNECT の Transfer-Encoding 拒否)
- issues/closed/0133-fix-http10-transfer-encoding.md (Transfer-Encoding の version 検証)
- issues/closed/0135-fix-duplicate-content-length.md (エンコーダの Content-Length 重複拒否)
- issues/closed/0112-fix-encode-transfer-encoding-raw-body.md (エンコーダの Transfer-Encoding 検証)

## 解決方法

- `src/error.rs` に `Error::UnsupportedTransferCoding` を追加し、`Display` を `"unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)"` にした。
  doc に RFC 9112 Section 6.1 の 501 相当、HTTP/1.1 の非 CONNECT リクエスト限定、ボディを読み切らないため応答後に接続を閉じる責務 (Section 9.3)、
  将来の RFC 改訂や erratum の可能性を記載した。
- `src/decoder/body.rs` の `parse_transfer_encoding_for_request` を、構文エラー以外は `RequestTransferEncoding`
  (`None` / `Chunked` / `UnsupportedCoding` / `FramingFault`) で返す分類に変更した。
  - すべてのヘッダー値とトークンを構文検証してから、最後の有効トークンが chunked かどうかとコーディング数で分類する。空または空要素だけの場合は `None` とする。
  - `resolve_body_headers_for_request` は分類と Content-Length を返す。非空 TE の未対応コーディングと framing fault は Content-Length の解析と
    TE+CL 共存チェックより前に分類を返し、空 TE は共存チェックの後に既存の空 TE framing エラー、chunked と TE なしは共存チェックを行う。
- `src/decoder/request.rs` の `determine_body_kind` と `validate_connect_request_framing` で分類を文脈別の `Error` に変換する。
  - HTTP/1.1 の非 CONNECT リクエストでは、`gzip, chunked` を `Error::UnsupportedTransferCoding`、`gzip` と `chunked, gzip` を
    `Error::InvalidData("invalid Transfer-Encoding: chunked must be the final coding")` にする。
  - CONNECT と HTTP/1.1 以外のリクエストでは新しい variant を返さず、chunked 以外のコーディングを既存の
    `Error::InvalidData("invalid Transfer-Encoding: unsupported coding")` にする。構文エラーは分類より先に返る。
- `src/encoder.rs` のリクエストエンコーダーも分類結果を文脈別の `EncodeError::InvalidHeaderValue` に変換する。
  - HTTP/1.1 の非 CONNECT リクエストでは、`gzip, chunked` に `Error::UnsupportedTransferCoding` の Display、`gzip` と `chunked, gzip` に
    framing fault のメッセージを `value` として使う。
  - CONNECT と HTTP/1.1 以外は既存の unsupported coding、空 TE は既存の `empty or unsupported Transfer-Encoding` を維持する。`gzip, chunked` は生成しない。
  - `estimate_request_capacity` は分類が chunked のときだけ chunked の容量を加算する。レスポンスの受信とエンコードの挙動は変更していない。
- テストとドキュメントを更新した。
  - `tests/test_decoder/body.rs`: HTTP/1.1 の非 CONNECT リクエストの分類ごとのエラー、複数 TE ヘッダー、空要素・大文字小文字・3 コーディング、
    構文エラーと Content-Length の優先順位、framing fault / 未対応コーディングと Content-Length の優先順位、
    レスポンス `gzip, chunked` の chunked ボディデコード、`Display` を検証する。
  - `tests/test_decoder/decode_body.rs`: HTTP/1.0 / RTSP の `gzip, chunked` / `chunked, gzip` / `gzip` が新しい variant を返さず
    unsupported coding になること、chunked / 空 TE と Content-Length の共存、混在入力の構文エラー優先を検証する。
  - `tests/test_decoder/connect.rs`: CONNECT の非 chunked コーディングが unsupported coding になること、gzip + Content-Length の優先順位、
    混在入力、空 TE + Content-Length を検証する。
  - `tests/test_encoder/transfer_encoding.rs` と `tests/test_encoder/connect.rs`: 4 エンコード経路の `InvalidHeaderValue.value`、
    HTTP/1.0 / RTSP / CONNECT の既存メッセージ維持、混在入力の優先順位、分類エラーと Content-Length の優先順位、
    レスポンス `gzip, chunked` の chunked フレーミングを検証する。
- `skills/shiguredo-http11/SKILL.md` の Transfer-Encoding の説明と `Error` の一覧を更新し、`CHANGES.md` の `## develop` に
  `[CHANGE]` (公開 `Error` variant の追加) と `[FIX]` (400 / 501 の区別) を追記した。
- 0149 と 0193 の `Deps-Open: 0144` を `Deps-Closed: 0144` に更新した。
- 検証:
  - `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_http11`、
    `cargo test -p shiguredo_tokio_http11 --lib --test client`、`cargo test -p shiguredo_tokio_http11 --no-run`、
    変更ファイルを引数に渡した `prek run --files` が成功した。
  - nginx を含む E2E テストはローカルで実行せず CI の e2e-test で確認する。
- review-diff-code を 3 周実施し、致命的・重要な指摘は 0 件だった。1 周目に指摘されたソースコメントへの issue 番号記載を修正した。
