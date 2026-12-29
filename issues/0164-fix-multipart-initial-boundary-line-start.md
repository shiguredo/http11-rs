# multipart の最初の境界をプリアンブル中の行頭以外でも受理するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-initial-boundary-line-start
- Polished: 2026-12-29

## 目的

`MultipartParser` の Initial 状態は `--<boundary>` をバッファ全体から単純検索しているため、プリアンブルの行頭以外に現れた `--<boundary>` を最初の境界として扱う。RFC 2046 の multipart-body はプリアンブルの後に CRLF を置き、境界を必ず行頭に置くため、行頭条件を検証するように修正する。

## 根拠

- RFC 2046 Section 5.1.1
  - `multipart-body := [preamble CRLF] dash-boundary transport-padding CRLF body-part ...`
  - `delimiter := CRLF dash-boundary`
  - 境界は行頭の `--<boundary>` で始まり、プリアンブル中に偶然含まれる同文字列は境界ではない。
- RFC 7578 Section 4.1 も multipart/form-data に同じ boundary delimiter 構文を適用する。

## 現状

- `src/multipart.rs` の `MultipartParser::next_part` の `ParserState::Initial` は、`max(self.pos, self.boundary_scan_offset)` から `find_bytes(view, &self.first_delimiter)` で最初に見つかった `--<boundary>` を、行頭条件を確認せずに境界とみなす。
- 次の入力で、`preamble` の直後にある行頭でない `--B` が境界として受理されることを確認した。

```text
preamble--B\r\n
Content-Disposition: form-data; name="x"\r\n
\r\nhi\r\n--B--\r\n
```

パーサーは `name = "x"` のパートを返す。本来この `--B` はプリアンブル文字列の一部であり、その次の `\r\nContent-Disposition...` はプリアンブルとして読み飛ばされるべきである。その後にある行頭の `--B--` は終端境界なので、パートを返さず `None` で終了する。

## 設計方針

- Initial 状態では、`start = max(self.pos, self.boundary_scan_offset)` とし、`find_bytes` が返す相対位置から候補の絶対位置 `candidate = start + rel_pos` を求める。
  - `candidate == 0` または `candidate >= 2` かつ `self.buffer[candidate - 2..candidate] == b"\r\n"` の場合だけ境界として扱う。`candidate == 1` は直前 2 バイトが存在しないため行頭でないとして扱い、範囲外参照を起こさない。
  - バッファ先頭はプリアンブルなし、直前が `\r\n` の場合はプリアンブルありとして受理する。
- 行頭でない一致はプリアンブルの一部として読み飛ばし、その絶対位置の次 (`candidate + 1`) から `find_bytes` を繰り返す。最初から再走査せず、候補ごとに検索を前に進める。
- 行頭でない一致は、直後 2 バイトがまだ到着していなくても境界候補として扱わない。次の候補を探す。
- 行頭の一致を見つけた場合の直後判定は現行を維持する。transport-padding (`SP` / `HTAB`) を読み、`\r\n` ならパート開始、`--` なら終端、それ以外は `MultipartError::InvalidPart` とする。直後 2 バイトが不足している場合は、その絶対位置 `candidate` を `boundary_scan_offset` に保存して `Incomplete` を返し、次回 feed 後に同じ候補から再開する。
- 行頭の一致を探しきれずバッファ末尾に到達した場合は、既存どおり `first_delimiter.len() - 1` バイトの overlap を残した位置を `boundary_scan_offset` に保存して `Incomplete` を返す。断片 feed で境界が分割されていても、行頭条件と境界一致を次回再判定できるようにする。
- この変更は Initial 状態の最初の境界検索だけに限定する。`InPart` の `inner_delimiter` 検索、パートヘッダー検証、パートヘッダーのキャッシュ、transport-padding の受理範囲は変更しない。
- 行頭でない一致を無視する場合も、候補位置の次から検索を続ける。候補ごとにプリアンブル先頭へ戻って再走査する実装にしない。
- fuzz ターゲットは変更しない。既存の fuzz ターゲットには任意入力を扱うものがあるが、`Incomplete` をまたいで分割 feed を継続するドライバではないため、今回の行頭条件と再開位置は固定入力の単体テストで固定する。

## 完了条件

- `preamble--boundary\r\n...` のように行頭でない `--boundary` は最初の境界として扱われない。
- 行頭でない境界候補の後に有効な行頭境界がある場合、その有効な境界からパートをパースできる。行頭でない候補の後に終端境界だけがある場合は、パートを返さず `None` で終了する。行頭でない候補だけが含まれ、有効な境界がまだない場合は `Incomplete` を返す。
- `preamble\r\n--boundary\r\n...` と先頭 `--boundary\r\n...` は従来どおり受理される。`preamble\r\n--boundary--\r\n` のように終端境界だけの場合も `None` で終了する。
- 行頭でない境界候補の後、行頭の境界候補の直後 2 バイトが未到着の状態で `Incomplete` を返し、追加 feed 後に同じ候補から再開してパートを取得できる。
- 候補の絶対位置が `1` の入力 (`x--boundary...`) でも範囲外参照せず、その候補を行頭でないものとして扱う。`boundary_scan_offset` の再開位置と行頭でない候補の先頭が一致する 1 バイト feed でも、その候補を境界として受理しない。
- 1 バイトずつ feed した場合と一括 feed した場合で、行頭でない候補を含む入力のパース結果が一致する。
- `tests/test_multipart.rs` に行頭条件と断片 feed の回帰テストが追加されている。行頭でない候補だけのケース、行頭でない候補の後に終端境界だけがあるケース、行頭でない候補と有効な境界のケース、位置 `1` の候補、先頭境界と CRLF 後の境界の正常系、候補の直後が分割されたケース、`boundary_scan_offset` の再開位置と候補先頭が一致する 1 バイト feed を個別に確認する。
- 既存の multipart テスト、PBT が成功する。PBT は変更しない。
- `make fmt`、`make clippy`、`make check` が成功する。
- `cargo test --workspace --exclude shiguredo_tokio_http11` が成功する。
- `cargo test -p shiguredo_tokio_http11 --lib` と `cargo test -p shiguredo_tokio_http11 --no-run` が成功する。nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する。
- 変更ファイルに対する `prek run --files <変更ファイル>` が成功する。
- `CHANGES.md` の `## develop` に `[FIX]` を追記する。
