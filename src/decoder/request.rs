//! HTTP リクエストデコーダー
//!
//! # RFC 非準拠
//!
//! - RFC 9112 Section 2.2: HTTP/1.1 メッセージはオクテット列として解析しなければならない (MUST) だが、
//!   本実装では UTF-8 として強制的に解析している。非 UTF-8 バイト列を含むリクエストは
//!   エラーとして拒否される。
//!
//! - RFC 9112 Section 2.2: request-line の前に受信した空行 (CRLF) を少なくとも 1 行は
//!   無視すべき (SHOULD) だが、本実装では厳格にパースし、先頭の空行を不正なリクエスト行
//!   として拒否する。アプリケーション層で必要に応じて先頭の空行を除去すること。

use crate::compression::{CompressionStatus, Decompressor, NoCompression};
use crate::error::Error;
use crate::header_name::HeaderName;
use crate::limits::DecoderLimits;
use crate::method::Method;
use crate::request::Request;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::validate::{
    escape_for_display, is_valid_protocol_version, is_valid_request_target, is_valid_token,
    requires_host_header,
};

use super::body::{
    BodyDecoder, BodyKind, BodyProgress, RequestTransferEncoding, collect_declared_trailers,
    find_line_from, has_transfer_encoding_header, parse_header_line, parse_request_target_form,
    resolve_body_headers_for_request, validate_request_target_for_method,
};
use super::buffer;
use super::head::RequestHead;
use super::phase::DecodePhase;

/// HTTP リクエストデコーダー (Sans I/O)
///
/// サーバー側でクライアントからのリクエストをパースする際に使用
///
/// # 型パラメータ
///
/// - `D`: 展開器の型。デフォルトは `NoCompression`（展開なし）。
///
/// # 使い方
///
/// ## 展開なし（既存 API 互換）
///
/// ```rust
/// use shiguredo_http11::RequestDecoder;
///
/// let mut decoder = RequestDecoder::new();
/// ```
///
/// ## 展開あり
///
/// ```ignore
/// use shiguredo_http11::RequestDecoder;
///
/// let mut decoder = RequestDecoder::with_decompressor(GzipDecompressor::new());
/// ```
#[derive(Debug)]
pub struct RequestDecoder<D: Decompressor = NoCompression> {
    buf: Vec<u8>,
    phase: DecodePhase,
    start_line: Option<String>,
    headers: Vec<(HeaderName, String)>,
    body_decoder: BodyDecoder,
    limits: DecoderLimits,
    /// decode() 用: デコード済みヘッダー
    decoded_head: Option<RequestHead>,
    /// decode() 用: ボディ種別
    decoded_body_kind: Option<BodyKind>,
    /// decode() 用: デコード済みボディ
    decoded_body: Vec<u8>,
    /// 展開器
    decompressor: D,
    /// 行探索の再開位置 (絶対オフセット)
    line_scan_offset: usize,
    /// `mut_buf` で確保した未確定領域のバイト数
    pending: usize,
}

impl Default for RequestDecoder<NoCompression> {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestDecoder<NoCompression> {
    /// 新しいデコーダーを作成
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            phase: DecodePhase::StartLine,
            start_line: None,
            headers: Vec::new(),
            body_decoder: BodyDecoder::new(),
            limits: DecoderLimits::default(),
            decoded_head: None,
            decoded_body_kind: None,
            decoded_body: Vec::new(),
            decompressor: NoCompression::new(),
            line_scan_offset: 0,
            pending: 0,
        }
    }

    /// 制限付きでデコーダーを作成
    pub fn with_limits(limits: DecoderLimits) -> Self {
        Self {
            buf: Vec::new(),
            phase: DecodePhase::StartLine,
            start_line: None,
            headers: Vec::new(),
            body_decoder: BodyDecoder::new(),
            limits,
            decoded_head: None,
            decoded_body_kind: None,
            decoded_body: Vec::new(),
            decompressor: NoCompression::new(),
            line_scan_offset: 0,
            pending: 0,
        }
    }
}

impl<D: Decompressor> RequestDecoder<D> {
    /// 展開器付きでデコーダーを作成
    pub fn with_decompressor(decompressor: D) -> Self {
        Self {
            buf: Vec::new(),
            phase: DecodePhase::StartLine,
            start_line: None,
            headers: Vec::new(),
            body_decoder: BodyDecoder::new(),
            limits: DecoderLimits::default(),
            decoded_head: None,
            decoded_body_kind: None,
            decoded_body: Vec::new(),
            decompressor,
            line_scan_offset: 0,
            pending: 0,
        }
    }

    /// 展開器と制限付きでデコーダーを作成
    pub fn with_decompressor_and_limits(decompressor: D, limits: DecoderLimits) -> Self {
        Self {
            buf: Vec::new(),
            phase: DecodePhase::StartLine,
            start_line: None,
            headers: Vec::new(),
            body_decoder: BodyDecoder::new(),
            limits,
            decoded_head: None,
            decoded_body_kind: None,
            decoded_body: Vec::new(),
            decompressor,
            line_scan_offset: 0,
            pending: 0,
        }
    }

    /// 制限設定を取得
    pub fn limits(&self) -> &DecoderLimits {
        &self.limits
    }

    /// 既にメモリ上にあるバイト列を内部バッファに投入する
    ///
    /// `data` を `extend_from_slice` でコピーする (通常は 1 回の memcpy)。
    /// `max_buffer_size` は未消費データ長に適用する。追加後の物理バッファ長が
    /// 上限を超える場合は、消費済みの先頭部分を前詰めするため追加の memmove が
    /// 発生する。
    /// `BufferOverflow` の `size` は未消費データ長 + 追加データ長とする。
    ///
    /// # 使い分け
    ///
    /// `feed` と [`mut_buf`](Self::mut_buf) / [`advance_buf`](Self::advance_buf)
    /// は入力経路の違う別の最適解として共存しており、用途で使い分ける:
    ///
    /// - **これから書き込む先のバッファが必要なケース** (OS の `read` でソケット
    ///   から受信する等): `mut_buf` / `advance_buf` を使う。OS が内部バッファに
    ///   直接書き込めるので、スタックバッファ → 内部 `Vec<u8>` のコピーが発生
    ///   しない。
    /// - **既にバイト列が `&[u8]` として手元にあるケース** (io_uring 等の完了通知
    ///   型 I/O で渡されるバイト列、テスト用バイトリテラル、別経路から受け取った
    ///   バイト列の中継等): `feed` を使う。`mut_buf(len) + copy_from_slice +
    ///   advance_buf(len)` だと「ゼロ初期化 + memcpy」の二段になるが、`feed`
    ///   は通常 1 memcpy で済む (前詰め時を除く)。
    pub fn feed(&mut self, data: &[u8]) -> Result<(), Error> {
        let max = self.limits.max_buffer_size;
        let physical_len = self.buf.len();
        self.body_decoder.drain_consumed_before_append(
            &mut self.buf,
            physical_len,
            data.len(),
            max,
        );
        buffer::feed(&mut self.buf, self.pending, max, data)
    }

    /// バッファにデータを追加 (制限チェックなし)
    ///
    /// 用途は [`feed`](Self::feed) と同じ「既にメモリ上にあるバイト列を投入する」
    /// で、`max_buffer_size` チェックをスキップする点だけが異なる。
    ///
    /// # 警告
    ///
    /// この関数は `DecoderLimits` による `max_buffer_size` チェックをスキップする。
    /// 未信頼入力に対して使用すると、メモリを無制限に消費して OOM を引き起こす可能性がある。
    /// 信頼済み入力またはテスト用途にのみ使用すること。
    ///
    /// 消費済みのデータは前詰めされず、未消費データの末尾に追記される。
    /// 内部バッファ長は未消費データ長の 2 倍未満に収まる。
    pub fn feed_unchecked(&mut self, data: &[u8]) {
        buffer::feed_unchecked(&mut self.buf, self.pending, data);
    }

    /// 内部バッファ末尾に `len` バイトの書き込み枠を確保し、その可変スライスを返す
    ///
    /// 返るスライスは `Vec::resize(_, 0)` によりゼロ初期化済みなので、
    /// `std::io::Read::read` 等にそのまま渡せる。書き込み後は必ず
    /// [`advance_buf`](Self::advance_buf) で実書き込みバイト数を通知すること。
    ///
    /// 直前の `mut_buf` で確保された未確定領域は、関数の先頭で必ず破棄される
    /// (`advance_buf` 呼び忘れの回復)。よってエラー時 (`BufferOverflow`) も
    /// 「呼び出し前の状態に巻き戻る」のではなく、「pending 領域が破棄された
    /// 上で新規枠が確保されない」状態になる。
    ///
    /// pending 破棄後の `remaining().len() + len` が `max_buffer_size` を
    /// 超える場合は `Err(Error::BufferOverflow)` を返す。
    /// 物理バッファ長が上限を超える場合は、消費済みの先頭部分を前詰めする
    /// ため追加の memmove が発生する。
    pub fn mut_buf(&mut self, len: usize) -> Result<&mut [u8], Error> {
        let max = self.limits.max_buffer_size;
        let physical_len = self.buf.len() - self.pending;
        self.body_decoder
            .drain_consumed_before_append(&mut self.buf, physical_len, len, max);
        buffer::mut_buf(&mut self.buf, &mut self.pending, max, len)
    }

    /// 直前の [`mut_buf`](Self::mut_buf) で確保した枠のうち、
    /// 実際に書き込まれた `len` バイトを確定する
    ///
    /// 残り (`mut_buf` で確保した長さ - `len`) は破棄される。
    /// `len = 0` で呼ぶと枠全体を破棄 (EOF や read 失敗時のリセット用)。
    ///
    /// `len > pending` の場合、debug ビルドでは panic、release ビルドでは
    /// `pending` で飽和する。
    pub fn advance_buf(&mut self, len: usize) {
        buffer::advance_buf(&mut self.buf, &mut self.pending, len);
    }

    /// 書き込み可能な残り容量を返す
    ///
    /// `max_buffer_size` から未消費データ長 (確定済みデータ + 未確定 `pending`)
    /// を引いた値。消費済みの先頭部分は含まない。
    /// `mut_buf(decoder.available_buf().min(N))` のようにチャンクサイズ
    /// を残容量に適応させる用途で使う。
    pub fn available_buf(&self) -> usize {
        buffer::available_buf(
            self.body_decoder.unconsumed(&self.buf),
            self.limits.max_buffer_size,
        )
    }

    /// バッファの残りデータを取得
    ///
    /// 消費済みの先頭部分は含まず、未消費データだけを返す。
    pub fn remaining(&self) -> &[u8] {
        buffer::remaining(self.body_decoder.unconsumed(&self.buf), self.pending)
    }

    /// デコーダーをリセット
    pub fn reset(&mut self) {
        self.buf.clear();
        self.phase = DecodePhase::StartLine;
        self.start_line = None;
        self.headers.clear();
        self.body_decoder.reset();
        self.decoded_head = None;
        self.decoded_body_kind = None;
        self.decoded_body.clear();
        self.decompressor.reset();
        self.line_scan_offset = 0;
        self.pending = 0;
    }

    /// バッファの残りデータを取り出す (トンネルモード用)
    ///
    /// CONNECT リクエスト受信後にトンネルモードに切り替わった場合、
    /// このメソッドでヘッダー終端以降のデータを取り出してトンネルの相手側
    /// (バックエンドサーバ) に転送する。RFC 9110 Section 9.3.6 が要求する
    /// 「ヘッダー終端直後からの transparent な転送」を実現するための API。
    ///
    /// 呼び出し後、バッファは空になる。
    /// 消費済みの先頭部分は含まず、未消費データだけを返す。
    pub fn take_remaining(&mut self) -> Vec<u8> {
        debug_assert!(
            self.pending == 0,
            "take_remaining called with pending mut_buf"
        );
        // 不変条件 "buf 空 ↔ pending == 0" を維持する。
        // release ビルドで debug_assert! が消えた状態で契約違反 (pending > 0 で
        // 呼ばれた場合) でも、内部状態の整合性を保つために明示的にリセットする。
        self.pending = 0;
        self.line_scan_offset = 0;
        // 未消費データだけを返す。消費済みの先頭部分は返さない。
        self.body_decoder.take_unconsumed(&mut self.buf)
    }

    /// トンネルモードかどうかを判定
    ///
    /// 受理した CONNECT リクエスト (ヘッダーのみ / `Content-Length: 0`) のヘッダーを
    /// 受信した直後はトンネルモードになる。content を宣言する CONNECT や不正な
    /// フレーミングの CONNECT はエラーになりトンネルモードに入らない。
    /// サーバが 2xx で応答できる場合、ここから先のバイト列はトンネルデータ
    /// として扱う。サーバが 4xx/5xx を返す場合は接続をクローズするか、
    /// `reset()` でデコーダーをリセットして通常モードに戻す。
    pub fn is_tunnel(&self) -> bool {
        matches!(self.phase, DecodePhase::Tunnel)
    }

    /// CONNECT リクエストのフレーミングを検証する
    ///
    /// RFC 9110 Section 9.3.6: "A CONNECT request message does not have content."
    /// CONNECT 受信時はヘッダー終端直後の任意バイト列をトンネルデータとして扱う必要が
    /// ある。`BodyKind::None` で Complete 遷移すると後続バイトが「次の HTTP リクエスト」
    /// として decode_headers で parse され、HTTP Request Smuggling 経路を生む
    /// (RFC 9931 Section 4.1 / Section 8)。ResponseDecoder の 2xx 応答経路と対称に
    /// `BodyKind::Tunnel` に遷移させ、`take_remaining()` で透過的に転送できるようにする。
    ///
    /// RFC 9112 Section 6 / 6.1 / 6.3 と RFC 9110 Section 8.6 に従い、
    /// Transfer-Encoding の構文、Content-Length の ABNF と複数値の一致
    /// (RFC 9112 Section 6.3 item 5)、Transfer-Encoding と Content-Length の競合を
    /// `resolve_body_headers_for_request` で検証する。受信者向け例外
    /// (RFC 9112 Section 6.3 item 5) により、同じ値の複数 Content-Length ヘッダー行と
    /// カンマ区切りは受理する。そのうえで CONNECT では content を宣言する
    /// Transfer-Encoding ヘッダーまたは 0 以外の Content-Length を拒否する。
    /// `determine_body_kind` が行う TE version 検査と max_body_size 検査は CONNECT には
    /// 適用しない。
    ///
    /// 本実装は本リリース時点の RFC 9110 Section 9.3.6 と RFC 9112 Section 6 / 6.1 /
    /// 6.3 に基づく。将来の RFC 改訂や erratum で規則が変更される可能性がある。
    fn validate_connect_request_framing(&self) -> Result<(), Error> {
        let (te_result, content_length) = resolve_body_headers_for_request(&self.headers)?;
        // CONNECT では未対応コーディングと chunked が最終でない framing fault を
        // 既存の unsupported coding エラーに揃える。chunked 以外のコーディングを
        // 新たに区別せず、既存の拒否挙動を維持する。
        if matches!(
            te_result,
            RequestTransferEncoding::UnsupportedCoding | RequestTransferEncoding::FramingFault
        ) {
            return Err(Error::InvalidData(
                "invalid Transfer-Encoding: unsupported coding".to_string(),
            ));
        }
        // Transfer-Encoding ヘッダーの有無で判定する。将来の受理範囲変更で
        // CONNECT の TE がすり抜けないようにする。
        if has_transfer_encoding_header(&self.headers)
            || content_length.is_some_and(|length| length != 0)
        {
            return Err(Error::InvalidData(
                "CONNECT request must not have content".to_string(),
            ));
        }
        Ok(())
    }

    /// `resolve_body_headers_for_request` の分類を通常リクエスト用の Error に変換する
    ///
    /// HTTP/1.1 の非 CONNECT リクエストでは、chunked が最終で他のコーディングを
    /// 含む場合に `Error::UnsupportedTransferCoding` (RFC 9112 Section 6.1 の 501
    /// 相当)、chunked がないか最終でない場合に framing fault (Section 6.3 item 4 の
    /// 400 相当) を返す。HTTP/1.1 以外のリクエストでは version 検査より先に返る
    /// 既存の順序を維持するため、どちらも unsupported coding の `InvalidData` にする。
    ///
    /// 呼び出し側は非 CONNECT のリクエストにだけこの関数を使う。CONNECT は
    /// `validate_connect_request_framing` が別途処理し、`UnsupportedTransferCoding`
    /// を返さない。
    ///
    /// 本実装は本リリース時点の RFC 9112 Section 6.1 と Section 6.3 item 4 に基づく。
    /// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
    fn request_transfer_encoding_error(
        classification: RequestTransferEncoding,
        version: &str,
    ) -> Option<Error> {
        match classification {
            RequestTransferEncoding::None | RequestTransferEncoding::Chunked => None,
            RequestTransferEncoding::UnsupportedCoding => {
                if version == "HTTP/1.1" {
                    Some(Error::UnsupportedTransferCoding)
                } else {
                    Some(Error::InvalidData(
                        "invalid Transfer-Encoding: unsupported coding".to_string(),
                    ))
                }
            }
            RequestTransferEncoding::FramingFault => {
                if version == "HTTP/1.1" {
                    Some(Error::InvalidData(
                        "invalid Transfer-Encoding: chunked must be the final coding".to_string(),
                    ))
                } else {
                    Some(Error::InvalidData(
                        "invalid Transfer-Encoding: unsupported coding".to_string(),
                    ))
                }
            }
        }
    }

    /// ボディモードを決定
    ///
    /// RFC 9112 Section 6.1 (Transfer-Encoding は HTTP/1.1 のみで定義) および
    /// RFC 2326 Section 5 (RTSP では Transfer-Encoding は未定義) に従い、
    /// HTTP/1.1 完全一致以外で Transfer-Encoding が出現した場合は error 化する。
    /// HTTP/1.2 が将来定義された場合は別途検討する (将来変更される可能性がある)。
    ///
    /// RFC 9112 Section 6.3 item 4: HTTP/1.1 の非 CONNECT リクエストでは、chunked が
    /// 最終エンコーディングでない場合は 400 相当の framing fault とする。chunked が
    /// 最終で他のコーディングを含む場合は RFC 9112 Section 6.1 の 501 相当として
    /// `Error::UnsupportedTransferCoding` にする。HTTP/1.1 以外のリクエストでは、
    /// version 検査より先に返る既存の順序を維持するため unsupported coding の
    /// `Error::InvalidData` にする。
    fn determine_body_kind(&self, version: &str) -> Result<BodyKind, Error> {
        let (transfer_encoding, content_length) = resolve_body_headers_for_request(&self.headers)?;

        if let Some(error) = Self::request_transfer_encoding_error(transfer_encoding, version) {
            return Err(error);
        }

        if transfer_encoding == RequestTransferEncoding::Chunked {
            // RFC 9112 Section 6.1 / RFC 2326 Section 5: HTTP/1.1 完全一致以外で
            // Transfer-Encoding が出現した場合は framing fault として reject する。
            // HRS (CWE-444) の足場となる version 偽装 (HTTP/0.9 / 2.0 / 3.0 / RTSP/x /
            // FOO/1.0 等) を遮断する。
            if version != "HTTP/1.1" {
                return Err(Error::InvalidData(
                    "Transfer-Encoding is only defined for HTTP/1.1".to_string(),
                ));
            }
            return Ok(BodyKind::Chunked);
        }

        if let Some(len) = content_length {
            if len > self.limits.max_body_size {
                return Err(Error::BodyTooLarge {
                    size: len,
                    limit: self.limits.max_body_size,
                });
            }
            return Ok(BodyKind::ContentLength(len));
        }

        Ok(BodyKind::None)
    }

    /// ヘッダーをデコード
    ///
    /// ヘッダーが完了したら `Some((RequestHead, BodyKind))` を返す
    /// データ不足の場合は `None` を返す
    /// 既にヘッダーデコード済みの場合はエラー
    pub fn decode_headers(&mut self) -> Result<Option<(RequestHead, BodyKind)>, Error> {
        debug_assert!(
            self.pending == 0,
            "decode_headers called with pending mut_buf"
        );
        loop {
            match &self.phase {
                DecodePhase::StartLine => {
                    if let Some(pos) = find_line_from(&self.buf, &mut self.line_scan_offset) {
                        if pos > self.limits.max_start_line_size {
                            return Err(Error::StartLineTooLong {
                                size: pos,
                                limit: self.limits.max_start_line_size,
                            });
                        }
                        let line = String::from_utf8(self.buf[..pos].to_vec()).map_err(|e| {
                            Error::InvalidData(alloc::format!("invalid UTF-8: {e}"))
                        })?;
                        self.buf.drain(..pos + 2);
                        self.line_scan_offset = 0;
                        if line.contains('\r') || line.contains('\n') {
                            return Err(Error::InvalidData(
                                "invalid request line: contains CR/LF".to_string(),
                            ));
                        }

                        // Parse: METHOD SP URI SP VERSION CRLF
                        let parts: Vec<&str> = line.splitn(3, ' ').collect();
                        if parts.len() != 3 {
                            return Err(Error::InvalidData(alloc::format!(
                                "invalid request line: {}",
                                escape_for_display(&line)
                            )));
                        }

                        // メソッド名の検証 (RFC 9110 Section 9)
                        if !is_valid_token(parts[0]) {
                            return Err(Error::InvalidData(
                                "invalid request line: invalid method".to_string(),
                            ));
                        }

                        // リクエストターゲットの検証 (RFC 9112 Section 3)
                        if !is_valid_request_target(parts[1]) {
                            return Err(Error::InvalidData(
                                "invalid request line: invalid request-target".to_string(),
                            ));
                        }

                        // request-target は RFC 3986 Section 2 で US-ASCII 限定であり、
                        // decoder 側でも obs-text (0x80-0xFF) を reject する。
                        // is_valid_request_target は受信側互換性のため obs-text を許容するが、
                        // 構築された Request は送信されることを前提とするため、ここで早期に拒否する。
                        if parts[1].bytes().any(|b| b >= 0x80) {
                            return Err(Error::InvalidData(
                                "invalid request-target: non-ASCII characters".to_string(),
                            ));
                        }

                        // request-target の形式判定と検証 (RFC 9112 Section 3.2)
                        let request_target_form = parse_request_target_form(parts[1])?;
                        validate_request_target_for_method(
                            parts[0],
                            parts[1],
                            &request_target_form,
                        )?;

                        // プロトコルバージョンの検証
                        if !is_valid_protocol_version(parts[2]) {
                            return Err(Error::InvalidData(
                                "invalid request line: invalid protocol version".to_string(),
                            ));
                        }

                        self.start_line = Some(line);
                        self.phase = DecodePhase::Headers;
                    } else {
                        return Ok(None);
                    }
                }
                DecodePhase::Headers => {
                    if let Some(pos) = find_line_from(&self.buf, &mut self.line_scan_offset) {
                        if pos == 0 {
                            // 空行 — ヘッダーセクション終端
                            self.buf.drain(..2);
                            self.line_scan_offset = 0;

                            // RFC 9112 Section 3.2: HTTP/1.1 リクエストでは Host ヘッダーが必須
                            let start_line_ref = self.start_line.as_ref().ok_or_else(|| {
                                Error::InvalidData("missing request line".to_string())
                            })?;
                            let version = start_line_ref.split(' ').nth(2).unwrap_or("");
                            let host_headers: Vec<_> = self
                                .headers
                                .iter()
                                .filter(|(name, _)| name == "Host")
                                .collect();
                            // RFC 9112 Section 3.2: Host の欠落が 400 必須なのは
                            // HTTP/1.1 のみ。HTTP/1.0 では任意だが、存在する場合は
                            // 重複・不正値を検証する。判定はエンコーダーと共通の
                            // 関数を使い、食い違いを防ぐ。
                            if requires_host_header(version) && host_headers.is_empty() {
                                return Err(Error::InvalidData(
                                    "HTTP/1.1 request missing Host header".to_string(),
                                ));
                            }
                            if host_headers.len() > 1 {
                                return Err(Error::InvalidData(
                                    "request contains multiple Host headers".to_string(),
                                ));
                            }
                            if let Some((_, host_value)) = host_headers.first()
                                && !host_value.is_empty()
                                && crate::host::Host::parse(host_value).is_err()
                            {
                                return Err(Error::InvalidData(
                                    "request contains invalid Host header value".to_string(),
                                ));
                            }

                            // CONNECT は content を持たないため、フレーミング検証
                            // (validate_connect_request_framing) のうえでヘッダーのみまたは
                            // Content-Length: 0 だけを BodyKind::Tunnel として受理する。
                            // 受理後の後続バイトはトンネルデータとして take_remaining() で
                            // 取得できる。
                            let method_name = start_line_ref.split(' ').next().unwrap_or("");
                            let body_kind =
                                if Method::from_validated_bytes(method_name.as_bytes().to_vec())
                                    == "CONNECT"
                                {
                                    self.validate_connect_request_framing()?;
                                    BodyKind::Tunnel
                                } else {
                                    self.determine_body_kind(version)?
                                };

                            // ヘッダー完了、ボディフェーズに遷移
                            // RFC 9112: リクエストは close-delimited を使わない
                            match body_kind {
                                BodyKind::ContentLength(len) => {
                                    if len > 0 {
                                        self.phase =
                                            DecodePhase::BodyContentLength { remaining: len };
                                    } else {
                                        self.phase = DecodePhase::Complete;
                                    }
                                }
                                BodyKind::Chunked => {
                                    self.phase = DecodePhase::BodyChunkedSize;
                                }
                                BodyKind::CloseDelimited | BodyKind::None => {
                                    self.phase = DecodePhase::Complete;
                                }
                                BodyKind::Tunnel => {
                                    // CONNECT リクエスト: ヘッダー終端後はトンネルモード。
                                    // 後続バイトは `take_remaining()` で取り出す。
                                    self.phase = DecodePhase::Tunnel;
                                }
                            }

                            // RFC 9110 Section 6.5.1 のホワイトリスト方式 trailer 受理に
                            // 必要な「申告された trailer フィールド名リスト」を、
                            // ヘッダーから `Trailer:` を抽出して BodyDecoder に渡す。
                            // chunked 以外の本 body kind では trailer は来ないが、
                            // BodyDecoder は body kind を問わず参照するため常に設定する。
                            let declared_trailers = collect_declared_trailers(&self.headers);
                            self.body_decoder.set_declared_trailers(declared_trailers);

                            // RequestHead を構築
                            let start_line = self.start_line.take().ok_or_else(|| {
                                Error::InvalidData("missing request line".to_string())
                            })?;
                            let parts: Vec<&str> = start_line.splitn(3, ' ').collect();

                            let head = RequestHead::from_validated_parts(
                                Method::from_validated_bytes(parts[0].as_bytes().to_vec()),
                                parts[1].to_string(),
                                parts[2].to_string(),
                                core::mem::take(&mut self.headers),
                            );

                            return Ok(Some((head, body_kind)));
                        } else {
                            // ヘッダー行サイズ上限の検査
                            if pos > self.limits.max_header_line_size {
                                return Err(Error::HeaderLineTooLong {
                                    size: pos,
                                    limit: self.limits.max_header_line_size,
                                });
                            }

                            // ヘッダー数上限の検査
                            if self.headers.len() >= self.limits.max_headers_count {
                                return Err(Error::TooManyHeaders {
                                    count: self.headers.len() + 1,
                                    limit: self.limits.max_headers_count,
                                });
                            }

                            let line =
                                String::from_utf8(self.buf[..pos].to_vec()).map_err(|e| {
                                    Error::InvalidData(alloc::format!("invalid UTF-8: {e}"))
                                })?;
                            self.buf.drain(..pos + 2);
                            self.line_scan_offset = 0;

                            let (name, value) = parse_header_line(&line)?;
                            self.headers
                                .push((HeaderName::from_validated_bytes(name.into_bytes()), value));
                        }
                    } else {
                        return Ok(None);
                    }
                }
                DecodePhase::Complete => {
                    // 完了状態から次のメッセージへ遷移
                    self.phase = DecodePhase::StartLine;
                    self.start_line = None;
                    self.headers.clear();
                    // 次のメッセージが buf[0] から始まるように、消費済みの
                    // 先頭部分を前詰めしてから BodyDecoder をリセットする。
                    self.body_decoder.drain_consumed(&mut self.buf);
                    self.body_decoder.reset();
                    self.decompressor.reset();
                    self.line_scan_offset = 0;
                    continue;
                }
                DecodePhase::Tunnel => {
                    return Err(Error::InvalidData(
                        "decode_headers cannot be used in tunnel mode".to_string(),
                    ));
                }
                _ => {
                    return Err(Error::InvalidData(
                        "decode_headers called during body decoding".to_string(),
                    ));
                }
            }
        }
    }

    /// 利用可能なボディデータを覗く（ゼロコピー）
    ///
    /// `decode_headers()` 成功後に呼ぶ
    /// データがある場合はスライスを返す
    /// ボディがない場合や完了済みの場合は `None` を返す
    pub fn peek_body(&self) -> Option<&[u8]> {
        debug_assert!(self.pending == 0, "peek_body called with pending mut_buf");
        self.body_decoder.peek_body(&self.buf, &self.phase)
    }

    /// ボディデータを展開して取得
    ///
    /// `decode_headers()` 成功後に呼ぶ。
    /// 利用可能なボディデータを展開して output に書き込む。
    /// ボディデータが枯渇しても展開器の内部 buffer に未 drain のバイトが
    /// 残っている場合があるため、その場合は空 input で展開器を駆動して
    /// 残りを drain する。
    ///
    /// # 引数
    /// - `output`: 展開データを書き込む出力バッファ
    ///
    /// # 戻り値
    /// - `Ok(Some(status))`: 展開成功。`status.produced()` バイトが output に書き込まれた。
    ///   `status.consumed()` バイトを `consume_body()` で消費する必要がある (0 のときは不要)。
    /// - `Ok(None)`: 利用可能なボディデータがなく、展開器の内部 buffer も空
    /// - `Err(e)`: 展開エラー
    ///
    /// # 使い方
    ///
    /// ```ignore
    /// let mut output = vec![0u8; 8192];
    /// while let Some(status) = decoder.peek_body_decompressed(&mut output)? {
    ///     // output[..status.produced()] に展開済みデータ
    ///     process(&output[..status.produced()]);
    ///     if status.consumed() > 0 {
    ///         decoder.consume_body(status.consumed())?;
    ///     }
    /// }
    /// ```
    pub fn peek_body_decompressed(
        &mut self,
        output: &mut [u8],
    ) -> Result<Option<CompressionStatus>, Error> {
        debug_assert!(
            self.pending == 0,
            "peek_body_decompressed called with pending mut_buf"
        );
        // ボディデータがあればそれを、なければ空 input を渡して展開器内部の
        // 未 drain バイトを取り出す。
        // 例: noflate::gzip::Decoder のように feed したバイトを内部 buffer に
        //     蓄積する型の Decompressor 実装では、ボディ末尾の chunk を feed
        //     した後でも内部 buffer に展開済みバイトが残ることがある。
        let input = self
            .body_decoder
            .peek_body(&self.buf, &self.phase)
            .unwrap_or(&[]);
        let status = self.decompressor.decompress(input, output)?;

        // 進展なし & 待機すべき状態でなければ None を返す。
        // - Continue { 0, 0 }: 入力も出力もない、より多くのボディデータが必要
        // - Complete { 0, 0 }: 終端到達後の重複呼び出し
        // どちらも呼び出し側がループを抜けるべきタイミング。
        // 一方 OutputFull { 0, 0 } は「output buffer が小さすぎる」back-pressure
        // のシグナルなので Some で返し、呼び出し側に通知する。
        match status {
            CompressionStatus::Continue {
                consumed: 0,
                produced: 0,
            }
            | CompressionStatus::Complete {
                consumed: 0,
                produced: 0,
            } => Ok(None),
            _ => Ok(Some(status)),
        }
    }

    /// ボディデータを消費
    ///
    /// `peek_body()` で取得したデータを処理した後に呼ぶ
    /// `len` は消費するバイト数 (1 以上)
    pub fn consume_body(&mut self, len: usize) -> Result<BodyProgress, Error> {
        debug_assert!(
            self.pending == 0,
            "consume_body called with pending mut_buf"
        );
        if len == 0 {
            return Err(Error::InvalidData(
                "consume_body(0) is not allowed, use progress() instead".to_string(),
            ));
        }
        self.body_decoder
            .consume_body(&mut self.buf, &mut self.phase, len, &self.limits)
    }

    /// 状態機械を進める (ボディデータは消費しない)
    ///
    /// Chunked エンコーディングの場合、チャンクサイズ行のパースや
    /// 終端チャンクの処理を行う。
    ///
    /// # 多段階遷移の注意
    ///
    /// 単一呼出で複数のデコードフェーズを跨ぐ場合があるため、戻り値が
    /// `Advanced` であっても `BodyProgress::Complete` に達している可能性がある。
    /// 完了判定には戻り値だけでなく `self.phase` (内部状態) も併せて確認すること。
    /// ストリーミング API の実装例では `matches!(self.phase, DecodePhase::Complete)`
    /// で直接 phase を確認している。
    pub fn progress(&mut self) -> Result<BodyProgress, Error> {
        debug_assert!(self.pending == 0, "progress called with pending mut_buf");
        self.body_decoder
            .consume_body(&mut self.buf, &mut self.phase, 0, &self.limits)
    }

    /// リクエスト全体を一括でデコード
    ///
    /// ストリーミング API (`decode_headers()` / `peek_body()` / `consume_body()`) を
    /// 内部で使用して、リクエスト全体をデコードする。
    ///
    /// データ不足の場合は `None` を返す。
    /// ストリーミング API と混在使用するとエラーを返す。
    pub fn decode(&mut self) -> Result<Option<Request>, Error> {
        debug_assert!(self.pending == 0, "decode called with pending mut_buf");
        // ヘッダーがまだデコードされていない場合はデコード
        if self.decoded_head.is_none() {
            match self.phase {
                DecodePhase::StartLine | DecodePhase::Headers => match self.decode_headers()? {
                    Some((head, body_kind)) => {
                        self.decoded_head = Some(head);
                        self.decoded_body_kind = Some(body_kind);
                    }
                    None => return Ok(None),
                },
                _ => {
                    return Err(Error::InvalidData(
                        "decode cannot be mixed with streaming API".to_string(),
                    ));
                }
            }
        }

        // ボディを読む
        // RFC 9112: リクエストは close-delimited を使わないため、CloseDelimited は None と同じ
        let body_kind = *self
            .decoded_body_kind
            .as_ref()
            .expect("decoded_body_kind は decode_headers() で必ず設定される");
        match body_kind {
            BodyKind::Tunnel => {
                return Err(Error::InvalidData(
                    "decode() cannot be used in tunnel mode, use take_remaining() instead"
                        .to_string(),
                ));
            }
            BodyKind::ContentLength(_) | BodyKind::Chunked => loop {
                // バッファからボディデータを直接消費。
                // body_decoder.peek_body() を直接呼ぶことで、返り値の lifetime が
                // &self.buf に紐付き、self.decoded_body の可変借用と並立できる。
                if let Some(data) = self.body_decoder.peek_body(&self.buf, &self.phase) {
                    let len = data.len();
                    self.decoded_body.extend_from_slice(data);
                    self.consume_body(len)?;
                    // consume_body の戻り値ではなく phase で完了判定する。
                    // BodyChunkedData → BodyChunkedDataCrlf → BodyChunkedSize の
                    // 多段遷移時は Advanced を返すため、phase を直接見るのが確実。
                    if matches!(self.phase, DecodePhase::Complete) {
                        break;
                    }
                    continue;
                }

                // ボディデータがない → 状態機械を進める
                match self.progress()? {
                    BodyProgress::Complete { .. } => break,
                    BodyProgress::Advanced => continue,
                    BodyProgress::NeedData => return Ok(None),
                }
            },
            BodyKind::CloseDelimited | BodyKind::None => {}
        }

        // Request を構築
        // BodyKind::None / Tunnel は「フレーミングがない」ため body = None。
        // それ以外 (ContentLength / Chunked / CloseDelimited) は明示的なボディなので body = Some。
        let head = self
            .decoded_head
            .take()
            .expect("decoded_head は decode_headers() で必ず設定される");
        let body = match body_kind {
            BodyKind::None | BodyKind::Tunnel => None,
            BodyKind::ContentLength(_) | BodyKind::Chunked | BodyKind::CloseDelimited => {
                Some(core::mem::take(&mut self.decoded_body))
            }
        };

        // Keep-Alive 対応: 次のリクエストのために状態をリセット
        self.phase = DecodePhase::StartLine;
        self.decoded_body_kind = None;
        self.decoded_body.clear();
        // 次のメッセージが buf[0] から始まるように、消費済みの先頭部分を
        // 前詰めしてから BodyDecoder をリセットする。
        self.body_decoder.drain_consumed(&mut self.buf);
        self.body_decoder.reset();
        self.decompressor.reset();
        self.line_scan_offset = 0;

        Ok(Some(Request::from_raw_parts(
            head.method,
            head.uri,
            head.version,
            head.headers,
            body,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNKED_HEAD: &[u8] =
        b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n";
    const CHUNKED_BODY: &[u8] = b"14\r\n01234567890123456789\r\n0\r\n\r\n";

    /// チャンクデータの先頭 10 バイトを消費した状態を作る
    ///
    /// ヘッダー処理後はボディ 31 バイトだけが残り、サイズ行 4 バイトと
    /// チャンクデータ 10 バイトを消費して `buf_offset == 14` になる。
    fn partially_consumed_chunked(max_buffer_size: usize) -> RequestDecoder {
        let limits = DecoderLimits {
            max_buffer_size,
            ..Default::default()
        };
        let mut decoder = RequestDecoder::with_limits(limits);
        decoder
            .feed(CHUNKED_HEAD)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder
            .feed(CHUNKED_BODY)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder
            .decode_headers()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder
            .progress()
            .expect("ボディのデコードは成功するはず (実装バグ)");
        decoder
            .consume_body(10)
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.body_decoder.buf_offset(),
            14,
            "消費位置がチャンクデータの途中まで進むはず (実装バグ)"
        );
        assert_eq!(
            decoder.buf.len(),
            31,
            "しきい値未満なので物理バッファは削除されないはず (実装バグ)"
        );
        decoder
    }

    /// 消費位置が残った状態で feed しても物理バッファが max_buffer_size を超えない
    #[test]
    fn test_request_feed_compacts_physical_buffer_with_offset() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        // 未消費は 17 バイト。追加 70 バイトは未消費 87 <= max だが、
        // 前詰めしないと物理バッファは max を超える。
        decoder
            .feed(&[b'z'; 70])
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder.buf.len() <= max,
            "物理バッファが max_buffer_size を超えた (実装バグ)"
        );
        assert_eq!(
            decoder.body_decoder.buf_offset(),
            0,
            "上限超過時は強制前詰めされるはず (実装バグ)"
        );
        assert_eq!(
            decoder.remaining().len(),
            87,
            "未消費データ長が一致しない (実装バグ)"
        );
        assert_eq!(
            &decoder.remaining()[..10],
            b"0123456789",
            "残りのチャンクデータが一致しない (実装バグ)"
        );
    }

    /// 消費位置が残った状態で mut_buf しても物理バッファが上限を超えない
    #[test]
    fn test_request_mut_buf_compacts_physical_buffer_with_offset() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        assert_eq!(
            decoder.available_buf(),
            max - 17,
            "available_buf は未消費データ長だけを引くはず (実装バグ)"
        );
        {
            let buf = decoder
                .mut_buf(70)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                buf.len(),
                70,
                "mut_buf が要求した長さのスライスを返すはず (実装バグ)"
            );
            buf[..3].copy_from_slice(b"XYZ");
        }
        assert!(
            decoder.buf.len() <= max,
            "mut_buf 直後の物理バッファが max_buffer_size を超えた (実装バグ)"
        );
        decoder.advance_buf(3);
        assert!(
            decoder.buf.len() <= max,
            "物理バッファが max_buffer_size を超えた (実装バグ)"
        );
        assert_eq!(
            decoder.remaining().len(),
            17 + 3,
            "未消費データ長が一致しない (実装バグ)"
        );
        assert_eq!(
            &decoder.remaining()[..10],
            b"0123456789",
            "残りのチャンクデータが一致しない (実装バグ)"
        );
        assert_eq!(
            &decoder.remaining()[17..],
            b"XYZ",
            "mut_buf で書き込んだデータが一致しない (実装バグ)"
        );
    }

    /// feed の BufferOverflow の size は未消費データ長 + 追加データ長になる
    #[test]
    fn test_request_feed_overflow_size_uses_unconsumed_length() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        match decoder.feed(&[b'z'; 83]) {
            Err(Error::BufferOverflow { size, limit }) => {
                assert_eq!(
                    size,
                    17 + 83,
                    "size は未消費データ長 + 追加データ長のはず (実装バグ)"
                );
                assert_eq!(limit, max, "limit は max_buffer_size のはず (実装バグ)");
            }
            other => panic!("BufferOverflow を期待したが {other:?} だった (実装バグ)"),
        }
        assert_eq!(
            decoder.remaining().len(),
            17,
            "BufferOverflow 後も未消費データは保持されるはず (実装バグ)"
        );
    }

    /// 上限内の feed では buf_offset が保持される
    #[test]
    fn test_request_feed_within_limit_keeps_offset() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        // 物理 31 + 追加 20 = 51 <= max なので前詰めしない。
        decoder
            .feed(&[b'z'; 20])
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            decoder.body_decoder.buf_offset(),
            14,
            "上限内の feed では buf_offset が保持されるはず (実装バグ)"
        );
        assert_eq!(
            decoder.remaining().len(),
            17 + 20,
            "未消費データ長が一致しない (実装バグ)"
        );
        assert_eq!(
            &decoder.remaining()[..10],
            b"0123456789",
            "残りのチャンクデータが一致しない (実装バグ)"
        );
    }

    /// 上限内の mut_buf では buf_offset が保持される
    #[test]
    fn test_request_mut_buf_within_limit_keeps_offset() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        {
            let buf = decoder
                .mut_buf(20)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                buf.len(),
                20,
                "mut_buf が要求した長さのスライスを返すはず (実装バグ)"
            );
            buf[..2].copy_from_slice(b"XY");
        }
        assert_eq!(
            decoder.body_decoder.buf_offset(),
            14,
            "上限内の mut_buf では buf_offset が保持されるはず (実装バグ)"
        );
        decoder.advance_buf(2);
        assert_eq!(
            decoder.remaining().len(),
            17 + 2,
            "未消費データ長が一致しない (実装バグ)"
        );
        assert_eq!(
            &decoder.remaining()[17..],
            b"XY",
            "mut_buf で書き込んだデータが一致しない (実装バグ)"
        );
    }

    /// mut_buf の BufferOverflow の size は未消費データ長 + len になる
    #[test]
    fn test_request_mut_buf_overflow_size_uses_unconsumed_length() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        match decoder.mut_buf(83) {
            Err(Error::BufferOverflow { size, limit }) => {
                assert_eq!(
                    size,
                    17 + 83,
                    "size は未消費データ長 + len のはず (実装バグ)"
                );
                assert_eq!(limit, max, "limit は max_buffer_size のはず (実装バグ)");
            }
            other => panic!("BufferOverflow を期待したが {other:?} だった (実装バグ)"),
        }
        assert_eq!(
            decoder.remaining().len(),
            17,
            "BufferOverflow 後も未消費データは保持されるはず (実装バグ)"
        );
    }

    /// feed_unchecked は前詰めせず、物理バッファ長は未消費データ長の 2 倍未満に収まる
    #[test]
    fn test_request_feed_unchecked_keeps_physical_buffer_below_twice_unconsumed() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        decoder.feed_unchecked(&[b'q'; 10]);
        let offset = decoder.body_decoder.buf_offset();
        assert_eq!(
            offset, 14,
            "feed_unchecked は前詰めせず buf_offset を保持するはず (実装バグ)"
        );
        assert!(
            decoder.buf.len() < 2 * (decoder.buf.len() - offset),
            "物理バッファ長が未消費データ長の 2 倍未満に収まるはず (実装バグ)"
        );
        assert_eq!(
            decoder.remaining().len(),
            17 + 10,
            "未消費データ長が一致しない (実装バグ)"
        );
    }

    /// buf_offset が残った状態から reset して次のリクエストをデコードできる
    #[test]
    fn test_request_reset_with_offset_decodes_next_request() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        decoder.reset();
        assert_eq!(
            decoder.body_decoder.buf_offset(),
            0,
            "reset 後は buf_offset が 0 になるはず (実装バグ)"
        );
        assert!(
            decoder.remaining().is_empty(),
            "reset 後はバッファが空になるはず (実装バグ)"
        );
        decoder
            .feed(b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let request = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            request.method(),
            "GET",
            "次のリクエストが読めるはず (実装バグ)"
        );
    }

    /// pending と buf_offset が同時に残った状態で mut_buf しても上限を超えない
    #[test]
    fn test_request_mut_buf_with_pending_and_offset() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        // 1 回目の mut_buf は上限内なので前詰めされず、pending が残る
        {
            let buf = decoder
                .mut_buf(20)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                buf.len(),
                20,
                "mut_buf が要求した長さのスライスを返すはず (実装バグ)"
            );
        }
        assert_eq!(
            decoder.body_decoder.buf_offset(),
            14,
            "上限内の mut_buf では buf_offset が保持されるはず (実装バグ)"
        );
        // 2 回目の mut_buf は pending 破棄後の物理長 + 70 が上限を超える
        {
            let buf = decoder
                .mut_buf(70)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                buf.len(),
                70,
                "mut_buf が要求した長さのスライスを返すはず (実装バグ)"
            );
        }
        assert!(
            decoder.buf.len() <= max,
            "pending 破棄後の物理バッファが max_buffer_size を超えた (実装バグ)"
        );
        assert_eq!(
            decoder.body_decoder.buf_offset(),
            0,
            "pending と buf_offset が残る上限超過では強制前詰めされるはず (実装バグ)"
        );
        decoder.advance_buf(0);
        assert_eq!(
            decoder.remaining().len(),
            17,
            "pending を破棄すると未消費確定データだけが残るはず (実装バグ)"
        );
    }

    /// pending と buf_offset が残る状態で mut_buf が上限を超えると BufferOverflow になる
    #[test]
    fn test_request_mut_buf_overflow_with_pending_and_offset() {
        let max = CHUNKED_HEAD.len() + CHUNKED_BODY.len() + 2;
        let mut decoder = partially_consumed_chunked(max);
        {
            let buf = decoder
                .mut_buf(20)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                buf.len(),
                20,
                "mut_buf が要求した長さのスライスを返すはず (実装バグ)"
            );
        }
        match decoder.mut_buf(100) {
            Err(Error::BufferOverflow { size, limit }) => {
                assert_eq!(
                    size,
                    17 + 100,
                    "size は pending 破棄後の未消費データ長 + len のはず (実装バグ)"
                );
                assert_eq!(limit, max, "limit は max_buffer_size のはず (実装バグ)");
            }
            other => panic!("BufferOverflow を期待したが {other:?} だった (実装バグ)"),
        }
        assert_eq!(
            decoder.remaining().len(),
            17,
            "BufferOverflow 後も未消費データは保持されるはず (実装バグ)"
        );
    }
}
