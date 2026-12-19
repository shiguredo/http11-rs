//! URL のパース処理
//!
//! `http://` / `https://` スキームのみをサポートする。
//! RFC 3986 の URI パーサを利用し、IPv6 リテラル、userinfo、query、
//! 空ポートなどの境界ケースを一貫して扱う。接続用ホストと Host ヘッダー値は
//! 1 回のパース結果から別々に組み立てる。

use shiguredo_http11::uri::Uri;

/// パース済みの HTTP URL
///
/// 接続に使うホストと Host ヘッダー値は表記が異なるため、両方を保持する。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    scheme: String,
    connect_host: String,
    host_header: String,
    port: u16,
    path: String,
}

impl ParsedUrl {
    /// scheme (小文字の `http` または `https`)
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// `TcpStream::connect` に渡す角括弧なしホスト
    pub fn connect_host(&self) -> &str {
        &self.connect_host
    }

    /// Host ヘッダーに渡す値
    pub fn host_header(&self) -> &str {
        &self.host_header
    }

    /// 接続ポート (URL に省略された場合は scheme のデフォルトポート)
    pub fn port(&self) -> u16 {
        self.port
    }

    /// origin-form の request-target
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// URL をパースする
///
/// scheme 省略不可。port 省略時は `https` → 443 / `http` → 80 を補う。
/// path 省略時は `/` を返す。fragment は request-target に含めない。
/// Host ヘッダー値は RFC 9112 Section 3.2 に従い、target URI の authority から
/// userinfo とその `@` を除いた表記を保持する。
pub fn parse_url(url: &str) -> Result<ParsedUrl, Box<dyn std::error::Error + Send + Sync>> {
    let uri = Uri::parse(url)?;
    let scheme = uri
        .scheme()
        .ok_or("URL must have an http:// or https:// scheme")?
        .to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("URL scheme must be http or https".into());
    }

    // URI の host は IP-literal の角括弧を保持している。
    let host = uri.host().ok_or("URL has no host")?;
    if host.is_empty() {
        return Err("URL has an empty host".into());
    }
    // RFC 3986 の IP-literal はブラケット付きで保持されるため、
    // TcpStream::connect に渡す裸のホストへ変換する。
    let connect_host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);

    // RFC 9110 Section 7.2: Host = uri-host [ ":" port ]。
    // RFC 9112 Section 3.2: Host の値は authority のうち userinfo とその `@` を
    // 除いたものと同一でなければならない。空ポートの `:` や先頭ゼロ付きポートも
    // 表記をそのまま保持する。将来 RFC が改訂される可能性がある。
    let authority = uri.authority().ok_or("URL has no authority")?;
    let host_header = if let Some(at_pos) = authority.rfind('@') {
        &authority[at_pos + 1..]
    } else {
        authority
    };

    let port = uri
        .port()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    let path = uri.origin_form();

    Ok(ParsedUrl {
        scheme,
        connect_host: connect_host.to_string(),
        host_header: host_header.to_string(),
        port,
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_url_default_port_and_path() {
        let parsed =
            parse_url("https://example.com").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(parsed.scheme(), "https");
        assert_eq!(parsed.connect_host(), "example.com");
        assert_eq!(parsed.host_header(), "example.com");
        assert_eq!(parsed.port(), 443);
        assert_eq!(parsed.path(), "/");
    }

    #[test]
    fn test_parse_url_ipv6() {
        let parsed = parse_url("http://[::1]:8080/path?query")
            .expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(parsed.scheme(), "http");
        assert_eq!(parsed.connect_host(), "::1");
        assert_eq!(parsed.host_header(), "[::1]:8080");
        assert_eq!(parsed.port(), 8080);
        assert_eq!(parsed.path(), "/path?query");
    }

    #[test]
    fn test_parse_url_query_only() {
        let parsed =
            parse_url("http://example.com?query=1").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(parsed.scheme(), "http");
        assert_eq!(parsed.connect_host(), "example.com");
        assert_eq!(parsed.host_header(), "example.com");
        assert_eq!(parsed.port(), 80);
        assert_eq!(parsed.path(), "/?query=1");
    }

    #[test]
    fn test_parse_url_empty_port() {
        let parsed =
            parse_url("http://example.com:/path").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(parsed.connect_host(), "example.com");
        assert_eq!(parsed.host_header(), "example.com:");
        assert_eq!(parsed.port(), 80);
        assert_eq!(parsed.path(), "/path");
    }

    #[test]
    fn test_parse_url_invalid() {
        assert!(parse_url("ftp://example.com/").is_err());
        assert!(parse_url("http:///path").is_err());
        assert!(parse_url("http:/path").is_err());
        assert!(parse_url("example.com").is_err());
        assert!(parse_url("http://example.com:abc/").is_err());
    }

    #[test]
    fn test_host_header_ipv6_non_default_port() {
        // IPv6 リテラルに非デフォルトポートを付ける場合は角括弧とポートを両方付与する
        let parsed =
            parse_url("http://[::1]:8080/path").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "[::1]:8080",
            "IPv6 と非デフォルトポートの Host ヘッダーが正しくない"
        );
    }

    #[test]
    fn test_host_header_ipv6_port_omitted() {
        // IPv6 リテラルでポート指定がなければポートを付与しない
        let parsed = parse_url("https://[::1]/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "[::1]",
            "IPv6 のポート省略時にポートが付与された"
        );
    }

    #[test]
    fn test_host_header_domain_non_default_port() {
        // 通常のホスト名に非デフォルトポートを付与する
        let parsed =
            parse_url("http://example.com:8080/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "example.com:8080",
            "非デフォルトポートが Host ヘッダーに反映されていない"
        );
    }

    #[test]
    fn test_host_header_domain_without_port() {
        // 通常のホスト名でポート指定がなければポートを付与しない
        let parsed =
            parse_url("http://example.com/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "example.com",
            "ポート省略時にポートが付与された"
        );
    }

    #[test]
    fn test_host_header_explicit_default_port() {
        // URL に明示されたデフォルトポートは Host ヘッダーでも省略しない
        let http_url =
            parse_url("http://example.com:80/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            http_url.host_header(),
            "example.com:80",
            "http の明示デフォルトポートが Host ヘッダーから欠落した"
        );
        let https_url =
            parse_url("https://example.com:443/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            https_url.host_header(),
            "example.com:443",
            "https の明示デフォルトポートが Host ヘッダーから欠落した"
        );
    }

    #[test]
    fn test_host_header_ipvfuture() {
        // IPvFuture の IP-literal も角括弧を保持する
        let parsed = parse_url("http://[v1.test]/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "[v1.test]",
            "IPvFuture の角括弧が Host ヘッダーから欠落した"
        );
        let parsed =
            parse_url("http://[v1.test]:8080/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "[v1.test]:8080",
            "IPvFuture の角括弧とポートが Host ヘッダーに反映されていない"
        );
    }

    #[test]
    fn test_host_header_preserves_authority_text() {
        // authority の空ポートは ":" を保持する
        let parsed =
            parse_url("http://example.com:/path").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "example.com:",
            "空ポートの ':' が失われた"
        );

        // authority の先頭ゼロ付きポートは数値化しない
        let parsed =
            parse_url("http://example.com:0080/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "example.com:0080",
            "先頭ゼロ付きポートが正規化された"
        );

        // IPv6 でも空ポートと先頭ゼロ付きポートの表記を保持する
        let parsed = parse_url("http://[::1]:/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "[::1]:",
            "IPv6 の空ポートの ':' が失われた"
        );
        let parsed =
            parse_url("http://[::1]:0080/").expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "[::1]:0080",
            "IPv6 の先頭ゼロ付きポートが正規化された"
        );

        // userinfo と区切りの "@" は Host ヘッダーから除外する
        let parsed = parse_url("http://user:pass@example.com:8080/")
            .expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(
            parsed.host_header(),
            "example.com:8080",
            "userinfo が Host ヘッダーに含まれた"
        );
    }

    #[test]
    fn test_host_header_is_valid_for_encoder() {
        // 組み立てた IPv6 とポートの Host ヘッダーがエンコーダーを通過する
        use shiguredo_http11::Request;

        let parsed =
            parse_url("http://[::1]:8080/path").expect("URL のパースは成功するはず (実装バグ)");
        let request = Request::new("GET", "/")
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header("Host", parsed.host_header())
            .expect("Host ヘッダーの設定は成功するはず (実装バグ)");
        let bytes = request
            .encode()
            .expect("リクエストのエンコードは成功するはず (実装バグ)");
        assert!(
            bytes
                .windows(b"Host: [::1]:8080\r\n".len())
                .any(|w| w == b"Host: [::1]:8080\r\n"),
            "Host ヘッダーが出力されていない: {:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
}
