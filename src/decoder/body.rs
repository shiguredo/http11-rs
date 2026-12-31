//! ボディデコーダーの定義
//!
//! # RFC 非準拠
//!
//! - RFC 9112 Section 2.2: HTTP/1.1 メッセージはオクテット列として解析しなければならない (MUST) だが、
//!   本実装ではチャンクサイズ行やトレーラーを UTF-8 として強制的に解析している。
//!   非 UTF-8 バイト列を含む場合はエラーとして拒否される。

use crate::error::Error;
use crate::header_name::HeaderName;
use crate::host::Host;
use crate::limits::DecoderLimits;
use crate::request_target::{RequestTargetForm, detect_scheme, validate_connect_authority_form};
use crate::trailer::is_prohibited_trailer_field;
use crate::validate::{
    escape_for_display, is_pchar_or_slash, is_query_char, is_sub_delim_byte, is_token_char,
    is_unreserved_byte, is_valid_field_value, is_valid_header_name, is_valid_token,
    parse_quoted_string as parse_quoted_string_str, split_with_quotes, trim_ows, trim_ows_start,
};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::phase::DecodePhase;

/// ボディの種類
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    /// Content-Length で指定された固定長
    ContentLength(u64),
    /// Transfer-Encoding: chunked
    Chunked,
    /// 接続が閉じるまでがボディ (close-delimited)
    ///
    /// RFC 9112 Section 6.3 item 4 / item 8: レスポンスで Transfer-Encoding が
    /// 存在して chunked が最終エンコーディングでない場合 (値が空または空要素
    /// だけの場合を含む)、または Transfer-Encoding も Content-Length もない場合、
    /// 接続が閉じられるまでをボディとして扱う。ただし HTTP/1.1 以外の version で
    /// Transfer-Encoding が付いている場合は version 検査でエラーになり、
    /// このボディ種別にはならない。本実装は本リリース時点の RFC 9112 に基づく。
    /// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
    CloseDelimited,
    /// ボディなし
    None,
    /// トンネルモード (content を持たない CONNECT リクエスト / CONNECT 2xx レスポンス用)
    ///
    /// RFC 9110 Section 9.3.6: CONNECT リクエストは content を持たず、受理された
    /// CONNECT のヘッダー終端以降のバイト列はトンネルデータとして扱う。
    /// CONNECT リクエストに Transfer-Encoding が付いている場合は拒否される
    /// (有効な Transfer-Encoding は content 禁止、空値や構文違反は Transfer-Encoding の
    /// 検証エラーになる)。
    /// RFC 9112 Section 6.3: CONNECT メソッドへの 2xx レスポンスはトンネルモードに
    /// 切り替わり、Transfer-Encoding と Content-Length は無視される。
    /// HTTP/1.1 以外の version で Transfer-Encoding が付いている場合は version 検査で
    /// エラーになる。
    /// 本実装は本リリース時点の RFC 9112 Section 6.1 / 6.3 と RFC 9110 Section 9.3.6 に
    /// 基づく。将来の RFC 改訂や erratum で規則が変更される可能性がある。
    Tunnel,
}

/// ボディデコードの進捗
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyProgress {
    /// 現在のバッファでさらに処理を試行できる。
    /// 直後に peek_body() / progress() / consume_body() を続けて呼ぶこと。
    ///
    /// # 多段階遷移の注意
    ///
    /// 単一の consume_body() / progress() 呼出で複数のデコードフェーズを跨ぐ
    /// ケースがある (例: chunked データ末尾の CRLF 消費 → 次チャンクサイズ行
    /// パース、トレーラー開始 → 全トレーラー消費 → Complete)。この場合も戻り値は
    /// `Advanced` であり、実際のフェーズ変化は `self.phase` (内部状態) を直接
    /// 確認しなければ把握できない。ボディ受信完了判定には `BodyProgress` だけでなく
    /// `DecodePhase` を併用すること (ストリーミング API の実装例を参照)。
    Advanced,
    /// バッファに処理可能なデータがなく、追加の feed() が必要。
    /// 呼び出し側はループを抜けてネットワーク I/O に戻る。
    NeedData,
    /// 完了（トレーラーがある場合は含む）
    Complete {
        /// 受信したトレーラーフィールド
        ///
        /// `Authentication-Info` / `Proxy-Authentication-Info` は認証スキームが
        /// 明示的に許可する場合のみ trailer に置ける。デコーダーはフィールド名だけを
        /// 判定するため、trailer を header へマージする利用側が条件と安全性を確認すること。
        trailers: Vec<(HeaderName, String)>,
    },
}

/// ボディデコーダー (内部用)
///
/// RequestDecoder と ResponseDecoder で共有されるボディデコードロジック
#[derive(Debug)]
pub(crate) struct BodyDecoder {
    /// トレーラーヘッダー
    trailers: Vec<(HeaderName, String)>,
    /// ボディ内での消費済みバイト数
    body_consumed: u64,
    /// トレーラー数
    trailer_count: usize,
    /// 行探索の再開位置 (`buf_offset` からの相対オフセット)
    ///
    /// 断片 feed ごとにバッファ先頭から CRLF を再走査すると O(N²) になる。
    /// 前回走査した末尾位置を保持し、次回はその位置から再開する。
    /// 前詰めは先頭の消費済み部分だけを消して未消費スライスを変えないため、
    /// 前詰め時にこの位置を補正する必要はない。
    line_scan_offset: usize,
    /// バッファ先頭から消費済みのバイト数
    ///
    /// `buf[..buf_offset]` は消費済みで、未消費領域は `buf[buf_offset..]` である。
    /// `mut_buf` の `pending` 領域は `buf` の末尾に確保されるため、
    /// `pending > 0` のときの `buf[buf_offset..]` は確定データと `pending` を
    /// 含む。未消費の確定データは `buf[buf_offset..buf.len() - pending]` になる。
    /// 消費のたびに `Vec::drain` で先頭を削除すると、小さなチャンクが多数ある
    /// 場合に O(B²/C) の memmove が発生する (B は未消費バイト数、C は 1 チャンクの
    /// フレーミング長)。これを避けるため、消費位置だけを進めて一定量を超えた
    /// ときだけ前詰めする。
    buf_offset: usize,
    /// `Trailer:` ヘッダーで sender が事前申告した trailer フィールド名 (ASCII 小文字化済み)
    ///
    /// RFC 9110 Section 6.5.1 のホワイトリスト方式で利用する。本リストに含まれない
    /// 名前の trailer フィールドは reject される。decode_headers の完了時に
    /// `set_declared_trailers` で設定される (`Trailer:` ヘッダーがない場合は空)。
    declared_trailers: Vec<String>,
}

impl Default for BodyDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl BodyDecoder {
    /// 新しいボディデコーダーを作成
    pub fn new() -> Self {
        Self {
            trailers: Vec::new(),
            body_consumed: 0,
            trailer_count: 0,
            line_scan_offset: 0,
            buf_offset: 0,
            declared_trailers: Vec::new(),
        }
    }

    /// リセット
    ///
    /// 呼び出し側は前詰めまたはバッファ破棄を済ませてから呼ぶ。
    pub fn reset(&mut self) {
        self.trailers.clear();
        self.body_consumed = 0;
        self.trailer_count = 0;
        self.reset_buf_offsets();
        self.declared_trailers.clear();
    }

    /// バッファ先頭から消費済みのバイト数を返す
    ///
    /// 本体では直接 `self.buf_offset` を参照する。テストから消費位置を
    /// 確認するために使う。
    #[cfg(test)]
    pub(super) fn buf_offset(&self) -> usize {
        self.buf_offset
    }

    /// バッファの消費位置と行探索位置をクリアする
    ///
    /// `buf_offset` が 0 の状態 (前詰め済み) またはバッファを破棄した後に呼ぶ。
    /// 消費済みの先頭部分が残ったまま呼ぶと、その領域が未消費として扱われる。
    /// `BodyDecoder::reset` は呼び出し側で前詰めまたはバッファ破棄を済ませてから
    /// このメソッドを呼ぶ。
    /// `body_consumed` や trailers はクリアしない。
    pub(super) fn reset_buf_offsets(&mut self) {
        self.buf_offset = 0;
        self.line_scan_offset = 0;
    }

    /// 消費済みの先頭部分を前詰めする (しきい値判定あり)
    ///
    /// `buf_offset` が 0 または `buf.len() / 2` 未満のときは何もしない
    /// (`buf.len() / 2` は整数除算)。
    /// 消費のたびに呼ぶことで、前詰めのコピー量を消費量のオーダーに抑える。
    /// `line_scan_offset` は相対位置なので前詰めで変化しない。
    fn drain_consumed_if_needed(&mut self, buf: &mut Vec<u8>) {
        if self.buf_offset > 0 && self.buf_offset >= buf.len() / 2 {
            self.drain_consumed(buf);
        }
    }

    /// 消費済みの先頭部分を必ず前詰めする
    ///
    /// 物理バッファ長を `max_buffer_size` 以下に保つときと、メッセージ完了時に
    /// 次のメッセージを `buf[0]` から始めるとき、`take_remaining` で未消費
    /// データだけを返すときに使う。
    pub(super) fn drain_consumed(&mut self, buf: &mut Vec<u8>) {
        if self.buf_offset > 0 {
            buf.drain(..self.buf_offset);
            self.buf_offset = 0;
        }
    }

    /// 追加後の物理バッファ長が上限を超える場合に消費済みの先頭部分を前詰めする
    ///
    /// `physical_len` は追加前の物理バッファ長 (`feed` は `buf.len()`、
    /// `mut_buf` は `pending` 破棄後の `buf.len() - pending`)、`additional` は
    /// 追加するバイト数、`max` は `max_buffer_size` である。
    /// `feed` / `mut_buf` の追加前に呼ぶ。
    pub(super) fn drain_consumed_before_append(
        &mut self,
        buf: &mut Vec<u8>,
        physical_len: usize,
        additional: usize,
        max: usize,
    ) {
        if self.buf_offset > 0 && physical_len.saturating_add(additional) > max {
            self.drain_consumed(buf);
        }
    }

    /// 未消費データだけを返し、バッファとオフセットをクリアする
    ///
    /// 消費済みの先頭部分は返さない。`take_remaining` から呼ぶ。
    pub(super) fn take_unconsumed(&mut self, buf: &mut Vec<u8>) -> Vec<u8> {
        self.drain_consumed(buf);
        let remaining = core::mem::take(buf);
        self.reset_buf_offsets();
        remaining
    }

    /// 未消費領域の先頭から `len` バイトを消費し、しきい値を超えていれば前詰めする
    ///
    /// `line_scan_offset` は未消費領域の先頭からの相対位置なので、
    /// ここに来る時点で 0 でなければならない (行探索が成功した直後に 0 に戻す)。
    fn consume_prefix(&mut self, buf: &mut Vec<u8>, len: usize) {
        debug_assert_eq!(
            self.line_scan_offset, 0,
            "consume_prefix called with non-zero line_scan_offset"
        );
        debug_assert!(
            self.buf_offset + len <= buf.len(),
            "consume_prefix len exceeds unconsumed data"
        );
        self.buf_offset += len;
        self.drain_consumed_if_needed(buf);
    }

    /// 未消費領域のスライスを返す
    ///
    /// `pending > 0` のときは確定データと `pending` の両方を含む。
    pub(super) fn unconsumed<'a>(&self, buf: &'a [u8]) -> &'a [u8] {
        debug_assert!(
            self.buf_offset <= buf.len(),
            "buf_offset exceeds buffer length"
        );
        &buf[self.buf_offset..]
    }

    /// 未消費領域の長さを返す
    ///
    /// `pending > 0` のときは確定データと `pending` の両方を含む。
    fn unconsumed_len(&self, buf: &[u8]) -> usize {
        self.unconsumed(buf).len()
    }

    /// `Trailer:` ヘッダーで申告された trailer フィールド名リストを設定する
    ///
    /// `decode_headers` 完了直後に呼び出される。ホワイトリスト判定で参照する。
    /// 名前は ASCII 小文字化されたもののみを保持する。
    pub fn set_declared_trailers(&mut self, declared: Vec<String>) {
        self.declared_trailers = declared;
    }

    /// 利用可能なボディデータを覗く（ゼロコピー）
    pub fn peek_body<'a>(&self, buf: &'a [u8], phase: &DecodePhase) -> Option<&'a [u8]> {
        let buf = self.unconsumed(buf);
        match phase {
            DecodePhase::BodyContentLength { remaining } => {
                if buf.is_empty() {
                    return None;
                }
                let available = if *remaining >= buf.len() as u64 {
                    buf.len()
                } else {
                    *remaining as usize
                };
                if available > 0 {
                    Some(&buf[..available])
                } else {
                    None
                }
            }
            DecodePhase::BodyChunkedSize => None,
            DecodePhase::BodyChunkedData { remaining } => {
                if buf.is_empty() {
                    return None;
                }
                let available = (buf.len() as u64).min(*remaining) as usize;
                if available > 0 {
                    Some(&buf[..available])
                } else {
                    None
                }
            }
            DecodePhase::BodyCloseDelimited => {
                if buf.is_empty() {
                    return None;
                }
                Some(buf)
            }
            DecodePhase::BodyChunkedDataCrlf
            | DecodePhase::ChunkedTrailer
            | DecodePhase::Complete
            | DecodePhase::StartLine
            | DecodePhase::Headers
            | DecodePhase::Tunnel => None,
        }
    }

    /// ボディデータを消費
    pub fn consume_body(
        &mut self,
        buf: &mut Vec<u8>,
        phase: &mut DecodePhase,
        len: usize,
        limits: &DecoderLimits,
    ) -> Result<BodyProgress, Error> {
        match phase {
            DecodePhase::BodyContentLength { remaining } => {
                if (len as u64) > *remaining {
                    return Err(Error::InvalidData(
                        "consume_body: len exceeds remaining".to_string(),
                    ));
                }
                if len > self.unconsumed_len(buf) {
                    return Err(Error::InvalidData(
                        "consume_body: len exceeds buffer".to_string(),
                    ));
                }

                self.consume_prefix(buf, len);
                *remaining -= len as u64;
                self.body_consumed =
                    self.body_consumed
                        .checked_add(len as u64)
                        .ok_or(Error::BodyTooLarge {
                            size: u64::MAX,
                            limit: limits.max_body_size,
                        })?;

                if *remaining == 0 {
                    *phase = DecodePhase::Complete;
                    return Ok(BodyProgress::Complete {
                        trailers: Vec::new(),
                    });
                }

                // len > 0: データを消費 → Advanced
                // len == 0: progress() 経路で何も消費していない → NeedData
                if len > 0 {
                    Ok(BodyProgress::Advanced)
                } else {
                    Ok(BodyProgress::NeedData)
                }
            }
            DecodePhase::BodyChunkedSize => {
                debug_assert_eq!(
                    len, 0,
                    "BodyChunkedSize では consume_body ではなく progress を使うこと"
                );
                let initial_phase = *phase;
                self.process_chunked_size(buf, phase, limits)?;

                match phase {
                    DecodePhase::Complete => Ok(BodyProgress::Complete {
                        trailers: core::mem::take(&mut self.trailers),
                    }),
                    // チャンクサイズ行を発見できず phase が変化しなかった
                    p if *p == initial_phase => Ok(BodyProgress::NeedData),
                    _ => Ok(BodyProgress::Advanced),
                }
            }
            DecodePhase::BodyChunkedData { remaining } => {
                if (len as u64) > *remaining {
                    return Err(Error::InvalidData(
                        "consume_body: len exceeds chunk remaining".to_string(),
                    ));
                }
                if len > self.unconsumed_len(buf) {
                    return Err(Error::InvalidData(
                        "consume_body: len exceeds buffer".to_string(),
                    ));
                }

                if len == 0 {
                    // progress() 経路: このフェーズでは何も進まない
                    return Ok(BodyProgress::NeedData);
                }

                self.consume_prefix(buf, len);
                *remaining -= len as u64;
                self.body_consumed =
                    self.body_consumed
                        .checked_add(len as u64)
                        .ok_or(Error::BodyTooLarge {
                            size: u64::MAX,
                            limit: limits.max_body_size,
                        })?;

                if *remaining == 0 {
                    // チャンクデータ終了、CRLF 待ちへ遷移
                    *phase = DecodePhase::BodyChunkedDataCrlf;
                    // CRLF が既にバッファにあれば即座に処理
                    if self.unconsumed_len(buf) >= 2 {
                        if self.unconsumed(buf)[..2] != *b"\r\n" {
                            return Err(Error::InvalidData(
                                "invalid chunked encoding: expected CRLF after chunk data"
                                    .to_string(),
                            ));
                        }
                        self.consume_prefix(buf, 2);
                        *phase = DecodePhase::BodyChunkedSize;
                    }
                }

                // 多段遷移後の最終 phase で判定:
                // - BodyChunkedDataCrlf: CRLF 不足で追加データ必要 → NeedData
                // - BodyChunkedSize / BodyChunkedData (remaining > 0): 続行可能 → Advanced
                if matches!(*phase, DecodePhase::BodyChunkedDataCrlf) {
                    Ok(BodyProgress::NeedData)
                } else {
                    Ok(BodyProgress::Advanced)
                }
            }
            DecodePhase::BodyChunkedDataCrlf => {
                debug_assert_eq!(
                    len, 0,
                    "BodyChunkedDataCrlf では consume_body ではなく progress を使うこと"
                );
                // CRLF 待ち状態: バッファに CRLF があれば処理
                if self.unconsumed_len(buf) >= 2 {
                    if self.unconsumed(buf)[..2] != *b"\r\n" {
                        return Err(Error::InvalidData(
                            "invalid chunked encoding: expected CRLF after chunk data".to_string(),
                        ));
                    }
                    self.consume_prefix(buf, 2);
                    *phase = DecodePhase::BodyChunkedSize;
                    Ok(BodyProgress::Advanced)
                } else {
                    Ok(BodyProgress::NeedData)
                }
            }
            DecodePhase::ChunkedTrailer => {
                debug_assert_eq!(
                    len, 0,
                    "ChunkedTrailer では consume_body ではなく progress を使うこと"
                );
                let advanced = self.process_trailers(buf, phase, limits)?;

                match phase {
                    DecodePhase::Complete => Ok(BodyProgress::Complete {
                        trailers: core::mem::take(&mut self.trailers),
                    }),
                    _ if advanced => Ok(BodyProgress::Advanced),
                    _ => Ok(BodyProgress::NeedData),
                }
            }
            DecodePhase::BodyCloseDelimited => {
                // close-delimited: バッファにあるデータをすべて消費可能
                // Complete への遷移は ResponseDecoder 側の EOF 判定で行う
                if len > self.unconsumed_len(buf) {
                    return Err(Error::InvalidData(
                        "consume_body: len exceeds buffer".to_string(),
                    ));
                }

                if len == 0 {
                    // progress() 経路: このフェーズでは何も進まない
                    return Ok(BodyProgress::NeedData);
                }

                // max_body_size チェック (加算前にオーバーフロー検出)
                let new_size =
                    self.body_consumed
                        .checked_add(len as u64)
                        .ok_or(Error::BodyTooLarge {
                            size: u64::MAX,
                            limit: limits.max_body_size,
                        })?;
                if new_size > limits.max_body_size {
                    return Err(Error::BodyTooLarge {
                        size: new_size,
                        limit: limits.max_body_size,
                    });
                }

                self.consume_prefix(buf, len);
                self.body_consumed = new_size;

                // BodyDecoder は EOF を関知しないため Advanced を返す
                Ok(BodyProgress::Advanced)
            }
            DecodePhase::Complete => Ok(BodyProgress::Complete {
                trailers: core::mem::take(&mut self.trailers),
            }),
            DecodePhase::StartLine | DecodePhase::Headers => Err(Error::InvalidData(
                "consume_body called before decode_headers".to_string(),
            )),
            DecodePhase::Tunnel => Err(Error::InvalidData(
                "consume_body cannot be used in tunnel mode, use take_remaining instead"
                    .to_string(),
            )),
        }
    }

    /// chunked のチャンクサイズ行を処理
    fn process_chunked_size(
        &mut self,
        buf: &mut Vec<u8>,
        phase: &mut DecodePhase,
        limits: &DecoderLimits,
    ) -> Result<(), Error> {
        if !matches!(phase, DecodePhase::BodyChunkedSize) {
            return Ok(());
        }

        if let Some(pos) = find_line_from(&buf[self.buf_offset..], &mut self.line_scan_offset) {
            // チャンクサイズ行の長さ制限チェック
            if pos > limits.max_chunk_line_size {
                return Err(Error::ChunkLineTooLong {
                    size: pos,
                    limit: limits.max_chunk_line_size,
                });
            }

            // RFC 9112 Section 7.1.1: chunk extension の処理
            // 注: chunk extension は一般的に使われていない (RFC 9112 が "specialized service" 向けと明記)。
            // RFC 準拠のために処理しているが、内容は破棄する。
            // chunk-ext の quoted-string は obs-text を含む可能性があるため
            // UTF-8 変換せずバイト列として処理する。セミコロンまでを chunk-size として解釈。
            let line_bytes = &self.unconsumed(buf)[..pos];

            // セミコロンの位置を探す (chunk-ext の開始)
            let semi_pos = line_bytes.iter().position(|&b| b == b';');
            let size_end = semi_pos.unwrap_or(pos);
            let size_bytes = &line_bytes[..size_end];

            // chunk-size = 1*HEXDIG (RFC 9112 Section 7.1)
            // HEXDIG の末尾位置を探す
            let hex_end = size_bytes
                .iter()
                .position(|b| !b.is_ascii_hexdigit())
                .unwrap_or(size_bytes.len());

            // chunk-size は 1 文字以上の HEXDIG で始まらなければならない
            if hex_end == 0 {
                let display = escape_for_display(&String::from_utf8_lossy(size_bytes));
                return Err(Error::InvalidData(alloc::format!(
                    "invalid chunk size: {}",
                    display
                )));
            }

            // HEXDIG の後にバイトがある場合の検証
            let trailing = &size_bytes[hex_end..];
            if !trailing.is_empty() {
                if semi_pos.is_some() {
                    // chunk-ext がある場合: HEXDIG と ";" の間は BWS (SP / HTAB) のみ許容
                    // RFC 9112 Section 7.1.1: chunk-ext = *( BWS ";" ... )
                    if !trailing.iter().all(|&b| b == b' ' || b == b'\t') {
                        let display = escape_for_display(&String::from_utf8_lossy(size_bytes));
                        return Err(Error::InvalidData(alloc::format!(
                            "invalid chunk size: {}",
                            display
                        )));
                    }
                } else {
                    // chunk-ext がない場合: chunk-size の後は CRLF のみ (BWS は不可)
                    let display = escape_for_display(&String::from_utf8_lossy(size_bytes));
                    return Err(Error::InvalidData(alloc::format!(
                        "invalid chunk size: {}",
                        display
                    )));
                }
            }

            // HEXDIG 部分のみを chunk-size として解釈
            let hex_bytes = &size_bytes[..hex_end];
            let size_str = core::str::from_utf8(hex_bytes)
                .map_err(|_| Error::InvalidData("invalid chunk size: not ASCII".to_string()))?;
            let chunk_size = u64::from_str_radix(size_str, 16).map_err(|_| {
                Error::InvalidData(alloc::format!(
                    "invalid chunk size: {}",
                    escape_for_display(size_str)
                ))
            })?;

            // chunk-ext の ABNF 検証 (RFC 9112 Section 7.1.1)
            if let Some(sp) = semi_pos {
                validate_chunk_ext(&line_bytes[sp..])?;
            }

            self.line_scan_offset = 0;
            self.consume_prefix(buf, pos + 2);

            if chunk_size == 0 {
                *phase = DecodePhase::ChunkedTrailer;
                let _ = self.process_trailers(buf, phase, limits)?;
                return Ok(());
            } else {
                let new_size =
                    self.body_consumed
                        .checked_add(chunk_size)
                        .ok_or(Error::BodyTooLarge {
                            size: u64::MAX,
                            limit: limits.max_body_size,
                        })?;
                if new_size > limits.max_body_size {
                    return Err(Error::BodyTooLarge {
                        size: new_size,
                        limit: limits.max_body_size,
                    });
                }
                *phase = DecodePhase::BodyChunkedData {
                    remaining: chunk_size,
                };
            }
        }
        Ok(())
    }

    /// トレーラーヘッダーを処理
    ///
    /// 戻り値の `bool` は「1 行以上のトレーラ行を処理したか (終端の空行を含む)」。
    /// `consume_body()` の `ChunkedTrailer` 分岐で `Advanced` / `NeedData` を判定するために使う。
    fn process_trailers(
        &mut self,
        buf: &mut Vec<u8>,
        phase: &mut DecodePhase,
        limits: &DecoderLimits,
    ) -> Result<bool, Error> {
        let mut advanced = false;
        while matches!(phase, DecodePhase::ChunkedTrailer) {
            if let Some(pos) = find_line_from(&buf[self.buf_offset..], &mut self.line_scan_offset) {
                if pos == 0 {
                    self.line_scan_offset = 0;
                    self.consume_prefix(buf, 2);
                    *phase = DecodePhase::Complete;
                    return Ok(true);
                } else {
                    // 行長制限チェック
                    if pos > limits.max_header_line_size {
                        return Err(Error::HeaderLineTooLong {
                            size: pos,
                            limit: limits.max_header_line_size,
                        });
                    }

                    // 数制限チェック
                    if self.trailer_count >= limits.max_headers_count {
                        return Err(Error::TooManyHeaders {
                            count: self.trailer_count + 1,
                            limit: limits.max_headers_count,
                        });
                    }

                    let line = String::from_utf8(self.unconsumed(buf)[..pos].to_vec())
                        .map_err(|e| Error::InvalidData(alloc::format!("invalid UTF-8: {e}")))?;
                    self.line_scan_offset = 0;
                    self.consume_prefix(buf, pos + 2);

                    // 不正なトレーラー行はエラーにする
                    let (name, value) = parse_header_line(&line)?;

                    // RFC 9110 Section 6.5.1 / 16.3.2: フィールド定義が trailer 利用を
                    // 明示的に許可していない既知の HTTP フィールドは trailer に置けない
                    // (`Trailer:` ヘッダーで申告されていても拒否)。
                    // 許可フィールドは ETag / Accept-Ranges / Authentication-Info /
                    // Proxy-Authentication-Info / Content-Digest / Repr-Digest の 6 つ。
                    // 認証系 2 フィールドは認証スキームが明示的に許可する場合のみ
                    // trailer に置けるが、本デコーダーはスキーム条件を判定しない。
                    // trailer を header へマージする利用側が確認する。
                    // 未知の拡張フィールドは禁止判定では拒否しない。`Trailer:` ヘッダーで
                    // 申告されていない場合は後段の申告チェックで拒否する。
                    // 既知フィールドの範囲と根拠は RFC 9110 Section 18.4、RFC 9112
                    // Section 6.1 / 9.6 / 12.1 / Appendix B.1、RFC 9111、RFC 6265、
                    // RFC 6266、RFC 9530、RFC 10008。分類は本リリース時点の RFC に
                    // 基づき、将来の RFC 改訂や erratum で規則が変わる可能性がある。
                    // 詳細は `is_prohibited_trailer_field` の doc を参照。
                    if is_prohibited_trailer_field(&name) {
                        return Err(Error::InvalidData(alloc::format!(
                            "prohibited trailer field: {}",
                            name
                        )));
                    }

                    // 本ライブラリの受信側方針として、`Trailer:` ヘッダーで事前申告された
                    // フィールド名のみを受理する。RFC 9110 Section 6.6.2 の `Trailer`
                    // ヘッダーは送信者に対する SHOULD であり、申告のないフィールドを
                    // RFC が一律に拒否することを定めているわけではない。認証ヘッダー等の
                    // 後付け注入を遮断するための意図的な厳格化である。
                    let name_lower = name.to_ascii_lowercase();
                    if !self.declared_trailers.iter().any(|d| d == &name_lower) {
                        return Err(Error::InvalidData(alloc::format!(
                            "undeclared trailer field: {}",
                            name
                        )));
                    }

                    self.trailers
                        .push((HeaderName::from_validated_bytes(name.into_bytes()), value));
                    self.trailer_count += 1;
                    advanced = true;
                }
            } else {
                return Ok(advanced);
            }
        }
        Ok(advanced)
    }
}

/// ヘッダーから `Trailer:` フィールドで申告された名前リストを抽出する
///
/// RFC 9110 Section 6.5.1 のホワイトリスト方式 trailer 受理判定で利用する。
/// 申告された名前は ASCII 小文字化して返す (受信した trailer 名との比較は
/// case-insensitive 比較のため)。
///
/// `Trailer:` ヘッダーは複数行あり得る。各行はカンマ区切りトークンリスト。
/// 空要素は RFC 9110 Section 5.6.1.2 に従い無視する。
pub(crate) fn collect_declared_trailers(headers: &[(HeaderName, String)]) -> Vec<String> {
    let mut declared = Vec::new();
    for (name, value) in headers {
        if name != "Trailer" {
            continue;
        }
        for token in value.split(',') {
            // RFC 9110 Section 5.6.3 OWS = *( SP / HTAB ) に準拠して SP / HTAB のみ除去する。
            // str::trim() は Unicode 空白 (NBSP / U+2028 等) を除去してしまい、前段プロキシ
            // との解釈不一致による HTTP Request Smuggling (CWE-444) の足場となる。
            let token = trim_ows(token);
            if token.is_empty() {
                continue;
            }
            declared.push(token.to_ascii_lowercase());
        }
    }
    declared
}

/// chunk-ext の ABNF を検証する (RFC 9112 Section 7.1.1)
///
/// chunk-ext      = *( BWS ";" BWS chunk-ext-name [ BWS "=" BWS chunk-ext-val ] )
/// chunk-ext-name = token
/// chunk-ext-val  = token / quoted-string
/// quoted-string  = DQUOTE *( qdtext / quoted-pair ) DQUOTE
/// qdtext         = HTAB / SP / %x21 / %x23-5B / %x5D-7E / obs-text
/// quoted-pair    = "\" ( HTAB / SP / VCHAR / obs-text )
/// obs-text       = %x80-FF
///
/// 入力は ";" で始まるバイト列 (セミコロン以降のチャンク行)
fn validate_chunk_ext(ext: &[u8]) -> Result<(), Error> {
    let mut i = 0;

    while i < ext.len() {
        // BWS をスキップ
        i = skip_bws(ext, i);
        if i >= ext.len() {
            break;
        }

        // ";" を期待
        if ext[i] != b';' {
            return Err(Error::InvalidData(
                "invalid chunk-ext: expected ';'".to_string(),
            ));
        }
        i += 1;

        // BWS をスキップ
        i = skip_bws(ext, i);

        // chunk-ext-name = token (1*tchar)
        let name_start = i;
        while i < ext.len() && is_token_char(ext[i]) {
            i += 1;
        }
        if i == name_start {
            return Err(Error::InvalidData(
                "invalid chunk-ext: empty or invalid name".to_string(),
            ));
        }

        // BWS をスキップ
        i = skip_bws(ext, i);

        // "=" があれば chunk-ext-val を解析
        if i < ext.len() && ext[i] == b'=' {
            i += 1;

            // BWS をスキップ
            i = skip_bws(ext, i);

            if i >= ext.len() {
                return Err(Error::InvalidData(
                    "invalid chunk-ext: missing value after '='".to_string(),
                ));
            }

            if ext[i] == b'"' {
                // quoted-string
                i = parse_quoted_string(ext, i)?;
            } else {
                // token
                let val_start = i;
                while i < ext.len() && is_token_char(ext[i]) {
                    i += 1;
                }
                if i == val_start {
                    return Err(Error::InvalidData(
                        "invalid chunk-ext: empty or invalid value".to_string(),
                    ));
                }
            }
        }
    }

    Ok(())
}

/// BWS (Bad WhiteSpace) をスキップ (RFC 9110 Section 5.6.3)
///
/// BWS = OWS = *( SP / HTAB )
fn skip_bws(data: &[u8], mut pos: usize) -> usize {
    while pos < data.len() && (data[pos] == b' ' || data[pos] == b'\t') {
        pos += 1;
    }
    pos
}

/// quoted-string をパースして終了位置を返す (RFC 9110 Section 5.6.4)
///
/// quoted-string = DQUOTE *( qdtext / quoted-pair ) DQUOTE
/// qdtext        = HTAB / SP / %x21 / %x23-5B / %x5D-7E / obs-text
/// quoted-pair   = "\" ( HTAB / SP / VCHAR / obs-text )
fn parse_quoted_string(data: &[u8], start: usize) -> Result<usize, Error> {
    debug_assert_eq!(data[start], b'"');
    let mut i = start + 1;

    while i < data.len() {
        let b = data[i];
        if b == b'"' {
            return Ok(i + 1);
        }
        if b == b'\\' {
            // quoted-pair
            i += 1;
            if i >= data.len() {
                return Err(Error::InvalidData(
                    "invalid chunk-ext: incomplete quoted-pair".to_string(),
                ));
            }
            let escaped = data[i];
            // HTAB / SP / VCHAR / obs-text
            if escaped == b'\t'
                || escaped == b' '
                || (0x21..=0x7E).contains(&escaped)
                || escaped >= 0x80
            {
                i += 1;
            } else {
                return Err(Error::InvalidData(
                    "invalid chunk-ext: invalid quoted-pair character".to_string(),
                ));
            }
        } else if is_qdtext(b) {
            i += 1;
        } else {
            return Err(Error::InvalidData(
                "invalid chunk-ext: invalid character in quoted-string".to_string(),
            ));
        }
    }

    Err(Error::InvalidData(
        "invalid chunk-ext: unterminated quoted-string".to_string(),
    ))
}

/// qdtext か確認 (RFC 9110 Section 5.6.4)
///
/// qdtext = HTAB / SP / %x21 / %x23-5B / %x5D-7E / obs-text
fn is_qdtext(b: u8) -> bool {
    b == b'\t'
        || b == b' '
        || b == 0x21
        || (0x23..=0x5B).contains(&b)
        || (0x5D..=0x7E).contains(&b)
        || b >= 0x80
}

/// CRLF で終わる行を探す
/// CRLF を前回の走査位置から探す。
///
/// `offset` は次回の走査開始位置 (渡されたスライス先頭からの相対オフセット) を保持する。
/// 見つかった場合は `offset` を 0 に戻す (呼び出し側が先頭行を消費するため)。
/// 見つからなかった場合は、次回の部分一致に備えてバッファ末尾の 1 バイトを
/// 含む位置まで進める。
pub(crate) fn find_line_from(buf: &[u8], offset: &mut usize) -> Option<usize> {
    let start = (*offset).min(buf.len());
    if start >= buf.len() {
        *offset = buf.len().saturating_sub(1);
        return None;
    }
    let found = buf[start..]
        .windows(2)
        .position(|w| w == b"\r\n")
        .map(|p| start + p);
    if found.is_some() {
        *offset = 0;
    } else {
        *offset = buf.len().saturating_sub(1);
    }
    found
}

/// ヘッダー行をパース
///
/// # RFC 非準拠
///
/// 現在の実装ではヘッダー行を UTF-8 として解釈しており、obs-text (0x80-0xFF) を
/// バイト列として扱っていない。RFC 9110 Section 5.5 では obs-text は任意のバイト列
/// として定義されているが、本実装では UTF-8 として解釈するため、不正な UTF-8
/// シーケンスを含むヘッダー行は拒否される。現時点ではこの制限を維持する。
pub(crate) fn parse_header_line(line: &str) -> Result<(String, String), Error> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return Err(Error::InvalidData(
            "invalid header line: obs-fold".to_string(),
        ));
    }
    if line.contains('\r') || line.contains('\n') {
        return Err(Error::InvalidData(
            "invalid header line: contains CR/LF".to_string(),
        ));
    }

    let (name, value) = line
        .split_once(':')
        .ok_or_else(|| Error::InvalidData("invalid header line: missing colon".to_string()))?;
    if name.is_empty() {
        return Err(Error::InvalidData(
            "invalid header line: empty name".to_string(),
        ));
    }
    if name != name.trim() || name.bytes().any(|b| b == b' ' || b == b'\t') {
        return Err(Error::InvalidData(
            "invalid header line: invalid name whitespace".to_string(),
        ));
    }
    if !is_valid_header_name(name) {
        return Err(Error::InvalidData(
            "invalid header line: invalid name".to_string(),
        ));
    }

    // ヘッダー値の OWS を除去 (RFC 9110 Section 5.5: OWS = *( SP / HTAB ))
    let trimmed_value = trim_ows(value);
    if !is_valid_field_value(trimmed_value) {
        return Err(Error::InvalidData(
            "invalid header line: invalid value (contains control characters)".to_string(),
        ));
    }

    Ok((name.to_string(), trimmed_value.to_string()))
}

/// request-target の形式を判定
///
/// RFC 9112 Section 3.2:
/// - origin-form: "/" で始まる (absolute-path [ "?" query ])
/// - absolute-form: スキーム付き URI
/// - authority-form: host:port (CONNECT 用)
/// - asterisk-form: "*"
pub(crate) fn parse_request_target_form(target: &str) -> Result<RequestTargetForm, Error> {
    if target.is_empty() {
        return Err(Error::InvalidData(
            "invalid request-target: empty".to_string(),
        ));
    }

    // asterisk-form: "*"
    if target == "*" {
        return Ok(RequestTargetForm::Asterisk);
    }

    // origin-form: "/" で始まる
    if target.starts_with('/') {
        return validate_origin_form(target).map(|()| RequestTargetForm::Origin);
    }

    // absolute-form: "://" を含む場合は明確に absolute-form
    if target.contains("://") {
        return validate_absolute_form(target);
    }

    // authority-form: host:port (CONNECT 用)
    // authority-form を先に試す (host:port は scheme:hier-part と文法的に曖昧なため)
    if validate_authority_form(target).is_ok() {
        return Ok(RequestTargetForm::Authority);
    }

    // absolute-form: "://" を含まない absolute-URI (例: urn:isbn:0451450523)
    if let Some(_scheme_len) = detect_scheme(target) {
        return validate_absolute_form(target);
    }

    Err(Error::InvalidData(
        "invalid request-target: unrecognized form".to_string(),
    ))
}

/// absolute-form の検証
///
/// RFC 3986: absolute-URI = scheme ":" hier-part [ "?" query ]
fn validate_absolute_form(target: &str) -> Result<RequestTargetForm, Error> {
    let scheme_len = detect_scheme(target)
        .ok_or_else(|| Error::InvalidData("invalid request-target: invalid scheme".to_string()))?;
    let scheme = &target[..scheme_len];
    // スキームの検証
    if !scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
    {
        return Err(Error::InvalidData(
            "invalid request-target: invalid scheme".to_string(),
        ));
    }
    for c in scheme.chars().skip(1) {
        if !c.is_ascii_alphanumeric() && c != '+' && c != '-' && c != '.' {
            return Err(Error::InvalidData(
                "invalid request-target: invalid scheme".to_string(),
            ));
        }
    }
    // absolute-URI にフラグメントは含まれない (RFC 3986)
    if target.contains('#') {
        return Err(Error::InvalidData(
            "invalid request-target: fragment not allowed".to_string(),
        ));
    }
    // IPv6 リテラルの括弧対応を検証 (RFC 3986 Section 3.2.2)
    validate_ipv6_brackets(target)?;
    // scheme ":" 以降の URI 文字検証 (RFC 3986)
    let rest = &target[scheme_len + 1..];
    validate_absolute_uri_parts(rest)?;

    // RFC 9110 Section 4.2.1/4.2.2: http/https URI の検証
    // http-URI  = "http"  "://" authority path-abempty [ "?" query ]
    // https-URI = "https" "://" authority path-abempty [ "?" query ]
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower == "http" || scheme_lower == "https" {
        let Some(after_slashes) = rest.strip_prefix("//") else {
            return Err(Error::InvalidData(
                "http/https URI must contain \"://\" (RFC 9110 Section 4.2)".to_string(),
            ));
        };
        let authority_end = after_slashes
            .find(['/', '?'])
            .unwrap_or(after_slashes.len());
        let authority = &after_slashes[..authority_end];

        // RFC 9110 Section 4.2.4: http/https URI の userinfo を拒否する (SHOULD)
        if authority.contains('@') {
            return Err(Error::InvalidData(
                "userinfo not allowed in http/https URI (RFC 9110 Section 4.2.4)".to_string(),
            ));
        }

        // RFC 9110 Section 4.2.1/4.2.2: 空 host を拒否する (MUST)
        if authority.is_empty() || authority.starts_with(':') {
            return Err(Error::InvalidData(
                "empty host identifier in http/https URI (RFC 9110 Section 4.2)".to_string(),
            ));
        }

        // RFC 3986 Section 3.2.2 の authority 構文を検証する。
        // 文字種検証だけでは port の数字性、複数コロン、入れ子の角括弧を
        // 検出できないため、Host::parse で host:port を厳格に検証する。
        // userinfo は上で拒否済みなので、authority は host:port のみ。
        Host::parse(authority)
            .map_err(|_| Error::InvalidData("invalid authority in http/https URI".to_string()))?;
    }

    Ok(RequestTargetForm::Absolute)
}

/// IPv6 リテラルの括弧対応を検証
///
/// RFC 3986 Section 3.2.2:
/// IP-literal = "[" ( IPv6address / IPvFuture ) "]"
///
/// "[" があれば対応する "]" が必要
fn validate_ipv6_brackets(target: &str) -> Result<(), Error> {
    let open_count = target.chars().filter(|&c| c == '[').count();
    let close_count = target.chars().filter(|&c| c == ']').count();

    if open_count != close_count {
        return Err(Error::InvalidData(
            "invalid request-target: unmatched IPv6 brackets".to_string(),
        ));
    }

    // "[" の後に "]" があることを確認 (順序チェック)
    let mut depth = 0i32;
    for c in target.chars() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth < 0 {
                    return Err(Error::InvalidData(
                        "invalid request-target: unmatched IPv6 brackets".to_string(),
                    ));
                }
            }
            _ => {}
        }
    }

    Ok(())
}

/// absolute-URI の hier-part と query の文字を検証する
///
/// RFC 3986: absolute-URI = scheme ":" hier-part [ "?" query ]
/// hier-part = "//" authority path-abempty / path-absolute / path-rootless / path-empty
///
/// authority 部分では "[" / "]" を IPv6 リテラル用に許可する
/// path/query 部分では pchar + "/" + "?" のみを許可する
fn validate_absolute_uri_parts(rest: &str) -> Result<(), Error> {
    // "//" で始まる場合は authority + path-abempty
    let path_start = if let Some(after_slashes) = rest.strip_prefix("//") {
        let authority_len = after_slashes
            .find(['/', '?'])
            .unwrap_or(after_slashes.len());
        validate_authority_chars(&after_slashes[..authority_len])?;
        authority_len + 2
    } else {
        0
    };

    let rest = &rest[path_start..];

    // "?" でパスとクエリを分割
    let (path, query) = if let Some(pos) = rest.find('?') {
        (&rest[..pos], Some(&rest[pos + 1..]))
    } else {
        (rest, None)
    };

    if !path.is_empty() {
        validate_path_chars(path)?;
    }
    if let Some(q) = query {
        validate_query_chars(q)?;
    }

    Ok(())
}

/// authority 部分の文字検証 (RFC 3986 Section 3.2)
///
/// authority = [ userinfo "@" ] host [ ":" port ]
/// "[" / "]" は IP-literal 用に許可する
fn validate_authority_chars(authority: &str) -> Result<(), Error> {
    let bytes = authority.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err(Error::InvalidData(
                    "invalid authority: invalid percent-encoding".to_string(),
                ));
            }
            i += 3;
        } else if is_unreserved_byte(b)
            || is_sub_delim_byte(b)
            || b == b':'
            || b == b'@'
            || b == b'['
            || b == b']'
        {
            i += 1;
        } else {
            return Err(Error::InvalidData(alloc::format!(
                "invalid authority: illegal character 0x{:02X}",
                b
            )));
        }
    }
    Ok(())
}

/// origin-form の検証
///
/// RFC 9112 Section 3.2.1:
/// origin-form = absolute-path [ "?" query ]
fn validate_origin_form(target: &str) -> Result<(), Error> {
    if !target.starts_with('/') {
        return Err(Error::InvalidData(
            "invalid origin-form: must start with '/'".to_string(),
        ));
    }

    // フラグメントは request-target に含まれない
    if target.contains('#') {
        return Err(Error::InvalidData(
            "invalid request-target: fragment not allowed".to_string(),
        ));
    }

    // "?" でパスとクエリを分割
    let (path, query) = if let Some(pos) = target.find('?') {
        (&target[..pos], Some(&target[pos + 1..]))
    } else {
        (target, None)
    };

    // パスの検証 (RFC 3986 pchar + "/")
    validate_path_chars(path)?;

    // クエリの検証 (RFC 3986 query)
    if let Some(q) = query {
        validate_query_chars(q)?;
    }

    Ok(())
}

/// パス文字の検証 (RFC 3986 Section 3.3)
fn validate_path_chars(path: &str) -> Result<(), Error> {
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            // パーセントエンコーディング検証
            if i + 2 >= bytes.len() {
                return Err(Error::InvalidData(
                    "invalid path: incomplete percent-encoding".to_string(),
                ));
            }
            if !bytes[i + 1].is_ascii_hexdigit() || !bytes[i + 2].is_ascii_hexdigit() {
                return Err(Error::InvalidData(
                    "invalid path: invalid percent-encoding".to_string(),
                ));
            }
            i += 3;
        } else if is_pchar_or_slash(b) {
            i += 1;
        } else {
            return Err(Error::InvalidData(alloc::format!(
                "invalid path: illegal character 0x{:02X}",
                b
            )));
        }
    }
    Ok(())
}

/// クエリ文字の検証 (RFC 3986 Section 3.4)
fn validate_query_chars(query: &str) -> Result<(), Error> {
    let bytes = query.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            // パーセントエンコーディング検証
            if i + 2 >= bytes.len() {
                return Err(Error::InvalidData(
                    "invalid query: incomplete percent-encoding".to_string(),
                ));
            }
            if !bytes[i + 1].is_ascii_hexdigit() || !bytes[i + 2].is_ascii_hexdigit() {
                return Err(Error::InvalidData(
                    "invalid query: invalid percent-encoding".to_string(),
                ));
            }
            i += 3;
        } else if is_query_char(b) {
            i += 1;
        } else {
            return Err(Error::InvalidData(alloc::format!(
                "invalid query: illegal character 0x{:02X}",
                b
            )));
        }
    }
    Ok(())
}

/// authority-form の形式判定用の簡易判定
///
/// RFC 9112 Section 3.2.3:
/// authority-form = uri-host ":" port
///
/// authority-form は CONNECT メソッドでのみ使用される形式だが、この関数は
/// `parse_request_target_form` から全メソッドの target に対して形式判定の候補として呼ばれる。
/// メソッドとの整合性は呼び出し側で検証する。
///
/// 形式判定のために host 部分の `Host::parse` と port の数値検証だけを行う。
/// CONNECT の authority-form 候補に対する target 全体の厳密検証は
/// `validate_connect_authority_form` が行う。
fn validate_authority_form(target: &str) -> Result<(), Error> {
    // ポートは必須
    let colon_pos = target
        .rfind(':')
        .ok_or_else(|| Error::InvalidData("invalid authority-form: missing port".to_string()))?;

    let host = &target[..colon_pos];
    let port_str = &target[colon_pos + 1..];

    // ホストが空でないこと
    if host.is_empty() {
        return Err(Error::InvalidData(
            "invalid authority-form: empty host".to_string(),
        ));
    }

    // ポートの検証
    if port_str.is_empty() {
        return Err(Error::InvalidData(
            "invalid authority-form: empty port".to_string(),
        ));
    }
    if !port_str.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::InvalidData(
            "invalid authority-form: port must be numeric".to_string(),
        ));
    }
    let _port: u16 = port_str
        .parse()
        .map_err(|_| Error::InvalidData("invalid authority-form: port out of range".to_string()))?;

    // Host パーサで host を検証
    crate::host::Host::parse(host)
        .map_err(|_| Error::InvalidData("invalid authority-form: invalid host".to_string()))?;

    Ok(())
}

/// メソッドと request-target 形式の組み合わせ検証
///
/// RFC 9112 Section 3.2:
/// - CONNECT: authority-form のみ
/// - OPTIONS: asterisk-form または origin-form/absolute-form
/// - その他: origin-form または absolute-form
///
/// CONNECT の authority-form は target 全体を `Host::parse` で厳密に検証し、port を必須にする。
pub(crate) fn validate_request_target_for_method(
    method: &str,
    target: &str,
    form: &RequestTargetForm,
) -> Result<(), Error> {
    match method {
        "CONNECT" => {
            if *form != RequestTargetForm::Authority {
                return Err(Error::InvalidData(
                    "CONNECT method requires authority-form request-target".to_string(),
                ));
            }
            validate_connect_authority_form(target).map_err(|_| {
                Error::InvalidData("invalid authority-form: invalid host or port".to_string())
            })?;
        }
        "OPTIONS" => {
            // OPTIONS は asterisk-form, origin-form, absolute-form を許可
            if *form == RequestTargetForm::Authority {
                return Err(Error::InvalidData(
                    "OPTIONS method does not allow authority-form request-target".to_string(),
                ));
            }
        }
        _ => {
            // その他のメソッドは origin-form または absolute-form のみ
            match form {
                RequestTargetForm::Origin | RequestTargetForm::Absolute => {}
                RequestTargetForm::Authority => {
                    return Err(Error::InvalidData(alloc::format!(
                        "{} method does not allow authority-form request-target",
                        method
                    )));
                }
                RequestTargetForm::Asterisk => {
                    return Err(Error::InvalidData(alloc::format!(
                        "{} method does not allow asterisk-form request-target",
                        method
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Transfer-Encoding 解析結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferEncodingResult {
    /// 有効な transfer-coding がない
    ///
    /// `parse_transfer_encoding_for_response` では、Transfer-Encoding ヘッダーが
    /// 存在しても空または空要素だけの場合はこの値を返す。呼び出し側の
    /// `resolve_body_headers_for_response` がヘッダーの存在を判定し、その場合は
    /// `Other` に変換する。
    None,
    /// chunked が最後 (chunked フレーミング)
    Chunked,
    /// chunked がないか最後でない (レスポンス: close-delimited)
    Other,
}

/// リクエストの Transfer-Encoding 分類
///
/// パーサーは構文エラーだけを `Error::InvalidData` として返し、HTTP version と
/// メソッドに依存するエラーはこの分類を呼び出し側が公開 Error に変換する。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestTransferEncoding {
    /// 有効な transfer-coding がない (ヘッダーなし、または空・空要素だけ)
    None,
    /// chunked のみ (chunked フレーミング)
    Chunked,
    /// chunked が最終で、chunked 以外のコーディングを含む
    UnsupportedCoding,
    /// 有効なトークンがあり、chunked がないか最終でない framing fault
    FramingFault,
}

/// Transfer-Encoding ヘッダーが存在するかどうかを判定する (空または空要素だけの値でも true)
///
/// RFC 9112 Section 6.3 は Transfer-Encoding ヘッダーの有無を基準にフレーミングを
/// 判定する。RFC 9112 Section 6.1 は Transfer-Encoding を HTTP/1.1 で定義し、
/// HTTP/1.0 メッセージに Transfer-Encoding が含まれる場合は framing fault として
/// 扱う。RTSP は RFC 2326 Section 5 で Transfer-Encoding を定義しておらず、本実装は
/// HTTP/1.1 完全一致以外の version の Transfer-Encoding を拒否する。
/// RFC 9110 Section 5.6.1.2 の空リスト要素の無視はフィールド値の解析規則であり、
/// ヘッダー自体の存在を否定しない。トークン解析の結果と存在判定を分離するために
/// 本関数を使う。encoder も同じ存在判定を共有する。
///
/// 本実装は本リリース時点の RFC 9112 Section 6.1 / 6.3 と RFC 9110 Section 5.6.1.2 に
/// 基づく。将来の RFC 改訂や erratum でフレーミング規則が変更される可能性がある。
pub(crate) fn has_transfer_encoding_header(headers: &[(HeaderName, String)]) -> bool {
    headers.iter().any(|(name, _)| name == "Transfer-Encoding")
}

/// Transfer-Encoding のパラメータ検証モード
///
/// RFC 9110 Section 5.6.3 の BWS は、受信者が解析して除去し (MUST)、送信者は
/// 生成してはならない (MUST NOT)。デコーダーと `HttpHead::is_chunked` は
/// 受信者向け、エンコーダーは送信者向けの検証を使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferEncodingMode {
    /// 受信者向け (`=` 前後の BWS を受理)
    Recipient,
    /// 送信者向け (`=` 前後の BWS を拒否)
    Sender,
}

/// パラメータ ABNF 違反のエラーを作る
fn invalid_transfer_parameter_error() -> Error {
    Error::InvalidData("invalid Transfer-Encoding: invalid transfer-coding parameter".to_string())
}

/// RFC 9112 Section 7.2 の圧縮用 transfer-coding かどうか
///
/// 引数は ASCII 小文字化済みのベースコーディング名を渡す。
fn is_compression_coding(coding: &str) -> bool {
    matches!(
        coding,
        "compress" | "x-compress" | "deflate" | "gzip" | "x-gzip"
    )
}

/// 1 つの transfer-parameter を検証する
///
/// RFC 9110 Section 10.1.4: transfer-parameter = token BWS "=" BWS ( token / quoted-string )
///
/// パラメータ名と値を検証し、送信者向けの場合は `=` 前後の OWS を BWS として記録する。
/// パラメータ ABNF の違反は BWS より先に返す。
fn validate_transfer_parameter(
    parameter: &str,
    mode: TransferEncodingMode,
    bws_seen: &mut bool,
) -> Result<(), Error> {
    // `;` の後ろの OWS はパラメータの区切りに属する。RFC 9110 Section 5.6.3 の
    // OWS は SP / HTAB のみなので、Unicode 空白は除去しない。
    let parameter = trim_ows_start(parameter);
    let Some((name_part, value_part)) = parameter.split_once('=') else {
        return Err(invalid_transfer_parameter_error());
    };
    let name = trim_ows(name_part);
    if !is_valid_token(name) {
        return Err(invalid_transfer_parameter_error());
    }

    // BWS = OWS。送信者は BWS を生成してはならない (RFC 9110 Section 5.6.3 MUST NOT)。
    // 受信者は BWS を解析して除去する (同 MUST) ので、受信者向けでは記録しない。
    if mode == TransferEncodingMode::Sender
        && (name_part != name || value_part != trim_ows_start(value_part))
    {
        *bws_seen = true;
    }

    // BWS は `token BWS "=" BWS value` の `=` 前後だけを対象にする。値の後ろの OWS は
    // transfer-coding の OWS、リスト区切り、フィールド末尾の OWS として許可する。
    let value_start = trim_ows_start(value_part);
    if value_start.is_empty() {
        return Err(invalid_transfer_parameter_error());
    }
    if let Some(after_quote) = value_start.strip_prefix('"') {
        // RFC 9110 Section 5.6.4: quoted-string。閉じ DQUOTE の後ろは OWS だけを許す。
        let (_, remaining) =
            parse_quoted_string_str(after_quote).map_err(|_| invalid_transfer_parameter_error())?;
        if !trim_ows(remaining).is_empty() {
            return Err(invalid_transfer_parameter_error());
        }
    } else {
        // RFC 9110 Section 5.6.2: token = 1*tchar
        let value = trim_ows(value_start);
        if !is_valid_token(value) {
            return Err(invalid_transfer_parameter_error());
        }
    }
    Ok(())
}

/// 1 つの transfer-coding 要素を解析する
///
/// RFC 9110 Section 10.1.4: transfer-coding = token *( OWS ";" OWS transfer-parameter )
///
/// 空のリスト要素は `Ok(None)` を返す。ベースコーディング名は ASCII 小文字化して返す。
/// chunked と圧縮コーディングのパラメータ拒否、パラメータ ABNF 検証、
/// 送信者向けの BWS 拒否をここで行う。
fn parse_transfer_coding(
    element: &str,
    mode: TransferEncodingMode,
) -> Result<Option<String>, Error> {
    // RFC 9110 Section 5.6.3 の OWS は SP / HTAB のみ。str::trim() の Unicode 空白除去は
    // 前段プロキシとの解釈不一致による HTTP Request Smuggling (CWE-444) の足場になるため、
    // trim_ows を使う。
    let element = trim_ows(element);
    if element.is_empty() {
        return Ok(None);
    }

    // `;` は quoted-string 内にも現れ得るため、引用符を考慮して分割する。
    let parts = split_with_quotes(element, ';');
    let base_coding = trim_ows(&parts[0]);
    if !is_valid_token(base_coding) {
        return Err(Error::InvalidData(
            "invalid Transfer-Encoding: not a valid token".to_string(),
        ));
    }

    let coding = base_coding.to_ascii_lowercase();
    if coding == "chunked" && parts.len() > 1 {
        // RFC 9112 Section 7.1: chunked はパラメータを定義しない。既存の拒否を維持する。
        return Err(Error::InvalidData(
            "invalid Transfer-Encoding: chunked does not accept parameters (RFC 9112 Section 7.1)"
                .to_string(),
        ));
    }

    if parts.len() > 1 {
        let mut bws_seen = false;
        for parameter in &parts[1..] {
            validate_transfer_parameter(parameter, mode, &mut bws_seen)?;
        }
        // BWS は 1 つの transfer-coding 要素内の全パラメータの ABNF 検証を通過した後に
        // 判定する。要素をまたぐ場合は、既存どおりトークン順のエラー優先に従う。
        if mode == TransferEncodingMode::Sender && bws_seen {
            // RFC 9110 Section 5.6.3: 送信者は BWS を生成してはならない (MUST NOT)。
            return Err(Error::InvalidData(
                "invalid Transfer-Encoding: BWS is not allowed in transfer-coding parameter (RFC 9110 Section 5.6.3)"
                    .to_string(),
            ));
        }
        if is_compression_coding(&coding) {
            // RFC 9112 Section 7.2: 圧縮コーディングはパラメータを定義せず、
            // パラメータの存在は error として扱う SHOULD。
            return Err(Error::InvalidData(
                "invalid Transfer-Encoding: compression coding does not accept parameters (RFC 9112 Section 7.2)"
                    .to_string(),
            ));
        }
    }

    Ok(Some(coding))
}

/// Transfer-Encoding ヘッダーを解析 (リクエスト用、受信者向け)
///
/// RFC 9112 Section 6.1: transfer-coding は適用順に列挙され、chunked 以外の
/// コーディングをリクエストに適用する場合は chunked を最終コーディングにしなければ
/// ならない。RFC 9112 Section 6.3 item 4: chunked が最終エンコーディングでない
/// リクエストはボディ長を決められないため framing fault とする。
/// RFC 9110 Section 10.1.4 の transfer-coding と transfer-parameter の ABNF に従って
/// パラメータを検証し、quoted-string を考慮してリストを解析する。
///
/// 次の構文エラーは `Err(Error::InvalidData)` を返す。
/// - token 不正
/// - パラメータ ABNF 違反
/// - chunked のパラメータ (RFC 9112 Section 7.1)
/// - compress / x-compress / deflate / gzip / x-gzip (ASCII 大文字小文字を区別しない) の
///   パラメータ (RFC 9112 Section 7.2)
/// - 重複 chunked
///
/// 受信者向けの検証なので、RFC 9110 Section 5.6.3 に従い `=` 前後の BWS を受理して
/// 無視する。エンコーダーは送信者向けの `parse_transfer_encoding_for_request_sender`
/// を使う。
///
/// - 有効なトークンなし (ヘッダーなし、または空・空要素だけ) → Ok(None)
/// - chunked のみ → Ok(Chunked)
/// - chunked が最終で、chunked 以外のコーディングを含む → Ok(UnsupportedCoding)
/// - chunked がないか最終でない → Ok(FramingFault)
///
/// 空または空要素だけの場合はトークン解析としては有効なトークンなしの Ok(None) を
/// 返す。RFC 9110 Section 5.6.1.2 の空リスト要素の無視はフィールド値の解析規則で
/// あり、ヘッダー自体の存在を否定しない。ヘッダー自体の存在判定と空 TE の framing
/// fault は `resolve_body_headers_for_request` が、encoder では呼び出し側が行う。
/// 分類をどの公開 Error に変換するかは呼び出し側が HTTP version とメソッドを見て
/// 決める。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.1.2 / Section 5.6.3 /
/// Section 5.6.4 / Section 10.1.4 と RFC 9112 Section 6.1 / Section 6.3 item 4 /
/// Section 7.1 / Section 7.2 に基づく。将来の RFC 改訂や erratum で規則が変更される
/// 可能性がある。
pub(crate) fn parse_transfer_encoding_for_request(
    headers: &[(HeaderName, String)],
) -> Result<RequestTransferEncoding, Error> {
    parse_transfer_encoding_for_request_with_mode(headers, TransferEncodingMode::Recipient)
}

/// Transfer-Encoding ヘッダーを解析 (リクエスト用、エンコーダーの送信者向け)
///
/// 分類と構文検証は `parse_transfer_encoding_for_request` と同じ。加えて
/// RFC 9110 Section 5.6.3 に従い、パラメータの `=` 前後の BWS を拒否する。
/// 1 つの transfer-coding 要素内では、chunked のパラメータエラーとパラメータ ABNF 違反を
/// BWS より先に返し、BWS を圧縮コーディングのパラメータ拒否より先に返す。要素をまたぐ
/// 場合は、先頭要素のエラーを優先するトークン順のエラー優先に従う。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 10.1.4 と
/// RFC 9112 Section 6.1 / Section 6.3 item 4 / Section 7.1 / Section 7.2 に基づく。
/// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
pub(crate) fn parse_transfer_encoding_for_request_sender(
    headers: &[(HeaderName, String)],
) -> Result<RequestTransferEncoding, Error> {
    parse_transfer_encoding_for_request_with_mode(headers, TransferEncodingMode::Sender)
}

/// Transfer-Encoding ヘッダーを解析する (リクエスト用の共通実装)
fn parse_transfer_encoding_for_request_with_mode(
    headers: &[(HeaderName, String)],
    mode: TransferEncodingMode,
) -> Result<RequestTransferEncoding, Error> {
    let mut chunked_count = 0;
    let mut coding_count = 0;
    let mut last_coding_is_chunked = false;

    for (name, value) in headers {
        if name != "Transfer-Encoding" {
            continue;
        }
        // RFC 9110 Section 5.6.1.2: 空のリスト要素は無視する (MUST)。
        // RFC 9110 Section 10.1.4 の transfer-coding リストは quoted-string 内の
        // カンマで分割しない。
        for element in split_with_quotes(value, ',') {
            let Some(coding) = parse_transfer_coding(&element, mode)? else {
                continue;
            };
            if coding == "chunked" {
                chunked_count += 1;
                if chunked_count > 1 {
                    return Err(Error::InvalidData(
                        "invalid Transfer-Encoding: duplicate chunked".to_string(),
                    ));
                }
                last_coding_is_chunked = true;
            } else {
                last_coding_is_chunked = false;
            }
            coding_count += 1;
        }
    }

    if coding_count == 0 {
        return Ok(RequestTransferEncoding::None);
    }
    if !last_coding_is_chunked {
        return Ok(RequestTransferEncoding::FramingFault);
    }
    if coding_count == 1 {
        return Ok(RequestTransferEncoding::Chunked);
    }
    Ok(RequestTransferEncoding::UnsupportedCoding)
}

/// Transfer-Encoding ヘッダーを解析 (レスポンス用、受信者向け)
///
/// RFC 9112 Section 6.3 item 4:
/// - 有効なトークンがあり chunked が最終エンコーディング → Chunked
///   (chunked フレーミング)
/// - 有効なトークンがあり chunked がないか最終エンコーディングでない → Other (close-delimited)
/// - Transfer-Encoding ヘッダーがない、または空または空要素だけの場合 → None
///
/// RFC 9110 Section 10.1.4 の transfer-coding と transfer-parameter の ABNF に従って
/// パラメータを検証し、quoted-string を考慮してリストを解析する。
/// token 不正、パラメータ ABNF 違反、chunked のパラメータ、圧縮コーディングのパラメータ、
/// 重複 chunked は `Err(Error::InvalidData)` を返す。受信者向けの検証なので、
/// RFC 9110 Section 5.6.3 に従い `=` 前後の BWS を受理して無視する。
/// エンコーダーは送信者向けの `parse_transfer_encoding_for_response_sender` を使う。
///
/// 空または空要素だけの場合はトークン解析としては Transfer-Encoding なしの
/// None を返す。RFC 9110 Section 5.6.1.2 の空リスト要素の無視はフィールド値の解析
/// 規則であり、ヘッダー自体の存在を否定しない。ヘッダー自体の存在判定は decoder
/// では `resolve_body_headers_for_response` が、encoder では `has_header` が行う。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.1.2 / Section 5.6.3 /
/// Section 5.6.4 / Section 10.1.4 と RFC 9112 Section 6.1 / Section 6.3 item 4 /
/// Section 7.1 / Section 7.2 に基づく。将来の RFC 改訂や erratum で規則が変更される
/// 可能性がある。
pub(crate) fn parse_transfer_encoding_for_response(
    headers: &[(HeaderName, String)],
) -> Result<TransferEncodingResult, Error> {
    parse_transfer_encoding_for_response_with_mode(headers, TransferEncodingMode::Recipient)
}

/// Transfer-Encoding ヘッダーを解析 (レスポンス用、エンコーダーの送信者向け)
///
/// 分類と構文検証は `parse_transfer_encoding_for_response` と同じ。加えて
/// RFC 9110 Section 5.6.3 に従い、パラメータの `=` 前後の BWS を拒否する。
/// 1 つの transfer-coding 要素内では、chunked のパラメータエラーとパラメータ ABNF 違反を
/// BWS より先に返し、BWS を圧縮コーディングのパラメータ拒否より先に返す。要素をまたぐ
/// 場合は、先頭要素のエラーを優先するトークン順のエラー優先に従う。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 10.1.4 と
/// RFC 9112 Section 6.1 / Section 6.3 item 4 / Section 7.1 / Section 7.2 に基づく。
/// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
pub(crate) fn parse_transfer_encoding_for_response_sender(
    headers: &[(HeaderName, String)],
) -> Result<TransferEncodingResult, Error> {
    parse_transfer_encoding_for_response_with_mode(headers, TransferEncodingMode::Sender)
}

/// Transfer-Encoding ヘッダーを解析する (レスポンス用の共通実装)
fn parse_transfer_encoding_for_response_with_mode(
    headers: &[(HeaderName, String)],
    mode: TransferEncodingMode,
) -> Result<TransferEncodingResult, Error> {
    // すべての Transfer-Encoding ヘッダーを順に処理し、最後のコーディングで分類する
    let mut chunked_count = 0;
    let mut coding_count = 0;
    let mut last_coding_is_chunked = false;

    for (name, value) in headers {
        if name != "Transfer-Encoding" {
            continue;
        }
        // RFC 9110 Section 5.6.1.2: 空のリスト要素は無視する (MUST)。
        // RFC 9110 Section 10.1.4 の transfer-coding リストは quoted-string 内の
        // カンマで分割しない。
        for element in split_with_quotes(value, ',') {
            let Some(coding) = parse_transfer_coding(&element, mode)? else {
                continue;
            };
            if coding == "chunked" {
                chunked_count += 1;
                if chunked_count > 1 {
                    return Err(Error::InvalidData(
                        "invalid Transfer-Encoding: duplicate chunked".to_string(),
                    ));
                }
                last_coding_is_chunked = true;
            } else {
                last_coding_is_chunked = false;
            }
            coding_count += 1;
        }
    }

    if coding_count == 0 {
        return Ok(TransferEncodingResult::None);
    }

    // RFC 9112 Section 6.3: chunked が最後の場合のみ chunked フレーミング
    if last_coding_is_chunked {
        Ok(TransferEncodingResult::Chunked)
    } else {
        // chunked がないか最後でない場合は close-delimited
        Ok(TransferEncodingResult::Other)
    }
}

/// Content-Length ヘッダーを解析
pub(crate) fn parse_content_length(headers: &[(HeaderName, String)]) -> Result<Option<u64>, Error> {
    let mut value: Option<u64> = None;
    for (name, raw_value) in headers {
        if name == "Content-Length" {
            let parsed = parse_content_length_value(raw_value)?;
            if let Some(prev) = value {
                if prev != parsed {
                    return Err(Error::InvalidData(
                        "invalid Content-Length: mismatched values".to_string(),
                    ));
                }
            } else {
                value = Some(parsed);
            }
        }
    }
    Ok(value)
}

/// Content-Length 値をパース
///
/// RFC 9110 Section 8.6: Content-Length はカンマ区切りで複数値を持てる
/// すべての値が同一でなければならない
fn parse_content_length_value(input: &str) -> Result<u64, Error> {
    let mut result: Option<u64> = None;

    for part in input.split(',') {
        let part = trim_ows(part);
        if part.is_empty() {
            // RFC 9110 Section 5.6.1.2: empty list element MUST be ignored
            continue;
        }
        if !part.chars().all(|c| c.is_ascii_digit()) {
            return Err(Error::InvalidData(
                "invalid Content-Length: not a number".to_string(),
            ));
        }
        let value = part
            .parse::<u64>()
            .map_err(|_| Error::InvalidData("invalid Content-Length: overflow".to_string()))?;

        match result {
            None => result = Some(value),
            Some(prev) if prev != value => {
                return Err(Error::InvalidData(
                    "invalid Content-Length: mismatched values in list".to_string(),
                ));
            }
            Some(_) => {} // 同じ値なので OK
        }
    }

    result.ok_or_else(|| Error::InvalidData("invalid Content-Length: empty".to_string()))
}

/// リクエスト用: ボディヘッダー解決
///
/// RFC 9112 Section 6.3:
/// - Transfer-Encoding と Content-Length の両方がある場合はエラー
/// - 空または空要素だけの Transfer-Encoding ヘッダーは、Content-Length と共存しなければ
///   `invalid Transfer-Encoding: empty or no final chunked coding` のエラーになる
/// - 有効なトークンがあり chunked が最終でない場合は framing fault (Section 6.3 item 4 の
///   400 相当)、chunked が最終で他のコーディングを含む場合は未対応コーディング
///   (Section 6.1 の 501 相当) の分類結果を返す。Error への変換は呼び出し側が HTTP
///   version とメソッドを見て行う
///
/// 非空の Transfer-Encoding が未対応コーディングまたは framing fault の場合は、
/// Content-Length の解析と TE+CL 共存チェックより前に分類結果を返す。空の
/// Transfer-Encoding は Content-Length を解析したうえで共存エラー、なければ既存の
/// 空 TE framing エラーにする。chunked と Transfer-Encoding なしは Content-Length を
/// 解析したうえで共存エラーを判定する。`max_body_size` はこの関数では扱わない。
/// Transfer-Encoding のパラメータ ABNF 違反などの構文エラーはパーサーからそのまま返る。
///
/// RFC 9112 Section 6.1 は TE + CL のリクエストを拒否した場合も、応答後に接続を
/// 閉じることを MUST とする。Section 6.3 item 4 も chunked が最終でないリクエストに
/// 接続クローズを MUST とする。接続クローズは呼び出し側の責務とする。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 10.1.4 と
/// RFC 9112 Section 6.1 / Section 6.3 / Section 7.1 / Section 7.2 に基づく。
/// 将来の RFC 改訂や erratum でフレーミング規則が変更される可能性がある。
pub(crate) fn resolve_body_headers_for_request(
    headers: &[(HeaderName, String)],
) -> Result<(RequestTransferEncoding, Option<u64>), Error> {
    let has_transfer_encoding = has_transfer_encoding_header(headers);
    let transfer_encoding = parse_transfer_encoding_for_request(headers)?;

    // 非空 TE の分類エラーは Content-Length の解析より先に返す。
    if matches!(
        transfer_encoding,
        RequestTransferEncoding::UnsupportedCoding | RequestTransferEncoding::FramingFault
    ) {
        return Ok((transfer_encoding, None));
    }

    let content_length = parse_content_length(headers)?;

    if has_transfer_encoding && content_length.is_some() {
        return Err(Error::InvalidData(
            "invalid message: both Transfer-Encoding and Content-Length".to_string(),
        ));
    }

    if has_transfer_encoding && transfer_encoding == RequestTransferEncoding::None {
        // RFC 9112 Section 6.3 item 4: Transfer-Encoding ヘッダーが存在し、
        // chunked が最終エンコーディングでないリクエストはボディ長を決められない。
        // 空または空要素だけの Transfer-Encoding ヘッダーも「chunked が最終でない」
        // として拒否する。
        return Err(Error::InvalidData(
            "invalid Transfer-Encoding: empty or no final chunked coding".to_string(),
        ));
    }

    Ok((transfer_encoding, content_length))
}

/// レスポンス用: ボディヘッダー解決
///
/// RFC 9112 Section 6.3 (3):
/// > If a message is received with both a Transfer-Encoding and a
/// > Content-Length header field, the Transfer-Encoding overrides the
/// > Content-Length. Such a message might indicate an attempt to perform
/// > request smuggling (Section 11.2) or response splitting (Section 11.1)
/// > and ought to be handled as an error.
///
/// RFC 9112 Section 6.1:
/// > the server MUST close the connection after responding to such a request
/// > to avoid the potential attacks.
///
/// 両方が含まれるレスポンスは smuggling / response splitting (CWE-444 /
/// CWE-113) の兆候として `Error::InvalidData` を返す。リクエスト経路
/// (`resolve_body_headers_for_request`) と同じ扱いとし、呼び出し側に接続クローズ
/// 判断の余地を渡す。Transfer-Encoding ヘッダーの値が空または空要素だけの場合も、
/// ヘッダーが存在する以上は Content-Length との共存をエラーにする。
///
/// chunked が最終エンコーディングでない場合 (Transfer-Encoding ヘッダーの値が空
/// または空要素だけの場合を含む) は close-delimited として扱う (TE のみ存在時)。
/// Transfer-Encoding のパラメータ ABNF 違反などの構文エラーはパーサーからそのまま返る。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 10.1.4 と
/// RFC 9112 Section 6.1 / Section 6.3 / Section 7.1 / Section 7.2 に基づく。
/// 将来の RFC 改訂や erratum でフレーミング規則が変更される可能性がある。
pub(crate) fn resolve_body_headers_for_response(
    headers: &[(HeaderName, String)],
) -> Result<(TransferEncodingResult, Option<u64>), Error> {
    let has_transfer_encoding = has_transfer_encoding_header(headers);
    let te_result = parse_transfer_encoding_for_response(headers)?;
    let content_length = parse_content_length(headers)?;

    if has_transfer_encoding && content_length.is_some() {
        return Err(Error::InvalidData(
            "invalid message: both Transfer-Encoding and Content-Length".to_string(),
        ));
    }

    if te_result != TransferEncodingResult::None {
        return Ok((te_result, None));
    }

    if has_transfer_encoding {
        // RFC 9112 Section 6.3 item 4: Transfer-Encoding ヘッダーが存在し、
        // chunked が最終エンコーディングでないレスポンスは close-delimited。
        // 空または空要素だけの Transfer-Encoding ヘッダーも chunked なしとして
        // 同じ扱いにする。
        return Ok((TransferEncodingResult::Other, None));
    }

    Ok((TransferEncodingResult::None, content_length))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 バイトのチャンクを多数消費しても、チャンクごとにバッファ先頭が削除されない
    #[test]
    fn test_body_decoder_chunked_offset_avoids_per_chunk_drain() {
        let chunk_count = 100usize;
        let mut buf = Vec::new();
        for _ in 0..chunk_count {
            buf.extend_from_slice(b"1\r\nx\r\n");
        }
        buf.extend_from_slice(b"0\r\n\r\n");
        let original_len = buf.len();
        let mut phase = DecodePhase::BodyChunkedSize;
        let limits = DecoderLimits {
            max_buffer_size: 1024,
            ..Default::default()
        };
        let mut decoder = BodyDecoder::new();
        let mut body = Vec::new();
        let mut shrinks = 0usize;
        let mut last_len = original_len;
        let mut max_offset = 0usize;

        loop {
            match decoder
                .consume_body(&mut buf, &mut phase, 0, &limits)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => break,
                BodyProgress::Advanced | BodyProgress::NeedData => {}
            }
            let peeked_len = if let Some(data) = decoder.peek_body(&buf, &phase) {
                body.extend_from_slice(data);
                Some(data.len())
            } else {
                None
            };
            if let Some(len) = peeked_len {
                decoder
                    .consume_body(&mut buf, &mut phase, len, &limits)
                    .expect("ボディのデコードは成功するはず (実装バグ)");
            }
            if buf.len() != last_len {
                shrinks += 1;
                last_len = buf.len();
            }
            assert!(
                decoder.buf_offset() == 0 || decoder.buf_offset() < buf.len() / 2,
                "しきい値前詰めの不変条件が崩れた (実装バグ)"
            );
            assert!(
                buf.len() <= limits.max_buffer_size,
                "物理バッファが max_buffer_size を超えた (実装バグ)"
            );
            max_offset = max_offset.max(decoder.buf_offset());
        }

        assert_eq!(
            body,
            vec![b'x'; chunk_count],
            "ボディが一致しない (実装バグ)"
        );
        assert!(
            max_offset > 0,
            "消費位置がバッファ先頭より前へ進むはず (実装バグ)"
        );
        // 前詰めのたびに残りが半分以下になるため、前詰め回数は初期長の
        // ビット数 + 1 を超えない。チャンクごとの削除なら 100 回を超える。
        let mut max_shrinks = 1usize;
        let mut len = original_len;
        while len > 0 {
            len /= 2;
            max_shrinks += 1;
        }
        assert!(
            shrinks <= max_shrinks,
            "前詰め回数が上限を超えた (前詰め回数 {shrinks}, 上限 {max_shrinks}) (実装バグ)"
        );
        assert_eq!(
            decoder.buf_offset(),
            0,
            "完了時は前詰めされて消費位置が 0 になるはず (実装バグ)"
        );
        assert!(
            buf.is_empty(),
            "完了時は物理バッファが空になるはず (実装バグ)"
        );
    }

    /// Content-Length の小分け消費でも毎回バッファ先頭が削除されない
    #[test]
    fn test_body_decoder_content_length_offset_avoids_per_call_drain() {
        let mut buf = vec![b'a'; 1024];
        let mut phase = DecodePhase::BodyContentLength { remaining: 1024 };
        let limits = DecoderLimits {
            max_buffer_size: 1024,
            ..Default::default()
        };
        let mut decoder = BodyDecoder::new();
        let mut shrinks = 0usize;
        let mut last_len = buf.len();

        decoder
            .consume_body(&mut buf, &mut phase, 1, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.buf_offset(),
            1,
            "1 バイト消費後は消費位置だけが進むはず (実装バグ)"
        );
        assert_eq!(
            buf.len(),
            1024,
            "1 バイト消費後は物理バッファが削除されないはず (実装バグ)"
        );

        for _ in 1..1024 {
            decoder
                .consume_body(&mut buf, &mut phase, 1, &limits)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            if buf.len() != last_len {
                shrinks += 1;
                last_len = buf.len();
            }
            assert!(
                decoder.buf_offset() == 0 || decoder.buf_offset() < buf.len() / 2,
                "しきい値前詰めの不変条件が崩れた (実装バグ)"
            );
            assert!(
                buf.len() <= limits.max_buffer_size,
                "物理バッファが max_buffer_size を超えた (実装バグ)"
            );
        }

        assert!(
            matches!(phase, DecodePhase::Complete),
            "Content-Length をすべて消費したら Complete になるはず (実装バグ)"
        );
        // 前詰めのたびに残りが半分以下になるため、前詰め回数は初期長の
        // ビット数 + 1 を超えない。
        let mut max_shrinks = 1usize;
        let mut len = 1024usize;
        while len > 0 {
            len /= 2;
            max_shrinks += 1;
        }
        assert!(
            shrinks <= max_shrinks,
            "前詰め回数が上限を超えた (前詰め回数 {shrinks}, 上限 {max_shrinks}) (実装バグ)"
        );
        assert_eq!(
            decoder.buf_offset(),
            0,
            "完了時は前詰めされて消費位置が 0 になるはず (実装バグ)"
        );
        assert!(
            buf.is_empty(),
            "完了時は物理バッファが空になるはず (実装バグ)"
        );
    }

    /// close-delimited の消費でも毎回バッファ先頭が削除されない
    #[test]
    fn test_body_decoder_close_delimited_offset_avoids_per_call_drain() {
        let mut buf = vec![b'b'; 512];
        let mut phase = DecodePhase::BodyCloseDelimited;
        let limits = DecoderLimits {
            max_buffer_size: 512,
            ..Default::default()
        };
        let mut decoder = BodyDecoder::new();

        decoder
            .consume_body(&mut buf, &mut phase, 1, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.buf_offset(),
            1,
            "1 バイト消費後は消費位置だけが進むはず (実装バグ)"
        );
        assert_eq!(
            buf.len(),
            512,
            "1 バイト消費後は物理バッファが削除されないはず (実装バグ)"
        );

        decoder
            .consume_body(&mut buf, &mut phase, 511, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.buf_offset(),
            0,
            "しきい値を超えたら前詰めされて消費位置が 0 になるはず (実装バグ)"
        );
        assert!(
            buf.is_empty(),
            "しきい値を超えたら物理バッファが空になるはず (実装バグ)"
        );
        assert!(
            buf.len() <= limits.max_buffer_size,
            "物理バッファが max_buffer_size を超えた (実装バグ)"
        );
    }

    /// 強制前詰めで消費済みの先頭部分だけが削除される
    #[test]
    fn test_body_decoder_drain_consumed_resets_offset() {
        let mut buf = b"abcdef".to_vec();
        let mut phase = DecodePhase::BodyContentLength { remaining: 6 };
        let limits = DecoderLimits::default();
        let mut decoder = BodyDecoder::new();

        decoder
            .consume_body(&mut buf, &mut phase, 2, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.buf_offset(),
            2,
            "2 バイト消費後は buf_offset が 2 になるはず (実装バグ)"
        );
        assert_eq!(
            &buf, b"abcdef",
            "しきい値未満なので物理バッファは削除されないはず (実装バグ)"
        );

        decoder.drain_consumed(&mut buf);
        assert_eq!(
            decoder.buf_offset(),
            0,
            "強制前詰め後は消費位置が 0 になるはず (実装バグ)"
        );
        assert_eq!(
            &buf, b"cdef",
            "消費済みの先頭 2 バイトだけが削除されるはず (実装バグ)"
        );
    }

    /// reset_buf_offsets は消費位置だけを戻し、消費バイト数を保持する
    #[test]
    fn test_body_decoder_reset_buf_offsets_keeps_body_consumed() {
        let mut buf = b"abcdef".to_vec();
        let mut phase = DecodePhase::BodyContentLength { remaining: 6 };
        let limits = DecoderLimits::default();
        let mut decoder = BodyDecoder::new();

        decoder
            .consume_body(&mut buf, &mut phase, 2, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        // バッファを破棄してからオフセットを戻す契約に従う。
        buf.clear();
        decoder.reset_buf_offsets();
        assert_eq!(
            decoder.buf_offset(),
            0,
            "reset_buf_offsets 後は消費位置が 0 になるはず (実装バグ)"
        );
        assert_eq!(
            decoder.body_consumed, 2,
            "reset_buf_offsets は消費バイト数をクリアしないはず (実装バグ)"
        );
    }

    /// reset_buf_offsets は途中まで走査した行探索位置を 0 に戻す
    #[test]
    fn test_body_decoder_reset_buf_offsets_resets_line_scan_offset() {
        // CRLF を含まない 2 バイトのチャンクサイズ行を渡し、行探索位置を
        // 0 より大きい状態にする。
        let mut buf = b"12".to_vec();
        let mut phase = DecodePhase::BodyChunkedSize;
        let limits = DecoderLimits::default();
        let mut decoder = BodyDecoder::new();

        decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.line_scan_offset, 1,
            "CRLF 未到着の行探索位置が保存されるはず (実装バグ)"
        );

        decoder.reset_buf_offsets();
        assert_eq!(
            decoder.line_scan_offset, 0,
            "reset_buf_offsets 後は行探索位置が 0 になるはず (実装バグ)"
        );
    }

    /// buf_offset > 0 でチャンクサイズ行が feed を跨いでも正しく切り出される
    #[test]
    fn test_body_decoder_split_chunk_size_line_with_offset() {
        // 1 バイトチャンクの後に、chunk-ext 付きのチャンクサイズ行を分割して渡す。
        let mut buf = b"1\r\nx\r\n2;ext=abc".to_vec();
        let mut phase = DecodePhase::BodyChunkedSize;
        let limits = DecoderLimits::default();
        let mut decoder = BodyDecoder::new();
        let mut body = Vec::new();

        // 1 つ目のチャンクを消費して buf_offset を 6 にする
        decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let peeked_len = {
            let data = decoder
                .peek_body(&buf, &phase)
                .expect("チャンクデータがあるはず (実装バグ)");
            body.extend_from_slice(data);
            data.len()
        };
        decoder
            .consume_body(&mut buf, &mut phase, peeked_len, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.buf_offset(),
            6,
            "1 つ目のチャンク消費後は buf_offset が 6 になるはず (実装バグ)"
        );

        // 2 つ目のチャンクサイズ行が未完成なので Incomplete (NeedData) になる
        let progress = decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::NeedData,
            "未完成のチャンクサイズ行は NeedData を返すはず (実装バグ)"
        );
        assert!(
            decoder.line_scan_offset > 0,
            "未完成の行探索位置が保存されるはず (実装バグ)"
        );
        assert_eq!(
            decoder.buf_offset(),
            6,
            "行探索では buf_offset が進まないはず (実装バグ)"
        );

        // 残りのチャンクサイズ行・チャンクデータ・終端を追加して再開する
        buf.extend_from_slice(b"def\r\nhi\r\n0\r\n\r\n");
        decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.peek_body(&buf, &phase),
            Some(&b"hi"[..]),
            "buf_offset > 0 のまま分割された行の後続チャンクデータが取れるはず (実装バグ)"
        );
        let peeked_len = {
            let data = decoder
                .peek_body(&buf, &phase)
                .expect("チャンクデータがあるはず (実装バグ)");
            body.extend_from_slice(data);
            data.len()
        };
        decoder
            .consume_body(&mut buf, &mut phase, peeked_len, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        loop {
            match decoder
                .consume_body(&mut buf, &mut phase, 0, &limits)
                .expect("ボディのデコードは成功するはず (実装バグ)")
            {
                BodyProgress::Complete { .. } => break,
                BodyProgress::Advanced | BodyProgress::NeedData => {}
            }
            let peeked_len = {
                let data = decoder
                    .peek_body(&buf, &phase)
                    .expect("チャンクデータがあるはず (実装バグ)");
                body.extend_from_slice(data);
                data.len()
            };
            decoder
                .consume_body(&mut buf, &mut phase, peeked_len, &limits)
                .expect("ボディのデコードは成功するはず (実装バグ)");
        }
        assert_eq!(
            &body, b"xhi",
            "分割された行のチャンクボディが一致しない (実装バグ)"
        );
    }

    /// buf_offset > 0 でトレーラー行が feed を跨いでも正しく切り出される
    #[test]
    fn test_body_decoder_split_trailer_line_with_offset() {
        // 1 バイトチャンク 2 つの後に、トレーラー行を分割して渡す。
        // トレーラー行を長くして、前詰めが起きず buf_offset が残るようにする。
        let mut buf = b"1\r\nx\r\n1\r\ny\r\n0\r\nX-Test: abcdefghi".to_vec();
        let mut phase = DecodePhase::BodyChunkedSize;
        let limits = DecoderLimits::default();
        let mut decoder = BodyDecoder::new();
        decoder.set_declared_trailers(vec!["x-test".to_string()]);

        // 2 つのチャンクを消費してから終端チャンクのサイズ行を処理する
        for _ in 0..2 {
            decoder
                .consume_body(&mut buf, &mut phase, 0, &limits)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            let peeked_len = {
                let data = decoder
                    .peek_body(&buf, &phase)
                    .expect("チャンクデータがあるはず (実装バグ)");
                data.len()
            };
            decoder
                .consume_body(&mut buf, &mut phase, peeked_len, &limits)
                .expect("ボディのデコードは成功するはず (実装バグ)");
        }
        assert!(
            decoder.buf_offset() > 0,
            "チャンク消費後は buf_offset が残るはず (実装バグ)"
        );

        // 終端チャンクのサイズ行とトレーラー行の先頭まで処理し、行を未完成で止める
        let progress = decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Advanced,
            "終端チャンクのサイズ行処理で ChunkedTrailer へ遷移するはず (実装バグ)"
        );
        assert!(
            decoder.buf_offset() > 0,
            "終端チャンクのサイズ行消費後は buf_offset が残るはず (実装バグ)"
        );
        assert!(
            decoder.line_scan_offset > 0,
            "未完成のトレーラー行の探索位置が保存されるはず (実装バグ)"
        );

        // 残りのトレーラー行と終端の空行を追加して再開する
        buf.extend_from_slice(b"j\r\n\r\n");
        let progress = decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Complete {
                trailers: vec![(
                    HeaderName::from_validated_bytes(b"X-Test".to_vec()),
                    "abcdefghij".to_string(),
                )],
            },
            "分割されたトレーラー行が正しく取得できるはず (実装バグ)"
        );
    }

    /// buf_offset > 0 で未消費データ長を超える消費はエラーになる
    #[test]
    fn test_body_decoder_consume_exceeds_unconsumed_with_offset() {
        let limits = DecoderLimits::default();
        for (label, phase) in [
            (
                "ContentLength",
                DecodePhase::BodyContentLength { remaining: 20 },
            ),
            (
                "ChunkedData",
                DecodePhase::BodyChunkedData { remaining: 20 },
            ),
            ("CloseDelimited", DecodePhase::BodyCloseDelimited),
        ] {
            let mut buf = vec![b'a'; 10];
            let mut decoder = BodyDecoder::new();
            let mut phase = phase;
            decoder
                .consume_body(&mut buf, &mut phase, 2, &limits)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                decoder.buf_offset(),
                2,
                "{label}: 2 バイト消費後は buf_offset が 2 になるはず (実装バグ)"
            );
            // 未消費は 8 バイトなので 9 バイト消費はエラーになる。
            // remaining は 18 バイトあるため、バッファ長のチェックが先に失敗する。
            let result = decoder.consume_body(&mut buf, &mut phase, 9, &limits);
            assert!(
                matches!(
                    &result,
                    Err(Error::InvalidData(message)) if message == "consume_body: len exceeds buffer"
                ),
                "{label}: 未消費データ長を超える消費はバッファ長エラーになるはず (実装バグ)"
            );
            assert_eq!(
                decoder.buf_offset(),
                2,
                "{label}: エラー後も buf_offset は変化しないはず (実装バグ)"
            );
        }
    }

    /// 行探索の途中で強制前詰めしても相対的な行探索位置が保たれる
    #[test]
    fn test_body_decoder_drain_consumed_during_line_scan_keeps_relative_offset() {
        let mut buf = b"1\r\nx\r\n2;ext=abc".to_vec();
        let mut phase = DecodePhase::BodyChunkedSize;
        let limits = DecoderLimits::default();
        let mut decoder = BodyDecoder::new();

        // 1 つ目のチャンクを消費し、2 つ目のチャンクサイズ行の先頭まで進める
        decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let peeked_len = {
            let data = decoder
                .peek_body(&buf, &phase)
                .expect("チャンクデータがあるはず (実装バグ)");
            data.len()
        };
        decoder
            .consume_body(&mut buf, &mut phase, peeked_len, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.buf_offset(),
            6,
            "1 つ目のチャンク消費後は buf_offset が 6 になるはず (実装バグ)"
        );
        let progress = decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::NeedData,
            "未完成のチャンクサイズ行は NeedData を返すはず (実装バグ)"
        );
        assert_eq!(
            decoder.buf_offset(),
            6,
            "行探索では buf_offset が進まないはず (実装バグ)"
        );
        let scan_offset = decoder.line_scan_offset;
        assert!(
            scan_offset > 0,
            "未完成の行探索位置が保存されるはず (実装バグ)"
        );

        // feed / mut_buf の上限超過時と同じ強制前詰めを行う
        decoder.drain_consumed(&mut buf);
        assert_eq!(
            decoder.buf_offset(),
            0,
            "強制前詰め後は buf_offset が 0 になるはず (実装バグ)"
        );
        assert_eq!(
            decoder.line_scan_offset, scan_offset,
            "相対的な行探索位置は前詰めで変化しないはず (実装バグ)"
        );
        assert_eq!(
            &buf, b"2;ext=abc",
            "消費済みの先頭部分だけが削除されるはず (実装バグ)"
        );

        buf.extend_from_slice(b"def\r\nhi\r\n0\r\n\r\n");
        let progress = decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            progress,
            BodyProgress::Advanced,
            "分割されたチャンクサイズ行が処理されるはず (実装バグ)"
        );
        assert_eq!(
            decoder.peek_body(&buf, &phase),
            Some(&b"hi"[..]),
            "前詰め後も分割された行の後続チャンクデータが取れるはず (実装バグ)"
        );
    }

    /// buf_offset > 0 でもチャンクサイズ行の長さは未消費領域の相対位置で判定される
    #[test]
    fn test_body_decoder_chunk_line_too_long_with_offset() {
        // 1 バイトチャンクの後に 20 バイトのチャンクサイズ行を置く
        let mut buf = b"1\r\nx\r\n12345678901234567890\r\n".to_vec();
        let mut phase = DecodePhase::BodyChunkedSize;
        let limits = DecoderLimits {
            max_chunk_line_size: 5,
            ..Default::default()
        };
        let mut decoder = BodyDecoder::new();

        decoder
            .consume_body(&mut buf, &mut phase, 0, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let peeked_len = {
            let data = decoder
                .peek_body(&buf, &phase)
                .expect("チャンクデータがあるはず (実装バグ)");
            data.len()
        };
        decoder
            .consume_body(&mut buf, &mut phase, peeked_len, &limits)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.buf_offset(),
            6,
            "1 つ目のチャンク消費後は buf_offset が 6 になるはず (実装バグ)"
        );

        let result = decoder.consume_body(&mut buf, &mut phase, 0, &limits);
        assert!(
            matches!(result, Err(Error::ChunkLineTooLong { size: 20, limit: 5 })),
            "チャンクサイズ行の長さが相対位置で判定されるはず (実装バグ)"
        );
    }
}
