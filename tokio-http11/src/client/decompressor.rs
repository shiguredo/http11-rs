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
//! 複数のコーディングを含む Content-Encoding は crate 内部の
//! `DecompressorChain` が順に適用する。

use shiguredo_http11::compression::{
    CompressionError, CompressionStatus, Decompressor, NoCompression,
};
use shiguredo_http11::content_encoding::{ContentCoding, ContentEncoding};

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

/// 展開後のボディサイズと Content-Encoding チェーンの中間データの上限
///
/// 圧縮爆弾によるメモリ枯渇を防ぐ。最終的な展開済みボディは transport 側でも
/// この値で制限し、チェーンの中間段へ渡すデータと段間の未消費データも
/// 同じ値で制限する。
pub(crate) const MAX_DECOMPRESSED_BODY: usize = 64 * 1024 * 1024;

/// チェーン内の段間出力を受け取る作業バッファのサイズ
const CHAIN_SCRATCH_CAP: usize = 8192;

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
    /// chained encoding を扱う場合は、ヘッダー値を
    /// `shiguredo_http11::content_encoding::ContentEncoding::parse` で解析し、
    /// 得られた各コーディングについて本関数で展開器を作ること。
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
// DecompressorChain: Content-Encoding のチェーン
// ============================================================================

/// Content-Encoding のチェーンを順に適用する展開器
///
/// `stages` は展開を適用する順 (最初に適用する展開器 = 最後に付与された
/// コーディング) に並べる。段が空の場合は展開なし (identity) として
/// 入力をそのまま出力へコピーする。
#[derive(Debug)]
pub(crate) struct DecompressorChain {
    stages: Vec<ChainStage>,
}

/// チェーンの 1 段分の状態
#[derive(Debug)]
struct ChainStage {
    decompressor: AnyDecompressor,
    /// 前段から受け取り、まだ展開器へ渡していない入力
    input: Vec<u8>,
    /// `input` のうち展開器へ渡したバイト数
    input_pos: usize,
    /// この段の展開器へ渡した累積バイト数
    total_input: usize,
    /// この段がこれまでに出力を生んだか
    produced_any: bool,
    /// この段が展開完了を返したか
    completed: bool,
}

impl ChainStage {
    fn pending_len(&self) -> usize {
        self.input.len() - self.input_pos
    }

    /// 処理済みの先頭を詰めて、未処理の入力だけを残す
    fn compact_input(&mut self) {
        if self.input_pos > 0 {
            self.input.drain(..self.input_pos);
            self.input_pos = 0;
        }
    }
}

impl DecompressorChain {
    /// 展開器の段からチェーンを作る
    fn new(stages: Vec<AnyDecompressor>) -> Self {
        let stages = stages
            .into_iter()
            .map(|decompressor| ChainStage {
                decompressor,
                input: Vec::new(),
                input_pos: 0,
                total_input: 0,
                produced_any: false,
                completed: false,
            })
            .collect();
        Self { stages }
    }

    /// 展開なし (identity) のチェーンを作る
    pub(crate) fn identity() -> Self {
        Self::new(Vec::new())
    }

    /// Content-Encoding ヘッダー値の一覧からチェーンを作る
    ///
    /// 値は受信順に処理し、各値を `ContentEncoding::parse` で解析する。
    /// 解析結果のコーディングは適用順に並んでいるため、逆順にして
    /// 展開器の段を構築する。`identity` は段を作らずスキップする。
    pub(crate) fn for_encoding_values<'a, I>(values: I) -> Result<Self, crate::Error>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut codings = Vec::new();
        for value in values {
            let parsed = ContentEncoding::parse(value)?;
            codings.extend(parsed.encodings().iter().cloned());
        }

        let mut stages = Vec::new();
        for coding in codings.iter().rev() {
            if matches!(coding, ContentCoding::Identity) {
                continue;
            }
            stages.push(AnyDecompressor::for_encoding(coding.as_str())?);
        }
        Ok(Self::new(stages))
    }

    /// チェーンを進めて最終出力を `output` へ書く
    ///
    /// 戻り値は (この呼び出しで書いたバイト数, 出力バッファが満杯になったか)。
    fn pump(&mut self, output: &mut [u8]) -> Result<(usize, bool), CompressionError> {
        let mut produced_total = 0usize;
        let mut scratch = [0u8; CHAIN_SCRATCH_CAP];

        loop {
            let mut progressed = false;
            let last = self.stages.len() - 1;

            // 下流から処理して、段間バッファを空けてから上流の出力を受け取る。
            for i in (0..self.stages.len()).rev() {
                if self.stages[i].completed {
                    continue;
                }

                let has_input = self.stages[i].pending_len() > 0;
                // 空入力は内部バッファの出力を drain するためにだけ使う。
                // `None` 段はチェーンでは使わない (展開なしは段 0 個) ため、
                // 空入力で完了扱いになる呼び出しは行わない。
                let can_drain = !has_input
                    && self.stages[i].produced_any
                    && !matches!(self.stages[i].decompressor, AnyDecompressor::None(_));
                if !has_input && !can_drain {
                    continue;
                }
                if i == last && produced_total == output.len() {
                    return Ok((produced_total, true));
                }

                let input_scope = has_input;
                let status = {
                    let stage = &mut self.stages[i];
                    let input_slice: &[u8] = if input_scope {
                        &stage.input[stage.input_pos..]
                    } else {
                        &[]
                    };
                    let out_slice: &mut [u8] = if i == last {
                        &mut output[produced_total..]
                    } else {
                        &mut scratch
                    };
                    stage.decompressor.decompress(input_slice, out_slice)?
                };
                let consumed = status.consumed();
                let produced = status.produced();
                let complete = matches!(status, CompressionStatus::Complete { .. });

                let stage = &mut self.stages[i];
                debug_assert!(stage.input_pos + consumed <= stage.input.len());
                stage.input_pos += consumed;
                stage.total_input = stage
                    .total_input
                    .checked_add(consumed)
                    .ok_or_else(chain_size_error)?;
                if stage.total_input > MAX_DECOMPRESSED_BODY {
                    return Err(chain_size_error());
                }
                if produced > 0 {
                    stage.produced_any = true;
                }
                if complete {
                    if stage.pending_len() > 0 {
                        return Err(CompressionError::InvalidData(
                            "trailing data after end of compressed stream".to_string(),
                        ));
                    }
                    stage.completed = true;
                    stage.input.clear();
                    stage.input_pos = 0;
                }
                if consumed > 0 || produced > 0 || complete {
                    progressed = true;
                }

                if i == last {
                    produced_total += produced;
                } else if produced > 0 {
                    let next = &mut self.stages[i + 1];
                    if next.completed {
                        return Err(CompressionError::InvalidData(
                            "trailing data after end of compressed stream".to_string(),
                        ));
                    }
                    next.compact_input();
                    let new_len = next
                        .pending_len()
                        .checked_add(produced)
                        .ok_or_else(chain_size_error)?;
                    if new_len > MAX_DECOMPRESSED_BODY {
                        return Err(chain_size_error());
                    }
                    next.input.extend_from_slice(&scratch[..produced]);
                }

                if i == last && produced_total == output.len() {
                    return Ok((produced_total, true));
                }
            }

            if !progressed {
                break;
            }
        }

        Ok((produced_total, false))
    }
}

/// チェーンのデータ量上限を超えたときのエラー
fn chain_size_error() -> CompressionError {
    CompressionError::InvalidData("Content-Encoding chain data too large".to_string())
}

impl Decompressor for DecompressorChain {
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        // 段がない場合は展開なしとして入力をそのままコピーする。
        if self.stages.is_empty() {
            let n = input.len().min(output.len());
            output[..n].copy_from_slice(&input[..n]);
            return Ok(if n < input.len() {
                CompressionStatus::OutputFull {
                    consumed: n,
                    produced: n,
                }
            } else if input.is_empty() {
                CompressionStatus::Complete {
                    consumed: 0,
                    produced: 0,
                }
            } else {
                CompressionStatus::Continue {
                    consumed: n,
                    produced: n,
                }
            });
        }

        if !input.is_empty() {
            let first = &mut self.stages[0];
            if first.completed {
                return Err(CompressionError::InvalidData(
                    "unexpected data after end of compressed stream".to_string(),
                ));
            }
            first.compact_input();
            let new_len = first
                .pending_len()
                .checked_add(input.len())
                .ok_or_else(chain_size_error)?;
            if new_len > MAX_DECOMPRESSED_BODY {
                return Err(chain_size_error());
            }
            first.input.extend_from_slice(input);
        }

        let (produced, _output_full) = self.pump(output)?;
        let consumed = input.len();
        if self.stages.iter().all(|stage| stage.completed) {
            return Ok(CompressionStatus::Complete { consumed, produced });
        }
        if !output.is_empty() && produced == output.len() {
            return Ok(CompressionStatus::OutputFull { consumed, produced });
        }
        Ok(CompressionStatus::Continue { consumed, produced })
    }

    fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.decompressor.reset();
            stage.input.clear();
            stage.input_pos = 0;
            stage.total_input = 0;
            stage.produced_any = false;
            stage.completed = false;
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

    /// 展開器へ圧縮データを小さい入力・出力バッファで分割して渡す
    fn decompress_in_chunks_with(
        decompressor: &mut dyn Decompressor,
        compressed: &[u8],
        input_chunk_size: usize,
        output_chunk_size: usize,
    ) -> Result<Vec<u8>, CompressionError> {
        let mut decoded = Vec::new();
        let mut input_pos = 0;
        let mut output = vec![0u8; output_chunk_size];

        for _ in 0..10_000 {
            let input_end = (input_pos + input_chunk_size).min(compressed.len());
            let input = &compressed[input_pos..input_end];
            let status = decompressor.decompress(input, &mut output)?;
            decoded.extend_from_slice(&output[..status.produced()]);
            input_pos += status.consumed();
            if status.is_complete() {
                return Ok(decoded);
            }
            if input.is_empty() && status.consumed() == 0 && status.produced() == 0 {
                return Err(CompressionError::InvalidData(
                    "decompressor made no progress".to_string(),
                ));
            }
        }
        Err(CompressionError::InvalidData(
            "decompressor did not complete".to_string(),
        ))
    }

    /// 圧縮データを小さい入力・出力バッファで分割して展開する
    fn decompress_in_chunks(
        encoding: &str,
        compressed: &[u8],
        input_chunk_size: usize,
        output_chunk_size: usize,
    ) -> Vec<u8> {
        let mut decompressor = AnyDecompressor::for_encoding(encoding)
            .expect("対応している Content-Encoding の展開器を生成できるはず (実装バグ)");
        decompress_in_chunks_with(
            &mut decompressor,
            compressed,
            input_chunk_size,
            output_chunk_size,
        )
        .expect("圧縮データの展開は成功するはず (実装バグ)")
    }

    /// Content-Encoding のチェーンで分割展開する
    fn decompress_chain_in_chunks(
        encoding_values: &[&str],
        compressed: &[u8],
        input_chunk_size: usize,
        output_chunk_size: usize,
    ) -> Result<Vec<u8>, CompressionError> {
        let mut chain = DecompressorChain::for_encoding_values(encoding_values.iter().copied())
            .expect("Content-Encoding のチェーン構築は成功するはず (実装バグ)");
        decompress_in_chunks_with(&mut chain, compressed, input_chunk_size, output_chunk_size)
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

    /// チェーンは付与順の逆に展開する
    #[test]
    fn test_decompress_chain_in_reverse_order() {
        let original = b"The quick brown fox jumps over the lazy dog. ".repeat(200);
        let gzip =
            noflate::gzip::compress(&original).expect("gzip の圧縮は成功するはず (実装バグ)");

        // Content-Encoding: gzip, deflate は gzip を適用した後に deflate を
        // 適用した表現なので、deflate で展開した出力を gzip で展開する。
        let deflate =
            noflate::zlib::compress(&gzip).expect("deflate の圧縮は成功するはず (実装バグ)");
        let decoded = decompress_chain_in_chunks(&["gzip, deflate"], &deflate, 13, 17)
            .expect("gzip, deflate のチェーン展開は成功するはず (実装バグ)");
        assert_eq!(
            decoded, original,
            "gzip, deflate のチェーン展開結果が元データと一致するはず (実装バグ)"
        );

        let zstd =
            shiguredo_zstd::encoder::encode(&gzip).expect("zstd の圧縮は成功するはず (実装バグ)");
        let decoded = decompress_chain_in_chunks(&["gzip, zstd"], &zstd, 13, 17)
            .expect("gzip, zstd のチェーン展開は成功するはず (実装バグ)");
        assert_eq!(
            decoded, original,
            "gzip, zstd のチェーン展開結果が元データと一致するはず (実装バグ)"
        );
    }

    /// 複数の Content-Encoding 値は受信順に解析される
    #[test]
    fn test_decompress_chain_multiple_header_values() {
        let original = b"multiple Content-Encoding header values ".repeat(100);
        let gzip =
            noflate::gzip::compress(&original).expect("gzip の圧縮は成功するはず (実装バグ)");

        let decoded = decompress_chain_in_chunks(&["identity", "gzip"], &gzip, 13, 17)
            .expect("複数ヘッダーのチェーン展開は成功するはず (実装バグ)");
        assert_eq!(
            decoded, original,
            "identity と gzip の複数ヘッダーが 1 回だけ展開されるはず (実装バグ)"
        );
    }

    /// エンコーディングがない場合は入力をそのまま返す
    #[test]
    fn test_decompress_chain_without_encoding_is_identity() {
        let data = b"body without Content-Encoding";
        for values in [&[][..], &["identity"][..]] {
            let decoded = decompress_chain_in_chunks(values, data, 3, 5)
                .expect("展開なしのチェーンは成功するはず (実装バグ)");
            assert_eq!(
                decoded, data,
                "展開なしのチェーンは入力をそのまま返すはず (実装バグ)"
            );
        }
    }

    /// ASCII OWS ではない空白を OWS として受理しない
    #[test]
    fn test_decompress_chain_rejects_non_ascii_ows() {
        for value in ["\u{00A0}gzip", "gzip\u{00A0}", "\u{3000}gzip"] {
            assert!(
                DecompressorChain::for_encoding_values([value]).is_err(),
                "ASCII OWS 以外の空白は受理されないはず (実装バグ): value={value:?}"
            );
        }
    }

    /// チェーンの各段で不正なデータはエラーになる
    #[test]
    fn test_decompress_chain_rejects_invalid_data() {
        let invalid = vec![0u8; 16];
        let invalid_gzip_via_deflate =
            noflate::zlib::compress(&invalid).expect("deflate の圧縮は成功するはず (実装バグ)");
        let invalid_gzip_via_zstd = shiguredo_zstd::encoder::encode(&invalid)
            .expect("zstd の圧縮は成功するはず (実装バグ)");

        let cases: Vec<(&[&str], Vec<u8>)> = vec![
            (&["gzip"], invalid.clone()),
            (&["deflate"], invalid.clone()),
            (&["zstd"], invalid.clone()),
            (&["gzip, deflate"], invalid_gzip_via_deflate),
            (&["gzip, zstd"], invalid_gzip_via_zstd),
        ];
        for (encoding_values, data) in cases {
            let mut chain = DecompressorChain::for_encoding_values(encoding_values.iter().copied())
                .expect("Content-Encoding のチェーン構築は成功するはず (実装バグ)");
            let mut output = vec![0u8; 64];
            let result = chain.decompress(&data, &mut output);
            assert!(
                result.is_err(),
                "不正なデータはエラーになるはず (実装バグ): values={encoding_values:?}"
            );
        }
    }

    /// 中間段へ渡す累積データが上限を超えるとエラーになる
    #[test]
    fn test_decompress_chain_rejects_too_much_intermediate_data() {
        // `None` 段は通常のチェーンでは使わないが、上限に達するデータを
        // 現実的な時間で通すために、テストでは 2 段のパススルーとして使う。
        let mut chain = DecompressorChain::new(vec![
            AnyDecompressor::None(NoCompression::new()),
            AnyDecompressor::None(NoCompression::new()),
        ]);
        let chunk = vec![b'x'; 1024 * 1024];
        let mut output = vec![0u8; 1024 * 1024];
        let chunks = MAX_DECOMPRESSED_BODY / chunk.len();
        assert_eq!(chunks * chunk.len(), MAX_DECOMPRESSED_BODY);

        for _ in 0..chunks {
            chain
                .decompress(&chunk, &mut output)
                .expect("上限以内のチェーン展開は成功するはず (実装バグ)");
        }

        let error = chain
            .decompress(b"x", &mut output)
            .expect_err("中間段の累積データが上限を超えるとエラーになるはず (実装バグ)");
        assert!(
            matches!(error, CompressionError::InvalidData(_)),
            "上限超過は InvalidData になるはず (実装バグ): {error:?}"
        );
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
