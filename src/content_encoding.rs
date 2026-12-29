//! Content-Encoding ヘッダーパース (RFC 9110 Section 8.4)
//!
//! ## 概要
//!
//! RFC 9110 に基づいた Content-Encoding ヘッダーのパースを提供します。
//!
//! ## 使い方
//!
//! ```rust
//! use shiguredo_http11::content_encoding::ContentEncoding;
//!
//! let ce = ContentEncoding::parse("gzip, deflate").expect("Content-Encoding のパースは成功するはず (実装バグ)");
//! assert!(ce.has_gzip());
//! assert!(ce.has_deflate());
//! ```

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::validate::{is_valid_token, trim_ows};

/// Content-Encoding のパースおよびコーディング トークン構築エラー
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentEncodingError {
    /// 空の入力
    ///
    /// 現在の `ContentEncoding::parse` は空の値を空リストとして受理するため、
    /// 現在の実装ではこの variant を返す経路はない。公開 API の互換性のため残している。
    Empty,
    /// 不正な形式
    ///
    /// 空のリスト要素は `ContentEncoding::parse` が無視するため、
    /// 現在の実装ではこの variant を返す経路はない。公開 API の互換性のため残している。
    InvalidFormat,
    /// 不正なコーディング トークン
    ///
    /// `ContentEncoding::parse` と `ContentCodingToken::new` が、RFC 9110
    /// Section 5.6.2 の `token = 1*tchar` を満たさない値に対して返す。
    InvalidEncoding,
}

impl fmt::Display for ContentEncodingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContentEncodingError::Empty => write!(f, "empty Content-Encoding"),
            ContentEncodingError::InvalidFormat => {
                write!(f, "invalid Content-Encoding format")
            }
            ContentEncodingError::InvalidEncoding => {
                write!(f, "invalid Content-Encoding token")
            }
        }
    }
}

impl core::error::Error for ContentEncodingError {}

/// 検証済みのコンテント コーディング トークン
///
/// RFC 9110 Section 8.4.1 の `content-coding = token` と RFC 9110 Section 5.6.2 の
/// `token = 1*tchar` を満たすトークンだけを保持する。空文字列や tchar 以外の文字を
/// 含む値は構築できない。構築時に ASCII 小文字化する。
/// トークンの検証と小文字化だけを行い、既知のコーディングかどうかは判定しない。
/// `gzip` / `deflate` / `compress` / `identity` は `ContentCoding` の既知 variant を使う。
///
/// 本実装は本リリース時点の RFC 9110 Section 8.4.1 と Section 5.6.2 に基づく。
/// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentCodingToken(String);

impl ContentCodingToken {
    /// トークンを検証して作成
    ///
    /// RFC 9110 Section 5.6.2 の `token = 1*tchar` を満たさない場合は
    /// `ContentEncodingError::InvalidEncoding` を返す。
    /// 入力は ASCII 小文字に正規化して保持する。
    pub fn new(value: &str) -> Result<Self, ContentEncodingError> {
        if !is_valid_token(value) {
            return Err(ContentEncodingError::InvalidEncoding);
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    /// ASCII 小文字化済みのトークン文字列を返す
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentCodingToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// コンテント コーディング (Content Coding)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentCoding {
    /// gzip コーディング (RFC 9110 Section 8.4.1.3)
    Gzip,
    /// deflate コーディング (zlib 形式、RFC 9110 Section 8.4.1.2)
    Deflate,
    /// compress コーディング (LZW、RFC 9110 Section 8.4.1.1)
    Compress,
    /// 無変換 (Content-Encoding がない場合と同じ)
    Identity,
    /// 未知のコーディング名
    ///
    /// 検証済みの `ContentCodingToken` だけを保持する。公開バリアントからの直接構築でも
    /// トークン検証を迂回できない。
    /// `ContentCodingToken::new("gzip")` のような既知のコーディング名を `Other` に
    /// 入れることは型では禁止されず、`has_gzip()` は true にならない。
    /// 既知のコーディングには `Gzip` / `Deflate` / `Compress` / `Identity` を使う。
    Other(ContentCodingToken),
}

impl ContentCoding {
    /// 正規化したトークン値
    pub fn as_str(&self) -> &str {
        match self {
            ContentCoding::Gzip => "gzip",
            ContentCoding::Deflate => "deflate",
            ContentCoding::Compress => "compress",
            ContentCoding::Identity => "identity",
            ContentCoding::Other(value) => value.as_str(),
        }
    }
}

/// Content-Encoding ヘッダー
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentEncoding {
    encodings: Vec<ContentCoding>,
}

impl ContentEncoding {
    /// Content-Encoding ヘッダーをパース
    ///
    /// RFC 9110 Section 5.6.1.2: 受信者は空のリスト要素を無視しなければならない (MUST)。
    /// 空の値は空リストとして受理する。
    pub fn parse(input: &str) -> Result<Self, ContentEncodingError> {
        let input = trim_ows(input);

        let mut encodings = Vec::new();
        if !input.is_empty() {
            for part in input.split(',') {
                let part = trim_ows(part);
                if part.is_empty() {
                    continue;
                }
                let coding = parse_coding(part)?;
                encodings.push(coding);
            }
        }

        Ok(ContentEncoding { encodings })
    }

    /// エンコーディング一覧
    pub fn encodings(&self) -> &[ContentCoding] {
        &self.encodings
    }

    /// gzip を含むかどうか
    pub fn has_gzip(&self) -> bool {
        self.encodings
            .iter()
            .any(|coding| matches!(coding, ContentCoding::Gzip))
    }

    /// deflate を含むかどうか
    pub fn has_deflate(&self) -> bool {
        self.encodings
            .iter()
            .any(|coding| matches!(coding, ContentCoding::Deflate))
    }

    /// compress を含むかどうか
    pub fn has_compress(&self) -> bool {
        self.encodings
            .iter()
            .any(|coding| matches!(coding, ContentCoding::Compress))
    }

    /// identity を含むかどうか
    pub fn has_identity(&self) -> bool {
        self.encodings
            .iter()
            .any(|coding| matches!(coding, ContentCoding::Identity))
    }
}

impl fmt::Display for ContentEncoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let values: Vec<&str> = self.encodings.iter().map(ContentCoding::as_str).collect();
        write!(f, "{}", values.join(", "))
    }
}

fn parse_coding(token: &str) -> Result<ContentCoding, ContentEncodingError> {
    let token = ContentCodingToken::new(token)?;
    let coding = match token.as_str() {
        "gzip" => ContentCoding::Gzip,
        "deflate" => ContentCoding::Deflate,
        "compress" => ContentCoding::Compress,
        "identity" => ContentCoding::Identity,
        _ => ContentCoding::Other(token),
    };

    Ok(coding)
}
