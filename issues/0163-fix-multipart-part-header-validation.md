# multipart のパートヘッダーで重複 Content-Disposition / Content-Type と行頭空白を受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-part-header-validation
- Polished: {YYYY-MM-DD}

## 目的

`MultipartParser` はパートヘッダーを `trim_ows` してから field-name を検証し、重複した `Content-Disposition` と `Content-Type` を後勝ちで上書きする。また行頭が空白のヘッダーを独立したフィールドとして受理する。一般的な MIME パーサーと解釈がずれるため、WAF とアプリケーションでフィールド名や Content-Type が異なる parser differential を生む。RFC に沿って重複と不正な空白を拒否する。

## 根拠

- RFC 7578 Section 4.2 / 4.4: 各パートは Content-Disposition を 1 つ持ち、Content-Type は任意で 1 つ持つ。
- RFC 9110 Section 5.3 と同様に、単一値のフィールドを同名で複数回送ると、受信者によって先勝ち・後勝ちの解釈差が生じる。
- RFC 2046 Section 5.1 / RFC 5322 Section 2.2: ヘッダー行頭の SP / HTAB は直前のフィールドの obs-fold 継続行であり、field-name と colon の間に空白を置かない。

## 現状

- `src/multipart.rs` の `MultipartParser::next_part` の `ParserState::InPart` は、`line.split_once(':')` の後 `let name = trim_ows(name)` としている。そのため先頭に空白がある `" Content-Disposition: form-data; name=\"x\""` が通常のヘッダーとして受理される。
- `Content-Disposition` と `Content-Type` は `Option` に代入するだけなので、同じ名前の行が複数あると最後の値が採用される。他のヘッダーも重複を許して `Vec` に積まれる。
- 次の入力で最後の値だけが採用されることを確認した。

```text
--B\r\n
Content-Disposition: form-data; name="first"\r\n
Content-Disposition: form-data; name="last"\r\n
Content-Type: text/plain\r\n
Content-Type: text/html\r\n
\r\nhello\r\n--B--\r\n
```

結果は `name = Some("last")`、`Content-Type = "text/html"` になる。先頭空白付きの `" Content-Disposition: ..."` も `name = Some("x")` として受理される。

## 設計方針

- `Content-Disposition` と `Content-Type` の重複行をエラーにする。必要なら他のパートヘッダー重複の扱いも明確にし、同名フィールドの上書きを黙って行わない。
- field-name の前後 OWS を除去せず、先頭を SP / HTAB とする行は不正なヘッダーとして拒否するか、obs-fold として正しく直前のヘッダーへ連結する。少なくとも先頭空白を独立ヘッダーとして受理しない。
- 既存の正常な multipart 入力と 1 バイト feed の互換性を維持する。

## 完了条件

- 重複した `Content-Disposition` / `Content-Type` がエラーになる
- 先頭に空白があるパートヘッダーが受理されない、または正しい obs-fold として処理される
- 正常な単一の Content-Disposition / Content-Type は従来どおり受理される
- 重複と行頭空白の回帰テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
