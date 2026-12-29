# multipart のパートヘッダーで重複 Content-Disposition / Content-Type と行頭空白を受理するのを修正する

- Created: 2026-12-19
- Completed: 2026-12-29
- Branch: feature/fix-multipart-part-header-validation
- Polished: 2026-12-29

## 目的

`MultipartParser` はパートヘッダー名を `trim_ows` してから検証するため、先頭に SP / HTAB がある行を独立したヘッダーとして受理する。また、重複した `Content-Disposition` と `Content-Type` を後勝ちで上書きする。`Part` はどちらのヘッダーも単一の値として公開しているため、WAF とアプリケーションでフィールド名や Content-Type の解釈がずれる parser differential を生む。重複と不正な空白を拒否し、パートヘッダーの解釈を一意にする。

## 根拠

- RFC 7578 Section 4.2 は各パートに `Content-Disposition` ヘッダーを必須とし、Section 4.4 は任意の `Content-Type` ヘッダーを定義する。`Part` はどちらも単一の `Option` として公開しており、同名行が複数ある場合の解釈を定義していない。
- RFC 9110 Section 5.2 / 5.3 では、同名フィールド行は定義された list として結合されるか、list を許さないフィールドでは送信者が重複行を生成してはならないとされる。HTTP の規則を MIME パートへそのまま適用するものではないが、単一値として扱うヘッダーの重複を先勝ち・後勝ちで解釈する状態は、受信者ごとの parser differential の原因になる。
- RFC 2046 Section 5.1 は body-part がヘッダー領域とボディを持ち、RFC 822 メッセージに構文上似ていると定める。RFC 5322 Section 2.2 では field-name の直後に `:` が続き、field-name に SP / HTAB は含まれない。
  Section 2.2.3 は folding を認めるが、本パーサーは unfolded 形式への展開を実装していない。先頭が SP / HTAB の行を独立したヘッダーとして受理すると、折り返されたヘッダーを別フィールドと誤解釈するため、本 issue では folding を意図的に拒否する。
- 本実装は field-name を RFC 9110 Section 5.6.2 の token として検証しており、RFC 5322 Section 3.6.8 の ftext より厳しい意図的な制限を維持する。
- RFC 9112 Section 5.1 / 5.2 は HTTP の field-line に対するロール別の規定であり、MIME のパートヘッダーへ直接適用するものではない。`MultipartParser` はリクエストとレスポンスの両方のボディで使う role 非依存のパーサーであり、`ResponseDecoder` のヘッダー正規化 (issues/0140-change-response-header-normalization.md) とは独立して扱う。0140 の方針決定を待たず、MIME パートヘッダーとして上記の理由で folding を拒否する。
- 現行の HTTP ヘッダーパーサー (`src/decoder/body.rs` の `parse_header_line`) も folding と field-name 前後の空白を拒否している。ただし 0140 で `ResponseDecoder` の見直しがあるため、本 issue はそれを根拠にせず、上記の MIME パートヘッダーとしての扱いで独立に拒否を決める。

## 現状

- `src/multipart.rs` の `MultipartParser::parse_part_headers` は、各行を `line.split_once(':')` で分割した後、`let name = trim_ows(name)` として field-name の前後 OWS を除去している。そのため、先頭に空白がある `" Content-Disposition: form-data; name=\"x\""` や `Content-Disposition : form-data; name="x"` が通常のヘッダーとして受理される。
- `Content-Disposition` と `Content-Type` は `Option` に代入するだけで、同じ名前の行が複数あると最後の値が採用される。他のヘッダーは重複も含めて `Vec` に積まれる。
- 次の入力で最後の値だけが採用される。

```text
--B\r\n
Content-Disposition: form-data; name="first"\r\n
Content-Disposition: form-data; name="last"\r\n
Content-Type: text/plain\r\n
Content-Type: text/html\r\n
\r\nhello\r\n--B--\r\n
```

この入力は `name = Some("last")`、`Content-Type = "text/html"` として受理される。先頭空白付きの `" Content-Disposition: ..."` も `name = Some("x")` として受理される。

## 設計方針

- `parse_part_headers` で field-name の `trim_ows` を廃止し、`split_once(':')` の左側をそのまま `is_valid_header_name` で検証する。これにより、先頭が SP / HTAB の行、field-name と `:` の間の空白を `MultipartError::InvalidHeader` で拒否する。field-name の内部の非 tchar は既存の `is_valid_header_name` でも拒否しており、この検証は維持する。
- 先頭が SP / HTAB の行を folding として展開する実装は追加しない。RFC 5322 Section 2.2.3 の folding は認められているが、本パーサーは folding を unfolded 形式へ展開する処理 (unfolding) を実装していない。
  - 先頭が SP / HTAB の行を独立ヘッダーとして扱わず `InvalidHeader` で拒否し、その判断が意図的な厳格化であることを実装コメントに明記する。RFC 5322 Section 4 は obsolete syntax の受理を MUST とするが、本パーサーは Section 4.2 の obs-FWS と Section 4.5.8 の colon 前の空白を意図的に受理しない。
- `MultipartParser` はリクエストとレスポンスの両方で使うが、ここでは HTTP ヘッダーの正規化を行わない。0140 の `ResponseDecoder` の方針とは別のレイヤーとして、MIME パートヘッダーの検証だけを行う。
- `Content-Disposition` と `Content-Type` は、大文字小文字を無視して同名の行が既に現れていた場合に `MultipartError::InvalidHeader` を返す。同じ値の重複も拒否する。どちらの値も検証済みの単一フィールドとして扱う。
- 重複と他のヘッダーエラーが併存する場合は、行の検証・重複検出を先に行うため `InvalidHeader` が優先される。正常な単一ヘッダーのエラー種別は変更しない。
- 新しい `MultipartError` の variant は追加しない。重複と不正な空白は既存の `InvalidHeader` で拒否する。公開 API の変更はない。
- その他のパートヘッダーは、同名の重複も出現順のまま `Part::headers` に保持する。`Part` はこれらを上書きせず全出現を返すため、既存の挙動を変更しない。
  - RFC 7578 Section 4.8 は Content-Type / Content-Disposition / 限定的に認められる Content-Transfer-Encoding 以外のヘッダーを無視することを MUST とするが、本パーサーはフォーム処理を行わず raw ヘッダーを公開する既存の契約を維持し、無視の判断を呼び出し側に委ねる。
  - `MultipartBuilder` は `Part::headers` をそのまま再出力するため、この送信側の扱いも本 issue では変更しない。この差分は README の既知の制限事項に明記する。
- ヘッダー値の前後 OWS は従来どおり `trim_ows(value)` で除去する。正常な単一の `Content-Disposition` / `Content-Type` の受理、1 バイト feed と一括 feed の結果一致、パートヘッダーのキャッシュは変更しない。
- fuzz ターゲットは変更しない。今回の拒否条件は固定入力の単体テストで固定する。

## 完了条件

- 次の重複が `MultipartError::InvalidHeader` で拒否される。
  - `Content-Disposition` の同じ値の重複と異なる値の重複
  - `Content-Type` の同じ値の重複と異なる値の重複
  - 大文字小文字を混在させた同名フィールド (`content-disposition` / `CONTENT-TYPE` など) の重複
  - 非隣接な `Content-Disposition` の重複
- 次の不正な空白が `MultipartError::InvalidHeader` で拒否される。
  - パートヘッダー先頭が SP で、`:` を含む行 (`" Content-Type: text/plain"` など)
  - パートヘッダー先頭が HTAB で、`:` を含む行 (`"\tContent-Type: text/plain"` など)
  - 正常なヘッダー行に続く、先頭が SP / HTAB で `:` を含む folding 継続行
  - field-name と `:` の間に SP / HTAB がある行
- field-name の内部に SP など非 tchar を含む行と、RFC 5322 Section 3.6.8 の ftext では許容されるが RFC 9110 の token では拒否される文字 (`(` や `@` など) を含む行が `MultipartError::InvalidHeader` で拒否される。
- 正常な単一の `Content-Disposition` と `Content-Type` は従来どおり受理される。ヘッダー値の前後の OWS も従来どおり除去される。
- その他のヘッダーは同名の重複も出現順で `Part::headers` に保持される。
- `tests/test_multipart.rs` に上記の回帰テストが追加される。重複の同一値・異なる値・大文字小文字混在・非隣接、重複と既存エラーの優先順位、行頭 SP / HTAB、folding 継続行、unfold されると受理される入力、`:` 前の空白、field-name 内部の非 tchar、ftext では許容されるが token では拒否される文字、その他のヘッダー重複を個別の入力で確認する。
- `parse_part_headers` に、folding を拒否する判断が意図的な厳格化であること、folding を展開しない理由、field-name を RFC 9110 の token として検証する理由を説明するコメントがある。
- 1 バイトずつ feed した場合と一括 feed した場合の結果が一致する既存のテストと、既存の multipart の PBT が成功する。
- `make fmt`、`make clippy`、`make check` が成功する。
- `cargo test --workspace --exclude shiguredo_tokio_http11` が成功する。
- `cargo test -p shiguredo_tokio_http11 --lib` と `cargo test -p shiguredo_tokio_http11 --no-run` が成功する。nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- 変更ファイルに対する `prek run --files <変更ファイル>` が成功する。
- `CHANGES.md` の `## develop` に `[FIX]` を追記する。
- README の既知の制限事項に、multipart のパートヘッダーで folding と colon 前の空白を拒否すること、field-name が RFC 9110 の token 検証であること、Content-Type / Content-Disposition / Content-Transfer-Encoding 以外のヘッダーを保持して `MultipartBuilder` が再出力する RFC 7578 Section 4.8 との差分を追記する。

## 解決方法

- `src/multipart.rs` の `parse_part_headers` で field-name の `trim_ows` を廃止し、`split_once(':')` の左側をそのまま `is_valid_header_name` (RFC 9110 Section 5.6.2 の token) で検証するようにした。これにより先頭 SP / HTAB、colon 前 SP / HTAB、folding 継続行を `MultipartError::InvalidHeader` で拒否する。field-name 内部の非 tchar は従来どおり拒否する。
- `Content-Disposition` / `Content-Type` は、大文字小文字を無視して同名行が既に出現している場合に `MultipartError::InvalidHeader` を返すようにした。同じ値の重複も拒否する。重複と既存エラーが併存する場合は `InvalidHeader` を優先する。その他のパートヘッダーは同名の重複も出現順に `Part::headers` へ保持する。
- 新しい `MultipartError` の variant は追加していない。公開 API の変更はない。
- folding は展開せず拒否する。
  - `parse_part_headers` のコメントに、RFC 5322 Section 2.2.3 の folding を展開する処理を実装していないこと、Section 4.2 の obs-FWS と Section 4.5.8 の colon 前の空白を意図的に受理しないこと、field-name を RFC 9110 の token で検証する理由、将来の RFC 改訂や erratum で規則が変わる可能性を明記した。
  - RFC 9112 のロール別規定と 0140 の `ResponseDecoder` 正規化とは独立した MIME パートヘッダーとして扱う。
- `tests/test_multipart.rs` に、重複 (同一値・異なる値・大文字小文字混在・非隣接、重複と既存エラーの優先順位)、行頭 SP / HTAB、folding 継続行、colon 前 SP / HTAB、field-name 内部 SP、RFC 5322 Section 3.6.8 の ftext では許容されるが RFC 9110 の token では拒否される `(` / `@`、その他のヘッダー重複保持のテストを追加した。
  - 重複と行頭空白の拒否テストは修正前の develop で失敗し、その他のヘッダー重複保持のテストは修正前後とも成功することを一時 worktree で確認した。
- README の既知の制限事項に、folding と colon 前の空白を拒否すること、field-name が RFC 9110 の token 検証であること、RFC 7578 Section 4.8 の MUST ignore と Content-Transfer-Encoding の例外、`Part::headers` の保持と `MultipartBuilder` の再出力を追記した。RFC 7578 Section 4.8 と RFC 2046 Section 5.1 の保持方針の差分は既存の挙動であり、本 issue では変更していない。
- 性能チェック: リポジトリ外の criterion で修正前後を比較した。bulk 253.75 ns から 243.04 ns、`multipart_fragmented_1part` 6.1168 µs から 5.9245 µs、preamble 256.44 ns から 242.26 ns で、悪化は見られなかった。
- 検証: `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイル単位の `prek run --files` が成功した。nginx を含む E2E テストはローカルで実行せず、CI で確認する。fuzz ターゲットは変更していない。
- review-diff-code を 3 周実施し、各周 2 観点で致命的・重要な指摘は 0 件だった。1 周目の B 観点で RFC 5322 Section 4 の記述過大の重要指摘を受け、修正後に再確認した。最終差分も A/B の追加確認で致命的・重要な指摘なしだった。
