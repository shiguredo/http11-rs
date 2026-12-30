//! multipart/form-data パース (RFC 7578)
//!
//! ## 概要
//!
//! RFC 7578 に基づいた multipart/form-data のパース/生成を提供します。
//!
//! ## 使い方
//!
//! ```rust
//! use shiguredo_http11::multipart::{MultipartParser, Part};
//!
//! // multipart ボディをパース
//! let boundary = "----WebKitFormBoundary";
//! let body = b"------WebKitFormBoundary\r\n\
//!     Content-Disposition: form-data; name=\"field1\"\r\n\r\n\
//!     value1\r\n\
//!     ------WebKitFormBoundary--\r\n";
//!
//! let mut parser = MultipartParser::new(boundary).expect("マルチパートのパースは成功するはず (実装バグ)");
//! parser.feed(body).expect("マルチパートのパースは成功するはず (実装バグ)");
//!
//! while let Some(part) = parser.next_part().expect("マルチパートのパースは成功するはず (実装バグ)") {
//!     println!("name: {:?}", part.name());
//!     println!("body: {:?}", core::str::from_utf8(part.body()));
//! }
//! ```

use crate::content_disposition::ContentDisposition;
use crate::content_type::ContentType;
use crate::validate::{is_token_char, is_valid_field_value, is_valid_header_name, trim_ows};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// multipart パースエラー
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultipartError {
    /// 空の入力
    Empty,
    /// 不正な境界
    InvalidBoundary,
    /// 不正なヘッダー
    InvalidHeader,
    /// 不正なパート
    InvalidPart,
    /// パースが不完全
    Incomplete,
    /// Content-Disposition が欠落している
    /// RFC 7578 Section 4.2: 各パートは Content-Disposition ヘッダーを含まなければならない
    MissingContentDisposition,
    /// Content-Disposition の disposition-type が form-data ではない
    /// RFC 7578 Section 4.2: disposition type は "form-data" でなければならない
    InvalidContentDisposition,
    /// Content-Disposition に name パラメータが欠落している
    /// RFC 7578 Section 4.2: "name" パラメータを含まなければならない
    MissingName,
    /// Content-Type が不正
    InvalidContentType,
    /// 未消費データ長と追加データ長の合計が上限を超えた
    BufferOverflow {
        /// 未消費データ長 + 追加データ長
        size: usize,
        /// 設定された上限
        limit: usize,
    },
}

impl fmt::Display for MultipartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MultipartError::Empty => write!(f, "empty multipart body"),
            MultipartError::InvalidBoundary => write!(f, "invalid boundary"),
            MultipartError::InvalidHeader => write!(f, "invalid part header"),
            MultipartError::InvalidPart => write!(f, "invalid part"),
            MultipartError::Incomplete => write!(f, "incomplete multipart data"),
            MultipartError::MissingContentDisposition => {
                write!(
                    f,
                    "missing Content-Disposition header (RFC 7578 Section 4.2)"
                )
            }
            MultipartError::InvalidContentDisposition => {
                write!(
                    f,
                    "Content-Disposition type must be form-data (RFC 7578 Section 4.2)"
                )
            }
            MultipartError::MissingName => {
                write!(
                    f,
                    "Content-Disposition must contain name parameter (RFC 7578 Section 4.2)"
                )
            }
            MultipartError::InvalidContentType => write!(f, "invalid part Content-Type"),
            MultipartError::BufferOverflow { size, limit } => {
                write!(f, "buffer overflow: size={size}, limit={limit}")
            }
        }
    }
}

impl core::error::Error for MultipartError {}

/// multipart パートを表す構造体
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Content-Disposition
    content_disposition: Option<ContentDisposition>,
    /// Content-Type
    content_type: Option<ContentType>,
    /// その他のヘッダー
    headers: Vec<(String, String)>,
    /// ボディ
    body: Vec<u8>,
}

impl Part {
    /// 新しいパートを作成
    pub fn new(name: &str) -> Self {
        Part {
            content_disposition: Some(
                ContentDisposition::new(crate::content_disposition::DispositionType::FormData)
                    .with_name(name),
            ),
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// ファイルパートを作成
    ///
    /// `content_type` が RFC 9110 Section 8.3 の media-type として不正な場合は
    /// `MultipartError::InvalidContentType` を返す。
    pub fn file(name: &str, filename: &str, content_type: &str) -> Result<Self, MultipartError> {
        let ct =
            ContentType::parse(content_type).map_err(|_| MultipartError::InvalidContentType)?;
        Ok(Part {
            content_disposition: Some(
                ContentDisposition::new(crate::content_disposition::DispositionType::FormData)
                    .with_name(name)
                    .with_filename(filename),
            ),
            content_type: Some(ct),
            headers: Vec::new(),
            body: Vec::new(),
        })
    }

    /// ボディを設定
    pub fn with_body(mut self, body: &[u8]) -> Self {
        self.body = body.to_vec();
        self
    }

    /// Content-Type を設定
    pub fn with_content_type(mut self, content_type: ContentType) -> Self {
        self.content_type = Some(content_type);
        self
    }

    /// パートの名前を取得
    pub fn name(&self) -> Option<&str> {
        self.content_disposition.as_ref()?.name()
    }

    /// ファイル名を取得
    pub fn filename(&self) -> Option<&str> {
        self.content_disposition.as_ref()?.filename()
    }

    /// Content-Disposition を取得
    pub fn content_disposition(&self) -> Option<&ContentDisposition> {
        self.content_disposition.as_ref()
    }

    /// Content-Type を取得
    pub fn content_type(&self) -> Option<&ContentType> {
        self.content_type.as_ref()
    }

    /// ヘッダーを取得
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// ボディを取得
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// ボディを文字列として取得
    pub fn body_str(&self) -> Option<&str> {
        core::str::from_utf8(&self.body).ok()
    }

    /// ファイルパートかどうか
    pub fn is_file(&self) -> bool {
        self.filename().is_some()
    }
}

/// パース済みのパートヘッダー
///
/// パートボディの終端境界待ちの間に、同じヘッダーを再探索・再パースしないために
/// 保持する。検証済みのヘッダーだけを格納し、パートを返すときはフィールドを Part へ
/// move して新たな複製は行わない。
#[derive(Debug, Clone)]
struct ParsedPartHeaders {
    /// Content-Disposition (必須検証済み)
    content_disposition: ContentDisposition,
    /// Content-Type
    content_type: Option<ContentType>,
    /// その他のヘッダー
    headers: Vec<(String, String)>,
    /// パートボディの開始位置 (`buffer` 内の絶対オフセット)
    body_start: usize,
}

/// multipart パーサー
#[derive(Debug, Clone)]
pub struct MultipartParser {
    /// 先頭 boundary delimiter (`--<boundary>`)
    /// 構築時に事前計算しておき、`next_part()` ごとの再生成を避ける
    first_delimiter: Vec<u8>,
    /// パート間 boundary delimiter (`\r\n--<boundary>`)
    /// 構築時に事前計算しておき、`next_part()` ごとの再生成を避ける
    inner_delimiter: Vec<u8>,
    /// バッファ
    buffer: Vec<u8>,
    /// バッファ内の読み取り位置オフセット
    /// `buffer[pos..]` がまだ消費されていない有効領域
    /// 前詰めは `next_part()` がパートを返す直前のしきい値判定と、`feed()` で
    /// 追加後の物理バッファ長が `max_buffer_size` を超える場合に行う
    pos: usize,
    /// パース状態
    state: ParserState,
    /// 完了フラグ
    finished: bool,
    /// バッファ最大サイズ (デフォルト: 10MB)
    max_buffer_size: usize,
    /// パース済みのパートヘッダー
    ///
    /// `InPart` でパートボディの終端境界待ちの `Incomplete` を返すときだけ `Some` で
    /// 保持する。次回 `InPart` の先頭で `take()` し、Part を返す経路ではそのまま Part
    /// へ move する。`Incomplete` 以外の戻り値に進む経路では保持されない。キャッシュ
    /// 保持中に `feed()` が前詰めする場合は `body_start` を drain 量だけ前に移動する
    /// ため、絶対オフセットとして有効なままである。`feed()` は成功・`BufferOverflow`
    /// 失敗を問わず、このキャッシュを破棄しない。
    pending_part_headers: Option<ParsedPartHeaders>,
    /// part ヘッダー終端 (`\r\n\r\n`) 検索の再開位置 (絶対オフセット)
    ///
    /// 断片 feed ごとにヘッダー終端を先頭から再走査すると O(N²) になる。
    /// 前回走査した末尾から `\r\n\r\n` の overlap 分 (3 バイト) を残した再開位置を
    /// 保持し、次回はその位置から再開する。
    /// パース済みヘッダーをキャッシュしている間は参照しない。
    header_scan_offset: usize,
    /// boundary 検索 (`first_delimiter` / `inner_delimiter`) の再開位置 (絶対オフセット)
    ///
    /// 境界が見つからず `Incomplete` を返すときは haystack 末尾から
    /// `needle.len() - 1` バイトの overlap を残した位置を保存する。`InPart` の
    /// ボディ境界検索では `body_start` 以上に揃える。Initial で行頭の境界候補を
    /// 見つけたが直後の 2 バイト判定が完了できないときは、その候補位置を保存する。
    /// 候補直後の transport-padding の走査位置は `padding_scan_offset` に保存し、
    /// 次回は候補探索をスキップして padding の続きから走査する。パートを切り出して
    /// 状態遷移するときは `pos` を保存する。
    ///
    /// Sans I/O で feed が複数回に分かれた場合、毎回 `&self.buffer[self.pos..]` 全体を
    /// 再走査すると O(N²·M) になり、`max_buffer_size` 範囲内でも攻撃者が CPU を
    /// 浪費させる経路を生む。本フィールドにより、境界が見つからない場合の再走査を
    /// 末尾の overlap のみに抑え、境界候補の直後判定待ちでは同じ候補だけを再判定する。
    ///
    /// 検索開始位置は、`Initial` では `padding_scan_offset` が `None` のときに
    /// `max(self.pos, self.boundary_scan_offset)`、`InPart` のボディ境界検索では
    /// `max(body_start, self.boundary_scan_offset)` で算出する (pos が前進した場合は
    /// scan_offset が古いオフセットを指していても無害)。
    boundary_scan_offset: usize,
    /// `Initial` で境界候補の直後の transport-padding 走査を再開する位置 (絶対オフセット)
    ///
    /// 候補直後の 2 バイト判定が完了できず `Incomplete` を返す場合 (padding が 0 バイトの
    /// 場合を含む) に `Some(padded)` を保存する。次回は候補探索と行頭判定をスキップし、
    /// この位置から transport-padding の走査を続ける。`None` のときは padding の再開待ち
    /// ではない。候補位置は `boundary_scan_offset` に保存する。`Some` になるのは `Initial`
    /// だけで、`Incomplete` では保持し、`InPart` / `Finished` への状態遷移と `InvalidPart` で
    /// `None` に戻す。
    padding_scan_offset: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParserState {
    /// 初期状態 (最初の境界を待機)
    Initial,
    /// パート本体をパース中
    InPart,
    /// inner_delimiter (`\r\n--<boundary>`) 直後の 2 バイト (`--` または `\r\n`) を待機中
    ///
    /// Part 返却後に `--` (close-delimiter) / `\r\n` (次パート区切り) のどちらが
    /// 続くか判定できないまま buffer が尽きたケースで使う。次回 `next_part()` 呼び出し時に
    /// 2 バイト揃ったら `Finished` か `InPart` に遷移する。
    AfterInnerDelimiter,
    /// 終了境界を検出
    Finished,
}

/// RFC 2046 Section 5.1.1: boundary で許可される文字
fn is_valid_boundary_char(b: u8) -> bool {
    matches!(b,
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' |
        b'\'' | b'(' | b')' | b'+' | b'_' | b',' | b'-' | b'.' |
        b'/' | b':' | b'=' | b'?' | b' '
    )
}

/// RFC 2046 Section 5.1.1: boundary の検証
fn is_valid_boundary(boundary: &str) -> bool {
    let bytes = boundary.as_bytes();
    // 1-70 文字
    if bytes.is_empty() || bytes.len() > 70 {
        return false;
    }
    // 許可された文字のみ
    if !bytes.iter().all(|&b| is_valid_boundary_char(b)) {
        return false;
    }
    // 末尾スペース不可
    bytes.last() != Some(&b' ')
}

impl MultipartParser {
    /// 新しいパーサーを作成
    ///
    /// バッファ上限は 10MB。変更する場合は `with_max_buffer_size()` を使用する。
    pub fn new(boundary: &str) -> Result<Self, MultipartError> {
        if !is_valid_boundary(boundary) {
            return Err(MultipartError::InvalidBoundary);
        }
        let boundary_bytes = boundary.as_bytes();
        let mut first_delimiter = Vec::with_capacity(2 + boundary_bytes.len());
        first_delimiter.extend_from_slice(b"--");
        first_delimiter.extend_from_slice(boundary_bytes);

        let mut inner_delimiter = Vec::with_capacity(4 + boundary_bytes.len());
        inner_delimiter.extend_from_slice(b"\r\n--");
        inner_delimiter.extend_from_slice(boundary_bytes);

        Ok(MultipartParser {
            first_delimiter,
            inner_delimiter,
            buffer: Vec::new(),
            pos: 0,
            state: ParserState::Initial,
            finished: false,
            max_buffer_size: 10 * 1024 * 1024,
            pending_part_headers: None,
            header_scan_offset: 0,
            boundary_scan_offset: 0,
            padding_scan_offset: None,
        })
    }

    /// バッファ最大サイズを設定
    ///
    /// `max_buffer_size` は未消費データ長 (`buffer.len() - pos`) に適用し、
    /// `feed` は未消費データ長 + 追加データ長が上限を超える場合に
    /// `BufferOverflow` を返す。
    /// 物理バッファ長 (`buffer.len()`) も上限以下に収めるため、追加後の
    /// 物理バッファ長が上限を超える場合は消費済みの先頭部分を前詰めしてから
    /// 追加する。
    /// `Vec` の伸長時に `len` 以上の容量を確保することがあり、`drain` でも
    /// `capacity` は縮小されないため、割り当てメモリ量の上限を保証するものでは
    /// ない。
    /// データ投入前に設定することを前提とする。投入後に上限を下げた場合、
    /// `buffer.len()` が上限を超えたままになり得る。`BufferOverflow` を返す
    /// `feed` は前詰めを行わないため、超過した状態がすぐには解消されない
    /// ことがある。
    pub fn with_max_buffer_size(mut self, max_buffer_size: usize) -> Self {
        self.max_buffer_size = max_buffer_size;
        self
    }

    /// データを追加
    ///
    /// 未消費データ長 (`buffer.len() - pos`) + `data.len()` が `max_buffer_size` を
    /// 超える場合は `MultipartError::BufferOverflow` を返し、バッファとオフセットは
    /// 変更しない。上限判定は未消費データ長に対して行う。
    /// 上限内でも、追加後の物理バッファ長 (`buffer.len() + data.len()`) が
    /// `max_buffer_size` を超える場合は、消費済みの先頭部分を前詰めしてから追加し、
    /// 成功後の `buffer.len()` を `max_buffer_size` 以下に保つ。
    pub fn feed(&mut self, data: &[u8]) -> Result<(), MultipartError> {
        let effective = self.buffer.len() - self.pos;
        let new_size = effective.saturating_add(data.len());
        // エラー時にバッファとオフセットを変更しない契約のため、前詰めより先に
        // 未消費データ長で上限を判定する。
        if new_size > self.max_buffer_size {
            return Err(MultipartError::BufferOverflow {
                size: new_size,
                limit: self.max_buffer_size,
            });
        }
        // 未消費データ長は上限内だが、追加後の物理バッファ長が上限を超える場合は
        // 消費済みの先頭部分を前詰めしてから追加する。
        // 既知の制約: drain は残りの buffer.len() - pos バイトを前に移動するため、
        // pos が小さく buffer.len() が上限付近のとき、小さな feed ごとにこの前詰めが
        // 起き、1 回で最大 max_buffer_size バイト程度を移動する。buffer.len() を
        // 上限以下に保つためのトレードオフであり、改善には ring buffer などの
        // バッファ表現の変更が必要である。
        if self.buffer.len().saturating_add(data.len()) > self.max_buffer_size {
            self.drain_consumed();
        }
        self.buffer.extend_from_slice(data);
        Ok(())
    }

    /// 消費済みの先頭部分を前詰めする
    ///
    /// `pos` を 0 に戻し、絶対オフセットの走査位置と
    /// `pending_part_headers.body_start` を drain 量だけ前に移動する。
    /// `next_part` のしきい値前詰めと `feed` の強制前詰めの両方から呼ぶ。
    fn drain_consumed(&mut self) {
        // 呼び出し元は pos > 0 を保証するが、防御的に早期 return する。
        if self.pos == 0 {
            return;
        }
        let drained = self.pos;
        self.buffer.drain(..drained);
        self.pos = 0;
        self.boundary_scan_offset = self.boundary_scan_offset.saturating_sub(drained);
        self.header_scan_offset = self.header_scan_offset.saturating_sub(drained);
        if let Some(offset) = self.padding_scan_offset {
            // 現状の状態遷移では padding_scan_offset が Some のまま pos > 0 には
            // ならないが、将来の状態遷移変更に備えて補正する。
            self.padding_scan_offset = Some(offset.saturating_sub(drained));
        }
        if let Some(pending) = self.pending_part_headers.as_mut() {
            pending.body_start = pending.body_start.saturating_sub(drained);
        }
    }

    /// パースが完了したかどうか
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// ヘッダー終端を探してパートヘッダーをパースする
    ///
    /// `header_search_start` から `\r\n\r\n` を探し、見つかった場合は検証済みの
    /// パートヘッダーとボディ開始位置を返す。見つからなかった場合は `Ok(None)` を
    /// 返し、`header_scan_offset` の更新は呼び出し側に任せる。
    /// ただし、ヘッダー部の先頭が空行の場合は探索より前に
    /// `MissingContentDisposition` を返す。
    ///
    /// `header_search_start` はヘッダー終端探索の再開位置であり、ヘッダー先頭では
    /// ない。ヘッダー部は `self.pos` から終端までをパースする。
    /// `header_search_start >= self.pos` かつ `header_search_start <= self.buffer.len()` を
    /// 前提とする。
    ///
    /// ヘッダー部の先頭が空行の場合は、ヘッダー部が空であるとして
    /// `MissingContentDisposition` を返す。
    fn parse_part_headers(
        &self,
        header_search_start: usize,
    ) -> Result<Option<ParsedPartHeaders>, MultipartError> {
        // RFC 2046 Section 5.1: boundary delimiter line の後、各パートは
        // ヘッダー部、空行、ボディからなる。Section 5.1.1: boundary delimiter は
        // 2 つの CRLF で終端する場合はヘッダー部がない。したがって
        // `self.buffer[self.pos..]` が空行 (`\r\n`) で始まる場合はヘッダー部が空であり、
        // 後続の行をヘッダーとして解析してはならない。
        // RFC 2046 Section 5.1 自体は空のヘッダー部を許容するが、RFC 7578 Section 4.2 は
        // 各パートが `Content-Disposition` ヘッダーを含むことを MUST とするため、
        // 本パーサーは空のヘッダー部を `MissingContentDisposition` で拒否する。
        // この判定は `\r\n\r\n` 探索とヘッダー行のループより前に置き、
        // `header_scan_offset` を進めない。
        // 本実装は本リリース時点の RFC 2046 / RFC 7578 に基づく。将来の RFC 改訂や
        // erratum で規則が変わる可能性がある。
        if self.buffer[self.pos..].starts_with(b"\r\n") {
            return Err(MultipartError::MissingContentDisposition);
        }

        let view = &self.buffer[header_search_start..];
        let Some(header_end_rel) = find_bytes(view, b"\r\n\r\n") else {
            return Ok(None);
        };

        let header_end = header_search_start + header_end_rel;
        let header_bytes = &self.buffer[self.pos..header_end];
        let body_start = header_end + 4;

        // ヘッダーをパース
        let headers_str =
            core::str::from_utf8(header_bytes).map_err(|_| MultipartError::InvalidHeader)?;

        let mut content_disposition = None;
        let mut content_type = None;
        let mut headers = Vec::new();

        for line in headers_str.split("\r\n") {
            // 空行は先頭の早期 return と \r\n\r\n 探索により通常は現れない。
            // 現れた場合はヘッダー行として受理せず InvalidHeader にする (防御的分岐)。
            let (name, value) = line.split_once(':').ok_or(MultipartError::InvalidHeader)?;
            let value = trim_ows(value);

            // field-name は RFC 9110 Section 5.6.2 の token として検証する。HTTP の
            // field-name 検証と同じ token に揃えるためであり、RFC 5322 Section 3.6.8 の
            // ftext より厳しい意図的な制限である。field-value も RFC 9110 Section 5.5 の
            // 文字集合で検証し、不正な名前や制御文字を拒否する。
            // RFC 5322 Section 2.2 / 3.6.8 は field-name の直後に `:` を置き、
            // field-name に SP / HTAB を含めない。本パーサーは folding (Section 2.2.3) を
            // unfolded 形式へ展開する処理を実装せず、行頭 WSP の行を独立ヘッダーとして
            // 受理しない。折り返しヘッダーを別フィールドと誤解釈するのを避けるためである。
            // RFC 5322 Section 4 は obsolete syntax の受理を MUST とするが、本パーサーは
            // Section 4.2 の obs-FWS と Section 4.5.8 の colon 前の空白を意図的に受理しない。
            // 本実装は本リリース時点の RFC 5322 / RFC 9110 に基づく。将来の RFC 改訂や
            // erratum で規則が変更される可能性がある。
            if !is_valid_header_name(name) {
                return Err(MultipartError::InvalidHeader);
            }
            if !is_valid_field_value(value) {
                return Err(MultipartError::InvalidHeader);
            }

            if name.eq_ignore_ascii_case("Content-Disposition") {
                // Content-Disposition は単一値として公開する。重複行を先勝ち・後勝ちで
                // 解釈すると受信者ごとに結果が変わるため、同じ値の重複も拒否する。
                if content_disposition.is_some() {
                    return Err(MultipartError::InvalidHeader);
                }
                content_disposition = Some(
                    ContentDisposition::parse(value).map_err(|_| MultipartError::InvalidHeader)?,
                );
            } else if name.eq_ignore_ascii_case("Content-Type") {
                // Content-Type も単一値として公開する。大文字小文字を無視した同名行の
                // 重複を拒否する。
                if content_type.is_some() {
                    return Err(MultipartError::InvalidHeader);
                }
                content_type =
                    Some(ContentType::parse(value).map_err(|_| MultipartError::InvalidHeader)?);
            } else {
                // その他のパートヘッダーは同名の重複も出現順に保持する。RFC 7578
                // Section 4.8 は Content-Type / Content-Disposition / 限定的に認められる
                // Content-Transfer-Encoding 以外のヘッダーを無視することを MUST とするが、
                // Part::headers が全出現を返す既存の公開挙動を維持し、無視の判断は
                // 呼び出し側に委ねる。
                headers.push((name.to_string(), value.to_string()));
            }
        }

        // RFC 7578 Section 4.2: 各パートは Content-Disposition ヘッダーを
        // 含まなければならない (MUST)
        let content_disposition =
            content_disposition.ok_or(MultipartError::MissingContentDisposition)?;

        // RFC 7578 Section 4.2: disposition type は "form-data" でなければならない (MUST)
        if !content_disposition.is_form_data() {
            return Err(MultipartError::InvalidContentDisposition);
        }

        // RFC 7578 Section 4.2: "name" パラメータを含まなければならない (MUST)
        if content_disposition.name().is_none() {
            return Err(MultipartError::MissingName);
        }

        Ok(Some(ParsedPartHeaders {
            content_disposition,
            content_type,
            headers,
            body_start,
        }))
    }

    /// 次のパートを取得
    pub fn next_part(&mut self) -> Result<Option<Part>, MultipartError> {
        if self.finished {
            return Ok(None);
        }

        loop {
            match self.state {
                ParserState::Initial => {
                    // 最初の境界を探す。RFC 2046 Section 5.1.1 では最初の境界は
                    // バッファ先頭 (preamble なし) または CRLF の直後 (preamble あり) に
                    // 限られる。行頭でない一致は preamble の一部として読み飛ばす。
                    // 前回の検索再開位置 `boundary_scan_offset` から再開することで断片入力時の
                    // 再走査を抑える。
                    // 本実装は本リリース時点の RFC 2046 Section 5.1.1 と RFC 7578
                    // Section 4.1 に基づく。将来の RFC 改訂や erratum で規則が変更される
                    // 可能性がある。
                    // padding の途中から再開する場合は、検証済みの候補を再探索せず
                    // 走査済みの位置から続ける。候補位置は `boundary_scan_offset` が
                    // 保持している。
                    let mut padded = match self.padding_scan_offset {
                        Some(padding_offset) => padding_offset,
                        None => {
                            let mut search_start = self.pos.max(self.boundary_scan_offset);
                            loop {
                                let view = &self.buffer[search_start..];
                                let Some(rel_pos) = find_bytes(view, &self.first_delimiter) else {
                                    // 行頭の境界が見つからなかった。haystack 末尾近くで
                                    // overlap が起きる可能性があるので `needle.len() - 1`
                                    // 分の overlap を残して次回再開位置を保存する。
                                    let overlap = self.first_delimiter.len().saturating_sub(1);
                                    self.boundary_scan_offset =
                                        self.buffer.len().saturating_sub(overlap);
                                    return Err(MultipartError::Incomplete);
                                };
                                let candidate = search_start + rel_pos;
                                let at_line_start = candidate == 0
                                    || (candidate >= 2
                                        && &self.buffer[candidate - 2..candidate] == b"\r\n");
                                if !at_line_start {
                                    // delimiter は `--` で始まり boundary に CR/LF は含まれない。
                                    // 一致の内部から始まる候補が行頭になることはないため、
                                    // 候補の次から検索を続けても有効候補を取りこぼさない。
                                    search_start = candidate + 1;
                                    continue;
                                }

                                // 候補が見つかったら、その位置を保存して padding の
                                // 走査に進む。次回 feed で 2 バイト判定が完了できない
                                // 場合は候補探索をスキップして padding 走査を再開する。
                                self.boundary_scan_offset = candidate;
                                break candidate + self.first_delimiter.len();
                            }
                        }
                    };

                    // RFC 2046 Section 5.1.1: `dash-boundary transport-padding CRLF body-part`
                    // または close-delimiter (`dash-boundary "--"`)。transport-padding は
                    // `*LWSP-char` (SP / HTAB)。RFC 2046 Section 5.1.1 は受信者が
                    // transport-padding を扱えることを MUST としているため、
                    // 本実装は SP / HTAB を受理する。
                    // 将来 RFC 改訂で transport-padding が拡張される可能性がある。
                    while padded < self.buffer.len() && matches!(self.buffer[padded], b' ' | b'\t')
                    {
                        padded += 1;
                    }
                    if self.buffer.len() < padded + 2 {
                        // 判定 2 バイトが不足。`pos` を進めずに次回 feed を待つ。
                        // 次回は padding の走査済み位置から続けるため、
                        // `padding_scan_offset` に保存する。候補位置は
                        // `boundary_scan_offset` に保持している。
                        self.padding_scan_offset = Some(padded);
                        return Err(MultipartError::Incomplete);
                    }
                    let head = &self.buffer[padded..padded + 2];
                    if head == b"\r\n" {
                        self.pos = padded + 2;
                        // 状態遷移したので scan_offset を pos に揃え、padding の再開待ちを解除する
                        self.boundary_scan_offset = self.pos;
                        self.header_scan_offset = self.pos;
                        self.padding_scan_offset = None;
                        self.state = ParserState::InPart;
                        // 外側の状態ループで InPart を処理する。
                        continue;
                    } else if head == b"--" {
                        // 終了境界
                        self.state = ParserState::Finished;
                        self.finished = true;
                        self.padding_scan_offset = None;
                        return Ok(None);
                    } else {
                        // CRLF でも `--` でもない場合は RFC 2046 Section 5.1.1 違反。
                        // 旧実装は `starts_with(b"\r\n")` スキップを経由して
                        // そのまま `InPart` に遷移していたが、これは
                        // multipart parser differential の足場になっていた。
                        self.padding_scan_offset = None;
                        return Err(MultipartError::InvalidPart);
                    }
                }
                ParserState::InPart => {
                    // パース済みヘッダーがキャッシュされている場合は、ヘッダー終端の
                    // 再探索と再パースをせず、ボディ境界の検索だけを再開する。先頭で
                    // take するため、Incomplete 以外の戻り値へ進む場合はここで破棄される。
                    let pending = if let Some(pending) = self.pending_part_headers.take() {
                        pending
                    } else {
                        // ヘッダーとボディの区切りを前回の走査位置から探す。
                        // drain 時に header_scan_offset も補正しているため、必ず pos 以上かつ
                        // buffer 長以下になる。
                        let header_search_start = self.pos.max(self.header_scan_offset);
                        let Some(pending) = self.parse_part_headers(header_search_start)? else {
                            // ヘッダー終端 (CRLF CRLF) が見つからなかった。
                            // 部分一致に備えて末尾 3 バイトを含む位置まで走査済みとして記録する。
                            self.header_scan_offset =
                                self.buffer.len().saturating_sub(3).max(self.pos);
                            return Err(MultipartError::Incomplete);
                        };
                        pending
                    };

                    // 次の境界を探す。body_start は絶対オフセット、相対位置で検索。
                    // 前回の検索再開位置 `boundary_scan_offset` から再開して断片
                    // 入力時の O(N²·M) 再走査を回避する (body_start 以上に揃える)。
                    let body_start = pending.body_start;
                    let search_start = body_start.max(self.boundary_scan_offset);
                    let body_view = &self.buffer[search_start..];
                    if let Some(body_end_rel) = find_bytes(body_view, &self.inner_delimiter) {
                        let body_end = search_start + body_end_rel;
                        // パートのボディは所有権移転で 1 回だけコピーする
                        let body = self.buffer[body_start..body_end].to_vec();

                        // 終了境界または次パート区切りを判定。
                        // 内部デリミタ直後に transport-padding (SP/HTAB) をスキップする。
                        let after_delim = body_end + self.inner_delimiter.len();
                        let mut padded = after_delim;
                        while padded < self.buffer.len()
                            && matches!(self.buffer[padded], b' ' | b'\t')
                        {
                            padded += 1;
                        }
                        if self.buffer.len() >= padded + 2 {
                            if &self.buffer[padded..padded + 2] == b"--" {
                                self.finished = true;
                                self.state = ParserState::Finished;
                            } else if &self.buffer[padded..padded + 2] == b"\r\n" {
                                self.pos = padded + 2;
                            } else {
                                // RFC 2046 Section 5.1.1 違反。パース済みヘッダーは
                                // この return で破棄し、既存の state / pos の挙動を維持する。
                                return Err(MultipartError::InvalidPart);
                            }
                        } else {
                            // transport-padding の途中で buffer が尽きた。
                            // 次回 feed 後に判定できるよう AfterInnerDelimiter に遷移する。
                            self.pos = padded;
                            self.state = ParserState::AfterInnerDelimiter;
                        }
                        // 次のパート検索は新しい開始位置から行うので scan_offset を pos に揃える
                        self.boundary_scan_offset = self.pos;
                        self.header_scan_offset = self.pos;

                        // 累積コピー量を amortized O(N) に抑える前詰め
                        // このしきい値前詰めの発動条件は `pos` が物理バッファの
                        // 過半を超えたときのみ (feed の強制前詰めは別経路)
                        if self.pos > self.buffer.len() / 2 {
                            self.drain_consumed();
                        }

                        // キャッシュは clone せず Part のフィールドへ move する。
                        let ParsedPartHeaders {
                            content_disposition,
                            content_type,
                            headers,
                            ..
                        } = pending;

                        return Ok(Some(Part {
                            content_disposition: Some(content_disposition),
                            content_type,
                            headers,
                            body,
                        }));
                    } else {
                        // boundary が見つからなかった。haystack 末尾近くで
                        // overlap が起きる可能性があるので `needle.len() - 1`
                        // 分の overlap を残して次回再開位置を保存する。
                        let overlap = self.inner_delimiter.len().saturating_sub(1);
                        self.boundary_scan_offset =
                            self.buffer.len().saturating_sub(overlap).max(body_start);
                        // 次のフィードで同じパース結果を使い回すため、パース済みヘッダーを
                        // キャッシュへ戻す。ヘッダー終端の再探索は行わない。
                        self.pending_part_headers = Some(pending);
                        return Err(MultipartError::Incomplete);
                    }
                }
                ParserState::AfterInnerDelimiter => {
                    // inner_delimiter (`\r\n--<boundary>`) 直後の 2 バイトを判定する。
                    // `pos` は `inner_delimiter` の直後または transport-padding の
                    // 途中を指す。まず transport-padding をスキップする。
                    let mut padded = self.pos;
                    while padded < self.buffer.len() && matches!(self.buffer[padded], b' ' | b'\t')
                    {
                        padded += 1;
                    }
                    if self.buffer.len() < padded + 2 {
                        // transport-padding の途中で buffer が尽きた。
                        // pos を進めて次回 feed 後に続きを判定する。
                        self.pos = padded;
                        return Err(MultipartError::Incomplete);
                    }
                    let head = &self.buffer[padded..padded + 2];
                    if head == b"--" {
                        self.finished = true;
                        self.state = ParserState::Finished;
                        return Ok(None);
                    } else if head == b"\r\n" {
                        self.pos = padded + 2;
                        self.boundary_scan_offset = self.pos;
                        self.header_scan_offset = self.pos;
                        self.state = ParserState::InPart;
                        continue;
                    } else {
                        // RFC 2046 Section 5.1.1: delimiter 直後は close-delimiter (`--`) か
                        // 次パートの transport-padding + CRLF のいずれか。それ以外は不正。
                        // `InvalidBoundary` は boundary 文字列自体の構文不正専用で使い分ける。
                        return Err(MultipartError::InvalidPart);
                    }
                }
                ParserState::Finished => {
                    return Ok(None);
                }
            }
        }
    }
}

/// multipart ボディビルダー
#[derive(Debug, Clone)]
pub struct MultipartBuilder {
    /// 境界文字列
    boundary: String,
    /// パート
    parts: Vec<Part>,
}

impl MultipartBuilder {
    /// 乱数値を受け取って境界を生成する
    ///
    /// Sans I/O の原則に従い、乱数生成は呼び出し側の責任となる。
    ///
    /// # 例
    ///
    /// ```
    /// use shiguredo_http11::multipart::MultipartBuilder;
    ///
    /// // 乱数値を渡して境界を生成
    /// let builder = MultipartBuilder::new(12345678901234567890);
    /// assert!(builder.boundary().starts_with("----FormBoundary"));
    /// ```
    pub fn new(random_value: u64) -> Self {
        let boundary = alloc::format!("----FormBoundary{}", random_value);
        MultipartBuilder {
            boundary,
            parts: Vec::new(),
        }
    }

    /// 境界を指定して作成
    pub fn with_boundary(boundary: &str) -> Result<Self, MultipartError> {
        if !is_valid_boundary(boundary) {
            return Err(MultipartError::InvalidBoundary);
        }
        Ok(MultipartBuilder {
            boundary: boundary.to_string(),
            parts: Vec::new(),
        })
    }

    /// 境界文字列を取得
    pub fn boundary(&self) -> &str {
        &self.boundary
    }

    /// Content-Type ヘッダー値を取得
    ///
    /// RFC 9110 Section 5.6.6: boundary が token に該当しない場合は quoted-string で囲む
    pub fn content_type(&self) -> String {
        if self.boundary.bytes().all(is_token_char) {
            alloc::format!("multipart/form-data; boundary={}", self.boundary)
        } else {
            alloc::format!("multipart/form-data; boundary=\"{}\"", self.boundary)
        }
    }

    /// テキストフィールドを追加
    pub fn text_field(mut self, name: &str, value: &str) -> Self {
        let part = Part::new(name).with_body(value.as_bytes());
        self.parts.push(part);
        self
    }

    /// ファイルフィールドを追加
    pub fn file_field(
        mut self,
        name: &str,
        filename: &str,
        content_type: &str,
        data: &[u8],
    ) -> Result<Self, MultipartError> {
        let part = Part::file(name, filename, content_type)?.with_body(data);
        self.parts.push(part);
        Ok(self)
    }

    /// パートを追加
    pub fn part(mut self, part: Part) -> Self {
        self.parts.push(part);
        self
    }

    /// ボディをビルド
    pub fn build(&self) -> Vec<u8> {
        let mut result = Vec::new();

        for part in &self.parts {
            // 境界
            result.extend_from_slice(b"--");
            result.extend_from_slice(self.boundary.as_bytes());
            result.extend_from_slice(b"\r\n");

            // Content-Disposition
            if let Some(cd) = &part.content_disposition {
                result.extend_from_slice(b"Content-Disposition: ");
                result.extend_from_slice(cd.to_string().as_bytes());
                result.extend_from_slice(b"\r\n");
            }

            // Content-Type
            if let Some(ct) = &part.content_type {
                result.extend_from_slice(b"Content-Type: ");
                result.extend_from_slice(ct.to_string().as_bytes());
                result.extend_from_slice(b"\r\n");
            }

            // その他のヘッダー
            for (name, value) in &part.headers {
                result.extend_from_slice(name.as_bytes());
                result.extend_from_slice(b": ");
                result.extend_from_slice(value.as_bytes());
                result.extend_from_slice(b"\r\n");
            }

            // ヘッダーとボディの区切り
            result.extend_from_slice(b"\r\n");

            // ボディ
            result.extend_from_slice(&part.body);
            result.extend_from_slice(b"\r\n");
        }

        // 終了境界
        result.extend_from_slice(b"--");
        result.extend_from_slice(self.boundary.as_bytes());
        result.extend_from_slice(b"--\r\n");

        result
    }
}

/// バイト列から部分列を検索
///
/// 実装は「needle の先頭バイト一致点を `iter().position()` で skip し、
/// 一致したら needle 全体を比較する」 first-byte skip 方式。最悪計算量は
/// O(N·M) のままだが、needle が稀なバイト (multipart boundary は `\r` で
/// 始まる) で始まるケースでは比較スキップにより定数倍を削減できる。
///
/// `memchr` クレートは導入しない (CLAUDE.md「依存は最小限」)。
fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }

    let first = needle[0];
    let max_start = haystack.len() - needle.len();
    let mut i = 0;
    while i <= max_start {
        // 次の最初のバイト一致点までジャンプ
        let remaining = &haystack[i..=max_start];
        let offset = remaining.iter().position(|&b| b == first)?;
        i += offset;
        if &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple() {
        let boundary = "----WebKitFormBoundary";
        let body = b"------WebKitFormBoundary\r\n\
            Content-Disposition: form-data; name=\"field1\"\r\n\r\n\
            value1\r\n\
            ------WebKitFormBoundary--\r\n";

        let mut parser =
            MultipartParser::new(boundary).expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(body)
            .expect("マルチパートのパースは成功するはず (実装バグ)");

        let part = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(part.name(), Some("field1"));
        assert_eq!(part.body_str(), Some("value1"));

        assert!(
            parser
                .next_part()
                .expect("マルチパートのパースは成功するはず (実装バグ)")
                .is_none()
        );
    }

    #[test]
    fn test_parse_multiple_parts() {
        let boundary = "boundary";
        let body = b"--boundary\r\n\
            Content-Disposition: form-data; name=\"field1\"\r\n\r\n\
            value1\r\n\
            --boundary\r\n\
            Content-Disposition: form-data; name=\"field2\"\r\n\r\n\
            value2\r\n\
            --boundary--\r\n";

        let mut parser =
            MultipartParser::new(boundary).expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(body)
            .expect("マルチパートのパースは成功するはず (実装バグ)");

        let part1 = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(part1.name(), Some("field1"));
        assert_eq!(part1.body_str(), Some("value1"));

        let part2 = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(part2.name(), Some("field2"));
        assert_eq!(part2.body_str(), Some("value2"));

        assert!(
            parser
                .next_part()
                .expect("マルチパートのパースは成功するはず (実装バグ)")
                .is_none()
        );
    }

    #[test]
    fn test_parse_with_file() {
        let boundary = "boundary";
        let body = b"--boundary\r\n\
            Content-Disposition: form-data; name=\"file\"; filename=\"test.txt\"\r\n\
            Content-Type: text/plain\r\n\r\n\
            file content\r\n\
            --boundary--\r\n";

        let mut parser =
            MultipartParser::new(boundary).expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(body)
            .expect("マルチパートのパースは成功するはず (実装バグ)");

        let part = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(part.name(), Some("file"));
        assert_eq!(part.filename(), Some("test.txt"));
        assert!(part.is_file());
        assert_eq!(part.body_str(), Some("file content"));
        assert!(part.content_type().is_some());
    }

    #[test]
    fn test_builder_simple() {
        let body = MultipartBuilder::with_boundary("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .text_field("field1", "value1")
            .build();

        let expected = b"--boundary\r\n\
            Content-Disposition: form-data; name=\"field1\"\r\n\r\n\
            value1\r\n\
            --boundary--\r\n";

        assert_eq!(body, expected);
    }

    #[test]
    fn test_builder_with_file() {
        let body = MultipartBuilder::with_boundary("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .file_field("file", "test.txt", "text/plain", b"content")
            .expect("Content-Type の検証は成功するはず (実装バグ)")
            .build();

        let body_str = String::from_utf8_lossy(&body);
        assert!(
            body_str
                .contains("Content-Disposition: form-data; name=\"file\"; filename=\"test.txt\"")
        );
        assert!(body_str.contains("Content-Type: text/plain"));
        assert!(body_str.contains("content"));
    }

    #[test]
    fn test_roundtrip() {
        let original_body = MultipartBuilder::with_boundary("test-boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .text_field("name", "John")
            .text_field("age", "30")
            .file_field("photo", "photo.jpg", "image/jpeg", b"\xFF\xD8\xFF\xE0")
            .expect("Content-Type の検証は成功するはず (実装バグ)")
            .build();

        let mut parser = MultipartParser::new("test-boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(&original_body)
            .expect("マルチパートのパースは成功するはず (実装バグ)");

        let part1 = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(part1.name(), Some("name"));
        assert_eq!(part1.body_str(), Some("John"));

        let part2 = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(part2.name(), Some("age"));
        assert_eq!(part2.body_str(), Some("30"));

        let part3 = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(part3.name(), Some("photo"));
        assert_eq!(part3.filename(), Some("photo.jpg"));
        assert_eq!(part3.body(), b"\xFF\xD8\xFF\xE0");

        assert!(
            parser
                .next_part()
                .expect("マルチパートのパースは成功するはず (実装バグ)")
                .is_none()
        );
    }

    #[test]
    fn test_content_type() {
        let builder = MultipartBuilder::with_boundary("abc123")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(
            builder.content_type(),
            "multipart/form-data; boundary=abc123"
        );
    }

    #[test]
    fn test_part_new() {
        let part = Part::new("field").with_body(b"value");
        assert_eq!(part.name(), Some("field"));
        assert_eq!(part.body(), b"value");
        assert!(!part.is_file());
    }

    #[test]
    fn test_part_file() {
        let part = Part::file("upload", "file.txt", "text/plain")
            .expect("Content-Type の検証は成功するはず (実装バグ)")
            .with_body(b"data");
        assert_eq!(part.name(), Some("upload"));
        assert_eq!(part.filename(), Some("file.txt"));
        assert!(part.is_file());
        assert!(part.content_type().is_some());
    }

    #[test]
    fn test_find_bytes() {
        assert_eq!(find_bytes(b"hello world", b"world"), Some(6));
        assert_eq!(find_bytes(b"hello", b"x"), None);
        assert_eq!(find_bytes(b"hello", b""), Some(0));
        assert_eq!(find_bytes(b"", b"x"), None);
    }

    #[test]
    fn test_binary_content() {
        let binary_data = vec![0x00, 0xFF, 0x10, 0x20];
        let body = MultipartBuilder::with_boundary("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .file_field(
                "data",
                "binary.bin",
                "application/octet-stream",
                &binary_data,
            )
            .expect("Content-Type の検証は成功するはず (実装バグ)")
            .build();

        let mut parser = MultipartParser::new("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(&body)
            .expect("マルチパートのパースは成功するはず (実装バグ)");

        let part = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(part.body(), &binary_data);
    }

    #[test]
    fn test_try_new_valid_boundary() {
        // RFC 2046 Section 5.1.1: 有効な boundary
        assert!(MultipartParser::new("simple").is_ok());
        assert!(MultipartParser::new("a-b_c.d").is_ok());
        assert!(MultipartParser::new("with space").is_ok());
        assert!(MultipartParser::new("----WebKitFormBoundary").is_ok());
    }

    #[test]
    fn test_try_new_invalid_boundary() {
        // RFC 2046 Section 5.1.1: 無効な boundary
        // 空
        assert!(MultipartParser::new("").is_err());
        // 71 文字以上
        assert!(MultipartParser::new(&"a".repeat(71)).is_err());
        // 末尾スペース
        assert!(MultipartParser::new("boundary ").is_err());
        // 許可されない文字
        assert!(MultipartParser::new("bound\x00ary").is_err());
        assert!(MultipartParser::new("bound*ary").is_err());
    }

    #[test]
    fn test_builder_try_with_boundary() {
        assert!(MultipartBuilder::with_boundary("valid-boundary").is_ok());
        assert!(MultipartBuilder::with_boundary("").is_err());
    }

    /// 多数パートを順次パースしたときに `buffer.drain` が発動して
    /// 物理バッファ長が累積入力長より十分小さくなることを検証する
    /// `buffer` / `pos` は非公開のためこのテストはモジュール内に置く
    #[test]
    fn test_parser_drain_keeps_buffer_small() {
        let boundary = "drain-boundary";
        let parts_count = 32;
        let part_body = vec![b'X'; 4096];
        let mut builder = MultipartBuilder::with_boundary(boundary)
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        for i in 0..parts_count {
            let name = alloc::format!("field{i}");
            builder = builder.text_field(
                &name,
                core::str::from_utf8(&part_body)
                    .expect("マルチパートのパースは成功するはず (実装バグ)"),
            );
        }
        let body = builder.build();
        let total_len = body.len();

        let mut parser = MultipartParser::new(boundary)
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .with_max_buffer_size(total_len);
        parser
            .feed(&body)
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        // 初期状態は累積入力長そのもの
        assert_eq!(parser.buffer.len(), total_len);

        let mut collected = 0usize;
        let mut min_buffer_len_after_drain = usize::MAX;
        let mut drain_count = 0usize;
        let mut last_len = parser.buffer.len();
        while let Some(part) = parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
        {
            assert_eq!(part.body(), part_body.as_slice());
            collected += 1;
            assert!(
                parser.buffer.len() <= total_len,
                "物理バッファ長が max_buffer_size を超えた (実装バグ)"
            );
            if parser.buffer.len() != last_len {
                drain_count += 1;
                last_len = parser.buffer.len();
            }
            // drain 発動済みなら `buffer.len()` は `total_len` より小さくなる
            if parser.buffer.len() < total_len {
                min_buffer_len_after_drain = min_buffer_len_after_drain.min(parser.buffer.len());
            }
        }
        assert_eq!(collected, parts_count);
        // しきい値前詰めのたびに残りが半分以下になるため、前詰め回数は
        // 一括 feed 後の buffer.len() のビット数 + 1 を超えない。
        let mut max_drains = 1usize;
        let mut len = total_len;
        while len > 0 {
            len /= 2;
            max_drains += 1;
        }
        assert!(
            drain_count <= max_drains,
            "前詰め回数が上限を超えた (前詰め回数 {drain_count}, 上限 {max_drains}) (実装バグ)"
        );
        // drain が一度も発動しないと旧 O(N²) コピー相当のままなので、
        // 少なくとも 1 回は累積入力長を下回る縮小を観測することを要件にする
        assert!(
            min_buffer_len_after_drain < total_len,
            "前詰めが一度も発動しなかった: total_len={total_len} (実装バグ)",
        );
        // drain 発動時は残りデータ分まで縮む。緩めに `total_len * 3 / 4` を上限にして
        // 少なくとも一度は 1/4 以上の縮小が起きていることを確認する
        assert!(
            min_buffer_len_after_drain <= total_len * 3 / 4,
            "前詰めの縮小が小さすぎる: min={min_buffer_len_after_drain}, total_len={total_len} (実装バグ)",
        );
    }

    /// `feed()` の上限判定は未消費データ長で行い、物理バッファ長は上限以下に保つ
    #[test]
    fn test_feed_buffer_limit_uses_unconsumed_length() {
        let mut parser = MultipartParser::new("b")
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .with_max_buffer_size(40);
        // 30 バイト feed して pos を進める
        parser
            .feed(&[b'X'; 30])
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        // 内部状態を直接いじって「20 バイト消費済み、10 バイト未消費」をシミュレートする
        // (drain 発動を待たずに pos > 0 の状態を作る)
        parser.pos = 20;
        parser.boundary_scan_offset = 25;
        parser.header_scan_offset = 22;
        parser.padding_scan_offset = Some(18);
        assert_eq!(parser.buffer.len(), 30);
        // pos > 0 の状態で未消費長 + 追加長が上限を超える場合は、前詰めせずに
        // BufferOverflow を返し、バッファとオフセットを変更しない。
        assert!(matches!(
            parser.feed(&[b'Z'; 31]),
            Err(MultipartError::BufferOverflow {
                size: 41,
                limit: 40
            })
        ));
        assert_eq!(
            parser.buffer.len(),
            30,
            "BufferOverflow 後は物理バッファ長が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.pos, 20,
            "BufferOverflow 後は pos が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.boundary_scan_offset, 25,
            "BufferOverflow 後は boundary_scan_offset が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.header_scan_offset, 22,
            "BufferOverflow 後は header_scan_offset が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.padding_scan_offset,
            Some(18),
            "BufferOverflow 後は padding_scan_offset が変化しないはず (実装バグ)"
        );
        assert!(
            parser.pending_part_headers.is_none(),
            "BufferOverflow 後もキャッシュ状態が変化しないはず (実装バグ)"
        );
        // 未消費長は 10。max_buffer_size = 40 なので 30 バイト追加 feed は可能
        // 物理バッファ長 (30) で判定すると 30 + 30 = 60 > 40 で false positive になる
        assert!(parser.feed(&[b'Y'; 30]).is_ok());
        assert_eq!(
            parser.pos, 0,
            "物理バッファ長が上限を超えるため前詰めされるはず (実装バグ)"
        );
        assert_eq!(
            parser.buffer.len(),
            40,
            "前詰め後の物理バッファ長が max_buffer_size と一致するはず (実装バグ)"
        );
        assert_eq!(
            &parser.buffer[..10],
            &[b'X'; 10],
            "未消費の既存データが前詰めで失われないはず (実装バグ)"
        );
        assert_eq!(
            &parser.buffer[10..],
            &[b'Y'; 30],
            "追加データが末尾に配置されるはず (実装バグ)"
        );
        // 未消費長は 40 ぴったり。これ以上は弾く
        assert!(matches!(
            parser.feed(b"Z"),
            Err(MultipartError::BufferOverflow {
                size: 41,
                limit: 40
            })
        ));
        assert_eq!(
            parser.buffer.len(),
            40,
            "BufferOverflow 後は物理バッファ長が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.pos, 0,
            "BufferOverflow 後は pos が変化しないはず (実装バグ)"
        );
    }

    /// 物理バッファ長の判定は上限を超える場合だけ前詰めする
    #[test]
    fn test_feed_drain_boundaries() {
        let mut parser = MultipartParser::new("b")
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .with_max_buffer_size(40);
        parser
            .feed(&[b'X'; 30])
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        parser.pos = 20;

        // 物理長 30 + 10 = 40 == max、未消費長 10 + 10 = 20 < max。
        // 上限ちょうどなので前詰めしない。
        parser
            .feed(&[b'A'; 10])
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(
            parser.pos, 20,
            "物理バッファ長が上限以下の feed では前詰めしないはず (実装バグ)"
        );
        assert_eq!(
            parser.buffer.len(),
            40,
            "前詰めしないので物理バッファ長は 40 のままのはず (実装バグ)"
        );
        assert_eq!(
            &parser.buffer[20..30],
            &[b'X'; 10],
            "未消費の既存データが一致しない (実装バグ)"
        );
        assert_eq!(
            &parser.buffer[30..40],
            &[b'A'; 10],
            "追加データが末尾に配置されるはず (実装バグ)"
        );

        // 物理長 40 + 1 = 41 > max、未消費長 20 + 1 = 21 < max。
        // 上限を超えるので前詰めしてから追加する。
        parser
            .feed(b"B")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert_eq!(
            parser.pos, 0,
            "物理バッファ長が上限を超える feed では前詰めされるはず (実装バグ)"
        );
        assert_eq!(
            parser.buffer.len(),
            21,
            "前詰め後の物理バッファ長が未消費データ長 + 追加長と一致するはず (実装バグ)"
        );
        assert_eq!(
            &parser.buffer[..10],
            &[b'X'; 10],
            "未消費の既存データが前詰めで失われないはず (実装バグ)"
        );
        assert_eq!(
            &parser.buffer[10..20],
            &[b'A'; 10],
            "前詰め前の追加データが保持されるはず (実装バグ)"
        );
        assert_eq!(
            &parser.buffer[20..],
            b"B",
            "追加データが末尾に配置されるはず (実装バグ)"
        );
    }

    /// 部分 feed をまたいだ pos / buffer の整合性を検証する
    #[test]
    fn test_parser_partial_feed_sequence() {
        let boundary = "split-boundary";
        let body = MultipartBuilder::with_boundary(boundary)
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .text_field("field1", "value1")
            .text_field("field2", "value2")
            .build();

        let mut parser =
            MultipartParser::new(boundary).expect("マルチパートのパースは成功するはず (実装バグ)");
        // 1 バイトずつ feed しながら部分パースする
        let mut feed_pos = 0usize;
        let mut collected: Vec<Part> = Vec::new();
        while feed_pos < body.len() {
            // 数バイトずつ送り込む
            let chunk_end = (feed_pos + 7).min(body.len());
            parser
                .feed(&body[feed_pos..chunk_end])
                .expect("マルチパートのパースは成功するはず (実装バグ)");
            feed_pos = chunk_end;

            loop {
                match parser.next_part() {
                    Ok(Some(part)) => collected.push(part),
                    Ok(None) => break,
                    Err(MultipartError::Incomplete) => break,
                    Err(e) => panic!("予期しないエラー: {e:?}"),
                }
            }
        }

        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].name(), Some("field1"));
        assert_eq!(collected[0].body_str(), Some("value1"));
        assert_eq!(collected[1].name(), Some("field2"));
        assert_eq!(collected[1].body_str(), Some("value2"));
        assert!(parser.is_finished());
    }

    /// パートヘッダーを一度パースした後、ボディ境界待ちの `Incomplete` をまたいでも
    /// ヘッダーを再探索・再パースしないことを確認する。
    ///
    /// 最初の `Incomplete` の後にバッファ内の生ヘッダーを書き換え、それでも
    /// パース済みのヘッダーが返ることを確認する。再パースする実装では、ヘッダー
    /// 終端を書き換えているため Part を返せず `Incomplete` のままになる。
    #[test]
    fn test_parser_reuses_cached_headers_after_incomplete() {
        let mut parser = MultipartParser::new("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(
                b"--boundary\r\n\
                Content-Disposition: form-data; name=\"original\"; filename=\"a.txt\"\r\n\
                Content-Type: text/plain; charset=utf-8\r\n\
                X-Test: original\r\n\
                \r\n\
                body-prefix",
            )
            .expect("マルチパートのパースは成功するはず (実装バグ)");

        // ヘッダー終端は検出済みだが、ボディ境界がまだないため Incomplete になる。
        // この時点でパース済みヘッダーがキャッシュされている。
        assert!(matches!(
            parser.next_part(),
            Err(MultipartError::Incomplete)
        ));
        assert!(
            parser.pending_part_headers.is_some(),
            "ボディ境界待ちの Incomplete ではパース済みヘッダーが保持されるはず (実装バグ)"
        );

        // キャッシュされたヘッダーが使われることを確認するため、生ヘッダーを
        // 同じバイト長で書き換える。ヘッダー終端を消し、各フィールドの値も
        // 元とは異なる値にする。バイト長を変えないため body_start はずれない。
        let replace_same_length = |buffer: &mut Vec<u8>, from: &[u8], to: &[u8]| {
            assert_eq!(
                from.len(),
                to.len(),
                "書き換え前後のバイト長は同じであるはず (実装バグ)"
            );
            let position = find_bytes(buffer, from)
                .expect("書き換え対象のヘッダーがバッファに存在するはず (実装バグ)");
            buffer[position..position + from.len()].copy_from_slice(to);
        };
        replace_same_length(&mut parser.buffer, b"\r\n\r\n", b"\r\nX\n");
        replace_same_length(
            &mut parser.buffer,
            b"name=\"original\"",
            b"name=\"modified\"",
        );
        replace_same_length(
            &mut parser.buffer,
            b"filename=\"a.txt\"",
            b"filename=\"b.txt\"",
        );
        replace_same_length(&mut parser.buffer, b"charset=utf-8", b"charset=ascii");
        replace_same_length(&mut parser.buffer, b"X-Test: original", b"X-Test: modified");

        // 残りのボディと終端境界を追加する。生ヘッダーからはヘッダー終端を
        // 見つけられないが、キャッシュ済みの body_start からボディ境界を探せる。
        parser
            .feed(b"-suffix\r\n--boundary--\r\n")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        let part = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("キャッシュ済みヘッダーを使ってパートを取得できるはず (実装バグ)");

        assert_eq!(
            part.name(),
            Some("original"),
            "キャッシュ済みの Content-Disposition の name が使われるはず (実装バグ)"
        );
        assert_eq!(
            part.filename(),
            Some("a.txt"),
            "キャッシュ済みの Content-Disposition の filename が使われるはず (実装バグ)"
        );
        assert_eq!(
            part.content_type()
                .and_then(|content_type| content_type.charset()),
            Some("utf-8"),
            "キャッシュ済みの Content-Type が使われるはず (実装バグ)"
        );
        assert_eq!(
            part.headers().len(),
            1,
            "キャッシュ済みのその他のヘッダーが 1 件取得できるはず (実装バグ)"
        );
        assert_eq!(
            part.headers()[0].0,
            "X-Test",
            "キャッシュ済みのその他のヘッダー名が使われるはず (実装バグ)"
        );
        assert_eq!(
            part.headers()[0].1,
            "original",
            "キャッシュ済みのその他のヘッダー値が使われるはず (実装バグ)"
        );
        assert_eq!(
            part.body(),
            b"body-prefix-suffix",
            "キャッシュ済みの body_start からボディを取得できるはず (実装バグ)"
        );
        assert!(
            parser.is_finished(),
            "終端境界まで feed した後は is_finished() == true になるはず (実装バグ)"
        );
        assert!(
            parser.pending_part_headers.is_none(),
            "Part 返却後はパース済みヘッダーのキャッシュが空になるはず (実装バグ)"
        );
    }

    /// キャッシュを保持した後の `InvalidPart` では、キャッシュが破棄されることを確認する。
    #[test]
    fn test_parser_drops_cached_headers_on_invalid_part() {
        let mut parser = MultipartParser::new("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(
                b"--boundary\r\n\
                Content-Disposition: form-data; name=\"field\"\r\n\
                \r\n\
                value",
            )
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(matches!(
            parser.next_part(),
            Err(MultipartError::Incomplete)
        ));
        assert!(
            parser.pending_part_headers.is_some(),
            "ボディ境界待ちの Incomplete ではパース済みヘッダーが保持されるはず (実装バグ)"
        );

        // inner_delimiter の直後が `--` でも CRLF でもない不正な入力にする。
        parser
            .feed(b"\r\n--boundaryXX\r\n")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(
            matches!(parser.next_part(), Err(MultipartError::InvalidPart)),
            "不正な区切りは InvalidPart で拒否されるはず (実装バグ)"
        );
        assert!(
            parser.pending_part_headers.is_none(),
            "Incomplete 以外のエラー後はパース済みヘッダーのキャッシュが破棄されるはず (実装バグ)"
        );
    }

    /// Initial の transport-padding 走査が feed ごとに前進することを確認する
    #[test]
    fn test_parser_initial_padding_offset_advances() {
        let mut parser = MultipartParser::new("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(b"preamble\r\n--boundary ")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(matches!(
            parser.next_part(),
            Err(MultipartError::Incomplete)
        ));
        assert_eq!(
            parser.boundary_scan_offset, 10,
            "候補位置が boundary_scan_offset に保存されるはず (実装バグ)"
        );
        assert_eq!(
            parser.padding_scan_offset,
            Some(21),
            "padding の走査済み位置が保存されるはず (実装バグ)"
        );

        parser
            .feed(b" ")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(matches!(
            parser.next_part(),
            Err(MultipartError::Incomplete)
        ));
        assert_eq!(
            parser.padding_scan_offset,
            Some(22),
            "padding の再開位置が前進するはず (実装バグ)"
        );
    }

    /// Initial の Incomplete 後に走査済み padding が再走査されないことを確認する
    ///
    /// 検証済みの境界候補と走査済みの padding バイトを同じ長さの別バイトに
    /// 書き換えても受理されることで、候補を再探索せず前回の走査位置から
    /// 再開していることを確認する。再探索・再走査する実装では、書き換えた
    /// バイトを境界や padding として扱えず失敗する。
    #[test]
    fn test_parser_initial_padding_is_not_rescanned_after_incomplete() {
        let mut parser = MultipartParser::new("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(b"--boundary    ")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(matches!(
            parser.next_part(),
            Err(MultipartError::Incomplete)
        ));
        assert_eq!(
            parser.padding_scan_offset,
            Some(14),
            "padding の走査済み位置が保存されるはず (実装バグ)"
        );

        // 検証済みの境界候補を `X`、走査済みの padding を `Y` に書き換える。
        // 同じ長さなので後続のオフセットはずれない。
        for byte in &mut parser.buffer[0..10] {
            *byte = b'X';
        }
        for byte in &mut parser.buffer[10..14] {
            *byte = b'Y';
        }

        parser
            .feed(
                b"\r\nContent-Disposition: form-data; name=\"x\"\r\n\r\nvalue\r\n--boundary--\r\n",
            )
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        let part = parser
            .next_part()
            .expect("結果は存在するはず (実装バグ)")
            .expect("走査済みの padding を再走査せずにパートを取得できるはず (実装バグ)");
        assert_eq!(part.name(), Some("x"));
        assert_eq!(part.body(), b"value");
        assert_eq!(parser.padding_scan_offset, None);
        assert!(
            parser.is_finished(),
            "終端境界まで処理した後は is_finished() == true になるはず (実装バグ)"
        );
    }

    /// Initial の InvalidPart で padding の再開位置が解除されることを確認する
    #[test]
    fn test_parser_initial_padding_offset_cleared_on_invalid_part() {
        let mut parser = MultipartParser::new("boundary")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        parser
            .feed(b"--boundary  ")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(matches!(
            parser.next_part(),
            Err(MultipartError::Incomplete)
        ));
        assert_eq!(parser.padding_scan_offset, Some(12));

        parser
            .feed(b"XX")
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(
            matches!(parser.next_part(), Err(MultipartError::InvalidPart)),
            "不正な区切りは InvalidPart で拒否されるはず (実装バグ)"
        );
        assert_eq!(
            parser.padding_scan_offset, None,
            "InvalidPart 後は padding の再開位置が解除されるはず (実装バグ)"
        );
    }

    /// drain_consumed が pos と絶対オフセットを drain 量だけ前に移動する
    #[test]
    fn test_parser_drain_consumed_adjusts_offsets() {
        let mut parser =
            MultipartParser::new("b").expect("マルチパートのパースは成功するはず (実装バグ)");
        parser.buffer = b"0123456789".to_vec();
        parser.pos = 4;
        parser.boundary_scan_offset = 8;
        parser.header_scan_offset = 7;
        parser.padding_scan_offset = Some(6);

        parser.drain_consumed();

        assert_eq!(
            parser.buffer, b"456789",
            "消費済みの先頭部分だけが削除されるはず (実装バグ)"
        );
        assert_eq!(parser.pos, 0, "前詰め後は pos が 0 になるはず (実装バグ)");
        assert_eq!(
            parser.boundary_scan_offset, 4,
            "boundary_scan_offset が drain 量だけ前に移動するはず (実装バグ)"
        );
        assert_eq!(
            parser.header_scan_offset, 3,
            "header_scan_offset が drain 量だけ前に移動するはず (実装バグ)"
        );
        assert_eq!(
            parser.padding_scan_offset,
            Some(2),
            "padding_scan_offset が drain 量だけ前に移動するはず (実装バグ)"
        );
    }

    /// pos > 0 で物理バッファ長が上限を超える feed が前詰めしてヘッダー探索を継続できる
    #[test]
    fn test_parser_feed_drains_pos_and_keeps_header_scan_offset() {
        let boundary = "b";
        let h1 = "Content-Disposition: form-data; name=\"a\"\r\n\r\n";
        let pad = "p".repeat(200);
        let h2 =
            alloc::format!("Content-Disposition: form-data; name=\"b\"\r\nX-Pad: {pad}\r\n\r\n");
        let mut body = Vec::new();
        body.extend_from_slice(b"--b\r\n");
        body.extend_from_slice(h1.as_bytes());
        body.extend_from_slice(b"AAAA\r\n--b\r\n");
        body.extend_from_slice(h2.as_bytes());
        body.extend_from_slice(b"BBBB\r\n--b--\r\n");

        // 1 つ目のパートを返した直後の pos (2 つ目のヘッダー先頭)
        let p = b"--b\r\n".len() + h1.len() + b"AAAA".len() + b"\r\n--b\r\n".len();
        let cut = p + h2.len() / 2;
        let max = body.len() - p;
        assert!(p <= cut / 2, "パート返却時に前詰めされない (テスト前提)");
        assert!(cut <= max, "最初の feed が上限内である (テスト前提)");

        let mut parser = MultipartParser::new(boundary)
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .with_max_buffer_size(max);
        parser
            .feed(&body[..cut])
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        let part1 = parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .expect("1 つ目のパートが取得できるはず (実装バグ)");
        assert_eq!(part1.body(), b"AAAA");
        assert_eq!(
            parser.pos, p,
            "1 つ目のパート返却後は pos が残るはず (実装バグ)"
        );

        // 2 つ目のヘッダーが未完成なので Incomplete になる
        assert!(
            matches!(parser.next_part(), Err(MultipartError::Incomplete)),
            "未完成のヘッダーは Incomplete になるはず (実装バグ)"
        );
        assert!(
            parser.pending_part_headers.is_none(),
            "ヘッダー未完成ではキャッシュされないはず (実装バグ)"
        );
        let header_offset_before = parser.header_scan_offset;

        // 未消費長は上限以内だが物理バッファ長が上限を超えるため前詰めが起きる
        parser
            .feed(&body[cut..])
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(
            parser.buffer.len() <= max,
            "feed 後の物理バッファ長が max_buffer_size を超えた (実装バグ)"
        );
        assert_eq!(
            parser.pos, 0,
            "feed の前詰めで pos が 0 になるはず (実装バグ)"
        );
        assert_eq!(
            parser.header_scan_offset,
            header_offset_before - p,
            "header_scan_offset が drain 量だけ前に移動するはず (実装バグ)"
        );

        let part2 = parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .expect("2 つ目のパートが取得できるはず (実装バグ)");
        assert_eq!(part2.body(), b"BBBB");
        assert!(
            parser
                .next_part()
                .expect("マルチパートのパースは成功するはず (実装バグ)")
                .is_none(),
            "終端境界の後はパートが返らないはず (実装バグ)"
        );
    }

    /// キャッシュ済みヘッダーの body_start が feed の前詰めで補正される
    #[test]
    fn test_parser_feed_drains_pos_and_keeps_cached_body_start() {
        let boundary = "b";
        let h1 = "Content-Disposition: form-data; name=\"a\"\r\n\r\n";
        let h2 = "Content-Disposition: form-data; name=\"b\"\r\n\r\n";
        let body2 = "B".repeat(200);
        let body = alloc::format!("--b\r\n{h1}AAAA\r\n--b\r\n{h2}{body2}\r\n--b--\r\n");
        let body = body.into_bytes();

        // 1 つ目のパートを返した直後の pos (2 つ目のヘッダー先頭)
        let p = b"--b\r\n".len() + h1.len() + b"AAAA".len() + b"\r\n--b\r\n".len();
        let cut = p + h2.len() + 100;
        let max = body.len() - p;
        assert!(p <= cut / 2, "パート返却時に前詰めされない (テスト前提)");
        assert!(cut <= max, "最初の feed が上限内である (テスト前提)");

        let mut parser = MultipartParser::new(boundary)
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .with_max_buffer_size(max);
        parser
            .feed(&body[..cut])
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        let part1 = parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .expect("1 つ目のパートが取得できるはず (実装バグ)");
        assert_eq!(part1.body(), b"AAAA");
        assert_eq!(
            parser.pos, p,
            "1 つ目のパート返却後は pos が残るはず (実装バグ)"
        );

        // 2 つ目のボディが未完成なので、ヘッダーをキャッシュして Incomplete になる
        assert!(
            matches!(parser.next_part(), Err(MultipartError::Incomplete)),
            "未完成のボディは Incomplete になるはず (実装バグ)"
        );
        let body_start_before = parser
            .pending_part_headers
            .as_ref()
            .expect("パース済みヘッダーがキャッシュされるはず (実装バグ)")
            .body_start;
        let boundary_offset_before = parser.boundary_scan_offset;
        let header_offset_before = parser.header_scan_offset;
        let padding_offset_before = parser.padding_scan_offset;

        // pos > 0 でキャッシュが残る状態でも、上限を超える feed は前詰めせずに
        // BufferOverflow を返し、キャッシュとオフセットを変更しない。
        let effective = parser.buffer.len() - parser.pos;
        let overflow_len = max - effective + 1;
        assert!(matches!(
            parser.feed(&vec![b'Z'; overflow_len]),
            Err(MultipartError::BufferOverflow { size, limit }) if size == max + 1 && limit == max
        ));
        assert_eq!(
            parser.buffer.len(),
            cut,
            "BufferOverflow 後は物理バッファ長が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.pos, p,
            "BufferOverflow 後は pos が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser
                .pending_part_headers
                .as_ref()
                .expect("パース済みヘッダーが保持されるはず (実装バグ)")
                .body_start,
            body_start_before,
            "BufferOverflow 後は body_start が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.boundary_scan_offset, boundary_offset_before,
            "BufferOverflow 後は boundary_scan_offset が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.header_scan_offset, header_offset_before,
            "BufferOverflow 後は header_scan_offset が変化しないはず (実装バグ)"
        );
        assert_eq!(
            parser.padding_scan_offset, padding_offset_before,
            "BufferOverflow 後は padding_scan_offset が変化しないはず (実装バグ)"
        );

        // 未消費長は上限以内だが物理バッファ長が上限を超えるため前詰めが起きる
        parser
            .feed(&body[cut..])
            .expect("マルチパートのパースは成功するはず (実装バグ)");
        assert!(
            parser.buffer.len() <= max,
            "feed 後の物理バッファ長が max_buffer_size を超えた (実装バグ)"
        );
        assert_eq!(
            parser.pos, 0,
            "feed の前詰めで pos が 0 になるはず (実装バグ)"
        );
        assert_eq!(
            parser
                .pending_part_headers
                .as_ref()
                .expect("パース済みヘッダーが保持されるはず (実装バグ)")
                .body_start,
            body_start_before - p,
            "body_start が drain 量だけ前に移動するはず (実装バグ)"
        );
        assert_eq!(
            parser.boundary_scan_offset,
            boundary_offset_before - p,
            "boundary_scan_offset が drain 量だけ前に移動するはず (実装バグ)"
        );

        let part2 = parser
            .next_part()
            .expect("マルチパートのパースは成功するはず (実装バグ)")
            .expect("2 つ目のパートが取得できるはず (実装バグ)");
        assert_eq!(part2.body(), body2.as_bytes());
        assert!(
            parser
                .next_part()
                .expect("マルチパートのパースは成功するはず (実装バグ)")
                .is_none(),
            "終端境界の後はパートが返らないはず (実装バグ)"
        );
    }
}
