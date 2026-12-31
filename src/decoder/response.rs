//! HTTP レスポンスデコーダー
//!
//! # RFC 非準拠
//!
//! - RFC 9112 Section 2.2: HTTP/1.1 メッセージはオクテット列として解析しなければならない (MUST) だが、
//!   本実装では UTF-8 として強制的に解析している。非 UTF-8 バイト列を含むレスポンスは
//!   エラーとして拒否される。

use crate::compression::{CompressionStatus, Decompressor, NoCompression};
use crate::error::Error;
use crate::header_name::HeaderName;
use crate::limits::DecoderLimits;
use crate::response::Response;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::validate::{
    escape_for_display, is_valid_protocol_version, is_valid_reason_phrase, is_valid_status_code,
};

use super::body::{
    BodyDecoder, BodyKind, BodyProgress, TransferEncodingResult, collect_declared_trailers,
    find_line_from, has_transfer_encoding_header, parse_header_line,
    resolve_body_headers_for_response,
};
use super::buffer;
use super::head::ResponseHead;
use super::phase::DecodePhase;

/// HTTP レスポンスデコーダー (Sans I/O)
///
/// クライアント側でサーバーからのレスポンスをパースする際に使用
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
/// use shiguredo_http11::ResponseDecoder;
///
/// let mut decoder = ResponseDecoder::new();
/// ```
///
/// ## 展開あり
///
/// ```ignore
/// use shiguredo_http11::ResponseDecoder;
///
/// let mut decoder = ResponseDecoder::with_decompressor(GzipDecompressor::new());
/// ```
#[derive(Debug)]
pub struct ResponseDecoder<D: Decompressor = NoCompression> {
    buf: Vec<u8>,
    phase: DecodePhase,
    start_line: Option<String>,
    headers: Vec<(HeaderName, String)>,
    body_decoder: BodyDecoder,
    /// EOF 通知を受け取ったか (close-delimited の完了判定用)
    eof: bool,
    /// 直前の応答が非 1xx で完了し、次の応答のステータス行をまだ解析していないか
    ///
    /// 完了済み応答に紐づかない EOF を次の応答へ持ち越さない判定に使う。
    completed_response: bool,
    limits: DecoderLimits,
    /// decode() 用: デコード済みヘッダー
    decoded_head: Option<ResponseHead>,
    /// decode() 用: ボディ種別
    decoded_body_kind: Option<BodyKind>,
    /// decode() 用: デコード済みボディ
    decoded_body: Vec<u8>,
    /// 展開器
    decompressor: D,
    /// リクエストメソッド (HEAD/CONNECT 判定用)
    request_method: Option<String>,
    /// 直前の応答のステータスコード
    ///
    /// 1xx の後に最終応答をデコードする場合、`request_method` と `eof` を
    /// 保持する必要がある。`Complete` 遷移時に直前の応答が 1xx かどうかを
    /// 判定するために保持する。
    last_status_code: Option<u16>,
    /// 行探索の再開位置 (絶対オフセット)
    line_scan_offset: usize,
    /// `mut_buf` で確保した未確定領域のバイト数
    pending: usize,
}

impl Default for ResponseDecoder<NoCompression> {
    fn default() -> Self {
        Self::new()
    }
}

impl ResponseDecoder<NoCompression> {
    /// 新しいデコーダーを作成
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            phase: DecodePhase::StartLine,
            start_line: None,
            headers: Vec::new(),
            body_decoder: BodyDecoder::new(),
            eof: false,
            completed_response: false,
            limits: DecoderLimits::default(),
            decoded_head: None,
            decoded_body_kind: None,
            decoded_body: Vec::new(),
            decompressor: NoCompression::new(),
            request_method: None,
            last_status_code: None,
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
            eof: false,
            completed_response: false,
            limits,
            decoded_head: None,
            decoded_body_kind: None,
            decoded_body: Vec::new(),
            decompressor: NoCompression::new(),
            request_method: None,
            last_status_code: None,
            line_scan_offset: 0,
            pending: 0,
        }
    }
}

impl<D: Decompressor> ResponseDecoder<D> {
    /// 展開器付きでデコーダーを作成
    pub fn with_decompressor(decompressor: D) -> Self {
        Self {
            buf: Vec::new(),
            phase: DecodePhase::StartLine,
            start_line: None,
            headers: Vec::new(),
            body_decoder: BodyDecoder::new(),
            eof: false,
            completed_response: false,
            limits: DecoderLimits::default(),
            decoded_head: None,
            decoded_body_kind: None,
            decoded_body: Vec::new(),
            decompressor,
            request_method: None,
            last_status_code: None,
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
            eof: false,
            completed_response: false,
            limits,
            decoded_head: None,
            decoded_body_kind: None,
            decoded_body: Vec::new(),
            decompressor,
            request_method: None,
            last_status_code: None,
            line_scan_offset: 0,
            pending: 0,
        }
    }

    /// リクエストメソッドを設定 (HEAD/CONNECT 判定用)
    ///
    /// レスポンスの元となったリクエストのメソッドを通知する。
    ///
    /// - `"HEAD"` を渡すと、HEAD 応答はボディなしとして扱う (RFC 9112 Section 6.3 item 1)。
    ///   Content-Length と Transfer-Encoding は値の妥当性、値の異なる重複、
    ///   Transfer-Encoding と Content-Length の共存を検証する。1xx / 204 応答に
    ///   禁止されたヘッダーが付いている場合はエラーになる。
    ///   HTTP/1.1 完全一致以外の version で Transfer-Encoding が付いている場合は
    ///   version 検査のエラーになる。
    /// - `"CONNECT"` を渡すと、2xx レスポンスはトンネルモードに切り替わる
    ///   (RFC 9112 Section 6.3 item 2)。この場合、ボディは存在せず、
    ///   バッファ残りデータはトンネルデータとなる。
    ///   HTTP/1.1 完全一致以外の version で Transfer-Encoding が付いている場合は
    ///   version 検査のエラーになる。
    ///
    /// RFC 9110 Section 9.1: メソッドトークンは case-sensitive。
    /// 本実装は本リリース時点の RFC 9112 Section 6.1 / 6.3 に基づく。将来の RFC 改訂や
    /// erratum で規則が変更される可能性がある。
    pub fn set_request_method(&mut self, method: &str) {
        self.request_method = Some(method.to_string());
    }

    /// バッファの残りデータを取り出す (トンネルモード / close-delimited の EOF 完了用)
    ///
    /// CONNECT 2xx レスポンス後にトンネルモードに切り替わった場合、
    /// このメソッドでヘッダー後のデータを取り出してトンネルに転送する。
    ///
    /// 呼び出し後、バッファは空になる。
    /// 消費済みの先頭部分は含まず、未消費データだけを返す。
    /// close-delimited ボディで EOF 通知済みの場合は、残りデータの取得で
    /// `Complete` に遷移する。
    /// 完了済み応答の後に待機状態で残留バッファを破棄した場合は、次の応答へ
    /// EOF を持ち越さないようクリアする。
    /// 本メソッドは `consume_body()` と異なり `max_body_size` の検査や
    /// 消費バイト数の更新を行わない。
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
        let remaining = self.body_decoder.take_unconsumed(&mut self.buf);
        if matches!(self.phase, DecodePhase::BodyCloseDelimited) && self.close_delimited_eof_ready()
        {
            self.phase = DecodePhase::Complete;
            self.record_response_completion();
        } else if self.completed_response
            && matches!(
                self.phase,
                DecodePhase::StartLine | DecodePhase::Headers | DecodePhase::Complete
            )
        {
            self.record_response_completion();
        }
        remaining
    }

    /// トンネルモードかどうかを判定
    ///
    /// 受理した CONNECT 2xx レスポンスの場合、トンネルモードになる。
    /// HTTP/1.1 完全一致以外の version で Transfer-Encoding が付いている場合は
    /// version 検査のエラーになるためトンネルモードにならない。
    /// 本実装は本リリース時点の RFC 9112 Section 6.1 / 6.3 と RFC 9110 Section 9.3.6 に
    /// 基づく。将来の RFC 改訂や erratum で規則が変更される可能性がある。
    pub fn is_tunnel(&self) -> bool {
        matches!(self.phase, DecodePhase::Tunnel)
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
        self.request_method = None;
        self.last_status_code = None;
        self.line_scan_offset = 0;
        self.pending = 0;
        self.eof = false;
        self.completed_response = false;
    }

    /// 接続終了を通知 (close-delimited ボディ用)
    ///
    /// 接続が閉じられたことをデコーダーに通知する。EOF は close-delimited ボディの
    /// 完了判定にのみ使用し、Content-Length / Chunked / None / Tunnel の挙動には
    /// 影響しない。
    ///
    /// close-delimited ボディのバッファに未消費データが残っている場合は
    /// `BodyCloseDelimited` の状態を維持し、`peek_body()` / `consume_body()` で
    /// データを消費できる。close-delimited ボディを読み取り中の状態でバッファが
    /// 空の場合は即座に `Complete` に遷移する。
    /// EOF は、非 1xx 応答が完了した後に後続の応答データがバッファに無い待機状態で
    /// 通知された場合は保持せず、次の応答へ持ち越さない。それ以外の場合は保持し、
    /// 後続のデコードで反映する (新規のデコーダー、1xx の完了後、処理中の応答が
    /// ある状態、パイプラインで後続の応答がバッファに残っている状態)。
    /// 1xx の完了では EOF を保持して最終応答へ引き継ぎ、最終応答 (非 1xx) の
    /// 完了時はバッファが空ならクリアし、後続の応答データが残る場合は保持する。
    /// `reset()` では無条件にクリアする。
    ///
    /// RFC 9112 Section 6.3 item 4 / item 8: chunked 以外の Transfer-Encoding または
    /// Transfer-Encoding / Content-Length なしのレスポンスボディは、接続が閉じられる
    /// までがボディとなる。本実装は本リリース時点の RFC 9112 に基づく。将来の RFC
    /// 改訂や erratum で close-delimited の扱いが変更される可能性がある。
    pub fn mark_eof(&mut self) {
        debug_assert!(self.pending == 0, "mark_eof called with pending mut_buf");
        self.eof = true;
        // 未消費のボディデータが残る間は BodyCloseDelimited を維持し、
        // peek_body() / consume_body() でデータを取得できるようにする。
        if matches!(self.phase, DecodePhase::BodyCloseDelimited) && self.close_delimited_eof_ready()
        {
            self.phase = DecodePhase::Complete;
            self.record_response_completion();
        } else if self.completed_response
            && !self.has_unconsumed_buf()
            && matches!(
                self.phase,
                DecodePhase::StartLine | DecodePhase::Headers | DecodePhase::Complete
            )
        {
            // 完了済み応答に紐づかない EOF は、次に feed される応答へ持ち越さない。
            // 1xx の直後は completed_response が false のため保持される。
            self.record_response_completion();
        }
    }

    /// EOF 通知済みで未消費データがない close-delimited の完了条件を満たすか
    fn close_delimited_eof_ready(&self) -> bool {
        self.eof && !self.has_unconsumed_buf()
    }

    /// 未消費データがバッファに残っているか
    ///
    /// 消費済みの先頭部分 (`buf_offset` まで) は数えない。
    fn has_unconsumed_buf(&self) -> bool {
        !self.body_decoder.unconsumed(&self.buf).is_empty()
    }

    /// 応答完了を記録し、後続の応答がバッファに残っていない場合に EOF をクリアする
    ///
    /// 1xx の完了では `completed_response` を false にして EOF を保持する。
    fn record_response_completion(&mut self) {
        let is_informational = self
            .last_status_code
            .is_some_and(|code| (100..200).contains(&code));
        if is_informational {
            self.completed_response = false;
            return;
        }
        self.completed_response = true;
        if !self.has_unconsumed_buf() {
            self.eof = false;
        }
    }

    /// close-delimited ボディを読み取り中かどうかを判定
    ///
    /// EOF 通知後も未消費のバッファデータが残っている間は `true` を維持し、
    /// すべて消費して `Complete` に遷移すると `false` になる。
    pub fn is_close_delimited(&self) -> bool {
        matches!(self.phase, DecodePhase::BodyCloseDelimited)
    }

    /// ステータスコードからボディがあるかどうかを判定
    fn status_has_body(status_code: u16) -> bool {
        // RFC 9112 Section 6.3: 1xx, 204, 304 はボディなし
        !((100..200).contains(&status_code) || status_code == 204 || status_code == 304)
    }

    /// ボディモードを決定
    ///
    /// RFC 9112 Section 6.1 の Transfer-Encoding の version 制約、
    /// RFC 9112 Section 6.3 のメッセージボディ長決定規則、
    /// RFC 9110 Section 9.3.6 のトンネル遷移規則を適用する。実装順序は次のとおり。
    ///
    /// 1. RFC 9112 Section 6.1: HTTP/1.1 以外の Transfer-Encoding は framing fault
    /// 2. item 2: CONNECT への 2xx (204 を含む) はトンネルモード
    /// 3. item 1: HEAD レスポンス、および CONNECT 2xx を除く 1xx / 204 / 304 はボディなし。
    ///    bodyless のフレーミングヘッダーを検証してから `BodyKind::None` を返す
    /// 4. item 3〜8: Transfer-Encoding / Content-Length 解析
    ///
    /// RFC 9110 Section 9.3.6 の "Any 2xx" と RFC 9112 Section 6.3 item 2 により、
    /// CONNECT への 2xx 応答は 204 を含むすべてがヘッダー終端でトンネルモードに入る。
    /// item 1 はメッセージボディ長の規則であり、CONNECT 2xx のトンネル遷移を否定しない。
    /// HTTP/1.1 以外の Transfer-Encoding を検出した場合は framing fault としてエラーを
    /// 返す。RFC 9112 Section 6.1 は処理後に接続を閉じることを MUST とするため、
    /// 呼び出し側が接続を閉じる責務を持つ。
    /// 将来 RFC が改訂された場合は、判定順序の見直しが必要になる可能性がある。
    fn determine_body_kind(&mut self, version: &str, status_code: u16) -> Result<BodyKind, Error> {
        // RFC 9112 Section 6.1 (Transfer-Encoding は HTTP/1.1 のみで定義) および
        // RFC 2326 Section 5 (RTSP では Transfer-Encoding は未定義) に従い、
        // HTTP/1.1 完全一致以外で Transfer-Encoding が出現した場合は framing fault
        // として reject する。HRS (CWE-444) の足場となる version 偽装
        // (HTTP/0.9 / 2.0 / 3.0 / RTSP/x / FOO/1.0 等) を遮断する。
        // HTTP/1.2 が将来定義された場合は別途検討する (将来変更される可能性がある)。
        // CONNECT 2xx 判定、bodyless 早期リターン (HEAD / 1xx / 204 / 304)、
        // bodyless フレーミング検証やステータスごとの拒否より前に置く。
        if version != "HTTP/1.1" && has_transfer_encoding_header(&self.headers) {
            return Err(Error::InvalidData(
                "Transfer-Encoding is only defined for HTTP/1.1".to_string(),
            ));
        }

        // RFC 9112 Section 6.3 item 2 / RFC 9110 Section 9.3.6: CONNECT メソッドへの
        // 2xx レスポンスはヘッダー終端でトンネルモードに切り替わる。204 も 2xx のため
        // item 1 より先に判定する。
        // 1xx は 2xx ではないため、100 Continue や 101 はトンネルにしない。
        // RFC 9110 Section 9.1: メソッドトークンは case-sensitive。
        // RFC 9931 Section 8 は CONNECT に関する追加要件 (proxy の request smuggling
        // 対策等) を RFC 9112 を更新する形で規定する。
        if self
            .request_method
            .as_deref()
            .is_some_and(|m| m == "CONNECT")
            && (200..300).contains(&status_code)
        {
            // RFC 9110 Section 9.3.6: "A client MUST ignore any Content-Length or
            // Transfer-Encoding header fields received in a successful response to CONNECT"
            // MUST ignore を物理消去で実装する。`ResponseHead.headers` から両ヘッダーを
            // 除去することで、上位アプリ (reverse proxy 等) が `head.get_header(...)` /
            // `head.content_length()` / `head.is_chunked()` 経由で値を観測して
            // 下流に再生成し HTTP Response Smuggling の足場とすることを防ぐ。
            // 将来 RFC が改訂されて CONNECT 2xx の framing が変更される可能性がある。
            self.headers
                .retain(|(name, _)| name != "Transfer-Encoding" && name != "Content-Length");
            return Ok(BodyKind::Tunnel);
        }

        // RFC 9112 Section 6.3 item 1: HEAD レスポンス、1xx/204/304 はヘッダー終了で
        // 終わる。これはボディ長の決定規則であり、フレーミングヘッダーの妥当性検証を
        // 免除しないため、bodyless 早期 return の前にフレーミングヘッダーを検証する。
        // RFC 9110 Section 9.1: メソッドトークンは case-sensitive。
        // HEAD 以外の 205 は status_has_body が true を返すためここではマッチしない
        // (CONNECT 2xx の 205 は上の分岐で Tunnel を返す)。HEAD + 205 はここで
        // bodyless として扱う。HEAD 以外の後続の TE/CL 解析に進む
        // (RFC 9110 Section 15.3.6: 送信者制約のみ)。
        // 将来 RFC が改訂されてステータスコードの分類が変わる可能性がある。
        if self.request_method.as_deref().is_some_and(|m| m == "HEAD")
            || !Self::status_has_body(status_code)
        {
            self.validate_bodyless_framing_headers(status_code)?;
            return Ok(BodyKind::None);
        }

        // RFC 9112 Section 6.3 item 3〜8: TE/CL 解析。
        // chunked → Chunked (item 4)、非 chunked → CloseDelimited (item 4)、
        // CL → ContentLength (item 6)、どちらもなし → CloseDelimited (item 8)。
        let (te_result, content_length) = resolve_body_headers_for_response(&self.headers)?;

        match te_result {
            TransferEncodingResult::Chunked => return Ok(BodyKind::Chunked),
            TransferEncodingResult::Other => return Ok(BodyKind::CloseDelimited),
            TransferEncodingResult::None => {}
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

        // RFC 9112 Section 6.3 item 8: TE も CL もない場合は close-delimited
        // (接続が閉じられるまでをボディとして扱う)
        Ok(BodyKind::CloseDelimited)
    }

    /// ボディを持たないレスポンスのフレーミングヘッダーを検証
    ///
    /// RFC 9112 Section 6.3 item 1 は HEAD 応答、1xx、204、304 のメッセージボディ長を
    /// ヘッダー終了時点で 0 とするが、これはフレーミングヘッダーの妥当性検証を免除
    /// しない。1xx / 204 は Content-Length と Transfer-Encoding の送信自体が
    /// RFC 9110 Section 8.6 と RFC 9112 Section 6.1 で禁止されている。本ライブラリは
    /// 受信側でもエンコーダーと対称に、version を問わず、禁止ヘッダーの行が存在する
    /// 時点でエラーにする。禁止ヘッダーの存在チェックは構文検証より先に行い、両方が
    /// 存在する場合は Transfer-Encoding のエラーを先に返す。
    ///
    /// 1xx / 204 以外の HEAD 応答と 304 は Transfer-Encoding と Content-Length の
    /// 存在を許可する (RFC 9112 Section 6.1 / RFC 9110 Section 8.6)。Transfer-Encoding
    /// の構文は RFC 9112 Section 6.1 と RFC 9110 Section 10.1.4、chunked の制約は
    /// RFC 9112 Section 7.1、圧縮コーディングのパラメータ拒否は RFC 9112 Section 7.2、
    /// 受信者の BWS 受理は RFC 9110 Section 5.6.3、Content-Length の ABNF と値の異なる重複は
    /// RFC 9110 Section 8.6 と RFC 9112 Section 6.3 item 5、Transfer-Encoding と Content-Length
    /// の共存は RFC 9112 Section 6.3 item 3 に従って検証する。検証結果のボディ種別は
    /// 使わない。空の Transfer-Encoding と同一値の Content-Length 重複ヘッダー行は
    /// 受理する。HEAD 応答の Content-Length が同じリクエストを GET にした場合の表現長と
    /// 一致するか、304 の Content-Length が仮想的な 200 応答の表現長と一致するかは
    /// 検証できないため確認しない。`max_body_size` も適用しない。CONNECT 2xx は
    /// 呼び出し元のトンネル判定で処理されるため対象外とする。
    ///
    /// いずれのエラーも framing fault として扱い、呼び出し側が接続を閉じる責務を持つ。
    /// 1xx / 204 の禁止ヘッダーは受信側で厳格に拒否する本ライブラリの方針、HEAD / 304 の
    /// Content-Length の不正は RFC 9112 Section 6.3 item 5、Transfer-Encoding と
    /// Content-Length の共存は item 3 に基づく。
    ///
    /// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 8.6 / Section 10.1.4 と
    /// RFC 9112 Section 6.1 / Section 6.3 / Section 7.1 / Section 7.2 に基づく。
    /// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
    fn validate_bodyless_framing_headers(&self, status_code: u16) -> Result<(), Error> {
        // 1xx と 204 は Content-Length / Transfer-Encoding の送信が禁止されている
        // (RFC 9110 Section 8.6 / RFC 9112 Section 6.1)。本ライブラリは受信側でも
        // エンコーダーと対称に、version を問わず、値の妥当性に関係なくヘッダー行が
        // 存在する時点で拒否する。HEAD リクエストへの応答でも同じ。存在チェックを
        // 構文検証より先に行い、両方ある場合は Transfer-Encoding を先に返す。
        let is_1xx_or_204 = (100..200).contains(&status_code) || status_code == 204;
        if is_1xx_or_204 {
            if has_transfer_encoding_header(&self.headers) {
                return Err(Error::InvalidData(alloc::format!(
                    "Transfer-Encoding not allowed for {} response (RFC 9112 Section 6.1)",
                    status_code
                )));
            }
            if self
                .headers
                .iter()
                .any(|(name, _)| name == "Content-Length")
            {
                return Err(Error::InvalidData(alloc::format!(
                    "Content-Length not allowed for {} response (RFC 9110 Section 8.6)",
                    status_code
                )));
            }
            return Ok(());
        }

        // 1xx / 204 以外の HEAD 応答と 304 は、Transfer-Encoding と Content-Length の
        // 存在を許可する (RFC 9112 Section 6.1 / RFC 9110 Section 8.6)。構文と重複、
        // 共存だけを検証し、ボディ種別は使わない。
        resolve_body_headers_for_response(&self.headers)?;
        Ok(())
    }

    /// ヘッダーをデコード
    ///
    /// ヘッダーが完了したら `Some((ResponseHead, BodyKind))` を返す
    /// データ不足の場合は `None` を返す
    /// 既にヘッダーデコード済みの場合はエラー
    ///
    /// 1xx (Informational) を返した場合、`set_request_method` で設定した
    /// メソッドと EOF 通知は保持される。呼び出し側は再度 `decode_headers` を
    /// 呼び、最終応答 (2xx 以降) を取得すること。
    pub fn decode_headers(&mut self) -> Result<Option<(ResponseHead, BodyKind)>, Error> {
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

                        // CR/LF チェック (埋め込まれた改行を拒否)
                        if line.contains('\r') || line.contains('\n') {
                            return Err(Error::InvalidData(
                                "invalid status line: contains CR/LF".to_string(),
                            ));
                        }

                        // Parse: VERSION SP STATUS-CODE SP REASON-PHRASE CRLF
                        // RFC 9112 Section 4: reason-phrase が absent でも SP は必要だが、
                        // 受信側のロバストネス原則として `HTTP/1.1 200` のような
                        // SP なしの status-line も受理する。
                        let parts: Vec<&str> = line.splitn(3, ' ').collect();
                        if parts.len() < 2 {
                            return Err(Error::InvalidData(alloc::format!(
                                "invalid status line: {}",
                                escape_for_display(&line)
                            )));
                        }

                        // RFC 9112 Section 4: status-code = 3DIGIT。
                        // `str::parse::<u16>()` は "+200" や "0200" を受理するため、
                        // 3 文字の ASCII 数字であることを明示的に検証する。
                        if parts[1].len() != 3 || !parts[1].bytes().all(|b| b.is_ascii_digit()) {
                            return Err(Error::InvalidData(alloc::format!(
                                "invalid status line: invalid status code: {}",
                                escape_for_display(parts[1])
                            )));
                        }

                        // プロトコルバージョンの検証
                        if !is_valid_protocol_version(parts[0]) {
                            return Err(Error::InvalidData(
                                "invalid status line: invalid protocol version".to_string(),
                            ));
                        }

                        // ステータスコードの検証 (RFC 9110 Section 15)
                        let status_code: u16 = parts[1].parse().map_err(|_| {
                            Error::InvalidData(alloc::format!(
                                "invalid status line: invalid status code: {}",
                                escape_for_display(parts[1])
                            ))
                        })?;
                        if !is_valid_status_code(status_code) {
                            return Err(Error::InvalidData(alloc::format!(
                                "invalid status line: status code out of range: {}",
                                status_code
                            )));
                        }

                        // reason-phrase の検証 (RFC 9112 Section 4)
                        // 空文字列は status-line ABNF における reason-phrase absent
                        // (`HTTP/1.1 200 \r\n`) として許容する。
                        if let Some(reason) = parts.get(2)
                            && !reason.is_empty()
                            && !is_valid_reason_phrase(reason)
                        {
                            return Err(Error::InvalidData(
                                "invalid status line: invalid reason-phrase".to_string(),
                            ));
                        }

                        self.start_line = Some(line);
                        self.phase = DecodePhase::Headers;
                        // 次の応答の処理を開始したため、直前の完了状態を解除する。
                        self.completed_response = false;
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

                            // ステータスコードを取得
                            let start_line = self.start_line.as_ref().ok_or_else(|| {
                                Error::InvalidData("missing status line".to_string())
                            })?;
                            let parts: Vec<&str> = start_line.splitn(3, ' ').collect();
                            let status_code: u16 = parts[1].parse().map_err(|_| {
                                Error::InvalidData(alloc::format!(
                                    "invalid status code: {}",
                                    escape_for_display(parts[1])
                                ))
                            })?;
                            let version = parts[0].to_string();

                            let body_kind = self.determine_body_kind(&version, status_code)?;
                            // Complete 遷移時に 1xx かどうかを判定できるよう記録する。
                            self.last_status_code = Some(status_code);

                            // ヘッダー完了、ボディフェーズに遷移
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
                                BodyKind::CloseDelimited => {
                                    // ヘッダー完了時点で未消費データが無く、かつ EOF 通知済みの
                                    // 場合はヘッダーのみの close-delimited 応答として完了する。
                                    if self.close_delimited_eof_ready() {
                                        self.phase = DecodePhase::Complete;
                                    } else {
                                        self.phase = DecodePhase::BodyCloseDelimited;
                                    }
                                }
                                BodyKind::None => {
                                    self.phase = DecodePhase::Complete;
                                }
                                BodyKind::Tunnel => {
                                    self.phase = DecodePhase::Tunnel;
                                }
                            }

                            // RFC 9110 Section 6.5.1 ホワイトリスト方式 trailer 受理用に、
                            // ヘッダーから `Trailer:` フィールドで申告された名前を抽出して
                            // BodyDecoder に渡す。chunked 以外の body kind では trailer は
                            // 来ないが、BodyDecoder は body kind を問わず参照する。
                            let declared_trailers = collect_declared_trailers(&self.headers);
                            self.body_decoder.set_declared_trailers(declared_trailers);

                            // ボディが即座に完了した応答では、後続の応答が残っていなければ
                            // EOF をクリアする。1xx の場合はクリアせず最終応答へ引き継ぐ。
                            if matches!(self.phase, DecodePhase::Complete) {
                                self.record_response_completion();
                            }

                            // ResponseHead を構築
                            let start_line = self
                                .start_line
                                .take()
                                .expect("start_line は StartLine フェーズで必ず設定される");
                            let parts: Vec<&str> = start_line.splitn(3, ' ').collect();

                            let head = ResponseHead::from_validated_parts(
                                parts[0].to_string(),
                                status_code,
                                parts.get(2).unwrap_or(&"").to_string(),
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
                    // request_method は元のリクエストごとに設定し直す前提で
                    // 通常はここでクリアする。ただし 1xx の直後は同じリクエストの
                    // 最終応答が続くため、HEAD / CONNECT の判定を維持する必要がある。
                    // 1xx 以外の完了時のみクリアする。
                    let preserve_informational_state = self
                        .last_status_code
                        .is_some_and(|code| (100..200).contains(&code));
                    if !preserve_informational_state {
                        self.request_method = None;
                    }
                    // 最終応答の完了時は EOF をクリアする。ただしパイプラインで
                    // 後続の応答がバッファに残っている場合は保持する。
                    self.record_response_completion();
                    self.last_status_code = None;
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
    /// EOF 通知済みの close-delimited で最後のデータを消費すると
    /// `BodyProgress::Complete` (trailers は空) を返す。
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
        let progress =
            self.body_decoder
                .consume_body(&mut self.buf, &mut self.phase, len, &self.limits)?;
        Ok(self.finalize_body_progress(progress))
    }

    /// ボディ消費後の close-delimited の完了と EOF のクリアを反映する
    fn finalize_body_progress(&mut self, progress: BodyProgress) -> BodyProgress {
        if matches!(self.phase, DecodePhase::BodyCloseDelimited) && self.close_delimited_eof_ready()
        {
            self.phase = DecodePhase::Complete;
            self.record_response_completion();
            return BodyProgress::Complete {
                trailers: Vec::new(),
            };
        }
        if matches!(self.phase, DecodePhase::Complete) {
            self.record_response_completion();
        }
        progress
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
    /// EOF 通知済みの close-delimited でバッファが空の場合は
    /// `BodyProgress::Complete` (trailers は空) を返す。
    pub fn progress(&mut self) -> Result<BodyProgress, Error> {
        debug_assert!(self.pending == 0, "progress called with pending mut_buf");
        let progress =
            self.body_decoder
                .consume_body(&mut self.buf, &mut self.phase, 0, &self.limits)?;
        Ok(self.finalize_body_progress(progress))
    }

    /// レスポンス全体を一括でデコード
    ///
    /// ストリーミング API (`decode_headers()` / `peek_body()` / `consume_body()`) を
    /// 内部で使用して、レスポンス全体をデコードする。
    ///
    /// データ不足の場合は `None` を返す。
    /// ストリーミング API と混在使用するとエラーを返す。
    ///
    /// ## close-delimited ボディの場合
    ///
    /// `BodyKind::CloseDelimited` の場合、接続が閉じられるまでがボディとなる。
    /// `decode()` は EOF 通知前にバッファ済みデータを読み込んで `None` を返すことが
    /// ある。接続終了を検知したら `mark_eof()` を呼び、再度 `decode()` を呼ぶと
    /// バッファ済みデータを保持したまま `Response` を返す。ヘッダー完了前に
    /// `mark_eof()` を呼んでも、処理中の応答であれば EOF は保持され、後続の
    /// `decode()` で反映される。完了済みの応答に紐づかない EOF は次の応答へ
    /// 持ち越さない。
    /// バッファにボディデータがない close-delimited 応答も、EOF 通知後に
    /// `body: Some(vec![])` の `Response` を返す。
    pub fn decode(&mut self) -> Result<Option<Response>, Error> {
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
            BodyKind::CloseDelimited => {
                // close-delimited: バッファにあるデータを読み込み、EOF 通知後に完了する。
                // max_body_size チェックは consume_body 内でも行うが、ここでは
                // decoded_body に書き込む前にも事前チェックする (既存コードと同様)。
                if let Some(data) = self.body_decoder.peek_body(&self.buf, &self.phase) {
                    let len = data.len();
                    let new_size =
                        self.decoded_body
                            .len()
                            .checked_add(len)
                            .ok_or(Error::BodyTooLarge {
                                size: u64::MAX,
                                limit: self.limits.max_body_size,
                            })?;
                    if (new_size as u64) > self.limits.max_body_size {
                        return Err(Error::BodyTooLarge {
                            size: new_size as u64,
                            limit: self.limits.max_body_size,
                        });
                    }
                    self.decoded_body.extend_from_slice(data);
                    self.consume_body(len)?;
                }

                // EOF 通知済みで Complete になったか確認
                if !matches!(self.phase, DecodePhase::Complete) {
                    // まだ EOF でないのでデータ不足
                    return Ok(None);
                }
            }
            BodyKind::None => {}
        }

        // Response を構築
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

        // Keep-Alive 対応: 次のレスポンスのために状態をリセット
        self.phase = DecodePhase::StartLine;
        self.decoded_body_kind = None;
        self.decoded_body.clear();
        // 次のメッセージが buf[0] から始まるように、消費済みの先頭部分を
        // 前詰めしてから BodyDecoder をリセットする。
        self.body_decoder.drain_consumed(&mut self.buf);
        self.body_decoder.reset();
        self.decompressor.reset();
        // request_method は元のリクエストごとに設定し直す前提でクリアする。
        // クリアしないと Keep-Alive 接続で前回の CONNECT などが残り、次のレス
        // ポンスを誤ってトンネル判定してしまう状態漏れバグになる。
        // ただし 1xx の直後は同じリクエストの最終応答が続くため保持する。
        if !(100..200).contains(&head.status_code) {
            self.request_method = None;
        }
        self.last_status_code = None;
        self.line_scan_offset = 0;

        Ok(Some(Response::from_raw_parts(
            head.version,
            head.status_code,
            head.reason_phrase,
            head.headers,
            body,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNKED_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    const CHUNKED_BODY: &[u8] = b"14\r\n01234567890123456789\r\n0\r\n\r\n";

    /// チャンクデータの先頭 10 バイトを消費した状態を作る
    ///
    /// ヘッダー処理後はボディ 31 バイトだけが残り、サイズ行 4 バイトと
    /// チャンクデータ 10 バイトを消費して `buf_offset == 14` になる。
    fn partially_consumed_chunked(max_buffer_size: usize) -> ResponseDecoder {
        let limits = DecoderLimits {
            max_buffer_size,
            ..Default::default()
        };
        let mut decoder = ResponseDecoder::with_limits(limits);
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
    fn test_response_feed_compacts_physical_buffer_with_offset() {
        let mut decoder = partially_consumed_chunked(80);
        // 未消費は 17 バイト。追加 50 バイトは未消費 67 <= 80 だが、
        // 前詰めしないと物理バッファは 81 > 80 になる。
        decoder
            .feed(&[b'z'; 50])
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert!(
            decoder.buf.len() <= 80,
            "物理バッファが max_buffer_size を超えた (実装バグ)"
        );
        assert_eq!(
            decoder.body_decoder.buf_offset(),
            0,
            "上限超過時は強制前詰めされるはず (実装バグ)"
        );
        assert_eq!(
            decoder.remaining().len(),
            67,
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
    fn test_response_mut_buf_compacts_physical_buffer_with_offset() {
        let mut decoder = partially_consumed_chunked(80);
        assert_eq!(
            decoder.available_buf(),
            80 - 17,
            "available_buf は未消費データ長だけを引くはず (実装バグ)"
        );
        {
            let buf = decoder
                .mut_buf(50)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                buf.len(),
                50,
                "mut_buf が要求した長さのスライスを返すはず (実装バグ)"
            );
            buf[..3].copy_from_slice(b"XYZ");
        }
        assert!(
            decoder.buf.len() <= 80,
            "mut_buf 直後の物理バッファが max_buffer_size を超えた (実装バグ)"
        );
        decoder.advance_buf(3);
        assert!(
            decoder.buf.len() <= 80,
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
    fn test_response_feed_overflow_size_uses_unconsumed_length() {
        let mut decoder = partially_consumed_chunked(80);
        match decoder.feed(&[b'z'; 70]) {
            Err(Error::BufferOverflow { size, limit }) => {
                assert_eq!(
                    size,
                    17 + 70,
                    "size は未消費データ長 + 追加データ長のはず (実装バグ)"
                );
                assert_eq!(limit, 80, "limit は max_buffer_size のはず (実装バグ)");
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
    fn test_response_feed_within_limit_keeps_offset() {
        let mut decoder = partially_consumed_chunked(80);
        // 物理 31 + 追加 20 = 51 <= 80 なので前詰めしない。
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
    fn test_response_mut_buf_within_limit_keeps_offset() {
        let mut decoder = partially_consumed_chunked(80);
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
    fn test_response_mut_buf_overflow_size_uses_unconsumed_length() {
        let mut decoder = partially_consumed_chunked(80);
        match decoder.mut_buf(64) {
            Err(Error::BufferOverflow { size, limit }) => {
                assert_eq!(
                    size,
                    17 + 64,
                    "size は未消費データ長 + len のはず (実装バグ)"
                );
                assert_eq!(limit, 80, "limit は max_buffer_size のはず (実装バグ)");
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
    fn test_response_feed_unchecked_keeps_physical_buffer_below_twice_unconsumed() {
        let mut decoder = partially_consumed_chunked(80);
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

    /// buf_offset が残った状態から reset して次のレスポンスをデコードできる
    #[test]
    fn test_response_reset_with_offset_decodes_next_response() {
        let mut decoder = partially_consumed_chunked(80);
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
            .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        let response = decoder
            .decode()
            .expect("結果は存在するはず (実装バグ)")
            .expect("ボディのデコードは成功するはず (実装バグ)");
        assert_eq!(
            response.status_code(),
            200,
            "次のレスポンスが読めるはず (実装バグ)"
        );
    }

    /// pending と buf_offset が同時に残った状態で mut_buf しても上限を超えない
    #[test]
    fn test_response_mut_buf_with_pending_and_offset() {
        let mut decoder = partially_consumed_chunked(80);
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
        // 2 回目の mut_buf は pending 破棄後の物理長 + 50 が上限を超える
        {
            let buf = decoder
                .mut_buf(50)
                .expect("ボディのデコードは成功するはず (実装バグ)");
            assert_eq!(
                buf.len(),
                50,
                "mut_buf が要求した長さのスライスを返すはず (実装バグ)"
            );
        }
        assert!(
            decoder.buf.len() <= 80,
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
    fn test_response_mut_buf_overflow_with_pending_and_offset() {
        let mut decoder = partially_consumed_chunked(80);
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
                assert_eq!(limit, 80, "limit は max_buffer_size のはず (実装バグ)");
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
