# client が複数ヘッダーとチェーンの Content-Encoding を正しく扱わないのを修正する

- Created: 2026-12-19
- Completed: 2027-01-01
- Branch: feature/fix-client-content-encoding-chain
- Polished: 2027-01-01

## 目的

`tokio-http11` の client は最初の `Content-Encoding` ヘッダーだけを参照し、カンマ区切りのチェーンも単一トークンとしてしか扱わない。RFC 9110 Section 8.4 は複数のコーディングを許しており、Section 5.3 により同名の複数ヘッダー行も順序を保って結合できる。2 つ目以降のヘッダーを無視すると展開されていない本文を成功結果として返す。すべての Content-Encoding を順序どおりに解釈して逆順に展開する。

## 根拠

- RFC 9110 Section 8.4: `Content-Encoding = #content-coding` で、表現に適用したコーディングを適用順に列挙する MUST がある。したがって受信者は逆順に適用して展開する。
- RFC 9110 Section 5.3: 同じ名前の複数フィールド行は、フィールド定義がリストを許す場合、受信順にカンマ区切りの 1 つの値として結合できる。`Content-Encoding` の順序は重要である。
- RFC 9110 Section 5.6.1.2: 受信者は妥当な数の空のリスト要素を無視しなければならない (MUST)。`gzip,,deflate` や末尾カンマを受理する必要がある。
- RFC 9110 Section 8.4.1 と Section 5.6.2: content-coding は token (`1*tchar`) で、大文字小文字を区別しない。
- `src/content_encoding.rs` の `ContentEncoding::parse` は RFC 9110 のリスト解析 (ASCII OWS のみ除去、空要素の無視、token 検証、ASCII 小文字化) を実装済みである。`skills/shiguredo-tokio-http11/SKILL.md` の「HTTP の判定は `shiguredo_http11` のエンコーダー・デコーダーに任せ、Tokio 側で独自に再実装しない」に従い、これを使う。
- ライブラリの `http_request` / `https_request` は `Accept-Encoding` を自動付与しないが、`examples/client.rs` は `supported_encodings()` を `Accept-Encoding` に使う。サーバーはクライアントの `Accept-Encoding` に関係なく複数コーディングを返せる。

## 現状

- `tokio-http11/src/client/transport.rs` の `ResponseSession::try_decode_headers` は `head.headers().iter().find(|(name, _)| name == "Content-Encoding")` で最初のヘッダーだけを取得し、その値を `AnyDecompressor::for_encoding` に渡す。
- `tokio-http11/src/client/decompressor.rs` の `AnyDecompressor::for_encoding` は単一トークンしか受理せず、`"gzip, deflate"` を `CompressionError::InvalidData` にする。また `encoding.trim()` は Unicode 空白も除去する。
- 次の 2 つの応答で問題を確認した。
  - `Content-Encoding: identity` と `Content-Encoding: gzip` を別々のヘッダーで送り、本文を gzip 圧縮した場合、client は 2 つ目を無視し、gzip のままの本文を展開済みとして返す。
  - `Content-Encoding: gzip, deflate` の単一ヘッダーで、gzip を適用した後に deflate を適用した本文 (`deflate(gzip(body))`) を送ると、`unsupported Content-Encoding: gzip, deflate` で失敗する。

## 設計方針

- `Content-Encoding` ヘッダーをすべて受信順に取得し、カンマで結合した値を `shiguredo_http11::content_encoding::ContentEncoding::parse` で解析する。ヘッダーごとに解析して結果を連結してもよい。ASCII OWS 以外の空白は除去されず、空のリスト要素は無視され、不正な token はエラーになる。
- 解析結果の `ContentCoding` を適用順として扱い、`identity` を除いた残りを逆順に並べた展開器チェーンを構築する。`Content-Encoding: gzip, deflate` は gzip を適用した後に deflate を適用した表現なので、deflate で展開した出力を gzip で展開する。
  - `gzip` / `x-gzip` / `deflate` / `zstd` は既存の `AnyDecompressor::for_encoding` で展開器を作る。`compress` やその他の未知のコーディングはエラーにし、本文を展開済みとして返さない。ヘッダーがない場合と空の値は従来どおり展開なしとする。
  - `AnyDecompressor` の公開 API (enum の variant と単一トークン用の `for_encoding`) と `for_encoding` の挙動は変更しない。チェーンを表す展開器は `tokio-http11/src/client/decompressor.rs` に `pub(crate)` の型として追加し、`Decompressor` トレイトを実装する。
  - `AnyDecompressor::for_encoding` の doc は、チェーンを扱う場合は単純なカンマ分割ではなく `ContentEncoding::parse` を使うよう案内する形に更新する (挙動は変更しない)。
  - チェーン展開器は段間で未消費の出力を保持して次の呼び出しに引き継ぎ、小さい入力・出力バッファでもデータを欠落させずにストリーミング展開する。チェーン展開器自身は本文を全量バッファせず、既存の `ZstdDecompressor` がフレーム完了まで入力を蓄積する挙動は変更しない。既存の 64 MiB の展開後上限と `decompress_chunk` / `drain_decompressor` の進捗判定を維持する。
  - チェーンは `Decompressor` トレイトの空入力の契約を維持し、gzip / deflate 段の内部出力の drain と、出力を生んだ後または完了を返した後の zstd 段の drain には空入力を渡す。一方、出力をまだ生んでいない未完了の zstd 段へ空入力を渡さない。これにより zstd 展開器が未完了のまま空入力を受けて完了扱いになる既存問題に依存せず、zstd を含むチェーンを扱う。
  - チェーンは各段へ渡した累積バイト数と段間で保持する未消費バイト数を監視し、`MAX_DECOMPRESSED_BODY` (64 MiB) を超えた時点でエラーにする。これにより zstd 段の入力蓄積やチェーン自身の中間バッファが上限なく増えるのを防ぐ。
  - `ResponseSession` はヘッダー解析後、チェーン展開器に `Content-Encoding` の全値を渡して展開器を確定する。ログの `encoding` ラベルには受信した Content-Encoding の値を順序どおり結合したものを使う。
- client のヘッダー解析は `ContentEncoding::parse` を使うため、`Content-Encoding` の前に付いた Unicode 空白は OWS として除去されず、不正な token としてエラーになる。`AnyDecompressor::for_encoding` の `trim()` は公開 API の既存挙動として変更しない。
- 解析エラー (`ContentEncodingError`) および未対応コーディングのエラーは `try_decode_headers` の既存の `Err` 経路で返し、レスポンス本文を成功として返さない。`CompressionError` の variant は変更しない。
- ヘッダーがない場合は従来どおり展開なしとする。

## 変更対象

- `tokio-http11/src/client/transport.rs` (`try_decode_headers` の全 Content-Encoding ヘッダー参照とチェーン構築、`ResponseSession` の展開器)
- `tokio-http11/src/client/decompressor.rs` (チェーン展開器、`for_encoding` の doc、単体テスト)
- `tokio-http11/tests/client.rs` (複数ヘッダーとチェーンの結合テスト)
- `skills/shiguredo-tokio-http11/SKILL.md` (Content-Encoding のチェーン対応、展開器単体 API の説明)
- `CHANGES.md` (`## develop` に `[FIX]` を追記する)

## 完了条件

- 複数の `Content-Encoding` ヘッダーが受信順に結合されて解析される
- `Content-Encoding: identity` + `Content-Encoding: gzip` の応答が正しく 1 回展開される
- `Content-Encoding: gzip, deflate` の応答 (`deflate(gzip(body))`) が逆順に展開される
- 未知のコーディングはエラーになる
- `Content-Encoding` に NBSP などの Unicode 空白を含む応答が OWS として受理されずエラーになるテストがある
- チェーン展開器で gzip / deflate / zstd を含むチェーンを小さい入力・出力バッファで分割して展開できること、不正な gzip / deflate / zstd データがエラーになること、中間段の累積データが 64 MiB を超えるとエラーになることを単体テストで確認する
- 既存の gzip / deflate / zstd の展開テスト、client の既存テスト、Keep-Alive などの既存テストが成功する
- `skills/shiguredo-tokio-http11/SKILL.md` がチェーン対応と `AnyDecompressor` の単一トークン仕様を正しく説明している。`for_encoding` の doc が単一トークン仕様と `ContentEncoding::parse` の利用を案内している
- `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib`、`cargo test -p shiguredo_tokio_http11 --test client`、`cargo test -p shiguredo_tokio_http11 --no-run`、変更ファイルを引数に渡した `prek run --files` が成功する
- nginx を含む E2E テストはローカルで実行せず、CI の e2e-test で確認する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 関連 issue

- issues/0181-fix-client-decompressed-response-headers.md (open。0170 の完了後に着手)
- issues/0192-fix-client-content-encoding-error-log.md (open。0170 の完了後に着手。0170 で client の解析経路が `ContentEncoding::parse` に変わるため、着手時に現状を更新する)
- issues/0171-fix-client-truncated-compressed-body.md (open。展開器の終端検証。`Decompressor` トレイトや `CompressionStatus` を変更する場合はチェーン展開器も追従する)
- issues/0180-fix-zstd-decompressor-empty-input.md (open。zstd 展開器)
- issues/0172-fix-zstd-decompressor-redecode.md (open。zstd 展開器)

## 解決方法

- `tokio-http11/src/client/decompressor.rs` に crate 内部の `DecompressorChain` を追加した。`Content-Encoding` の全ヘッダー値を受信順に `ContentEncoding::parse` で解析し、`identity` を除いたコーディングを適用順の逆に並べて `AnyDecompressor` の段を構築する。未知のコーディングと解析エラーは既存の `Err` 経路で返し、本文を成功として返さない。
  - `identity` のみまたはヘッダーなしの場合は段 0 個の展開なしとして動作する。`AnyDecompressor` の公開 API と単一トークン用 `for_encoding` の挙動 (`trim()` を含む) は変更し、doc に `ContentEncoding::parse` の利用と逆順の並べ方を追記した。
  - チェーンは段間で未消費の出力を保持し、下流の段から処理する。完了した段は同じ種類の空の展開器へ置き換えて内部バッファを解放し、`reset()` で再利用できるようにした。完了済みおよび未処理のない段への入力を除き、zstd の内部入力は展開成功時に解放する。
  - 段間入力バッファの前詰めは、消費済みがバッファ長の半分以上になった場合だけ行い、転送ごとの不要な memmove を避ける。
  - 防御上限として、非 identity のコーディング数を 16、各段の累積入力と各段で保持する未消費データを 64 MiB、チェーン全体で受け入れる累積データを 128 MiB、チェーンの段と各展開器が同時に保持するデータ (段間の未消費データと展開器内部の未展開・展開済みバッファ) を 128 MiB に制限する。上限超過時は `Content-Encoding data too large` で失敗する。
  - `ZstdDecompressor` は展開成功後に内部入力を解放し、ストリーム終端後の非空入力を `InvalidData` で拒否する。チェーン経路では未完了の zstd 段へ空入力を渡さない。
- `tokio-http11/src/client/transport.rs` の `ResponseSession` はチェーン展開器を持ち、すべての `Content-Encoding` ヘッダー値を受信順に渡す。ログの `encoding` ラベルは受信値を順序どおり結合する。`MAX_DECOMPRESSED_BODY` は `decompressor.rs` へ移し、transport とチェーンで共有する。
- テストを追加した。
  - `tokio-http11/src/client/decompressor.rs` の単体テスト: 付与順の逆展開 (`gzip, deflate`、`gzip, zstd`、3 段 `gzip, deflate, zstd`)、非 identity の複数ヘッダー順序、展開なし、ASCII OWS 拒否、チェーンでの不正データ、終端後データ拒否、zstd 空入力ガード、未完了 zstd 段への空入力。
  - 単体テスト: コーディング数上限、チェーン全体の累積データ上限 (3 段パススルー)、段ごとの累積入力上限、zstd 内部出力を含む保持データ上限、`reset` 後の再利用、段入力バッファの前詰めしきい値、同一入力の連結 zstd フレーム。
  - `tokio-http11/tests/client.rs`: 複数 `Content-Encoding` ヘッダー (`identity` + `gzip` と非 identity の `gzip` + `deflate`)、`gzip, deflate` と `gzip, zstd` のチェーン、未知のコーディング、NBSP を含むヘッダーの拒否。
- `skills/shiguredo-tokio-http11/SKILL.md` に全ヘッダーの受信順結合、逆順展開、`identity` スキップ、ASCII OWS のみの受理、上限値、zstd 終端後入力を追記した。`CHANGES.md` の `## develop` に `[FIX]` を追記した。
- 既知の制限: zstd の複数フレームは 1 回の入力に連結されていれば展開できるが、フレーム境界で分割されて届くと現在の `ZstdDecompressor` は後続フレームを終端後データとして拒否する。zstd 展開器の複数フレーム対応と再復号の改善は関連 issue で扱う。
- 検証:
  - `make fmt`、`make clippy`、`make check`、`cargo test --workspace --exclude shiguredo_tokio_http11`、`cargo test -p shiguredo_tokio_http11 --lib` (64 passed)、`cargo test -p shiguredo_tokio_http11 --test client` (10 passed) が成功した。
  - nginx 以外の `shiguredo_tokio_http11` 結合テスト、nginx テストの `--no-run`、変更ファイルを引数に渡した `prek run --files` が成功した。nginx を含む E2E テストはローカルで実行せず CI の e2e-test で確認する。
- review-diff-code を 3 周と最終確認パスで実施し、致命的・重要な指摘は 0 件だった。
