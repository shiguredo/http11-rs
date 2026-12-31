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
/// shiguredo_zstd のデコーダーは 0 個以上の完全なフレーム列を連結して
/// 展開するため、この上限は連結後の合計出力に適用される。
/// 最終ボディとチェーンの上限 (`MAX_DECOMPRESSED_BODY`) と同じ値にしているが、
/// こちらは zstd 展開器の一括復号に適用する別の上限である。
const ZSTD_MAX_DECOMPRESSED_SIZE: usize = 64 * 1024 * 1024;

/// 展開後のボディサイズと Content-Encoding チェーンのデータ上限
///
/// `ResponseDecoder` の `max_body_size` は圧縮後のバイト数に適用されるため、
/// 展開後のサイズは別途制限する。最終的な展開済みボディと、チェーンの各段へ
/// 渡す累積データおよび段間の未消費データをこの値で制限し、圧縮爆弾による
/// メモリ枯渇を防ぐ。
pub(crate) const MAX_DECOMPRESSED_BODY: usize = 64 * 1024 * 1024;

/// Content-Encoding の非 identity コーディング数上限
///
/// コーディング数に比例して展開器と段の状態を確保するため、過大な数を拒否する。
/// RFC 9110 Section 5.6.1.2 は空要素の過剰受理を拒否するよう求めているが、
/// 非空コーディング数の上限は定めていないため、本実装の防衛上の上限とする。
/// 本実装は本リリース時点の RFC 9110 に基づく。将来の RFC 改訂や erratum で
/// 規則が変更される可能性がある。
const MAX_CHAIN_STAGES: usize = 16;

/// チェーン全体で各段へ渡す累積データの上限
///
/// 段間の未消費データを含む、各段へ受け入れたデータの合計で判定する。
/// 最終ボディの上限に加えて、隣接する段の入出力を同時に保持できる 1 段分の
/// 余裕を確保しつつ、段数に比例した中間データの蓄積を防ぐ。
const MAX_CHAIN_TOTAL_DATA: usize = MAX_DECOMPRESSED_BODY * 2;

/// チェーン全体で同時に保持するデータの上限
///
/// 段間の未消費データと各展開器の内部バッファ (zstd の展開済み出力を含む) の
/// 合計に適用する。段数に比例して内部バッファが積み上がるのを防ぐ。
const MAX_CHAIN_BUFFERED: usize = MAX_DECOMPRESSED_BODY * 2;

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
        if self.finished && !input.is_empty() {
            return Err(CompressionError::InvalidData(
                "unexpected data after end of zstd stream".to_string(),
            ));
        }
        if !self.finished {
            self.input.extend_from_slice(input);
            let mut decoder = shiguredo_zstd::decoder::Decoder::new();
            let mut decoded = Vec::new();
            match decoder.decompress(&self.input, &mut decoded, ZSTD_MAX_DECOMPRESSED_SIZE) {
                Ok(()) => {
                    self.output = decoded;
                    self.output_pos = 0;
                    self.finished = true;
                    // 展開済みの入力は不要になったので解放する。
                    self.input = Vec::new();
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
    /// 内部に保持している未消費データのバイト数
    fn buffered_len(&self) -> usize {
        match self {
            AnyDecompressor::None(_) => 0,
            AnyDecompressor::Gzip(d) => d.decoder.output().len(),
            AnyDecompressor::Deflate(d) => d.decoder.output().len(),
            AnyDecompressor::Zstd(d) => d
                .input
                .len()
                .saturating_add(d.output.len().saturating_sub(d.output_pos)),
        }
    }

    /// 同じ種類の空の展開器を作る
    fn fresh_same_kind(&self) -> Self {
        match self {
            AnyDecompressor::None(_) => AnyDecompressor::None(NoCompression::new()),
            AnyDecompressor::Gzip(_) => AnyDecompressor::Gzip(Box::default()),
            AnyDecompressor::Deflate(_) => AnyDecompressor::Deflate(Box::default()),
            AnyDecompressor::Zstd(_) => AnyDecompressor::Zstd(Box::default()),
        }
    }

    /// Content-Encoding 文字列から展開器を生成する
    ///
    /// `""` / `"identity"` は `None` (= `NoCompression`) を返す。
    /// 未知のエンコーディング (chained encoding `"gzip, deflate"` 等を含む) は
    /// `CompressionError::InvalidData` を返す。
    /// エラーメッセージには `encoding.trim().to_ascii_lowercase()` 後の値を埋め込み、
    /// 制御文字、引用符、バックスラッシュなどを可視表現にエスケープして表示する。
    /// 引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) などの印字可能な
    /// Unicode はそのまま残す。
    /// chained encoding を扱う場合は、ヘッダー値を
    /// `shiguredo_http11::content_encoding::ContentEncoding::parse` で解析し、
    /// `identity` を除いた各コーディングについて本関数で展開器を作り、
    /// 適用順の逆に並べること。
    pub fn for_encoding(encoding: &str) -> Result<Self, CompressionError> {
        match encoding.trim().to_ascii_lowercase().as_str() {
            "" | "identity" => Ok(AnyDecompressor::None(NoCompression::new())),
            "gzip" | "x-gzip" => Ok(AnyDecompressor::Gzip(Box::default())),
            "deflate" => Ok(AnyDecompressor::Deflate(Box::default())),
            "zstd" => Ok(AnyDecompressor::Zstd(Box::new(ZstdDecompressor::new()?))),
            other => Err(CompressionError::InvalidData(format!(
                "unsupported Content-Encoding: {}",
                escape_for_display(other)
            ))),
        }
    }
}

/// 未信頼の入力をログ向けにエスケープする
///
/// `shiguredo_http11` の `src/validate.rs` に実装されている `escape_for_display` と
/// 同じ方針で、`char::escape_debug` を文字単位で適用する (`str::escape_debug` は
/// 基底文字に続く結合文字を印字可能として保持するため)。C0 / C1 制御文字、DEL、
/// 行区切り (`U+2028` / `U+2029`)、引用符、バックスラッシュ、結合文字などを可視表現に
/// 変換し、引用符とバックスラッシュを除く印字可能な ASCII と日本語 (NFC) などの
/// 印字可能な Unicode はそのまま残す。前後に引用符は付けない。
///
/// 本クレートからは `shiguredo_http11` の非公開ヘルパーを利用できないため同等の実装を持つ。
/// 片方を変更する場合はもう片方も揃えること。
fn escape_for_display(input: &str) -> String {
    input.chars().flat_map(char::escape_debug).collect()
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
    /// すべての段へ受け入れたデータの累積値
    ///
    /// 初段の入力は受け入れ時、中間段の出力は次段へ追加した時点で加算する。
    /// 最終段の出力は transport 側の `MAX_DECOMPRESSED_BODY` で管理する。
    /// 現在のメモリ使用量ではなく、チェーン全体で処理したデータ量である。
    total_data: usize,
    /// チェーン全体で保持できるデータの上限
    ///
    /// 通常は `MAX_CHAIN_BUFFERED` を使う。テストでは小さい上限に置き換えて
    /// 実際の `decompress` 経路で上限判定を確認する。
    buffered_limit: usize,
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

    /// 消費済みが入力全体の半分以上になった場合だけ前詰めする
    ///
    /// 転送のたびに無条件で前詰めすると、大きな段間バッファで
    /// 消費量に対して過大な memmove が発生する。
    fn compact_if_needed(&mut self) {
        if self.input_pos > 0 && self.input_pos >= self.input.len() / 2 {
            self.compact_input();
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
        Self {
            stages,
            total_data: 0,
            buffered_limit: MAX_CHAIN_BUFFERED,
        }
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
    /// 非 identity のコーディング数が上限を超えた場合、解析エラー、
    /// 未対応コーディングの場合はエラーを返す。
    pub(crate) fn for_encoding_values<'a, I>(values: I) -> Result<Self, crate::Error>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut codings = Vec::new();
        for value in values {
            let parsed = ContentEncoding::parse(value)?;
            for coding in parsed.encodings() {
                if matches!(coding, ContentCoding::Identity) {
                    continue;
                }
                if codings.len() >= MAX_CHAIN_STAGES {
                    return Err(CompressionError::InvalidData(format!(
                        "too many Content-Encoding codings: max {MAX_CHAIN_STAGES}"
                    ))
                    .into());
                }
                codings.push(coding.clone());
            }
        }

        let mut stages = Vec::with_capacity(codings.len());
        for coding in codings.iter().rev() {
            stages.push(AnyDecompressor::for_encoding(coding.as_str())?);
        }
        Ok(Self::new(stages))
    }

    /// チェーンを進めて最終出力を `output` へ書く
    ///
    /// 戻り値はこの呼び出しで書いたバイト数。
    fn pump(&mut self, output: &mut [u8]) -> Result<usize, CompressionError> {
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
                // `None` 段は `for_encoding_values` では作られず、テストで
                // 直接 `new` した場合にだけ存在するため、空入力で完了扱いに
                // ならないように除外する。
                let can_drain = !has_input
                    && self.stages[i].produced_any
                    && !matches!(self.stages[i].decompressor, AnyDecompressor::None(_));
                if !has_input && !can_drain {
                    continue;
                }
                if i == last && produced_total == output.len() {
                    return Ok(produced_total);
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
                if produced > 0 || matches!(status, CompressionStatus::OutputFull { .. }) {
                    stage.produced_any = true;
                }
                if complete {
                    if stage.pending_len() > 0 {
                        return Err(trailing_data_error());
                    }
                    stage.completed = true;
                    // 完了した段の内部バッファを解放する。展開器の種別は
                    // 保持し、reset() で再利用できるようにする。
                    let fresh = stage.decompressor.fresh_same_kind();
                    stage.decompressor = fresh;
                    stage.input.clear();
                    stage.input_pos = 0;
                } else if stage.input_pos == stage.input.len() {
                    stage.input.clear();
                    stage.input_pos = 0;
                } else {
                    stage.compact_if_needed();
                }
                if consumed > 0 || produced > 0 || complete {
                    progressed = true;
                }

                if i == last {
                    produced_total += produced;
                } else if produced > 0 {
                    let next = &mut self.stages[i + 1];
                    if next.completed {
                        return Err(trailing_data_error());
                    }
                    next.compact_if_needed();
                    let new_len = next
                        .pending_len()
                        .checked_add(produced)
                        .ok_or_else(chain_size_error)?;
                    if new_len > MAX_DECOMPRESSED_BODY {
                        return Err(chain_size_error());
                    }
                    next.input.extend_from_slice(&scratch[..produced]);
                }
                if i != last && produced > 0 {
                    self.total_data = self
                        .total_data
                        .checked_add(produced)
                        .ok_or_else(chain_size_error)?;
                    if self.total_data > MAX_CHAIN_TOTAL_DATA {
                        return Err(chain_size_error());
                    }
                }

                self.ensure_buffer_limit(self.buffered_limit)?;
                if i == last && produced_total == output.len() {
                    return Ok(produced_total);
                }
            }

            if !progressed {
                break;
            }
        }

        Ok(produced_total)
    }

    /// チェーン全体で保持している未消費データの合計
    fn buffered_len(&self) -> usize {
        self.stages.iter().fold(0usize, |total, stage| {
            total
                .saturating_add(stage.pending_len())
                .saturating_add(stage.decompressor.buffered_len())
        })
    }

    /// チェーン全体の保持データが `limit` 以内であることを確認する
    fn ensure_buffer_limit(&self, limit: usize) -> Result<(), CompressionError> {
        if self.buffered_len() > limit {
            Err(chain_size_error())
        } else {
            Ok(())
        }
    }
}

/// チェーンのデータ量上限を超えたときのエラー
fn chain_size_error() -> CompressionError {
    CompressionError::InvalidData("Content-Encoding data too large".to_string())
}

/// 圧縮ストリームの終端後にデータが続いたときのエラー
fn trailing_data_error() -> CompressionError {
    CompressionError::InvalidData("trailing data after end of compressed stream".to_string())
}

impl Decompressor for DecompressorChain {
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        // 段がない場合は展開なしとして入力をそのままコピーする。
        if self.stages.is_empty() {
            let mut decompressor = NoCompression::new();
            return decompressor.decompress(input, output);
        }

        if !input.is_empty() {
            let first = &mut self.stages[0];
            if first.completed {
                return Err(trailing_data_error());
            }
            first.compact_if_needed();
            let new_len = first
                .pending_len()
                .checked_add(input.len())
                .ok_or_else(chain_size_error)?;
            if new_len > MAX_DECOMPRESSED_BODY {
                return Err(chain_size_error());
            }
            first.input.extend_from_slice(input);
            self.total_data = self
                .total_data
                .checked_add(input.len())
                .ok_or_else(chain_size_error)?;
            if self.total_data > MAX_CHAIN_TOTAL_DATA {
                return Err(chain_size_error());
            }
            self.ensure_buffer_limit(self.buffered_limit)?;
        }

        let produced = self.pump(output)?;
        self.ensure_buffer_limit(self.buffered_limit)?;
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
        self.total_data = 0;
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
                panic!("展開が進まないまま完了しなかった (実装バグ)");
            }
        }
        panic!("展開が完了しなかった (実装バグ)");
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

    /// エラーメッセージに埋め込む未信頼の入力は制御文字などをエスケープする
    #[test]
    fn test_unsupported_encoding_error_escapes_untrusted_input() {
        // U+2028 / U+2029 のエスケープを確認するケースでは、trim() で先頭・末尾から
        // 除去されないよう値の途中に置く。
        // 結合文字と variation selector は基底文字の後ろだと str::escape_debug で保持されるため、
        // 文字単位で char::escape_debug を適用する差を固定する。
        let cases = [
            ("\u{1b}[31mbr", "\\u{1b}[31mbr"),
            ("b\0r", "b\\0r"),
            ("b\r\nr", "b\\r\\nr"),
            ("b\tr", "b\\tr"),
            ("b\u{80}r", "b\\u{80}r"),
            ("b\u{9f}r", "b\\u{9f}r"),
            ("b\u{85}r", "b\\u{85}r"),
            ("b\u{7f}r", "b\\u{7f}r"),
            ("b\u{2028}r", "b\\u{2028}r"),
            ("b\u{2029}r", "b\\u{2029}r"),
            ("b\u{301}r", "b\\u{301}r"),
            ("b\u{fe00}r", "b\\u{fe00}r"),
            ("b\"r", "b\\\"r"),
            ("b'r", "b\\'r"),
            ("b\\r", "b\\\\r"),
            ("br", "br"),
            ("abc /def?x=1", "abc /def?x=1"),
            ("gzip, deflate", "gzip, deflate"),
            ("日本語", "日本語"),
            // trim と ASCII 小文字化後の値が埋め込まれることを固定する。
            ("\u{2028}BR\u{0085}", "br"),
        ];
        for (input, escaped) in cases {
            let error = AnyDecompressor::for_encoding(input)
                .expect_err("未対応の Content-Encoding はエラーになるはず (実装バグ)");
            assert_eq!(
                error.to_string(),
                format!("invalid data: unsupported Content-Encoding: {escaped}"),
                "エラーメッセージのエスケープが異なる (実装バグ): input={input:?}"
            );
        }
    }

    /// チェーン解析は生の制御文字を含む値を固定エラーで拒否し、未対応コーディングは
    /// for_encoding のエラーになる
    #[test]
    fn test_decompress_chain_rejects_untrusted_values_without_raw_display() {
        for value in ["b\u{80}r", "b\u{2028}r"] {
            let error = DecompressorChain::for_encoding_values([value])
                .expect_err("不正な Content-Encoding はエラーになるはず (実装バグ)");
            assert_eq!(
                error.to_string(),
                "invalid Content-Encoding token",
                "ContentEncoding::parse の固定エラーになるはず (実装バグ): value={value:?}"
            );
        }

        let error = DecompressorChain::for_encoding_values(["br"])
            .expect_err("未対応の Content-Encoding はエラーになるはず (実装バグ)");
        assert_eq!(
            error.to_string(),
            "invalid data: unsupported Content-Encoding: br",
            "チェーン経由の未対応コーディングも for_encoding のエラーになるはず (実装バグ)"
        );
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

        let zstd_deflate = shiguredo_zstd::encoder::encode(&deflate)
            .expect("zstd の圧縮は成功するはず (実装バグ)");
        let decoded = decompress_chain_in_chunks(&["gzip, deflate, zstd"], &zstd_deflate, 13, 17)
            .expect("3 段のチェーン展開は成功するはず (実装バグ)");
        assert_eq!(
            decoded, original,
            "3 段のチェーン展開結果が元データと一致するはず (実装バグ)"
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

        // identity ではない 2 つのコーディングを別ヘッダーで送り、受信順が
        // 保たれることを確認する。
        let deflate =
            noflate::zlib::compress(&gzip).expect("deflate の圧縮は成功するはず (実装バグ)");
        let decoded = decompress_chain_in_chunks(&["gzip", "deflate"], &deflate, 13, 17)
            .expect("2 つの非 identity ヘッダーのチェーン展開は成功するはず (実装バグ)");
        assert_eq!(
            decoded, original,
            "2 つの非 identity ヘッダーが受信順に展開されるはず (実装バグ)"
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

    /// チェーンでも不正なデータはエラーになる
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
            match chain.decompress(&data, &mut output) {
                Err(CompressionError::InvalidData(_)) => {}
                other => panic!(
                    "不正なデータは InvalidData になるはず (実装バグ): values={encoding_values:?}, result={other:?}"
                ),
            }
        }
    }

    /// 圧縮ストリーム終端後の追加データを拒否する
    #[test]
    fn test_decompress_chain_rejects_data_after_completion() {
        let original = b"completed compressed stream ".repeat(20);
        let gzip =
            noflate::gzip::compress(&original).expect("gzip の圧縮は成功するはず (実装バグ)");
        let mut chain = DecompressorChain::for_encoding_values(["gzip"])
            .expect("Content-Encoding のチェーン構築は成功するはず (実装バグ)");
        let mut output = vec![0u8; original.len() + 16];
        let status = chain
            .decompress(&gzip, &mut output)
            .expect("完了した gzip ストリームの展開は成功するはず (実装バグ)");
        assert!(
            status.is_complete(),
            "完了した gzip ストリームは Complete を返すはず (実装バグ)"
        );

        let error = chain
            .decompress(b"x", &mut output)
            .expect_err("圧縮ストリーム終端後のデータはエラーになるはず (実装バグ)");
        assert!(
            matches!(error, CompressionError::InvalidData(_)),
            "終端後のデータは InvalidData になるはず (実装バグ): {error:?}"
        );
    }

    /// 未完了の zstd 段へ空入力を渡しても完了扱いにならない
    #[test]
    fn test_decompress_chain_does_not_complete_zstd_on_empty_input() {
        let original = b"zstd empty input guard ".repeat(100);
        let zstd_data = shiguredo_zstd::encoder::encode(&original)
            .expect("zstd の圧縮は成功するはず (実装バグ)");
        let zstd_via_gzip =
            noflate::gzip::compress(&zstd_data).expect("gzip の圧縮は成功するはず (実装バグ)");

        for (values, data) in [
            (&["zstd"][..], zstd_data.as_slice()),
            (&["zstd, gzip"][..], zstd_via_gzip.as_slice()),
        ] {
            let mut chain = DecompressorChain::for_encoding_values(values.iter().copied())
                .expect("Content-Encoding のチェーン構築は成功するはず (実装バグ)");
            let mut output = [0u8; 64];
            let status = chain
                .decompress(&[], &mut output)
                .expect("空入力の呼び出しはエラーにならないはず (実装バグ)");
            assert!(
                !status.is_complete(),
                "未完了の zstd 段は空入力で完了扱いにならないはず (実装バグ): values={values:?}"
            );
            let decoded = decompress_in_chunks_with(&mut chain, data, 13, 17)
                .expect("空入力の後の zstd 展開は成功するはず (実装バグ)");
            assert_eq!(
                decoded, original,
                "空入力の後も zstd の展開結果が元データと一致するはず (実装バグ): values={values:?}"
            );
        }
    }

    /// Content-Encoding のコーディング数には上限がある
    #[test]
    fn test_decompress_chain_rejects_too_many_codings() {
        let values = vec!["gzip"; MAX_CHAIN_STAGES + 1];
        assert!(
            DecompressorChain::for_encoding_values(values).is_err(),
            "上限を超えるコーディング数は拒否されるはず (実装バグ)"
        );
        let values = vec!["gzip"; MAX_CHAIN_STAGES];
        assert!(
            DecompressorChain::for_encoding_values(values).is_ok(),
            "上限以内のコーディング数は受理されるはず (実装バグ)"
        );
    }

    /// チェーン全体の累積入力が上限を超えるとエラーになる
    #[test]
    fn test_decompress_chain_rejects_too_much_total_input() {
        // `None` 段は `for_encoding_values` では作られないテスト用のパススルー。
        let mut chain = DecompressorChain::new(vec![
            AnyDecompressor::None(NoCompression::new()),
            AnyDecompressor::None(NoCompression::new()),
            AnyDecompressor::None(NoCompression::new()),
        ]);
        let chunk = vec![b'x'; 4 * 1024 * 1024];
        let mut output = vec![0u8; 4 * 1024 * 1024];
        // 1 回の入力で初段の入力と中間 2 段の出力の 3 倍が total_data に加算される。
        let chunks = MAX_CHAIN_TOTAL_DATA / (chunk.len() * 3);
        for _ in 0..chunks {
            chain
                .decompress(&chunk, &mut output)
                .expect("上限以内のチェーン展開は成功するはず (実装バグ)");
        }
        let error = chain
            .decompress(&chunk, &mut output)
            .expect_err("チェーン全体の累積入力が上限を超えるとエラーになるはず (実装バグ)");
        assert!(
            matches!(error, CompressionError::InvalidData(_)),
            "チェーン全体の上限超過は InvalidData になるはず (実装バグ): {error:?}"
        );
    }

    /// 段ごとの累積入力が上限を超えるとエラーになる
    #[test]
    fn test_decompress_chain_rejects_too_much_per_stage_input() {
        let mut chain = DecompressorChain::new(vec![AnyDecompressor::None(NoCompression::new())]);
        let chunk = vec![b'x'; 1024 * 1024];
        let mut output = vec![0u8; 1024 * 1024];
        let chunks = MAX_DECOMPRESSED_BODY / chunk.len();
        for _ in 0..chunks {
            chain
                .decompress(&chunk, &mut output)
                .expect("上限以内のチェーン展開は成功するはず (実装バグ)");
        }
        let error = chain
            .decompress(b"x", &mut output)
            .expect_err("段ごとの累積入力が上限を超えるとエラーになるはず (実装バグ)");
        assert!(
            matches!(error, CompressionError::InvalidData(_)),
            "上限超過は InvalidData になるはず (実装バグ): {error:?}"
        );
        assert!(
            error
                .to_string()
                .contains("Content-Encoding data too large"),
            "上限エラーのメッセージが異なる: {error} (実装バグ)"
        );
    }

    /// 完了した段は reset で同じ種類の展開器として再利用できる
    #[test]
    fn test_decompressor_chain_reset_reuses_decompressors() {
        let original = b"reset decompressor chain ".repeat(50);
        let gzip =
            noflate::gzip::compress(&original).expect("gzip の圧縮は成功するはず (実装バグ)");
        let mut chain = DecompressorChain::for_encoding_values(["gzip"])
            .expect("Content-Encoding のチェーン構築は成功するはず (実装バグ)");
        let mut output = vec![0u8; original.len() + 16];
        let status = chain
            .decompress(&gzip, &mut output)
            .expect("1 回目の展開は成功するはず (実装バグ)");
        assert!(
            status.is_complete(),
            "1 回目の展開は完了するはず (実装バグ)"
        );
        assert_eq!(
            &output[..status.produced()],
            original.as_slice(),
            "1 回目の展開結果が元データと一致するはず (実装バグ)"
        );

        chain.reset();
        output.fill(0);
        let status = chain
            .decompress(&gzip, &mut output)
            .expect("reset 後の展開は成功するはず (実装バグ)");
        assert!(
            status.is_complete(),
            "reset 後の展開は完了するはず (実装バグ)"
        );
        assert_eq!(
            &output[..status.produced()],
            original.as_slice(),
            "reset 後の展開結果が元データと一致するはず (実装バグ)"
        );
    }

    /// チェーンの保持データ量に zstd の内部出力が含まれる
    #[test]
    fn test_decompressor_chain_counts_internal_buffered_output() {
        let original = vec![b'x'; 1024 * 1024];
        let compressed = shiguredo_zstd::encoder::encode(&original)
            .expect("zstd の圧縮は成功するはず (実装バグ)");
        let mut chain = DecompressorChain::for_encoding_values(["zstd"])
            .expect("Content-Encoding のチェーン構築は成功するはず (実装バグ)");
        // 実際の decompress 経路で、内部出力が上限を超えたことを検出できるよう
        // 小さい上限に置き換える。
        chain.buffered_limit = 1024;
        let mut output = [0u8; 64];
        let error = chain
            .decompress(&compressed, &mut output)
            .expect_err("内部出力が上限を超える場合はエラーになるはず (実装バグ)");
        assert!(
            matches!(error, CompressionError::InvalidData(_)),
            "上限超過は InvalidData になるはず (実装バグ): {error:?}"
        );
        assert!(
            error
                .to_string()
                .contains("Content-Encoding data too large"),
            "上限エラーのメッセージが異なる: {error} (実装バグ)"
        );
    }

    /// 段の入力バッファは半分以上消費したときだけ前詰めする
    #[test]
    fn test_chain_stage_compacts_only_after_half_consumed() {
        let mut stage = ChainStage {
            decompressor: AnyDecompressor::None(NoCompression::new()),
            input: vec![0u8; 8192],
            input_pos: 1024,
            total_input: 0,
            produced_any: false,
            completed: false,
        };
        stage.compact_if_needed();
        assert_eq!(
            stage.input_pos, 1024,
            "半分未満の消費では前詰めしないはず (実装バグ)"
        );
        assert_eq!(
            stage.input.len(),
            8192,
            "半分未満の消費ではバッファ長を変えないはず (実装バグ)"
        );
        stage.input_pos = 4096;
        stage.compact_if_needed();
        assert_eq!(
            stage.input_pos, 0,
            "半分以上消費したら前詰めするはず (実装バグ)"
        );
        assert_eq!(
            stage.input.len(),
            4096,
            "前詰め後のバッファ長が未消費バイト数と一致するはず (実装バグ)"
        );
    }

    /// 同一入力に連結された複数 zstd フレームは展開できる
    #[test]
    fn test_decompress_chain_zstd_concatenated_frames_in_one_input() {
        let first_original = b"first zstd frame ".repeat(50);
        let second_original = b"second zstd frame ".repeat(50);
        let first = shiguredo_zstd::encoder::encode(&first_original)
            .expect("zstd の圧縮は成功するはず (実装バグ)");
        let second = shiguredo_zstd::encoder::encode(&second_original)
            .expect("zstd の圧縮は成功するはず (実装バグ)");
        let mut data = first;
        data.extend_from_slice(&second);
        let mut expected = first_original.to_vec();
        expected.extend_from_slice(&second_original);

        let mut chain = DecompressorChain::for_encoding_values(["zstd"])
            .expect("Content-Encoding のチェーン構築は成功するはず (実装バグ)");
        let mut output = vec![0u8; expected.len() + 16];
        let status = chain
            .decompress(&data, &mut output)
            .expect("同一入力の zstd フレーム列は展開できるはず (実装バグ)");
        assert!(
            status.is_complete(),
            "zstd フレーム列の展開は完了するはず (実装バグ)"
        );
        assert_eq!(
            &output[..status.produced()],
            expected.as_slice(),
            "zstd フレーム列の展開結果が元データと一致するはず (実装バグ)"
        );
    }

    /// zstd ストリーム終端後の入力は拒否される
    #[test]
    fn test_zstd_rejects_input_after_stream_end() {
        let original = b"zstd stream end ".repeat(50);
        let compressed = shiguredo_zstd::encoder::encode(&original)
            .expect("zstd の圧縮は成功するはず (実装バグ)");
        let mut decompressor = AnyDecompressor::for_encoding("zstd")
            .expect("zstd の展開器を生成できるはず (実装バグ)");
        let mut output = vec![0u8; original.len() + 16];
        let status = decompressor
            .decompress(&compressed, &mut output)
            .expect("zstd の展開は成功するはず (実装バグ)");
        assert!(
            status.is_complete(),
            "zstd ストリームの展開は完了するはず (実装バグ)"
        );
        let error = decompressor
            .decompress(b"x", &mut output)
            .expect_err("zstd ストリーム終端後の入力はエラーになるはず (実装バグ)");
        assert!(
            matches!(error, CompressionError::InvalidData(_)),
            "終端後の入力は InvalidData になるはず (実装バグ): {error:?}"
        );
    }

    /// フレーム境界で分割された複数 zstd フレームは現状エラーになる
    #[test]
    fn test_decompress_chain_rejects_split_zstd_frames() {
        // 現在の ZstdDecompressor は最初のフレーム完了で終了するため、
        // フレーム境界で分割された後続フレームは拒否される。zstd 展開器の
        // 改善時に複数フレームとして展開できるようになる。
        let first = shiguredo_zstd::encoder::encode(&b"first zstd frame ".repeat(50))
            .expect("zstd の圧縮は成功するはず (実装バグ)");
        let second = shiguredo_zstd::encoder::encode(&b"second zstd frame ".repeat(50))
            .expect("zstd の圧縮は成功するはず (実装バグ)");
        let mut chain = DecompressorChain::for_encoding_values(["zstd"])
            .expect("Content-Encoding のチェーン構築は成功するはず (実装バグ)");
        let mut output = vec![0u8; 64 * 1024];
        let status = chain
            .decompress(&first, &mut output)
            .expect("最初の zstd フレームは成功するはず (実装バグ)");
        assert!(
            status.is_complete(),
            "最初の zstd フレームは完了するはず (実装バグ)"
        );
        let error = chain
            .decompress(&second, &mut output)
            .expect_err("分割された後続の zstd フレームは現状エラーになるはず (実装バグ)");
        assert!(
            matches!(error, CompressionError::InvalidData(_)),
            "後続フレームは InvalidData になるはず (実装バグ): {error:?}"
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
