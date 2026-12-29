//! request-target の形式 (RFC 9112 Section 3.2)
//!
//! encoder と decoder で共有される概念。

use crate::host::{Host, HostError};

/// RFC 9112 Section 3.2 request-target の形式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestTargetForm {
    /// origin-form: absolute-path [ "?" query ]
    /// 例: /path/to/resource?query=value
    Origin,
    /// absolute-form: absolute-URI
    /// 例: <http://example.com/path>
    Absolute,
    /// authority-form: uri-host ":" port (CONNECT のみ)
    /// 例: example.com:443
    Authority,
    /// asterisk-form: "*" (OPTIONS のみ)
    Asterisk,
}

/// スキームを検出する (RFC 3986 Section 3.1)
///
/// scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )
/// absolute-URI = scheme ":" hier-part [ "?" query ]
///
/// target の先頭が有効なスキーム + ":" であればスキームの長さを返す。
/// "://" を含む URI だけでなく、":" の後に "//" がない absolute-URI にも対応する。
///
/// encoder / decoder 両方から共有される共通ロジック。
pub(crate) fn detect_scheme(target: &str) -> Option<usize> {
    let bytes = target.as_bytes();

    // 最初の文字が ALPHA でなければスキームではない
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }

    // ":" を探す
    let colon_pos = bytes.iter().position(|&b| b == b':')?;

    // スキーム部分が空でないこと (最低 1 文字)
    if colon_pos == 0 {
        return None;
    }

    // スキーム文字の検証
    for &b in &bytes[1..colon_pos] {
        if !b.is_ascii_alphanumeric() && b != b'+' && b != b'-' && b != b'.' {
            return None;
        }
    }

    // 意図的な RFC 非準拠: path-empty (scheme ":" のみ) を拒否する。
    // RFC 3986 の ABNF では path-empty は合法だが、HTTP request-target として
    // path-empty が単独で出現する実用的なケースはないため、不正な入力として扱う。
    if colon_pos + 1 >= bytes.len() {
        return None;
    }

    Some(colon_pos)
}

/// CONNECT の authority-form を厳密に検証する
///
/// RFC 9112 Section 3.2.3: authority-form = uri-host ":" port
/// RFC 9110 Section 9.3.6: サーバーは空または不正なポート番号を宛先とする CONNECT を
/// 拒否しなければならない (MUST)。クライアントは URI が port を省略していても CONNECT では
/// port を必ず送らなければならない (MUST)。
///
/// target 全体を [`Host::parse`] に渡し、ポートが指定されていることを要求する。
/// host 部分に余分なコロンを含む `example.com:443:80`、port 内にコロンを含む
/// `[::1]:443:80`、userinfo を含む `user@host:443`、空 port の `example.com:` を拒否する。
/// 形式判定は呼び出し側の責務であり、この関数は authority-form 候補の厳密検証だけを行う。
/// 呼び出し側で request-target の文字検証を済ませた target を渡すこと。[`Host::parse`] は
/// 前後の OWS を除去し、pct-encoded の `%00` を reg-name として受理するため、この関数だけでは
/// request-target 全体の文字検証は行わない。
/// 戻り値は [`HostError`] であり、呼び出し側で decoder / encoder のエラー型に変換する。
///
/// 本実装は本リリース時点の RFC 9112 Section 3.2.3 と RFC 9110 Section 9.3.6 に基づく。
/// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
pub(crate) fn validate_connect_authority_form(target: &str) -> Result<(), HostError> {
    debug_assert!(
        crate::validate::is_valid_request_target(target),
        "target must be a valid request-target"
    );
    let host = Host::parse(target)?;
    // authority-form は port が必須 (RFC 9112 Section 3.2.3)。呼び出し側の形式判定でも
    // 空 port は拒否されるが、厳密検証の契約としてここでも必須にする。
    if host.port().is_none() {
        return Err(HostError::InvalidPort);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_connect_authority_form;
    use crate::host::HostError;

    /// 形式判定側でも空 port は拒否されるが、厳密検証の port 必須契約を直接検証する
    #[test]
    fn test_validate_connect_authority_form_rejects_missing_port() {
        assert_eq!(
            validate_connect_authority_form("example.com:"),
            Err(HostError::InvalidPort)
        );
    }
}
