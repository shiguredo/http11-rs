//! Trailer ヘッダーのユニットテスト

use shiguredo_http11::trailer::{Trailer, TrailerError, is_prohibited_trailer_field};

#[test]
fn parse_invalid() {
    assert!(Trailer::parse("bad value").is_err());
}

/// RFC 9110 Section 5.6.1.2: 空フィールド値・空要素は受理する
#[test]
fn parse_empty_elements() {
    let trailer = Trailer::parse("").expect("Trailer のパースは成功するはず (実装バグ)");
    assert!(trailer.fields().is_empty());

    let trailer = Trailer::parse(",").expect("Trailer のパースは成功するはず (実装バグ)");
    assert!(trailer.fields().is_empty());

    let trailer =
        Trailer::parse("X-Checksum,,X-Test").expect("Trailer のパースは成功するはず (実装バグ)");
    assert_eq!(trailer.fields().len(), 2);
}

#[test]
fn prohibited_field_transfer_encoding() {
    let result = Trailer::parse("Transfer-Encoding");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "transfer-encoding"
    ));
}

#[test]
fn prohibited_field_content_length() {
    let result = Trailer::parse("Content-Length");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "content-length"
    ));
}

#[test]
fn prohibited_field_host() {
    let result = Trailer::parse("Host");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "host"
    ));
}

#[test]
fn prohibited_field_trailer() {
    let result = Trailer::parse("Trailer");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "trailer"
    ));
}

#[test]
fn prohibited_field_content_encoding() {
    let result = Trailer::parse("Content-Encoding");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "content-encoding"
    ));
}

#[test]
fn prohibited_field_content_type() {
    let result = Trailer::parse("Content-Type");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "content-type"
    ));
}

#[test]
fn prohibited_field_content_range() {
    let result = Trailer::parse("Content-Range");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "content-range"
    ));
}

#[test]
fn prohibited_field_authorization() {
    // RFC 9110 Section 6.5.1 認証カテゴリ
    let result = Trailer::parse("Authorization");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "authorization"
    ));
}

#[test]
fn prohibited_field_proxy_authorization() {
    let result = Trailer::parse("Proxy-Authorization");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "proxy-authorization"
    ));
}

#[test]
fn prohibited_field_www_authenticate() {
    let result = Trailer::parse("WWW-Authenticate");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "www-authenticate"
    ));
}

#[test]
fn prohibited_field_request_modifier() {
    // RFC 9110 Section 6.5.1 リクエスト修飾子カテゴリ
    for name in [
        "If-Match",
        "If-None-Match",
        "If-Modified-Since",
        "If-Unmodified-Since",
        "If-Range",
        "Range",
        "Expect",
        "TE",
    ] {
        let result = Trailer::parse(name);
        assert!(
            matches!(result, Err(TrailerError::ProhibitedField(_))),
            "{} は禁止フィールドとして拒否されるべき",
            name
        );
    }
}

#[test]
fn prohibited_field_response_control() {
    // RFC 9110 Section 6.5.1 レスポンス制御カテゴリ
    for name in [
        "Cache-Control",
        "Vary",
        "Date",
        "Expires",
        "Age",
        "Set-Cookie",
    ] {
        let result = Trailer::parse(name);
        assert!(
            matches!(result, Err(TrailerError::ProhibitedField(_))),
            "{} は禁止フィールドとして拒否されるべき",
            name
        );
    }
}

#[test]
fn prohibited_field_connection_management() {
    // Connection / Upgrade は trailer 利用が明示的に許可されていないため拒否される
    for name in ["Connection", "Upgrade"] {
        let result = Trailer::parse(name);
        assert!(
            matches!(result, Err(TrailerError::ProhibitedField(_))),
            "{} は禁止フィールドとして拒否されるべき",
            name
        );
    }
}

// RFC 9110 Section 18.4 の既知フィールドのうち、既存のカテゴリテストで確認して
// いないフィールドも Section 6.5.1 の既定により禁止される
#[test]
fn prohibited_field_rfc9110_registry_additional() {
    for name in [
        "Accept",
        "Accept-Charset",
        "Accept-Encoding",
        "Accept-Language",
        "Allow",
        "Content-Language",
        "Content-Location",
        "From",
        "Last-Modified",
        "Location",
        "Max-Forwards",
        "Proxy-Authenticate",
        "Referer",
        "Retry-After",
        "Server",
        "User-Agent",
        "Via",
    ] {
        let result = Trailer::parse(name);
        assert!(
            matches!(result, Err(TrailerError::ProhibitedField(_))),
            "{} は trailer 利用が許可されていないため拒否されるべき (実装バグ)",
            name
        );
    }
}

// RFC 9110 Section 18.4 の obsoleted フィールド、RFC 9112、RFC 9111、RFC 6265、
// RFC 6266、RFC 9530、RFC 10008 の既知フィールドのうち、既存テストで確認して
// いないものを確認する
#[test]
fn prohibited_field_other_specs() {
    for name in [
        "Content-MD5",
        "MIME-Version",
        "Pragma",
        "Warning",
        "Cookie2",
        "Set-Cookie2",
        "Content-Disposition",
        "Want-Content-Digest",
        "Want-Repr-Digest",
        "Digest",
        "Want-Digest",
        "Accept-Query",
    ] {
        let result = Trailer::parse(name);
        assert!(
            matches!(result, Err(TrailerError::ProhibitedField(_))),
            "{} は trailer 利用が許可されていないため拒否されるべき (実装バグ)",
            name
        );
    }
}

// RFC 9110 Section 18.4 と RFC 9112 Section 9.6 で予約されたフィールド名は
// trailer フィールド名として受理しない
#[test]
fn prohibited_field_reserved_names() {
    for name in ["*", "Close"] {
        let result = Trailer::parse(name);
        assert!(
            matches!(result, Err(TrailerError::ProhibitedField(_))),
            "{} は予約されたフィールド名のため拒否されるべき (実装バグ)",
            name
        );
    }
}

#[test]
fn prohibited_field_in_list() {
    // 複数フィールドの中に禁止フィールドがある場合
    let result = Trailer::parse("X-Custom, Content-Length, X-Other");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "content-length"
    ));
}

#[test]
fn allowed_fields() {
    // 未知の拡張フィールドは従来どおり通る
    let trailer = Trailer::parse("X-Checksum, X-Custom, X-Trace-Id")
        .expect("Trailer のパースは成功するはず (実装バグ)");
    assert_eq!(trailer.fields().len(), 3);
}

// RFC 9110 Section 8.8.3 / 14.3 / 11.6.3 / 11.7.3 と RFC 9530 Section 2 / 3 で
// trailer 利用が明示的に許可されている標準フィールドは通る。認証系 2 フィールドは
// 認証スキームが明示的に許可する場合のみ trailer に置けるが、このテストは
// フィールド名の判定だけを確認する。
#[test]
fn allowed_standard_fields() {
    let trailer = Trailer::parse(
        "ETag, Accept-Ranges, Authentication-Info, Proxy-Authentication-Info, \
         Content-Digest, Repr-Digest",
    )
    .expect("Trailer のパースは成功するはず (実装バグ)");
    assert_eq!(
        trailer.to_string(),
        "etag, accept-ranges, authentication-info, proxy-authentication-info, \
         content-digest, repr-digest"
    );
}

// RFC 6265 の Cookie は trailer 利用が許可されていないため拒否される
#[test]
fn prohibited_field_cookie() {
    let result = Trailer::parse("Cookie");
    assert!(matches!(
        result,
        Err(TrailerError::ProhibitedField(ref name)) if name == "cookie"
    ));
}

// trailer 利用が明示的に許可されている標準フィールドは関数でも禁止されない。
// 認証系 2 フィールドの認証スキーム条件はこの関数では判定しない。
#[test]
fn is_prohibited_trailer_field_permitted_standard_fields() {
    for name in [
        "ETag",
        "Accept-Ranges",
        "Authentication-Info",
        "Proxy-Authentication-Info",
        "Content-Digest",
        "Repr-Digest",
    ] {
        assert!(
            !is_prohibited_trailer_field(name),
            "{} は trailer 利用が明示的に許可されているはず (実装バグ)",
            name
        );
    }
}

#[test]
fn is_prohibited_trailer_field_function() {
    assert!(is_prohibited_trailer_field("Transfer-Encoding"));
    assert!(is_prohibited_trailer_field("transfer-encoding"));
    assert!(is_prohibited_trailer_field("CONTENT-LENGTH"));
    // 既知フィールドの拒否と、大文字小文字を無視した判定の確認
    assert!(is_prohibited_trailer_field("Expires"));
    assert!(is_prohibited_trailer_field("Authorization"));
    assert!(is_prohibited_trailer_field("Cache-Control"));
    assert!(is_prohibited_trailer_field("Range"));
    assert!(is_prohibited_trailer_field("Connection"));
    assert!(is_prohibited_trailer_field("COOKIE"));
    assert!(is_prohibited_trailer_field("proxy-authenticate"));
    assert!(is_prohibited_trailer_field("content-md5"));
    // trailer 利用が明示的に許可されている標準フィールドは禁止しない
    assert!(!is_prohibited_trailer_field("eTaG"));
    assert!(!is_prohibited_trailer_field("ACCEPT-RANGES"));
    // 拡張ヘッダーは引き続き許可
    assert!(!is_prohibited_trailer_field("X-Custom"));
    assert!(!is_prohibited_trailer_field("X-Checksum"));
}
