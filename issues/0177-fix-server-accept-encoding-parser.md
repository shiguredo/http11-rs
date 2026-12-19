# tokio-http11 server の Accept-Encoding パーサーを RFC 9110 に準拠させる

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-server-accept-encoding-parser
- Polished: {YYYY-MM-DD}

## 目的

`tokio-http11/src/server/compression.rs` の `select_encoding` と `parse_qvalue` は、`str::trim()` で Unicode 空白を OWS 扱いし、qvalue の検証に `f32` パースを使っている。RFC 9110 の OWS と qvalue ABNF に違反する値を受理するため、厳密なパーサーに修正する。

## 根拠

- RFC 9110 Section 5.6.3: OWS は SP / HTAB のみであり、U+00A0 などの Unicode 空白を含まない。
- RFC 9110 Section 12.4.2: `qvalue = ( "0" [ "." 0*3DIGIT ] ) / ( "1" [ "." 0*3("0") ] )`。指数表記や先頭の小数点、4 桁以上の小数は ABNF 外である。
- RFC 9110 Section 12.5.3: Accept-Encoding の qvalue が不正な場合の扱いは RFC に従う必要がある。

## 現状

- `tokio-http11/src/server/compression.rs` の `select_encoding` は部分文字列の分割後に `part.trim()`、`coding.trim()`、`param.trim()`、`name.trim()`、`value.trim()` を使っており、NBSP などの Unicode 空白も除去する。
- 同じファイルの `parse_qvalue` は `value.parse::<f32>()` を使い、`1e-3`、`.5`、`0.1234`、`1.5` などを受理して 0..=1000 に丸める。
- 例えば `gzip;q=1e-3` は 0.001 として解釈され、`gzip;q=0.1234` は 123 として解釈される。`gzip;q=abc` は 0 になるが、構文不正な qvalue の受理範囲が RFC より広い。
- `Accept-Encoding: \u{00A0}gzip` のような Unicode 空白付きの値も gzip として選択される。

## 設計方針

- OWS の除去は ASCII の SP / HTAB のみを行う `trim_ows` 相当のヘルパーに統一する。
- qvalue は RFC 9110 Section 12.4.2 の ABNF を満たす場合だけ受理し、不正な qvalue は 0 として扱うか、固定された不正値方針に従う。
- 可能なら `shiguredo_http11::accept::AcceptEncoding` と `QValue` の既存パーサーを再利用し、実装の重複と解釈差をなくす。
- 既存の品質値による優先順位 (`zstd > gzip > deflate`、`*`、`identity`、406 判定) は維持する。

## 完了条件

- Unicode 空白を OWS として受理しない
- `q=1e-3`、`q=.5`、`q=0.1234`、`q=1.5` の扱いが RFC 9110 の ABNF に準拠する
- `q=0`、`q=0.5`、`q=1`、`q=1.000` などの正常値は従来どおり動作する
- 既存の Accept-Encoding 選択テストが成功する
- 不正な Unicode 空白と不正 qvalue の単体テストが追加されている
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
