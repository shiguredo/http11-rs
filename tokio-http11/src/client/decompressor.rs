//! 展開器の実装 (gzip, deflate, zstd)
//!
//! shiguredo_http11 の `Decompressor` トレイトを gzip / deflate / zstd に対し実装する。
//! gzip と deflate は noflate のストリーミング API を直接駆動する。
//! zstd は shiguredo_zstd の一括復号 API を使うため、フレームが揃うまで入力を
//! バッファへ蓄積してから 8 KiB 単位で出力する。
//!
//! `AnyDecompressor` は Content-Encoding ヘッダーを受信してから展開器の
//! 種別を確定させるユースケース向けの enum ラッパー。
//! Content-Encoding ごとに別の concrete type を持つ `Decompressor` 実装を
//! 動的に切り替えるため、enum で variant をまとめて trait を impl している。

use shiguredo_http11::compression::{
    CompressionError, CompressionStatus, Decompressor, NoCompression,
};

/// 1 回の `feed` で投入する input の最大バイト数
///
/// 小さいほど内部 buffer の蓄積を抑えて back-pressure が綺麗になるが、
/// `feed` の呼び出し回数が増えるためトレードオフ。
/// 4 KiB はテキスト系の典型圧縮率 (3〜10x) で 8 KiB 出力バッファに数回の
/// 反復で展開しきれる程度の値として選択。
const NOFLATE_FEED_CHUNK: usize = 4096;

/// zstd の展開後サイズ上限
///
/// shiguredo_zstd は一括復号のため、悪意ある入力による過大なメモリ確保を
/// 防ぐ目的で上限を設ける。呼び出し側でも展開後のサイズを検証する。
const ZSTD_MAX_DECOMPRESSED_SIZE: usize = 64 * 1024 * 1024;

/// noflate の gzip / zlib デコーダーを共通に扱う内部 enum
///
/// 公開する展開器は gzip と deflate で別の型に分けるが、フィードと出力の
/// バックプレッシャー処理は同じなので、ここで処理を共有する。
enum NoflateDecoder {
    Gzip(noflate::gzip::Decoder),
    Deflate(noflate::zlib::Decoder),
}

impl NoflateDecoder {
    fn feed(&mut self, input: &[u8]) -> Result<(), noflate::Error> {
        match self {
            NoflateDecoder::Gzip(d) => noflate::gzip::Decoder::feed(d, input),
            NoflateDecoder::Deflate(d) => noflate::zlib::Decoder::feed(d, input),
        }
    }

    fn output(&self) -> &[u8] {
        match self {
            NoflateDecoder::Gzip(d) => noflate::gzip::Decoder::output(d),
            NoflateDecoder::Deflate(d) => noflate::zlib::Decoder::output(d),
        }
    }

    fn advance(&mut self, n: usize) {
        match self {
            NoflateDecoder::Gzip(d) => noflate::gzip::Decoder::advance(d, n),
            NoflateDecoder::Deflate(d) => noflate::zlib::Decoder::advance(d, n),
        }
    }

    fn is_finished(&self) -> bool {
        match self {
            NoflateDecoder::Gzip(d) => noflate::gzip::Decoder::is_finished(d),
            NoflateDecoder::Deflate(d) => noflate::zlib::Decoder::is_finished(d),
        }
    }
}

/// noflate デコーダーを `Decompressor` トレイトに適合させる共通処理
fn decompress_noflate(
    decoder: &mut NoflateDecoder,
    input: &[u8],
    output: &mut [u8],
) -> Result<CompressionStatus, CompressionError> {
    let mut consumed = 0usize;
    let mut produced = 0usize;

    // 1. 前回の呼び出しで残った内部 buffer を先に drain する
    produced += drain_noflate(decoder, &mut output[produced..]);
    if !decoder.output().is_empty() {
        // output が満杯になったが内部 buffer に leftover あり: caller に back-pressure を返す
        return Ok(CompressionStatus::OutputFull { consumed, produced });
    }

    // 2. input を NOFLATE_FEED_CHUNK ずつ feed → drain の繰り返しで処理する
    while consumed < input.len() && produced < output.len() {
        let feed_size = (input.len() - consumed).min(NOFLATE_FEED_CHUNK);
        decoder
            .feed(&input[consumed..consumed + feed_size])
            .map_err(|e| CompressionError::InvalidData(e.to_string()))?;
        consumed += feed_size;

        produced += drain_noflate(decoder, &mut output[produced..]);
        if !decoder.output().is_empty() {
            // この feed の出力が output 容量を超えた: leftover を残して return
            return Ok(CompressionStatus::OutputFull { consumed, produced });
        }
    }

    // 3. 終端到達判定
    if decoder.is_finished() {
        return Ok(CompressionStatus::Complete { consumed, produced });
    }
    Ok(CompressionStatus::Continue { consumed, produced })
}

/// 内部 output buffer から `output` の先頭 `output.len()` バイト分まで drain する
fn drain_noflate(decoder: &mut NoflateDecoder, output: &mut [u8]) -> usize {
    let avail = decoder.output();
    let n = avail.len().min(output.len());
    if n == 0 {
        return 0;
    }
    output[..n].copy_from_slice(&avail[..n]);
    decoder.advance(n);
    n
}

// ============================================================================
// gzip 展開器 (noflate::gzip::Decoder のラップ)
// ============================================================================

/// gzip ストリーミング展開器
///
/// `noflate::gzip::Decoder` は `feed` で input を全消費して内部 output buffer に
/// 展開済みバイトを蓄積する API スタイル。`Decompressor` トレイトは
/// `(input, output) -> (consumed, produced)` の back-pressure 型なので、両者を
/// 橋渡しするため input を 4 KiB ずつ feed しては output に drain する。
pub struct GzipDecompressor {
    decoder: NoflateDecoder,
}

impl GzipDecompressor {
    /// gzip 展開器を生成する
    pub fn new() -> Self {
        Self {
            decoder: NoflateDecoder::Gzip(noflate::gzip::Decoder::new()),
        }
    }
}

impl Default for GzipDecompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for GzipDecompressor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GzipDecompressor")
            .field("buffered_output_len", &self.decoder.output().len())
            .field("finished", &self.decoder.is_finished())
            .finish()
    }
}

impl Decompressor for GzipDecompressor {
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        decompress_noflate(&mut self.decoder, input, output)
    }

    fn reset(&mut self) {
        self.decoder = NoflateDecoder::Gzip(noflate::gzip::Decoder::new());
    }
}

// ============================================================================
// deflate 展開器 (noflate::zlib::Decoder のラップ)
// ============================================================================

/// deflate ストリーミング展開器
///
/// HTTP の `Content-Encoding: deflate` は RFC 1950 の zlib 形式で送信されるため、
/// `noflate::zlib::Decoder` を使う。
pub struct DeflateDecompressor {
    decoder: NoflateDecoder,
}

impl DeflateDecompressor {
    /// deflate 展開器を生成する
    pub fn new() -> Self {
        Self {
            decoder: NoflateDecoder::Deflate(noflate::zlib::Decoder::new()),
        }
    }
}

impl Default for DeflateDecompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for DeflateDecompressor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeflateDecompressor")
            .field("buffered_output_len", &self.decoder.output().len())
            .field("finished", &self.decoder.is_finished())
            .finish()
    }
}

impl Decompressor for DeflateDecompressor {
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        decompress_noflate(&mut self.decoder, input, output)
    }

    fn reset(&mut self) {
        self.decoder = NoflateDecoder::Deflate(noflate::zlib::Decoder::new());
    }
}

// ============================================================================
// Zstandard 展開器 (shiguredo_zstd の一括復号のラップ)
// ============================================================================

/// Zstandard 展開器
///
/// shiguredo_zstd のデコーダーは完全なフレームの一括復号のみを提供する。
/// そのためフレームが揃うまで入力を内部バッファへ蓄積し、復号後は出力バッファの
/// サイズに合わせて分割して返す。フレームが途中の場合は `Continue` を返し、
/// 呼び出し側から追加入力を待つ。
#[derive(Default)]
pub struct ZstdDecompressor {
    input: Vec<u8>,
    output: Vec<u8>,
    output_pos: usize,
    finished: bool,
}

impl ZstdDecompressor {
    /// Zstd 展開器を生成する
    pub fn new() -> Result<Self, CompressionError> {
        Ok(Self::default())
    }
}

impl std::fmt::Debug for ZstdDecompressor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZstdDecompressor")
            .field("buffered_input_len", &self.input.len())
            .field("buffered_output_len", &self.output.len())
            .field("finished", &self.finished)
            .finish()
    }
}

impl Decompressor for ZstdDecompressor {
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        if !self.finished {
            self.input.extend_from_slice(input);
            let mut decoder = shiguredo_zstd::decoder::Decoder::new();
            let mut decoded = Vec::new();
            match decoder.decompress(&self.input, &mut decoded, ZSTD_MAX_DECOMPRESSED_SIZE) {
                Ok(()) => {
                    self.output = decoded;
                    self.output_pos = 0;
                    self.finished = true;
                }
                Err(shiguredo_zstd::error::Error::UnexpectedEof)
                | Err(shiguredo_zstd::error::Error::EmptyInput) => {
                    return Ok(CompressionStatus::Continue {
                        consumed: input.len(),
                        produced: 0,
                    });
                }
                Err(e) => return Err(CompressionError::InvalidData(e.to_string())),
            }
        }

        let consumed = input.len();
        let remaining = self.output.len().saturating_sub(self.output_pos);
        let produced = remaining.min(output.len());
        output[..produced]
            .copy_from_slice(&self.output[self.output_pos..self.output_pos + produced]);
        self.output_pos += produced;

        if self.output_pos == self.output.len() {
            Ok(CompressionStatus::Complete { consumed, produced })
        } else if produced == output.len() {
            Ok(CompressionStatus::OutputFull { consumed, produced })
        } else {
            Ok(CompressionStatus::Continue { consumed, produced })
        }
    }

    fn reset(&mut self) {
        self.input.clear();
        self.output.clear();
        self.output_pos = 0;
        self.finished = false;
    }
}

// ============================================================================
// AnyDecompressor: Content-Encoding に応じた切り替え
// ============================================================================

/// 受信時の Content-Encoding を見てから展開器を決定する用途向けの enum ラッパー
///
/// `None` variant は `shiguredo_http11::compression::NoCompression` をそのまま
/// 包んでおり identity (展開なし) として動作する。
#[derive(Debug)]
pub enum AnyDecompressor {
    /// 展開なし (identity / Content-Encoding ヘッダーなし)
    None(NoCompression),
    /// gzip 展開
    Gzip(Box<GzipDecompressor>),
    /// deflate 展開
    Deflate(Box<DeflateDecompressor>),
    /// zstd 展開
    Zstd(Box<ZstdDecompressor>),
}

impl AnyDecompressor {
    /// Content-Encoding 文字列から展開器を生成する
    ///
    /// `""` / `"identity"` は `None` (= `NoCompression`) を返す。
    /// 未知のエンコーディング (chained encoding `"gzip, deflate"` 等を含む) は
    /// `CompressionError::InvalidData` を返す。
    /// chained encoding に意味的に対応したい場合は呼び出し側でカンマ分割し
    /// 各 encoding について本関数を順に呼ぶこと。
    pub fn for_encoding(encoding: &str) -> Result<Self, CompressionError> {
        match encoding.trim().to_ascii_lowercase().as_str() {
            "" | "identity" => Ok(AnyDecompressor::None(NoCompression::new())),
            "gzip" | "x-gzip" => Ok(AnyDecompressor::Gzip(Box::default())),
            "deflate" => Ok(AnyDecompressor::Deflate(Box::default())),
            "zstd" => Ok(AnyDecompressor::Zstd(Box::new(ZstdDecompressor::new()?))),
            other => Err(CompressionError::InvalidData(format!(
                "unsupported Content-Encoding: {}",
                other
            ))),
        }
    }
}

impl Decompressor for AnyDecompressor {
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        match self {
            AnyDecompressor::None(d) => d.decompress(input, output),
            AnyDecompressor::Gzip(d) => d.decompress(input, output),
            AnyDecompressor::Deflate(d) => d.decompress(input, output),
            AnyDecompressor::Zstd(d) => d.decompress(input, output),
        }
    }

    fn reset(&mut self) {
        match self {
            AnyDecompressor::None(d) => Decompressor::reset(d),
            AnyDecompressor::Gzip(d) => d.reset(),
            AnyDecompressor::Deflate(d) => d.reset(),
            AnyDecompressor::Zstd(d) => d.reset(),
        }
    }
}

// ============================================================================
// Accept-Encoding ヘッダー値
// ============================================================================

/// クライアントがサポートしている展開形式を Accept-Encoding に載せる文字列で返す
pub fn supported_encodings() -> &'static str {
    "gzip, deflate, zstd"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 圧縮データを小さい入力・出力バッファで分割して展開する
    fn decompress_in_chunks(
        encoding: &str,
        compressed: &[u8],
        input_chunk_size: usize,
        output_chunk_size: usize,
    ) -> Vec<u8> {
        let mut decompressor = AnyDecompressor::for_encoding(encoding)
            .expect("対応している Content-Encoding の展開器を生成できるはず (実装バグ)");
        let mut decoded = Vec::new();
        let mut input_pos = 0;
        let mut output = vec![0u8; output_chunk_size];

        for _ in 0..10_000 {
            let input_end = (input_pos + input_chunk_size).min(compressed.len());
            let input = &compressed[input_pos..input_end];
            let status = decompressor
                .decompress(input, &mut output)
                .expect("圧縮データの展開は成功するはず (実装バグ)");
            decoded.extend_from_slice(&output[..status.produced()]);
            input_pos += status.consumed();
            if status.is_complete() {
                return decoded;
            }
            assert!(
                !(input.is_empty() && status.consumed() == 0 && status.produced() == 0),
                "進捗のないまま展開が完了しなかった: encoding={}",
                encoding
            );
        }
        panic!("展開が完了しなかった: encoding={}", encoding);
    }

    #[test]
    fn test_decompress_gzip_deflate_and_zstd() {
        let original = b"The quick brown fox jumps over the lazy dog. ".repeat(200);
        let compressed = [
            (
                "gzip",
                noflate::gzip::compress(&original).expect("gzip の圧縮は成功するはず (実装バグ)"),
            ),
            (
                "deflate",
                noflate::zlib::compress(&original)
                    .expect("deflate の圧縮は成功するはず (実装バグ)"),
            ),
            (
                "zstd",
                shiguredo_zstd::encoder::encode(&original)
                    .expect("zstd の圧縮は成功するはず (実装バグ)"),
            ),
        ];
        for (encoding, data) in compressed {
            let decoded = decompress_in_chunks(encoding, &data, 13, 17);
            assert_eq!(
                decoded, original,
                "展開結果が元データと一致するはず: encoding={}",
                encoding
            );
        }
    }

    #[test]
    fn test_unsupported_encoding_is_rejected() {
        assert!(AnyDecompressor::for_encoding("br").is_err());
        assert_eq!(supported_encodings(), "gzip, deflate, zstd");
    }

    #[test]
    fn test_zstd_invalid_data_is_rejected() {
        let mut decompressor = AnyDecompressor::for_encoding("zstd")
            .expect("zstd の展開器を生成できるはず (実装バグ)");
        let mut output = [0u8; 16];
        match decompressor.decompress(&[0u8; 4], &mut output) {
            Err(CompressionError::InvalidData(_)) => {}
            other => panic!("不正な zstd データはエラーになるはず: {:?}", other),
        }
    }
}
