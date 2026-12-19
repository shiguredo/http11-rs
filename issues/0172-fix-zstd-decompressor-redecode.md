# ZstdDecompressor が断片ごとに蓄積入力を先頭から再復号するのを修正する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-zstd-decompressor-redecode
- Polished: {YYYY-MM-DD}

## 目的

`ZstdDecompressor::decompress` は呼び出しごとに `self.input` へ入力を追記し、新しい `shiguredo_zstd::decoder::Decoder` を作って蓄積済みの入力を先頭から復号する。フレームが未完了で `UnexpectedEof` になるたびに同じプレフィックスを再復号するため、細かい断片が多数届くと計算量が O(N²) になる。フレーム全体を繰り返し復号しない実装に修正する。

## 根拠

- `ResponseDecoder` のデフォルト `max_body_size` は 10 MB だが、攻撃者は TCP/TLS のセグメント分割や 1 バイト feed で呼び出し回数を増やせる。
- `shiguredo_zstd::decoder::Decoder::decompress` は完全なフレーム列を要求し、途中で切れた入力には `UnexpectedEof` を返す。そのたびに `ZstdDecompressor` が新しい Decoder を作り、蓄積入力全体を再走査する。
- 既存の `MultipartParser` の再走査と同様に、断片入力で CPU を浪費させる DoS 経路になる。

## 現状

- `tokio-http11/src/client/decompressor.rs` の `ZstdDecompressor::decompress` は、`self.input.extend_from_slice(input)` の後、毎回 `Decoder::new()` と `decoder.decompress(&self.input, &mut decoded, ZSTD_MAX_DECOMPRESSED_SIZE)` を実行する。
- `UnexpectedEof` / `EmptyInput` の場合は `CompressionStatus::Continue { consumed: input.len(), produced: 0 }` を返す。次回呼び出しで蓄積入力全体を再度復号する。
- 正常なフレームが揃うまで出力が得られないため、断片化された zstd ボディでは CPU 消費が入力断片数とともに二次関数的に増える。

## 設計方針

- 完了済みの zstd フレームを逐次確定させ、未完了の残余フレームだけを保持して再試行する。フレーム境界を判定できる方式にするか、依存クレートのストリーミング API を利用する。
- 新たに追加された入力を処理する際に、既に復号済みのプレフィックスを先頭から再復号しない構造にする。
- 終端通知や不完全フレームのエラー処理は [0171-fix-client-truncated-compressed-body.md](0171-fix-client-truncated-compressed-body.md) と整合させる。
- `ZSTD_MAX_DECOMPRESSED_SIZE` の上限と出力バッファ back-pressure の挙動は維持する。

## 完了条件

- 1 バイトずつ feed した zstd ボディでも正しく展開できる
- 未完了フレームごとに蓄積入力を先頭から再復号しない
- 正常な複数フレームの zstd ボディが従来どおり展開できる
- 断片化された大きな zstd ボディの性能回帰テストまたは計測がある
- `make fmt && make clippy && make check && make test` が成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
