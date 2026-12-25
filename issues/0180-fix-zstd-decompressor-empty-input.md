# ZstdDecompressor が空入力で完了状態になり後続の入力を無視するのを修正する

- Created: 2026-12-26
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-zstd-decompressor-empty-input
- Polished: {YYYY-MM-DD}

## 目的

`ZstdDecompressor::decompress` は入力を内部バッファへ追記し、フレーム全体が揃うまで `Continue` を返す設計だが、入力が空のまま呼ばれると `shiguredo_zstd::decoder::Decoder::decompress` が `Ok(())` を返すため、フレームを 1 バイトも受け取っていない状態で `finished = true` になる。以降の実データは展開されず、`ResponseDecoder::peek_body_decompressed` を使うストリーミング経路で展開済みボディが空になる。

## 根拠

- `tokio-http11/src/client/decompressor.rs` の `ZstdDecompressor::decompress` は `if !self.finished` の中で `self.input.extend_from_slice(input)` の後に `Decoder::decompress(&self.input, &mut decoded, ...)` を呼び、`Ok(())` で `finished = true` にする。
- `shiguredo_zstd::decoder::Decoder::decompress` は空入力に対して展開対象のフレームがないため `Ok(())` を返す。この戻り値は「正常に完了した」ことを意味しない。
- `src/decoder/response.rs` の `ResponseDecoder::peek_body_decompressed` は、ボディデータが一時的に存在しない場合に空 input で展開器を駆動する。そのため、ヘッダーとボディが別パケットで届く通常のストリーミングで問題が発生する。
- 確認結果: `ResponseDecoder::with_decompressor(AnyDecompressor::for_encoding("zstd"))` でヘッダーのみ feed して `decode_headers` を呼び、ボディ到着前に `peek_body_decompressed` を 1 回呼び、その後ボディを feed すると、展開結果が空になった。

## 現状

`tokio-http11/src/client/decompressor.rs` の `ZstdDecompressor::decompress` は、次の順で動作する。

1. `self.finished` が false なら `self.input` へ入力を追記する
2. `self.input` が空でも `Decoder::decompress` を呼ぶ
3. `Decoder::decompress` は空入力で `Ok(())` を返す
4. `self.output` に空の展開結果を設定し、`self.finished = true` にする
5. 以降の呼び出しでは `self.finished` が true のため入力の追記と展開を行わず、空の `self.output` を返す

直接の再現:

```rust
let mut d = ZstdDecompressor::new()?;
let mut out = [0u8; 64];
let status = d.decompress(&[], &mut out)?;
// Complete { consumed: 0, produced: 0 }
let status = d.decompress(&compressed, &mut out)?;
// Complete { consumed: compressed.len(), produced: 0 }
```

`ResponseDecoder::peek_body_decompressed` 経由の再現:

1. `ResponseDecoder::with_decompressor(AnyDecompressor::for_encoding("zstd"))` を作る
2. ヘッダーのみ feed して `decode_headers` を呼ぶ
3. `peek_body_decompressed` を呼ぶ (ボディがまだないので空 input)
4. zstd 圧縮ボディを feed して `peek_body_decompressed` を回す
5. 展開結果が空になる

既存テストの `tokio-http11/src/client/decompressor.rs` の `test_decompress_gzip_deflate_and_zstd` は一括入力を、`tokio-http11/tests/nginx_streaming.rs` の `peek_body_decompressed_streams_gzip` は gzip を対象にしており、zstd の空入力経路は未カバーである。

## 設計方針

- `self.finished` が false で `self.input` と `input` の両方が空の場合は、フレーム未受信として `Continue { consumed: 0, produced: 0 }` を返し、`finished` を true にしない。
- 空でない `self.input` がある場合のみ `Decoder::decompress` を呼び、成功時のみ `finished = true` にする。空入力で `Complete` を返すのは、既に `finished` が true の場合と、空でない入力で有効な空フレームが展開された場合に限る。
- 既存の `reset()`、`OutputFull` による back-pressure、複数フレームの扱いは維持する。
- [0171-fix-client-truncated-compressed-body.md](0171-fix-client-truncated-compressed-body.md) の終端検証と [0172-fix-zstd-decompressor-redecode.md](0172-fix-zstd-decompressor-redecode.md) の再デコード修正と矛盾しないようにする。

## 完了条件

- 空入力の `ZstdDecompressor::decompress` が `finished` にせず、その後の実データを正しく展開する
- `ResponseDecoder::peek_body_decompressed` をボディ到着前に呼んでも、到着後に zstd ボディを展開できる
- 複数回の `peek_body_decompressed` と分割 feed の組み合わせで、展開結果が元のボディと一致する
- 直接の `ZstdDecompressor` と `ResponseDecoder::with_decompressor` 経由の回帰テストを追加する
- 既存の gzip / deflate / zstd の展開テスト、PBT、fuzz が成功する
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
