# multipart のパートヘッダーで重複 Content-Disposition / Content-Type と行頭空白を受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-part-header-validation
- Polished: 2026-12-29

## 目的

`MultipartParser` はパートヘッダー名を `trim_ows` してから検証するため、先頭に SP / HTAB がある行を独立したヘッダーとして受理する。また、重複した `Content-Disposition` と `Content-Type` を後勝ちで上書きする。`Part` はどちらのヘッダーも単一の値として公開しているため、WAF とアプリケーションでフィールド名や Content-Type の解釈がずれる parser differential を生む。重複と不正な空白を拒否し、パートヘッダーの解釈を一意にする。

## 根拠

- RFC 7578 Section 4.2 は各パートに `Content-Disposition` ヘッダーを必須とし、Section 4.4 は任意の `Content-Type` ヘッダーを定義する。`Part` はどちらも単一の `Option` として公開しており、同名行が複数ある場合の解釈を定義していない。
- RFC 9110 Section 5.2 / 5.3 では、同名フィールド行は定義された list として結合されるか、list を許さないフィールドでは送信者が重複行を生成してはならないとされる。HTTP の規則を MIME パートへそのまま適用するものではないが、単一値として扱うヘッダーの重複を先勝ち・後勝ちで解釈する状態は、受信者ごとの parser differential の原因になる。
- RFC 2046 Section 5.1 は body-part がヘッダー領域とボディを持ち、RFC 822 メッセージに構文上似ていると定める。RFC 5322 Section 2.2 では field-name の直後に `:` が続き、field-name に SP / HTAB は含まれない。
  Section 2.2.3 は folding を認めるが、本パーサーは unfolded 形式への展開を実装していない。先頭が SP / HTAB の行を独立したヘッダーとして受理すると、折り返されたヘッダーを別フィールドと誤解釈するため、本 issue では obs-fold を意図的に拒否する。
- RFC 9112 Section 5.1 / 5.2 は HTTP の field-line に対するロール別の規定であり、MIME のパートヘッダーへ直接適用するものではない。`MultipartParser` はリクエストとレスポンスの両方のボディで使う role 非依存のパーサーであり、`ResponseDecoder` のヘッダー正規化 (issues/0140-change-response-header-normalization.md) とは独立して扱う。0140 の方針決定を待たず、MIME パートヘッダーとして上記の理由で obs-fold を拒否する。
- 現行の HTTP ヘッダーパーサー (`src/decoder/body.rs` の `parse_header_line`) も obs-fold と field-name 前後の空白を拒否している。ただし 0140 で `ResponseDecoder` の見直しがあるため、本 issue はそれを根拠にせず、上記の MIME パートヘッダーとしての扱いで独立に拒否を決める。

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

- `parse_part_headers` で field-name の `trim_ows` を廃止し、`split_once(':')` の左側をそのまま `is_valid_header_name` で検証する。これにより、先頭が SP / HTAB の行、field-name と `:` の間の空白、その他の非 tchar を含む field-name を `MultipartError::InvalidHeader` で拒否する。
- 先頭が SP / HTAB の行を obs-fold として展開する実装は追加しない。RFC 5322 Section 2.2.3 の folding は認められているが、本パーサーは unfolded 形式をサポートしていない。先頭が SP / HTAB の行を独立ヘッダーとして扱わず `InvalidHeader` で拒否し、その判断が意図的な厳格化であることを実装コメントに明記する。RFC 5322 Section 4 の obsolete syntax も受理しない。
- `MultipartParser` はリクエストとレスポンスの両方で使うが、ここでは HTTP ヘッダーの正規化を行わない。0140 の `ResponseDecoder` の方針とは別のレイヤーとして、MIME パートヘッダーの検証だけを行う。
- `Content-Disposition` と `Content-Type` は、大文字小文字を無視して同名の行が既に現れていた場合に `MultipartError::InvalidHeader` を返す。同じ値の重複も拒否する。どちらの値も検証済みの単一フィールドとして扱う。
- 新しい `MultipartError` の variant は追加しない。重複と不正な空白は既存の `InvalidHeader` で拒否する。公開 API の変更はない。
- その他のパートヘッダーは、同名の重複も出現順のまま `Part::headers` に保持する。`Part` はこれらを上書きせず全出現を返すため、既存の挙動を変更しない。
- ヘッダー値の前後 OWS は従来どおり `trim_ows(value)` で除去する。正常な単一の `Content-Disposition` / `Content-Type` の受理、1 バイト feed と一括 feed の結果一致、パートヘッダーのキャッシュは変更しない。
- fuzz ターゲットは変更しない。今回の拒否条件は固定入力の単体テストで固定する。

## 完了条件

- 次の重複が `MultipartError::InvalidHeader` で拒否される。
  - `Content-Disposition` の同じ値の重複と異なる値の重複
  - `Content-Type` の同じ値の重複と異なる値の重複
  - 大文字小文字を混在させた同名フィールド (`content-disposition` / `CONTENT-TYPE` など) の重複
- 次の不正な空白が `MultipartError::InvalidHeader` で拒否される。
  - パートヘッダー先頭が SP で、`:` を含む行 (`" Content-Type: text/plain"` など)
  - パートヘッダー先頭が HTAB で、`:` を含む行 (`"\tContent-Type: text/plain"` など)
  - 正常なヘッダー行に続く、先頭が SP / HTAB で `:` を含む obs-fold 継続行
  - field-name と `:` の間に SP / HTAB がある行
- 正常な単一の `Content-Disposition` と `Content-Type` は従来どおり受理される。ヘッダー値の前後の OWS も従来どおり除去される。
- その他のヘッダーは同名の重複も出現順で `Part::headers` に保持される。
- `tests/test_multipart.rs` に上記の回帰テストが追加される。重複の同一値・異なる値・大文字小文字混在、行頭 SP / HTAB、obs-fold、`:` 前の空白、その他のヘッダー重複を個別の入力で確認する。
- `parse_part_headers` に、obs-fold を拒否する判断が意図的な厳格化であることと、folding を展開しない理由を説明するコメントがある。
- 1 バイトずつ feed した場合と一括 feed した場合の結果が一致する既存のテストと、既存の multipart の PBT が成功する。
- `make fmt`、`make clippy`、`make check` が成功する。
- `cargo test --workspace --exclude shiguredo_tokio_http11` が成功する。
- `cargo test -p shiguredo_tokio_http11 --lib` と `cargo test -p shiguredo_tokio_http11 --no-run` が成功する。nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- 変更ファイルに対する `prek run --files <変更ファイル>` が成功する。
- `CHANGES.md` の `## develop` に `[FIX]` を追記する。
