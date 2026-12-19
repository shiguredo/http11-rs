# multipart の最初の境界をプリアンブル中の行頭以外でも受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-initial-boundary-line-start
- Polished: {YYYY-MM-DD}

## 目的

`MultipartParser` の Initial 状態は `--<boundary>` をバッファ全体から単純検索しているため、プリアンブルの行頭以外に現れた `--<boundary>` を最初の境界として扱う。RFC 2046 の multipart-body はプリアンブルの後に CRLF を置き、境界を必ず行頭に置くため、行頭条件を検証するように修正する。

## 根拠

- RFC 2046 Section 5.1.1
  - `multipart-body := [preamble CRLF] dash-boundary transport-padding CRLF body-part ...`
  - 境界は行頭の `--<boundary>` で始まり、プリアンブル中に偶然含まれる同文字列は境界ではない。
- RFC 7578 Section 4.1 も multipart/form-data に同じ boundary delimiter 構文を適用する。

## 現状

- `src/multipart.rs` の `MultipartParser::next_part` の `ParserState::Initial` は、`find_bytes(view, &self.first_delimiter)` で最初に見つかった `--<boundary>` を無条件に境界とみなす。
- 次の入力で、`preamble` の直後にある行頭でない `--B` が境界として受理されることを確認した。

```text
preamble--B\r\n
Content-Disposition: form-data; name="x"\r\n
\r\nhi\r\n--B--\r\n
```

パーサーは `name = "x"` のパートを返す。本来この `--B` はプリアンブル文字列の一部であり、その次の `\r\nContent-Disposition...` はプリアンブルとして読み飛ばされるべきである。

## 設計方針

- Initial 状態では、`self.first_delimiter` がバッファ先頭または直前の `\r\n` の直後に位置する場合だけ境界として扱う。
- 行頭でない一致はプリアンブルの一部として読み飛ばし、次の一致候補を探す。ただし `boundary_scan_offset` の断片入力を考慮した再開位置の管理は維持する。
- 境界候補の直後 2 バイトが未到着の場合は Incomplete を返し、次回 feed 後に同じ候補から再開する現在の安全性を維持する。
- バッファ先頭が境界の場合 (プリアンブルなし) と、`\r\n--<boundary>` の場合の両方を受理する。

## 完了条件

- `preamble--B\r\n...` のように行頭でない `--B` は境界として扱われない
- `preamble\r\n--B\r\n...` と先頭 `--B\r\n...` は従来どおり受理される
- 1 バイトずつ feed した場合も一括 feed と同じ結果になる
- 行頭条件と断片 feed の回帰テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
