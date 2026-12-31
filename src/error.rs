//! デコードとエンコードのエラー型

use alloc::string::String;
use core::fmt;

use crate::compression::CompressionError;

/// HTTP パースエラー
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// 不正なデータ
    InvalidData(String),
    /// 未対応の Transfer-Encoding coding
    ///
    /// RFC 9112 Section 6.1: サーバーは理解できない transfer coding を受けた
    /// リクエストメッセージに 501 (Not Implemented) を返すべき (SHOULD)。
    /// 本実装は chunked 以外の transfer coding を展開しないため、HTTP/1.1 の
    /// 非 CONNECT リクエストで chunked が最終コーディングかつ他のコーディングを
    /// 含む場合にこのエラーを返す。
    ///
    /// このエラーはヘッダー段階で返り、ライブラリはリクエストボディを読み切らない。
    /// 呼び出し側は 501 などの応答を返した後、RFC 9112 Section 9.3 に従って接続を
    /// 再利用せずに閉じる責務を持つ。
    ///
    /// CONNECT リクエストと HTTP/1.1 以外のリクエストでは返さない。
    ///
    /// 本実装は本リリース時点の RFC 9112 Section 6.1 に基づく。将来の RFC 改訂や
    /// erratum で規則が変更される可能性がある。
    UnsupportedTransferCoding,
    /// バッファサイズ超過
    BufferOverflow {
        /// 必要なバッファサイズ (バイト)
        size: usize,
        /// 設定されている上限 (バイト)
        limit: usize,
    },
    /// ヘッダー数超過
    TooManyHeaders {
        /// 受信したヘッダー数
        count: usize,
        /// 設定されている上限数
        limit: usize,
    },
    /// ヘッダー行が長すぎる
    HeaderLineTooLong {
        /// ヘッダー行の長さ (バイト)
        size: usize,
        /// 設定されている上限 (バイト)
        limit: usize,
    },
    /// start-line が長すぎる
    StartLineTooLong {
        /// start-line の長さ (バイト)
        size: usize,
        /// 設定されている上限 (バイト)
        limit: usize,
    },
    /// ボディサイズ超過
    BodyTooLarge {
        /// ボディサイズ (バイト)
        size: u64,
        /// 設定されている上限 (バイト)
        limit: u64,
    },
    /// チャンクサイズ行が長すぎる
    ChunkLineTooLong {
        /// チャンクサイズ行の長さ (バイト)
        size: usize,
        /// 設定されている上限 (バイト)
        limit: usize,
    },
    /// 圧縮/展開エラー
    Compression(CompressionError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidData(msg) => write!(f, "invalid data: {}", msg),
            Error::UnsupportedTransferCoding => {
                write!(
                    f,
                    "unsupported Transfer-Encoding coding (RFC 9112 Section 6.1)"
                )
            }
            Error::BufferOverflow { size, limit } => {
                write!(f, "buffer overflow: {} > {}", size, limit)
            }
            Error::TooManyHeaders { count, limit } => {
                write!(f, "too many headers: {} > {}", count, limit)
            }
            Error::HeaderLineTooLong { size, limit } => {
                write!(f, "header line too long: {} > {}", size, limit)
            }
            Error::StartLineTooLong { size, limit } => {
                write!(f, "start line too long: {} > {}", size, limit)
            }
            Error::BodyTooLarge { size, limit } => {
                write!(f, "body too large: {} > {}", size, limit)
            }
            Error::ChunkLineTooLong { size, limit } => {
                write!(f, "chunk line too long: {} > {}", size, limit)
            }
            Error::Compression(e) => write!(f, "compression error: {}", e),
        }
    }
}

impl core::error::Error for Error {}

impl From<CompressionError> for Error {
    fn from(e: CompressionError) -> Self {
        Error::Compression(e)
    }
}

/// HTTP エンコードエラー
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// Host ヘッダーがない (HTTP/1.1 必須)
    MissingHostHeader,
    /// Transfer-Encoding と Content-Length が同時に設定されている
    /// RFC 9112 Section 6.2: 送信者は Transfer-Encoding を含むメッセージに
    /// Content-Length を含めてはならない (MUST NOT)
    ConflictingTransferEncodingAndContentLength,
    /// 1xx / 204 / 205 レスポンスで Transfer-Encoding が設定されている
    /// 1xx / 204 は RFC 9112 Section 6.1 で Transfer-Encoding を含めてはならない (MUST NOT)。
    /// 205 は RFC 9110 Section 15.3.6 の content 禁止に基づく本実装の制約として拒否する
    ForbiddenTransferEncoding {
        /// 対象レスポンスのステータスコード
        status_code: u16,
    },
    /// 不正なメソッド名
    InvalidMethod {
        /// 不正だったメソッド名
        method: String,
    },
    /// 不正なリクエストターゲット
    InvalidRequestTarget {
        /// 不正だった request-target
        uri: String,
    },
    /// 不正なプロトコルバージョン
    InvalidVersion {
        /// 不正だったプロトコルバージョン
        version: String,
    },
    /// 不正なヘッダー名
    InvalidHeaderName {
        /// 不正だったヘッダー名
        name: String,
    },
    /// 不正なヘッダー値
    ///
    /// Transfer-Encoding の構文エラー、version 制約違反、未対応コーディング、
    /// chunked が最終でないことによる framing fault では、実際のヘッダー値ではなく
    /// エラー理由の説明文を `value` に格納する。
    InvalidHeaderValue {
        /// 対象のヘッダー名
        name: String,
        /// 不正だったヘッダー値 (Transfer-Encoding の意味論エラーでは説明文の場合がある)
        value: String,
    },
    /// 不正なステータスコード
    InvalidStatusCode {
        /// 不正だったステータスコード
        code: u16,
    },
    /// 不正な reason-phrase
    InvalidReasonPhrase {
        /// 不正だった reason-phrase
        phrase: String,
    },
    /// Host ヘッダーが重複している
    DuplicateHostHeader,
    /// Host ヘッダーの値が不正
    InvalidHostHeader {
        /// 不正だった Host ヘッダーの値
        value: String,
    },
    /// Host ヘッダーと request-target の authority が一致しない
    HostAuthorityMismatch {
        /// Host ヘッダーの値
        host: String,
        /// request-target の authority
        authority: String,
    },
    /// 205 Reset Content レスポンスにボディが含まれている
    /// RFC 9110 Section 15.3.6: 205 レスポンスはボディを生成してはならない
    ForbiddenBodyFor205,
    /// CONNECT リクエストが content を含む、または content を宣言している
    /// RFC 9110 Section 9.3.6: "A CONNECT request message does not have content."
    /// 空でないボディ、0 以外の Content-Length、リクエストで受理する
    /// `Transfer-Encoding: chunked` を含む場合に返す。
    /// 次のエラーは本 variant より優先して返る。
    /// - Transfer-Encoding の構文違反、空値、chunked 以外の coding: `InvalidHeaderValue`
    /// - Transfer-Encoding と Content-Length の共存:
    ///   `ConflictingTransferEncodingAndContentLength`
    /// - Content-Length の ABNF 違反とカンマ区切り: `InvalidContentLengthValue`
    /// - 重複 Content-Length ヘッダー行 (値の同一・不一致を問わない):
    ///   `DuplicateContentLength` (重複を検出するまでの行に ABNF 違反または u64 として
    ///   解釈できない値がある場合は `InvalidContentLengthValue`)
    ///
    /// 本実装は本リリース時点の RFC 9110 Section 5.3 / 8.6 / 9.3.6 に基づく。将来の
    /// RFC 改訂や erratum で規則が変更される可能性がある。
    ConnectRequestWithContent,
    /// 1xx / 204 / 205 レスポンスで Content-Length が拒否されている
    /// 1xx / 204 は RFC 9110 Section 8.6 で Content-Length を含めてはならない (MUST NOT)。
    /// 205 は RFC 9110 Section 15.3.6 の content 禁止に基づく本実装の制約として、
    /// 0 以外の Content-Length を拒否する
    ForbiddenContentLength {
        /// 対象レスポンスのステータスコード
        status_code: u16,
    },
    /// Content-Length ヘッダーの値と実際のボディサイズが一致しない
    ContentLengthMismatch {
        /// Content-Length ヘッダーの値
        header_value: u64,
        /// 実際のボディ長
        body_length: u64,
    },
    /// メソッドと request-target 形式が不整合
    /// RFC 9112 Section 3.2: CONNECT は authority-form、OPTIONS * は asterisk-form のみ
    InvalidRequestTargetForm {
        /// メソッド名
        method: String,
        /// request-target
        uri: String,
    },
    /// http/https URI に userinfo が含まれている
    /// RFC 9110 Section 4.2.4: 送信者は http/https URI に userinfo を生成してはならない (MUST NOT)
    UserinfoInHttpUri {
        /// userinfo を含んでいた URI
        uri: String,
    },
    /// authority がない target URI で Host ヘッダーが非空
    /// RFC 9112 Section 3.2: authority がない場合、Host は空でなければならない (MUST)
    NonEmptyHostWithoutAuthority {
        /// Host ヘッダーの値
        host: String,
        /// authority を持たない target URI
        uri: String,
    },
    /// http/https URI の host が空
    /// RFC 9110 Section 4.2.1/4.2.2: 空 host 識別子を生成してはならない (MUST NOT)
    EmptyHostInHttpUri {
        /// host が空だった http/https URI
        uri: String,
    },
    /// Content-Length の値が RFC 9110 Section 8.6 の ABNF (1*DIGIT) に違反、
    /// または u64 として解釈できない
    /// 本実装は本リリース時点の RFC 9110 Section 8.6 に基づく。将来の RFC 改訂や
    /// erratum で規則が変更される可能性がある。
    InvalidContentLengthValue {
        /// 不正だった Content-Length ヘッダーの値
        value: String,
    },
    /// Content-Length ヘッダー行が重複している
    /// RFC 9110 Section 5.3: 送信者は同名フィールド行を重複生成してはならない (MUST NOT)
    /// RFC 9110 Section 8.6: Content-Length は 1*DIGIT であり、カンマ区切りリストを許さない
    /// 他の検証エラーが先行する場合を除き、すべてのメッセージで値の一致・不一致を
    /// 問わず Content-Length ヘッダー行が 2 行以上ある場合に返す。
    /// 重複を検出するまでの行に ABNF 違反または u64 として解釈できない値がある場合は
    /// `InvalidContentLengthValue` を優先する。
    /// 本実装は本リリース時点の RFC 9110 Section 5.3 / 8.6 に基づく。将来の RFC 改訂や
    /// erratum で規則が変更される可能性がある。
    DuplicateContentLength,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::MissingHostHeader => {
                write!(f, "missing Host header (required for HTTP/1.1)")
            }
            EncodeError::ConflictingTransferEncodingAndContentLength => {
                write!(
                    f,
                    "conflicting Transfer-Encoding and Content-Length headers (RFC 9112 Section 6.2)"
                )
            }
            EncodeError::ForbiddenTransferEncoding { status_code } => {
                if *status_code == 205 {
                    write!(
                        f,
                        "Transfer-Encoding not allowed for 205 response (RFC 9110 Section 15.3.6 content prohibition; implementation restriction)"
                    )
                } else {
                    write!(
                        f,
                        "Transfer-Encoding not allowed for {} response (RFC 9112 Section 6.1)",
                        status_code
                    )
                }
            }
            EncodeError::InvalidMethod { method } => {
                write!(f, "invalid method: {:?}", method)
            }
            EncodeError::InvalidRequestTarget { uri } => {
                write!(f, "invalid request-target: {:?}", uri)
            }
            EncodeError::InvalidVersion { version } => {
                write!(f, "invalid HTTP version: {:?}", version)
            }
            EncodeError::InvalidHeaderName { name } => {
                write!(f, "invalid header name: {:?}", name)
            }
            EncodeError::InvalidHeaderValue { name, value } => {
                write!(f, "invalid header value for {:?}: {:?}", name, value)
            }
            EncodeError::InvalidStatusCode { code } => {
                write!(f, "invalid status code: {}", code)
            }
            EncodeError::InvalidReasonPhrase { phrase } => {
                write!(f, "invalid reason-phrase: {:?}", phrase)
            }
            EncodeError::DuplicateHostHeader => {
                write!(f, "duplicate Host header")
            }
            EncodeError::InvalidHostHeader { value } => {
                write!(f, "invalid Host header value: {:?}", value)
            }
            EncodeError::HostAuthorityMismatch { host, authority } => {
                write!(
                    f,
                    "Host header {:?} does not match request-target authority {:?}",
                    host, authority
                )
            }
            EncodeError::ForbiddenBodyFor205 => {
                write!(
                    f,
                    "205 Reset Content must not contain a body (RFC 9110 Section 15.3.6)"
                )
            }
            EncodeError::ConnectRequestWithContent => {
                write!(
                    f,
                    "CONNECT request must not have content (RFC 9110 Section 9.3.6)"
                )
            }
            EncodeError::ForbiddenContentLength { status_code } => {
                if *status_code == 205 {
                    write!(
                        f,
                        "Content-Length other than 0 not allowed for 205 response (RFC 9110 Section 15.3.6 content prohibition; implementation restriction)"
                    )
                } else {
                    write!(
                        f,
                        "Content-Length not allowed for {} response (RFC 9110 Section 8.6)",
                        status_code
                    )
                }
            }
            EncodeError::ContentLengthMismatch {
                header_value,
                body_length,
            } => {
                write!(
                    f,
                    "Content-Length header value {} does not match body length {}",
                    header_value, body_length
                )
            }
            EncodeError::InvalidRequestTargetForm { method, uri } => {
                write!(
                    f,
                    "request-target form {:?} is invalid for method {:?} (RFC 9112 Section 3.2)",
                    uri, method
                )
            }
            EncodeError::UserinfoInHttpUri { uri } => {
                write!(
                    f,
                    "userinfo not allowed in http/https URI {:?} (RFC 9110 Section 4.2.4)",
                    uri
                )
            }
            EncodeError::NonEmptyHostWithoutAuthority { host, uri } => {
                write!(
                    f,
                    "Host header {:?} must be empty for authority-less URI {:?} (RFC 9112 Section 3.2)",
                    host, uri
                )
            }
            EncodeError::EmptyHostInHttpUri { uri } => {
                write!(
                    f,
                    "empty host identifier in http/https URI {:?} (RFC 9110 Section 4.2)",
                    uri
                )
            }
            EncodeError::InvalidContentLengthValue { value } => {
                write!(
                    f,
                    "invalid Content-Length value {:?}: must be 1*DIGIT (RFC 9110 Section 8.6) and fit in u64",
                    value
                )
            }
            EncodeError::DuplicateContentLength => {
                write!(
                    f,
                    "duplicate Content-Length headers (RFC 9110 Section 5.3 / 8.6)"
                )
            }
        }
    }
}

impl core::error::Error for EncodeError {}

impl From<crate::header_name::HeaderNameError> for EncodeError {
    fn from(e: crate::header_name::HeaderNameError) -> Self {
        EncodeError::InvalidHeaderName {
            name: e.into_input(),
        }
    }
}

impl From<crate::method::MethodError> for EncodeError {
    fn from(e: crate::method::MethodError) -> Self {
        EncodeError::InvalidMethod {
            method: e.into_input(),
        }
    }
}

impl From<core::convert::Infallible> for EncodeError {
    fn from(never: core::convert::Infallible) -> Self {
        match never {}
    }
}
