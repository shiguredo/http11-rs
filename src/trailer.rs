//! Trailer フィールドパース (RFC 9110 Section 6.6.2)
//!
//! ## 概要
//!
//! RFC 9110 Section 6.6.2 に基づいた Trailer ヘッダーのパースを提供します。
//!
//! 注: trailer フィールドは仲介者にとって処理しにくく、多くの場合は途中で破棄される
//! (RFC 9110 Section 6.5.1 が "in most cases, the trailers are simply discarded" と明記)。
//! RFC 準拠のために実装している。
//!
//! ## 使い方
//!
//! ```rust
//! use shiguredo_http11::trailer::Trailer;
//!
//! let trailer = Trailer::parse("X-Checksum, X-Test").expect("Trailer のパースは成功するはず (実装バグ)");
//! assert_eq!(trailer.fields().len(), 2);
//! ```

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::validate::{is_valid_token, trim_ows};

/// Trailer パースエラー
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrailerError {
    /// 空の入力
    Empty,
    /// 不正な形式
    InvalidFormat,
    /// 不正なフィールド名トークン
    InvalidFieldName,
    /// 禁止フィールドまたは予約されたフィールド名 (`*` / `Close` を含む)
    ///
    /// 禁止フィールドは RFC 9110 Section 6.5.1、予約されたフィールド名は
    /// RFC 9110 Section 18.4 (`*`) と RFC 9112 Section 9.6 (`Close`) に基づく。
    /// 判定は `is_prohibited_trailer_field` に従う。
    ProhibitedField(String),
}

impl fmt::Display for TrailerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrailerError::Empty => write!(f, "empty Trailer header"),
            TrailerError::InvalidFormat => write!(f, "invalid Trailer header format"),
            TrailerError::InvalidFieldName => write!(f, "invalid Trailer field name"),
            TrailerError::ProhibitedField(name) => {
                write!(f, "prohibited trailer field: {}", name)
            }
        }
    }
}

impl core::error::Error for TrailerError {}

/// Trailer ヘッダー
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trailer {
    fields: Vec<String>,
}

impl Trailer {
    /// Trailer ヘッダーをパース
    ///
    /// RFC 9110 Section 5.6.1.2: 空フィールド値・空要素は受理する
    /// RFC 9110 Section 6.6.2: `Trailer` ヘッダー値の送信側事前検証
    /// RFC 9110 Section 6.5.1: 禁止フィールドを含む場合はエラー
    /// RFC 9110 Section 18.4 / RFC 9112 Section 9.6: `*` / `Close` は予約されたフィールド名として
    /// `ProhibitedField` で拒否する
    /// 禁止フィールドの分類は `is_prohibited_trailer_field` に従う。この検証は送信側の
    /// `Trailer:` ヘッダー値の事前検証であり、chunked trailer-section の受信処理
    /// (RFC 9112 Section 7.1.2) とは別である。
    /// 認証系の `Authentication-Info` / `Proxy-Authentication-Info` は認証スキームが明示的に
    /// 許可する場合のみ trailer に置けるため、利用側で条件を確認すること。
    pub fn parse(input: &str) -> Result<Self, TrailerError> {
        let input = trim_ows(input);

        let mut fields = Vec::new();
        for part in input.split(',') {
            let name = trim_ows(part);
            // RFC 9110 Section 5.6.1.2: 空要素は無視する
            if name.is_empty() {
                continue;
            }
            if !is_valid_token(name) {
                return Err(TrailerError::InvalidFieldName);
            }
            let lower_name = name.to_ascii_lowercase();

            // RFC 9110 Section 6.5.1: 禁止フィールドチェック (Trailer ヘッダー値の送信側事前検証)
            if is_prohibited_trailer_field(&lower_name) {
                return Err(TrailerError::ProhibitedField(lower_name));
            }

            fields.push(lower_name);
        }

        Ok(Trailer { fields })
    }

    /// Trailer フィールド名 (小文字)
    pub fn fields(&self) -> &[String] {
        &self.fields
    }
}

impl fmt::Display for Trailer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.fields.join(", "))
    }
}

/// trailer 利用が明示的に許可されている既知の HTTP フィールド (小文字)
///
/// 認証系 2 フィールドの認証スキーム条件と各フィールドの根拠節は
/// `is_prohibited_trailer_field` の doc を参照。
const TRAILER_PERMITTED_FIELDS: &[&str] = &[
    "accept-ranges",
    "authentication-info",
    "content-digest",
    "etag",
    "proxy-authentication-info",
    "repr-digest",
];

/// 本ライブラリが既知とする HTTP フィールド (小文字)
///
/// RFC 9110 Section 18.4 などのフィールド名登録と定義に基づく。非推奨・廃止された
/// フィールド、`*`、`Close` も含む。既知フィールドの範囲と根拠節は
/// `is_prohibited_trailer_field` の doc を参照。
const KNOWN_HTTP_FIELDS: &[&str] = &[
    // RFC 9110 Section 18.4 Table 9
    "accept",
    "accept-charset",
    "accept-encoding",
    "accept-language",
    "accept-ranges",
    "allow",
    "authentication-info",
    "authorization",
    "connection",
    "content-encoding",
    "content-language",
    "content-length",
    "content-location",
    "content-range",
    "content-type",
    "date",
    "etag",
    "expect",
    "from",
    "host",
    "if-match",
    "if-modified-since",
    "if-none-match",
    "if-range",
    "if-unmodified-since",
    "last-modified",
    "location",
    "max-forwards",
    "proxy-authenticate",
    "proxy-authentication-info",
    "proxy-authorization",
    "range",
    "referer",
    "retry-after",
    "server",
    "te",
    "trailer",
    "upgrade",
    "user-agent",
    "vary",
    "via",
    "www-authenticate",
    // RFC 9110 Section 18.4 の予約されたフィールド名 (`*` は実際のフィールド名ではない)
    "*",
    // RFC 9110 Section 18.4 で obsoleted として登録されたフィールド
    "content-md5",
    // RFC 9112 Section 12.1 Table 1
    // Close は Section 9.6 で予約されたフィールド名
    "close",
    // MIME-Version の定義は Appendix B.1
    "mime-version",
    // Transfer-Encoding の定義は Section 6.1
    "transfer-encoding",
    // RFC 9111 Sections 5.1-5.5
    "age",
    "cache-control",
    "expires",
    "pragma",
    "warning",
    // RFC 6265 Sections 9.1-9.4
    "cookie",
    "set-cookie",
    "cookie2",
    "set-cookie2",
    // RFC 6266 Section 8.2
    "content-disposition",
    // RFC 9530 Section 7.1
    "content-digest",
    "repr-digest",
    "want-content-digest",
    "want-repr-digest",
    "digest",
    "want-digest",
    // RFC 10008 Section 5.2
    "accept-query",
];

/// `fields` に `name` と ASCII 大文字小文字を無視して一致するフィールドがあるか
fn contains_field_ignore_ascii_case(fields: &[&str], name: &str) -> bool {
    fields.iter().any(|field| name.eq_ignore_ascii_case(field))
}

/// RFC 9110 Section 6.5.1: trailer に置けない既知の HTTP フィールドかどうか
///
/// RFC 9110 Section 6.5.1 は、フィールド定義が trailer での利用を明示的に許可しない
/// 限り、そのフィールドを trailer に置くことを禁止している。RFC 9110 Section 16.3.2
/// も、フィールドが明示的に trailer 利用を許可されていない場合の既定は不許可としている。
/// 本関数は、本ライブラリが既知とする HTTP フィールドのうち、フィールド定義が trailer
/// 利用を明示的に許可しているものを除いて `true` を返す。
///
/// 本ライブラリが既知とするフィールドの範囲は、次の仕様のフィールド名登録または定義に
/// 含まれるフィールド名とする。
///
/// - RFC 9110 Section 18.4 (Table 9 と obsoleted の `Content-MD5`)
/// - RFC 9112 Section 12.1 Table 1 (`Transfer-Encoding` は Section 6.1、`Close` は
///   Section 9.6 の予約されたフィールド名、`MIME-Version` は Appendix B.1)
/// - RFC 9111 Sections 5.1-5.5
/// - RFC 6265 Sections 9.1-9.4
/// - RFC 6266 Section 8.2
/// - RFC 9530 Section 7.1
/// - RFC 10008 Section 5.2
///
/// `*` (RFC 9110 Section 18.4 で予約されたフィールド名) と `Close` (RFC 9112
/// Section 9.6 で予約されたフィールド名) は、使用しないフィールド名として予約されており、
/// 本関数は `true` を返す。
///
/// trailer 利用が明示的に許可されているフィールドは次のとおり。
///
/// - `ETag` (RFC 9110 Section 8.8.3)
/// - `Accept-Ranges` (RFC 9110 Section 14.3)
/// - `Authentication-Info` (RFC 9110 Section 11.6.3)
/// - `Proxy-Authentication-Info` (RFC 9110 Section 11.7.3)
/// - `Content-Digest` (RFC 9530 Section 2)
/// - `Repr-Digest` (RFC 9530 Section 3)
///
/// `Authentication-Info` / `Proxy-Authentication-Info` は認証スキームが明示的に
/// 許可する場合に限り trailer に置ける。この条件はフィールド名だけでは判定できないため、
/// 本関数は判定しない。利用側が条件を確認すること。
///
/// 既知のフィールド一覧に含まれないフィールドは、拡張フィールドとして `false` を返す。
/// 任意の拡張フィールドの定義は本ライブラリから判断できないためである。`false` は、
/// そのフィールドが trailer として利用できること、または trailer を header に安全に
/// マージできることを意味しない。header へマージする場合は、フィールド定義が trailer
/// 利用を明示的に許可し、安全なマージ方法を定めていることを利用側が確認すること
/// (RFC 9110 Section 6.5.1)。
///
/// 本関数が `false` を返しても、受信側の `BodyDecoder` は `Trailer:` ヘッダーで
/// 事前申告されていない trailer フィールドを別途拒否する。送信側の `Trailer::parse` も
/// この関数を使って `Trailer:` ヘッダー値に含まれる禁止フィールドを拒否する。
///
/// 本関数の分類は、本リリース時点の上記の RFC に基づく。将来の RFC 改訂や erratum で
/// 規則が変更される可能性がある。
pub fn is_prohibited_trailer_field(name: &str) -> bool {
    if contains_field_ignore_ascii_case(TRAILER_PERMITTED_FIELDS, name) {
        return false;
    }
    contains_field_ignore_ascii_case(KNOWN_HTTP_FIELDS, name)
}
