# MultipartParser が断片入力ごとにパートヘッダーを再パースするのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-multipart-header-reparse
- Polished: {YYYY-MM-DD}

## 目的

`MultipartParser::next_part` はパートヘッダー終端を一度検出した後も、パートボディの終端境界が見つからないたびに `header_scan_offset` を `pos` に戻し、次の呼び出しでパートヘッダー全体を再パースする。断片的な feed が続くとヘッダー長と feed 回数の積に比例して CPU を消費するため、パース済みヘッダーを保持して再パースをなくす。

## 根拠

- `MultipartParser` は Sans I/O で任意の断片サイズの `feed` を受理する。
- `max_buffer_size` のデフォルトは 10 MB であり、その範囲でヘッダー長 × feed 回数の再走査が発生する。
- 既存の `boundary_scan_offset` は境界検索だけを線形化しており、パートヘッダーの再パースは未対策である。

## 現状

- `src/multipart.rs` の `ParserState::InPart` は `\r\n\r\n` を検出すると、毎回 `headers_str` の UTF-8 変換、`split("\r\n")`、`ContentDisposition::parse`、`ContentType::parse`、`Vec` 確保を行う。
- パートボディの `inner_delimiter` が見つからない場合、状態を InPart のまま `header_scan_offset = self.pos` に戻す。
- 次の `next_part()` 呼び出しでは再び `find_bytes(..., b"\r\n\r\n")` からヘッダーを読み直し、同じヘッダーをパースする。
- 1000 行程度のパートヘッダーを持つ入力を 1 バイトずつ feed すると、ボディ境界が揃うまで同じヘッダーが feed ごとに再パースされることを確認した。

## 設計方針

- `InPart` でヘッダー終端を検出した時点で、パース済みの `content_disposition`、`content_type`、その他ヘッダー、`body_start` をパーサーの状態に保存する。
- パートボディの境界待ちでは、保存した `body_start` から `inner_delimiter` の検索だけを再開し、ヘッダーの UTF-8 変換・分割・個別パースを繰り返さない。
- 境界が見つかり Part を返すとき、またはエラー時に状態を適切に初期化する。既存の 1 バイト feed と一括 feed の結果一致は維持する。

## 完了条件

- パートヘッダー終端検出後、ボディ境界待ちの間はパートヘッダーを再パースしない
- 1 バイトずつ feed した場合と一括 feed した場合でパース結果が一致する
- 既存の multipart テスト、PBT、fuzz が成功する
- 大きなパートヘッダーを断片 feed する回帰テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
