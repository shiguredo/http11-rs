//! RFC 9110 / RFC 9112 / RFC 7826 / RFC 3986 のプロトコル要素検証（デコード・エンコード双方で使用）
//! と、エラーメッセージへ埋め込む未信頼値の表示用エスケープ

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// トークン文字か確認 (RFC 9110 Section 5.6.2)
///
/// token = 1*tchar
/// tchar = "!" / "#" / "$" / "%" / "&" / "'" / "*" / "+" / "-" / "." /
///         DIGIT / ALPHA / "^" / "_" / "`" / "|" / "~"
pub(crate) const fn is_token_char(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' |
        b'0'..=b'9' | b'A'..=b'Z' | b'^' | b'_' | b'`' | b'a'..=b'z' | b'|' | b'~'
    )
}

/// ヘッダー名が有効か確認
pub(crate) fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(is_token_char)
}

/// token が有効か確認 (RFC 9110 Section 5.6.2)
///
/// token = 1*tchar
///
/// `is_valid_header_name` と同じロジックだが、Transfer-Encoding の coding 名など
/// ヘッダー名以外の token 検証に使用する。意味的に区別するため別関数として提供する。
pub(crate) fn is_valid_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_token_char)
}

/// ASCII 16 進 1 文字を数値に変換 (RFC 3986 Section 2.1 の HEXDIG)
///
/// 本実装は本リリース時点の RFC 3986 に基づく。将来の RFC 改訂や erratum で
/// HEXDIG が変更される可能性がある。
pub(crate) fn from_hex_char(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'A'..=b'F' => Some(c - b'A' + 10),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

/// ヘッダー値に許可される文字か確認 (RFC 9110 Section 5.5)
///
/// field-value = *field-content
/// field-vchar = VCHAR / obs-text
/// VCHAR = %x21-7E (可視文字)
/// obs-text = %x80-FF
///
/// SP (0x20) と HTAB (0x09) も許可される (field-content の一部)
///
/// # RFC 非準拠
///
/// 現在の実装ではヘッダー値を UTF-8 として解釈しており、obs-text (0x80-0xFF) を
/// バイト列として扱っていない。RFC 9110 Section 5.5 では obs-text は任意のバイト列
/// として定義されているが、本実装では UTF-8 として解釈するため、不正な UTF-8
/// シーケンスを含むヘッダー値は拒否される。現時点ではこの制限を維持する。
pub(crate) fn is_valid_field_vchar(b: u8) -> bool {
    matches!(b, 0x09 | 0x20..=0x7E | 0x80..=0xFF)
}

/// ヘッダー値が有効か確認 (RFC 9110 Section 5.5)
///
/// 制御文字 (0x00-0x08, 0x0A-0x1F, 0x7F) を含む場合は無効
///
/// # RFC 非準拠
///
/// 現在の実装ではヘッダー値を UTF-8 として解釈しており、obs-text (0x80-0xFF) を
/// バイト列として扱っていない。RFC 9110 Section 5.5 では obs-text は任意のバイト列
/// として定義されているが、本実装では UTF-8 として解釈するため、不正な UTF-8
/// シーケンスを含むヘッダー値は拒否される。現時点ではこの制限を維持する。
pub(crate) fn is_valid_field_value(value: &str) -> bool {
    value.bytes().all(is_valid_field_vchar)
}

/// HTTP-version が有効か確認 (RFC 9112 Section 2.3)
///
///   HTTP-version = HTTP-name "/" DIGIT "." DIGIT
///   HTTP-name    = %s"HTTP"
///
/// RFC 9112 Section 2.3 は HTTP-version を case-sensitive と定める。
/// major / minor はそれぞれ 1 桁の ASCII 数字に限り、余分な文字を許容しない。
///
/// 本実装は本リリース時点の RFC 9112 Section 2.3 に基づく。将来の RFC 改訂や
/// erratum で HTTP-version の構文が変更される可能性がある。
fn is_valid_http_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    bytes.len() == 8
        && &bytes[..5] == b"HTTP/"
        && bytes[5].is_ascii_digit()
        && bytes[6] == b'.'
        && bytes[7].is_ascii_digit()
}

/// HTTP 以外のプロトコルバージョンが有効か確認
///
/// RTSP (RFC 7826 Section 20.2.2):
///   RTSP-Version = "RTSP/" 1*DIGIT "." 1*DIGIT
///
/// 本ライブラリは RTSP と独自プロトコル (FOO/1.1 等) の version 文字列も受理する。
/// 既存の受理範囲を維持するため、HTTP 以外は token "/" DIGIT+ "." DIGIT+ 形式で
/// 検証する。token = 1*tchar (RFC 9110 Section 5.6.2)
///
/// 本実装は本リリース時点の RFC 7826 Section 20.2.2 および既存の独自プロトコル
/// 受理方針に基づく。将来の RFC 改訂や方針変更で受理範囲が変更される可能性がある。
fn is_valid_other_protocol_version(version: &str) -> bool {
    let bytes = version.as_bytes();

    // "/" を探す
    let slash_pos = match bytes.iter().position(|&b| b == b'/') {
        Some(pos) => pos,
        None => return false,
    };

    // token 部分: 1 文字以上の tchar
    if slash_pos == 0 {
        return false;
    }
    if !bytes[..slash_pos].iter().all(|&b| is_token_char(b)) {
        return false;
    }

    // "/" の後: DIGIT+ "." DIGIT+
    let after_slash = &bytes[slash_pos + 1..];

    // "." を探す
    let dot_pos = match after_slash.iter().position(|&b| b == b'.') {
        Some(pos) => pos,
        None => return false,
    };

    // "." の前: 1 文字以上の DIGIT
    if dot_pos == 0 {
        return false;
    }
    if !after_slash[..dot_pos].iter().all(|b| b.is_ascii_digit()) {
        return false;
    }

    // "." の後: 1 文字以上の DIGIT
    let after_dot = &after_slash[dot_pos + 1..];
    if after_dot.is_empty() {
        return false;
    }
    after_dot.iter().all(|b| b.is_ascii_digit())
}

/// プロトコルバージョンが有効か確認
///
/// `/` より前のプロトコル名が ASCII case-insensitive で `HTTP` と一致する場合は
/// HTTP 専用の `is_valid_http_version` を使う。HTTP-name は case-sensitive な
/// `%s"HTTP"` のみを受理するため `http/1.1` を拒否し、major / minor が各 1 桁で
/// あることの検査で `HTTP/1.10` を拒否する。
/// HTTP 以外のプロトコル名 (RTSP 等) は `is_valid_other_protocol_version` で
/// 既存の受理範囲を維持する。
///
/// 本実装は本リリース時点の RFC 9112 Section 2.3、RFC 7826 Section 20.2.2、
/// および既存の独自プロトコル受理方針に基づく。将来の RFC 改訂や方針変更で
/// 受理範囲が変更される可能性がある。
pub(crate) fn is_valid_protocol_version(version: &str) -> bool {
    if let Some((protocol_name, _)) = version.split_once('/')
        && protocol_name.eq_ignore_ascii_case("http")
    {
        return is_valid_http_version(version);
    }
    is_valid_other_protocol_version(version)
}

/// Host ヘッダーが必須な HTTP-version か判定する
///
/// RFC 9112 Section 3.2 は HTTP/1.1 リクエストに Host ヘッダーを要求する。
/// RFC 9110 Section 6.2 は、実装済みの major version で受信者が準拠している
/// 最高 minor version より高い minor version のメッセージを、その最高 minor
/// version として扱うことを SHOULD とするが、本実装は HTTP/1.1 完全一致のみを
/// Host 必須とする。HTTP/1.2 は未定義であり、デコーダーの Transfer-Encoding と
/// keep-alive の判定も HTTP/1.1 完全一致を維持しているため、HTTP/1.2〜HTTP/1.9 を
/// HTTP/1.1 として扱わない。HTTP/1.2 が将来定義された場合は Host /
/// Transfer-Encoding / keep-alive の扱いを揃えて別途決定する
/// (将来変更される可能性がある)。
///
/// エンコーダーとデコーダーで判定を食い違わせないため、両方から本関数を使う。
pub(crate) fn requires_host_header(version: &str) -> bool {
    version == "HTTP/1.1"
}

/// ステータスコードが有効か確認 (RFC 9110 Section 15)
///
/// ステータスコードは 3 桁の数字で、100-599 の範囲
pub(crate) fn is_valid_status_code(code: u16) -> bool {
    (100..=599).contains(&code)
}

/// reason-phrase が有効か確認 (RFC 9112 Section 4)
///
/// reason-phrase = 1*( HTAB / SP / VCHAR / obs-text )
/// VCHAR = %x21-7E
/// obs-text = %x80-FF
///
/// 空文字列は RFC 9112 Section 4 の status-line ABNF で reason-phrase が
/// absent (未指定) の場合に発生するが、本関数は「reason-phrase が指定された場合」
/// の文字集合検証を意図している。空文字列の扱いは呼び出し側の責務とする。
///
/// # RFC 非準拠
///
/// 現在の実装では reason-phrase を UTF-8 として解釈しており、obs-text (0x80-0xFF) を
/// バイト列として扱っていない。RFC 9112 Section 4 では obs-text は任意のバイト列
/// として定義されているが、本実装では UTF-8 として解釈するため、不正な UTF-8
/// シーケンスを含む reason-phrase は拒否される。現時点ではこの制限を維持する。
pub(crate) fn is_valid_reason_phrase(phrase: &str) -> bool {
    !phrase.is_empty()
        && phrase
            .bytes()
            .all(|b| matches!(b, 0x09 | 0x20..=0x7E | 0x80..=0xFF))
}

/// RFC 3986 で除外されている文字および request-target で許可されない文字
///
/// RFC 9112 Section 3.2: request-target は origin-form / absolute-form / authority-form / asterisk-form のいずれか
/// RFC 3986: absolute-URI にはフラグメントが含まれない (absolute-URI = scheme ":" hier-part [ "?" query ])
/// したがって request-target では "#" (フラグメント区切り) は許可されない
pub(crate) const RFC3986_EXCLUDED: &[u8] = b"\"#<>\\^`{|}";

/// リクエストターゲット (URI) が有効か確認（受信側用）
///
/// RFC 9112 Section 3.2: request-target には制御文字を含めない
/// RFC 3986 Section 2: URI で許可されない文字を拒否
///
/// 本関数は受信側の寛容な検証として実装している。
/// obs-text (0x80-0xFF) は構文上含まれないが、歴史的互換性のため許容する。
/// 受信側は 0x80-0xFF を勝手に UTF-8/Latin-1 と断定してはならない。
/// 送信側で obs-text を拒否する必要がある場合は呼び出し側で別途チェックすること。
///
/// 拒否する文字:
/// - 制御文字 (0x00-0x20, 0x7F)
/// - RFC 3986 で除外されている文字: " < > \ ^ ` { | }
/// - 不正なパーセントエンコーディング (% の後に 2 桁の 16 進数がない)
/// - パーセントエンコーディングされた NUL バイト (%00)
pub(crate) fn is_valid_request_target(target: &str) -> bool {
    if target.is_empty() {
        return false;
    }

    let bytes = target.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];

        // 制御文字の拒否 (0x00-0x20, 0x7F)
        if b <= 0x20 || b == 0x7F {
            return false;
        }

        // RFC 3986 除外文字の拒否
        if RFC3986_EXCLUDED.contains(&b) {
            return false;
        }

        // パーセントエンコーディングの検証
        if b == b'%' {
            if i + 2 >= bytes.len() {
                return false; // 不完全
            }
            let high = bytes[i + 1];
            let low = bytes[i + 2];

            if !high.is_ascii_hexdigit() || !low.is_ascii_hexdigit() {
                return false; // 不正な 16 進数
            }

            // %00 (NUL) の拒否
            if high == b'0' && low == b'0' {
                return false;
            }

            i += 3;
            continue;
        }

        i += 1;
    }

    true
}

/// pchar または "/" か確認 (RFC 3986)
pub(crate) fn is_pchar_or_slash(b: u8) -> bool {
    is_pchar_byte(b) || b == b'/'
}

/// pchar か確認 (RFC 3986 Section 3.3)
/// pchar = unreserved / pct-encoded / sub-delims / ":" / "@"
pub(crate) fn is_pchar_byte(b: u8) -> bool {
    is_unreserved_byte(b) || is_sub_delim_byte(b) || b == b':' || b == b'@'
}

/// query で許可される文字か確認 (RFC 3986 Section 3.4)
/// query = *( pchar / "/" / "?" )
pub(crate) fn is_query_char(b: u8) -> bool {
    is_pchar_byte(b) || b == b'/' || b == b'?'
}

/// unreserved か確認 (RFC 3986 Section 2.3)
pub(crate) fn is_unreserved_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_' || b == b'~'
}

/// sub-delims か確認 (RFC 3986 Section 2.2)
pub(crate) fn is_sub_delim_byte(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
    )
}

/// qdtext char か確認 (RFC 9110 Section 5.6.4)
///
/// ABNF (bytes): qdtext = HTAB / SP / %x21 / %x23-5B / %x5D-7E / obs-text
///                obs-text = %x80-FF (RFC 9110 Section 5.5)
///
/// 本実装は valid UTF-8 `&str` を char 単位で走査するため、
/// ABNF のオクテット表現を Unicode scalar に拡張解釈し、obs-text の
/// オクテット範囲 (`U+0080..=U+00FF`) を超える Unicode scalar
/// (`U+0100..=U+10FFFF`、surrogate `U+D800..=U+DFFF` は char 型で構築不能)
/// も opaque char としてそのまま受理する。RFC 9110 Section 5.5 の
/// 「recipient SHOULD treat ... obs-text ... as opaque data」を
/// char 単位に拡張解釈したもの。
///
/// DQUOTE (`"`) と backslash (`\`) は除く。
/// CR / LF / NUL / 他の CTL (`U+0001..=U+001F` のうち HTAB 以外、`U+007F`) は不許可。
pub(crate) fn is_qdtext_char(c: char) -> bool {
    matches!(c, '\t' | ' ' | '!' | '#'..='[' | ']'..='~') || c as u32 >= 0x80
}

/// quoted-pair の右辺 char か確認 (RFC 9110 Section 5.6.4)
///
/// ABNF (bytes): quoted-pair = "\" ( HTAB / SP / VCHAR / obs-text )
///                VCHAR = %x21-7E, obs-text = %x80-FF (RFC 9110 Section 5.5)
///
/// `is_qdtext_char` と同じく Unicode scalar 単位に拡張解釈する。
/// NUL (`U+0000`) / CR (`U+000D`) / LF (`U+000A`) / 他の CTL は不許可。
/// 受信側でも CR / LF を含む quoted-pair を素通りさせると、上位アプリでの再エンコード経路で
/// response splitting / log injection に至る経路を生むため厳格に reject する。
pub(crate) fn is_quoted_pair_char(c: char) -> bool {
    matches!(c, '\t' | ' '..='~') || c as u32 >= 0x80
}

/// quoted-string パースのエラー種別 (RFC 9110 Section 5.6.4)
///
/// `parse_quoted_string` から返り、各ヘッダーモジュールが自身のエラー型に
/// マッピングする。文字種違反と構造違反を区別することで、`Content-Type` の
/// `UnterminatedQuote` のような既存の細粒度エラーを保てる。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuotedStringError {
    /// qdtext 経路で `is_qdtext_char` が false を返した
    InvalidQdtext,
    /// quoted-pair 経路で `is_quoted_pair_char` が false を返した
    InvalidQuotedPair,
    /// 閉じ DQUOTE が見つからずに入力を使い切った
    /// (バックスラッシュエスケープ未完了で入力が尽きた場合も含む)
    Unterminated,
}

/// 引用符付き文字列をパース (RFC 9110 Section 5.6.4)
///
/// ABNF (RFC 9110 Section 5.6.4):
/// ```text
/// quoted-string = DQUOTE *( qdtext / quoted-pair ) DQUOTE
/// qdtext        = HTAB / SP / %x21 / %x23-5B / %x5D-7E / obs-text
/// quoted-pair   = "\" ( HTAB / SP / VCHAR / obs-text )
/// ```
///
/// 入力は開く DQUOTE を消費した残り。閉じ DQUOTE までを `qdtext / quoted-pair`
/// として走査し、検証済み中身と閉じ DQUOTE 以降の残り `&str` を返す。
///
/// CR / LF / NUL は RFC 9110 Section 5.5 で MUST either reject the message or replace with SP。
/// 本実装 (parse_quoted_string) は reject を選択する。
/// 他の CTL (%x01-08, %x0B-0C, %x0E-1F, %x7F DEL) は同節で MAY retain (safe context 限定)
/// だが、本ヘルパーを使うヘッダ群は HTTP インターミディアリが解釈・書換する
/// 標準ヘッダ (Accept / Content-Type / Expect 等) であり safe context に該当しないため
/// 保守的に reject する。素通りさせると上位アプリの再エンコード経路で
/// response splitting (CWE-113) / log injection に至る経路を生む。
///
/// obs-text (RFC 上は %x80-FF) は `is_qdtext_char` / `is_quoted_pair_char` の
/// Unicode scalar 拡張解釈 (`U+0080..=U+10FFFF`、surrogate 除く) で受理する。
///
/// 本関数は RFC 9110 (本リリース時点) の規定に基づく。将来の改訂や erratum で
/// ABNF が変更される可能性がある。
pub(crate) fn parse_quoted_string(input: &str) -> Result<(String, &str), QuotedStringError> {
    let mut result = String::new();
    let mut escaped = false;

    for (i, c) in input.char_indices() {
        if escaped {
            if !is_quoted_pair_char(c) {
                return Err(QuotedStringError::InvalidQuotedPair);
            }
            result.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return Ok((result, &input[i + 1..]));
        } else {
            if !is_qdtext_char(c) {
                return Err(QuotedStringError::InvalidQdtext);
            }
            result.push(c);
        }
    }

    Err(QuotedStringError::Unterminated)
}

/// quoted-string の値文字列をエスケープ (送信側、RFC 9110 Section 5.6.4)
///
/// ABNF (RFC 9110 Section 5.6.4):
/// ```text
/// quoted-string = DQUOTE *( qdtext / quoted-pair ) DQUOTE
/// qdtext        = HTAB / SP / %x21 / %x23-5B / %x5D-7E / obs-text
/// quoted-pair   = "\" ( HTAB / SP / VCHAR / obs-text )
/// ```
///
/// quoted-pair が必要な `"` と `\` のみエスケープし、それ以外はそのまま出力する。
///
/// CR / LF / NUL (RFC 9110 Section 5.5) および
/// 他の CTL (%x01-08, %x0B-0C, %x0E-1F, %x7F DEL) は SP に置換する。
/// RFC 9110 Section 5.5 は CR / LF / NUL に対し "MUST either reject the message
/// or replace each of those characters with SP" と規定しており、SP 置換は RFC 準拠。
/// 他の CTL については "recipients MAY retain such characters ... within a safe
/// context" (RFC 9110 Section 5.5) とされ、本関数の出力先 (WWW-Authenticate /
/// Accept / Content-Type / Expect 等の HTTP 標準ヘッダ) は safe context に該当しない
/// ため retain せず SP 置換する。
///
/// 本関数は RFC 9110 (本リリース時点) の規定に基づく。将来の改訂や erratum で
/// ABNF が変更される可能性がある。
pub(crate) fn escape_quotes(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    for c in s.chars() {
        if !is_quoted_pair_char(c) {
            result.push(' '); // CTL を SP に置換 (RFC 9110 Section 5.5)
            continue;
        }
        if c == '"' || c == '\\' {
            result.push('\\');
        }
        result.push(c);
    }
    result
}

/// エラーメッセージに埋め込む未信頼の入力をログ向けにエスケープする
///
/// デコーダーの `Error::Display` は tracing の `error = %e` などでログへ直接
/// 出力される。未信頼の入力断片をそのまま埋め込むと、改行によるログ偽造
/// (CWE-117) や ESC による端末制御シーケンスの注入 (CWE-150) を許すため、
/// 制御文字を可視表現に変換してから埋め込む。
///
/// `char::escape_debug` を文字単位で使い、C0 / C1 制御文字、DEL、行区切り
/// (`U+2028` / `U+2029`)、結合文字や variation selector など
/// `char::escape_debug` が印字可能と判定しない Unicode を Rust のエスケープ表記
/// (`\u{1b}`、`\0`、`\r`、`\n` など) に変換する。印字可能な ASCII のうち
/// 引用符 (`"` / `'`) とバックスラッシュも `\"` / `\'` / `\\` にエスケープする。
/// それ以外の印字可能な ASCII と、日本語 (NFC) などの `char::escape_debug` が
/// 印字可能と判定する Unicode はそのまま残す。前後に引用符は付けない。
///
/// `str::escape_debug` は基底文字に続く結合文字を印字可能として保持するため、
/// 結合文字を確実にエスケープするには文字単位で `char::escape_debug` を適用する。
///
/// 既存の `escape_quotes` は HTAB を除く CTL を SP に置換し C1 を素通しするため、
/// ログに制御文字を残さないという本関数の目的には使えない。
pub(crate) fn escape_for_display(input: &str) -> String {
    input.chars().flat_map(char::escape_debug).collect()
}

/// OWS (Optional Whitespace) を前後から除去 (RFC 9110 Section 5.6.3)
///
/// OWS = *( SP / HTAB )
///
/// Rust の `str::trim()` は `char::is_whitespace` に基づき U+00A0 (NBSP) や
/// U+2000-200A 等の Unicode 空白も除去する。`is_valid_field_value` は obs-text
/// (0x80-0xFF) を許容するためヘッダー値にこれらのバイトが含まれ得るが、
/// OWS として扱ってよいのは SP / HTAB のみ。本関数を使うことで encoder と
/// decoder の Content-Length 等の解釈を一致させ HTTP Request Smuggling
/// (CWE-444) 経路を塞ぐ。
pub(crate) fn trim_ows(s: &str) -> &str {
    let bytes = s.as_bytes();
    let start = bytes
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t')
        .map(|p| p + 1)
        .unwrap_or(start);
    // start..end は全て ASCII 文字 (SP/HTAB) の境界なので UTF-8 として安全
    &s[start..end]
}

/// OWS (Optional Whitespace) を先頭のみ除去 (RFC 9110 Section 5.6.3)
///
/// OWS = *( SP / HTAB )
///
/// `str::trim_start()` は Unicode 空白を除去するため、RFC 準拠の SP / HTAB のみ
/// を除去する本関数を使用する。
pub(crate) fn trim_ows_start(s: &str) -> &str {
    let bytes = s.as_bytes();
    let start = bytes
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .unwrap_or(bytes.len());
    &s[start..]
}

/// クォートを考慮したカンマ区切り分割
///
/// delimiter (通常は `,`) で文字列を分割するが、引用符 (`"`) 内の
/// delimiter は区切り文字として扱わない。escaped quote (`\"`) も
/// 正しく処理する。
pub(crate) fn split_with_quotes(input: &str, delimiter: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quote = false;
    let mut escaped = false;

    for (i, c) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' && in_quote {
            escaped = true;
            continue;
        }
        if c == '"' {
            in_quote = !in_quote;
            continue;
        }
        if c == delimiter && !in_quote {
            parts.push(input[start..i].to_string());
            start = i + c.len_utf8();
        }
    }
    parts.push(input[start..].to_string());
    parts
}

/// BCP 47 / RFC 5646 言語タグの簡易検証
///
/// language-tag = 1*8ALPHA *( "-" 1*8alphanum )
pub(crate) fn is_valid_language_tag(tag: &str) -> bool {
    if tag.is_empty() {
        return false;
    }
    let mut parts = tag.split('-');

    // 先頭サブタグは ALPHA のみ (数字不可)
    let Some(primary) = parts.next() else {
        return false;
    };
    if primary.is_empty() || primary.len() > 8 || !primary.chars().all(|c| c.is_ascii_alphabetic())
    {
        return false;
    }

    // 後続サブタグは ALPHA / DIGIT
    for part in parts {
        if part.is_empty() || part.len() > 8 || !part.chars().all(|c| c.is_ascii_alphanumeric()) {
            return false;
        }
    }
    true
}

// validate モジュールは `pub(crate)` で外部 integration test (tests/) から参照不可。
// このためインラインテストとして配置する。単体テストを tests/test_<module>.rs に置く
// 規約は public モジュールが対象であり、本モジュールは対象外。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_quotes_passes_through_safe_chars() {
        assert_eq!(escape_quotes(""), "");
        assert_eq!(escape_quotes("hello"), "hello");
        assert_eq!(escape_quotes("日本語"), "日本語");
        // obs-text のオクテット範囲 (U+0080..=U+00FF) と Unicode scalar 拡張解釈の範囲 (U+0100..=U+10FFFF)
        assert_eq!(escape_quotes("\u{0080}\u{00FF}"), "\u{0080}\u{00FF}");
        assert_eq!(escape_quotes("\u{0100}\u{10FFFF}"), "\u{0100}\u{10FFFF}");
    }

    #[test]
    fn escape_quotes_escapes_dquote_and_backslash() {
        assert_eq!(escape_quotes("a\"b"), "a\\\"b");
        assert_eq!(escape_quotes("a\\b"), "a\\\\b");
    }

    #[test]
    fn escape_quotes_replaces_ctl_with_space() {
        // CR / LF / NUL は MUST either reject the message or replace with SP (RFC 9110 Section 5.5)。
        // escape_quotes は SP 置換を選択。
        assert_eq!(escape_quotes("\r"), " ");
        assert_eq!(escape_quotes("\n"), " ");
        assert_eq!(escape_quotes("\0"), " ");
        // 他の CTL も SP 置換
        assert_eq!(escape_quotes("\x01"), " ");
        assert_eq!(escape_quotes("\x1F"), " ");
        // DEL
        assert_eq!(escape_quotes("\x7F"), " ");
        // 複数 CTL の連続
        assert_eq!(escape_quotes("\r\n\0"), "   ");
        // CTL とエスケープ対象の相互作用
        assert_eq!(escape_quotes("\0\""), " \\\"");
        assert_eq!(escape_quotes("\0\\"), " \\\\");
        // CTL と正常文字の混在
        assert_eq!(escape_quotes("a\rb\nc"), "a b c");
    }

    #[test]
    fn escape_for_display_escapes_control_chars() {
        // C0 制御文字はエスケープ表記になる
        assert_eq!(escape_for_display("\u{1b}[31m"), "\\u{1b}[31m");
        assert_eq!(escape_for_display("\0"), "\\0");
        assert_eq!(escape_for_display("\r"), "\\r");
        assert_eq!(escape_for_display("\n"), "\\n");
        assert_eq!(escape_for_display("\t"), "\\t");
        // C1 制御文字と DEL もエスケープする
        assert_eq!(escape_for_display("\u{7f}"), "\\u{7f}");
        assert_eq!(escape_for_display("\u{80}\u{9f}"), "\\u{80}\\u{9f}");
        // 行区切りと結合文字はエスケープする
        assert_eq!(escape_for_display("\u{2028}"), "\\u{2028}");
        assert_eq!(escape_for_display("\u{2029}"), "\\u{2029}");
        assert_eq!(escape_for_display("か\u{3099}"), "か\\u{3099}");
        assert_eq!(escape_for_display("日\u{fe00}"), "日\\u{fe00}");
    }

    #[test]
    fn escape_for_display_keeps_printable_chars() {
        // 引用符とバックスラッシュを除く印字可能な ASCII はそのまま残す
        assert_eq!(escape_for_display("GET /abc?x=1"), "GET /abc?x=1");
        assert_eq!(escape_for_display("GET /"), "GET /");
        // 日本語 (NFC) はそのまま残す
        assert_eq!(escape_for_display("日本語"), "日本語");
        // 引用符とバックスラッシュはエスケープする
        assert_eq!(escape_for_display("a\"b"), "a\\\"b");
        assert_eq!(escape_for_display("a'b"), "a\\'b");
        assert_eq!(escape_for_display("a\\b"), "a\\\\b");
        // 前後に引用符を付けない
        assert_eq!(escape_for_display("abc"), "abc");
    }
}
