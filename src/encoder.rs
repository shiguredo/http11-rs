//! リクエストとレスポンスをバイト列へエンコードする

use crate::compression::{CompressionError, CompressionStatus, Compressor, NoCompression};
use crate::decoder::{
    HttpHead, RequestTransferEncoding, TransferEncodingResult, has_transfer_encoding_header,
    parse_transfer_encoding_for_request_sender, parse_transfer_encoding_for_response_sender,
};
use crate::error::{EncodeError, Error};
use crate::header_name::HeaderName;
use crate::host::Host;
use crate::request::Request;
use crate::request_target::{RequestTargetForm, detect_scheme, validate_connect_authority_form};
use crate::response::Response;
use crate::uri::Uri;
use crate::validate::{
    is_valid_field_value, is_valid_protocol_version, is_valid_reason_phrase,
    is_valid_request_target, is_valid_status_code, requires_host_header, trim_ows,
};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// `usize` を 16 進数 ASCII (小文字) としてバッファに書き込む
///
/// `n == 0` を早期分岐で扱うのは、`leading_zeros` で桁数を計算する変種が
/// `n == 0` で誤桁数を返すのを避けるため。CRLF はヘルパー外で結合する。
fn write_hex_usize(buf: &mut Vec<u8>, n: usize) {
    if n == 0 {
        buf.push(b'0');
        return;
    }
    let mut tmp = [0u8; 16]; // 64bit usize の 16 進表記は最大 16 桁
    let mut i = tmp.len();
    let mut remaining = n;
    while remaining > 0 {
        i -= 1;
        let nibble = (remaining & 0xF) as u8;
        tmp[i] = if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + nibble - 10
        };
        remaining >>= 4;
    }
    buf.extend_from_slice(&tmp[i..]);
}

/// `usize` を 10 進数 ASCII としてバッファに書き込む
fn write_usize_decimal(buf: &mut Vec<u8>, n: usize) {
    if n == 0 {
        buf.push(b'0');
        return;
    }
    let mut tmp = [0u8; 20]; // 64bit usize の 10 進表記は最大 20 桁
    let mut i = tmp.len();
    let mut remaining = n;
    while remaining > 0 {
        i -= 1;
        tmp[i] = b'0' + (remaining % 10) as u8;
        remaining /= 10;
    }
    buf.extend_from_slice(&tmp[i..]);
}

/// `encode_request` / `encode_response` の事前確保サイズ上限 (64 MB)
///
/// 攻撃者制御のヘッダー値で見積もりが膨張した場合に、
/// `Vec::with_capacity` の OOM abort で DoS を引き起こさないための防御線。
/// 上限を超えた場合は `Vec::new()` にフォールバックして既存挙動と同等にする。
const ENCODE_CAPACITY_LIMIT: usize = 64 * 1024 * 1024;

/// 自動付与される Content-Length 行の容量見積もり (固定値)
///
/// `"Content-Length: " (16) + usize 最大 20 桁 + CRLF (2) = 38`
/// 桁数の厳密計算は二度走査回避のために行わず、最悪ケースで過剰確保する。
const AUTO_CONTENT_LENGTH_CAPACITY: usize = 38;

/// `encode_request` で Content-Length を自動付与するか判定
fn should_auto_emit_content_length_for_request(request: &Request) -> bool {
    request.body_bytes().is_some()
        && !request.has_header("Content-Length")
        && !request.has_header("Transfer-Encoding")
}

/// ステータスコードがボディを持ちうるか判定
///
/// RFC 9110 Section 6.4.1: 1xx / 204 / 304 はボディを含めてはならない
fn response_status_has_body(status_code: u16) -> bool {
    !((100..200).contains(&status_code) || status_code == 204 || status_code == 304)
}

/// `encode_response` で Content-Length を自動付与するか判定
///
/// ボディを許すステータス (1xx / 204 / 304 以外。205 を含む) で、Content-Length と
/// Transfer-Encoding がなく、次のいずれかに該当する場合に true を返す:
/// - `omit_body(false)` の場合。`body=None` でも `Content-Length: 0` を自動付与し、
///   Content-Length も Transfer-Encoding もない応答が close-delimited になるのを避ける
///   (RFC 9110 Section 8.6 / RFC 9112 Section 6.3 item 8)
/// - `body` が `Some(非空)` の場合。`omit_body(true)` でも body 長から自動付与する
///
/// 逆に `omit_body(true)` かつ body が `None` または `Some(vec![])` の場合は false を
/// 返す (HEAD 応答で表現長を手動設定する経路に配慮する)。
/// `encode_response_headers` は本判定を使わず Content-Length を自動付与しない。
///
/// 本実装は本リリース時点の RFC 9110 Section 8.6 と RFC 9112 Section 6.3 item 8 に
/// 基づく。将来の RFC 改訂や erratum で規則が変更される可能性がある。
fn should_auto_emit_content_length_for_response(response: &Response) -> bool {
    let status_has_body = response_status_has_body(response.status_code());
    let body_len = response.body_bytes().map(<[u8]>::len);
    status_has_body
        && !response.has_header("Content-Length")
        && !response.has_header("Transfer-Encoding")
        && (!response.is_body_omitted() || body_len.is_some_and(|len| len > 0))
}

/// `encode_request` の出力容量を `checked_add` で見積もる
///
/// オーバーフロー時は `None` を返し、呼び出し側は `Vec::new()` にフォールバックする
fn estimate_request_capacity(request: &Request) -> Option<usize> {
    let mut total: usize = 0;
    // Request line: METHOD SP URI SP VERSION CRLF (固定 4: SP + SP + CRLF)
    total = total.checked_add(request.method().len())?;
    total = total.checked_add(request.uri().len())?;
    total = total.checked_add(request.version().len())?;
    total = total.checked_add(4)?;
    // 各ヘッダー: name + ": " + value + CRLF (固定 4)
    for (name, value) in HttpHead::headers(request) {
        total = total.checked_add(name.as_bytes().len())?;
        total = total.checked_add(value.len())?;
        total = total.checked_add(4)?;
    }
    if should_auto_emit_content_length_for_request(request) {
        total = total.checked_add(AUTO_CONTENT_LENGTH_CAPACITY)?;
    }
    // End-of-headers CRLF
    total = total.checked_add(2)?;
    if let Some(body) = request.body_bytes() {
        total = total.checked_add(body.len())?;
    }
    // chunked の場合、各チャンクの overhead (size 行 + CRLF) と終端チャンクを
    // 見積もりに含める。body が None / 空でも終端チャンク 5 バイトが必要。
    if matches!(
        parse_transfer_encoding_for_request_sender(HttpHead::headers(request)),
        Ok(RequestTransferEncoding::Chunked)
    ) {
        total = total.checked_add(5)?;
        if request.body_bytes().is_some() {
            // 1 チャンク分の size 行 + CRLF の上限 (16 進 16 桁 + CRLF = 18)
            // とデータ末尾 CRLF (2) を加算する。encode_chunks の見積もりと同じ 20。
            total = total.checked_add(20)?;
        }
    }
    Some(total)
}

/// `encode_response` の出力容量を `checked_add` で見積もる
///
/// オーバーフロー時は `None` を返し、呼び出し側は `Vec::new()` にフォールバックする
fn estimate_response_capacity(response: &Response) -> Option<usize> {
    let mut total: usize = 0;
    // ステータス行: VERSION SP STATUS-CODE SP REASON CRLF
    // (固定 4: SP + SP + CRLF, 加えて status code は 3 桁固定で見積もる)
    total = total.checked_add(HttpHead::version(response).len())?;
    total = total.checked_add(3)?; // status_code 最大桁数 (validate_response_fields で 100..=599 が保証)
    total = total.checked_add(response.reason_phrase().len())?;
    total = total.checked_add(4)?;
    for (name, value) in HttpHead::headers(response) {
        total = total.checked_add(name.as_bytes().len())?;
        total = total.checked_add(value.len())?;
        total = total.checked_add(4)?;
    }
    if should_auto_emit_content_length_for_response(response) {
        total = total.checked_add(AUTO_CONTENT_LENGTH_CAPACITY)?;
    }
    total = total.checked_add(2)?;
    let body_will_be_encoded =
        response_status_has_body(response.status_code()) && !response.is_body_omitted();
    if body_will_be_encoded && let Some(body) = response.body_bytes() {
        total = total.checked_add(body.len())?;
    }
    // chunked の場合、各チャンクの overhead と終端チャンクを見積もりに含める。
    if body_will_be_encoded
        && parse_transfer_encoding_for_response_sender(HttpHead::headers(response))
            == Ok(TransferEncodingResult::Chunked)
    {
        total = total.checked_add(5)?;
        if response.body_bytes().is_some() {
            total = total.checked_add(20)?;
        }
    }
    Some(total)
}

/// 容量見積もりを `ENCODE_CAPACITY_LIMIT` で頭打ちにし、`Vec` を確保する
///
/// オーバーフロー (`None`) または上限超過のときは `Vec::new()` を返す。
/// `Vec::with_capacity` の内部 `alloc` は fallible でないため、
/// 巨大値の見積もりが abort/panic につながらないように防御する。
fn allocate_encode_buffer(estimated: Option<usize>) -> Vec<u8> {
    match estimated {
        Some(c) if c <= ENCODE_CAPACITY_LIMIT => Vec::with_capacity(c),
        _ => Vec::new(),
    }
}

/// リクエストフィールドのバリデーション
fn validate_request_fields(request: &Request) -> Result<(), EncodeError> {
    // リクエストターゲットの検証
    if !is_valid_request_target(request.uri()) {
        return Err(EncodeError::InvalidRequestTarget {
            uri: request.uri().to_string(),
        });
    }

    // is_valid_request_target() は受信側の寛容な検証で obs-text を許容する。
    // 送信側では新規に obs-text を生成してはならないため、ここで拒否する。
    if request.uri().bytes().any(|b| b > 0x7E) {
        return Err(EncodeError::InvalidRequestTarget {
            uri: request.uri().to_string(),
        });
    }

    // RFC 9112 Section 3.2: メソッドと request-target 形式の整合性を検証
    validate_request_target_form(request.method(), request.uri())?;

    // バージョンの検証
    if !is_valid_protocol_version(request.version()) {
        return Err(EncodeError::InvalidVersion {
            version: request.version().to_string(),
        });
    }

    // ヘッダーの検証
    validate_headers(HttpHead::headers(request))?;

    Ok(())
}

/// request-target の形式を判定
///
/// RFC 9112 Section 3.2:
/// - origin-form: "/" で始まる (例: /path?query)
/// - absolute-form: absolute-URI (例: `http://host/path`, `urn:isbn:0451450523`)
/// - authority-form: uri-host ":" port (例: host:port)
/// - asterisk-form: "*" のみ
///
/// origin-form は path / query に "://" を含み得るため、デコーダー
/// (decoder/body.rs) と同じ順序で判定する: asterisk-form、origin-form、
/// absolute-form ("://" あり)、authority-form、absolute-form ("://" なし) の順。
/// 本実装は本リリース時点の RFC 9112 Section 3.2 に基づく。将来の RFC 改訂や
/// erratum で request-target の形式が変更される可能性がある。
fn detect_request_target_form(uri: &str) -> Result<RequestTargetForm, EncodeError> {
    if uri == "*" {
        Ok(RequestTargetForm::Asterisk)
    } else if uri.starts_with('/') {
        Ok(RequestTargetForm::Origin)
    } else if uri.contains("://") && detect_scheme(uri).is_some() {
        Ok(RequestTargetForm::Absolute)
    } else if looks_like_authority_form(uri) {
        Ok(RequestTargetForm::Authority)
    } else if detect_scheme(uri).is_some() {
        // "://" を含まない absolute-URI (例: urn:isbn:0451450523)
        Ok(RequestTargetForm::Absolute)
    } else {
        Err(EncodeError::InvalidRequestTarget {
            uri: uri.to_string(),
        })
    }
}

/// authority-form かどうかの簡易判定
///
/// authority-form = uri-host ":" port (RFC 9112 Section 3.2.3)
/// uri-host = host (RFC 3986 Section 3.2.2)
///
/// ホスト部分に userinfo 区切りの "@" が含まれる場合は authority-form ではない。
/// RFC 9110 Section 9.3.6: "consisting of only the host and port number"
fn looks_like_authority_form(uri: &str) -> bool {
    // userinfo は authority-form に含まれない
    if uri.contains('@') {
        return false;
    }
    if let Some(colon_pos) = uri.rfind(':') {
        let port_str = &uri[colon_pos + 1..];
        let host = &uri[..colon_pos];
        !port_str.is_empty()
            && port_str.bytes().all(|b| b.is_ascii_digit())
            && port_str.parse::<u16>().is_ok()
            && !host.is_empty()
    } else {
        false
    }
}

/// RFC 9112 Section 3.2: メソッドと request-target 形式の整合性を検証
///
/// - CONNECT は authority-form のみ (Section 3.2.3)
/// - asterisk-form ("*") は OPTIONS のみ (Section 3.2.4)
/// - その他のメソッドは origin-form または absolute-form (Section 3.2.1, 3.2.2)
fn validate_request_target_form(method: &str, uri: &str) -> Result<(), EncodeError> {
    let form = detect_request_target_form(uri)?;

    // RFC 9110 Section 9.1: メソッドトークンは case-sensitive
    match (method, &form) {
        // CONNECT は authority-form のみ (RFC 9112 Section 3.2.3)
        ("CONNECT", RequestTargetForm::Authority) => {
            // RFC 9112 Section 3.2.3 / RFC 9110 Section 9.3.6: authority-form の host と port を検証
            validate_connect_authority_form(uri).map_err(|_| {
                EncodeError::InvalidRequestTarget {
                    uri: uri.to_string(),
                }
            })?;
            Ok(())
        }
        ("CONNECT", _) => Err(EncodeError::InvalidRequestTargetForm {
            method: method.to_string(),
            uri: uri.to_string(),
        }),
        // asterisk-form は OPTIONS のみ (RFC 9112 Section 3.2.4)
        (_, RequestTargetForm::Asterisk) => {
            if method == "OPTIONS" {
                Ok(())
            } else {
                Err(EncodeError::InvalidRequestTargetForm {
                    method: method.to_string(),
                    uri: uri.to_string(),
                })
            }
        }
        // CONNECT 以外が authority-form を使うのは不正
        (_, RequestTargetForm::Authority) => Err(EncodeError::InvalidRequestTargetForm {
            method: method.to_string(),
            uri: uri.to_string(),
        }),
        // origin-form: path と query の文字を検証
        (_, RequestTargetForm::Origin) => {
            // RFC 3986 Section 3.3/3.4: origin-form では "[" "]" は pchar に含まれない
            // (authority 内の IP-literal でのみ合法)
            if uri.bytes().any(|b| b == b'[' || b == b']') {
                return Err(EncodeError::InvalidRequestTarget {
                    uri: uri.to_string(),
                });
            }
            Ok(())
        }
        // absolute-form: http/https は "://" 必須 (RFC 9110 Section 4.2.1/4.2.2)
        (_, RequestTargetForm::Absolute) => {
            reject_http_without_authority_prefix(uri)?;
            // decoder の absolute-form 検証と同じ URI 構文検証を行い、
            // path / query の不正文字や authority の不正 port を encoder 側でも
            // 拒否する。`Uri::parse` は RFC 3986 のコンポーネント検証を行う。
            crate::uri::Uri::parse(uri).map_err(|_| EncodeError::InvalidRequestTarget {
                uri: uri.to_string(),
            })?;
            Ok(())
        }
    }
}

/// レスポンスフィールドのバリデーション
fn validate_response_fields(response: &Response) -> Result<(), EncodeError> {
    // バージョンの検証
    if !is_valid_protocol_version(HttpHead::version(response)) {
        return Err(EncodeError::InvalidVersion {
            version: HttpHead::version(response).to_string(),
        });
    }

    // ステータスコードの検証
    if !is_valid_status_code(response.status_code()) {
        return Err(EncodeError::InvalidStatusCode {
            code: response.status_code(),
        });
    }

    // reason-phrase の検証
    // RFC 9112 Section 4: status-line ABNF では reason-phrase は OPTIONAL であり、
    // server は absent でも SP を送信しなければならない (MUST)。
    // decoder 経路で空文字列を持つ Response (reason-phrase absent の再送信) を
    // 受理するため、空文字列は文字集合検証をスキップする。
    if !response.reason_phrase().is_empty() && !is_valid_reason_phrase(response.reason_phrase()) {
        return Err(EncodeError::InvalidReasonPhrase {
            phrase: response.reason_phrase().to_string(),
        });
    }

    // ヘッダーの検証
    validate_headers(HttpHead::headers(response))?;

    Ok(())
}

/// ヘッダー名と値のバリデーション
fn validate_headers(headers: &[(HeaderName, String)]) -> Result<(), EncodeError> {
    for (name, value) in headers {
        if !is_valid_field_value(value) {
            return Err(EncodeError::InvalidHeaderValue {
                name: name.clone().into(),
                value: value.clone(),
            });
        }
    }
    Ok(())
}

/// Transfer-Encoding をリクエスト用に検証し、chunked フレーミングかどうかを返す。
///
/// decoder と要素解析を共有し、BWS だけ送信者向けに拒否する (decoder は受信者として BWS を受理する)。
/// quoted-string 内のカンマとセミコロンはリスト / パラメータの区切りとして扱わない。
/// token 不正、パラメータ ABNF 違反、重複 chunked、
/// chunked のパラメータ、圧縮コーディングのパラメータ、送信者として禁止された BWS は
/// `InvalidHeaderValue` にする。HTTP/1.1 の非 CONNECT リクエストでは、
/// chunked 以外の coding を含む場合に `Error::UnsupportedTransferCoding` の Display を、
/// chunked が最終でない場合に framing fault のメッセージを `InvalidHeaderValue` の
/// value に使う。CONNECT と HTTP/1.1 以外のリクエストでは、既存どおり unsupported
/// coding のメッセージに揃える。空の Transfer-Encoding は既存の空 TE エラーにする。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 10.1.4 と
/// RFC 9112 Section 6.1 / Section 6.3 item 4 / Section 7.1 / Section 7.2 に基づく。
/// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
fn transfer_encoding_for_request(request: &Request) -> Result<bool, EncodeError> {
    let classification = parse_transfer_encoding_for_request_sender(HttpHead::headers(request))
        .map_err(transfer_encoding_error)?;
    match classification {
        RequestTransferEncoding::Chunked => Ok(true),
        RequestTransferEncoding::None => {
            if request.has_header("Transfer-Encoding") {
                return Err(EncodeError::InvalidHeaderValue {
                    name: "Transfer-Encoding".to_string(),
                    value: "empty or unsupported Transfer-Encoding".to_string(),
                });
            }
            Ok(false)
        }
        RequestTransferEncoding::UnsupportedCoding => {
            let error = if request.version() == "HTTP/1.1" && request.method() != "CONNECT" {
                Error::UnsupportedTransferCoding
            } else {
                Error::InvalidData("invalid Transfer-Encoding: unsupported coding".to_string())
            };
            Err(transfer_encoding_error(error))
        }
        RequestTransferEncoding::FramingFault => {
            let error = if request.version() == "HTTP/1.1" && request.method() != "CONNECT" {
                Error::InvalidData(
                    "invalid Transfer-Encoding: chunked must be the final coding".to_string(),
                )
            } else {
                Error::InvalidData("invalid Transfer-Encoding: unsupported coding".to_string())
            };
            Err(transfer_encoding_error(error))
        }
    }
}

/// Transfer-Encoding をレスポンス用に検証する。
///
/// token 不正、パラメータ ABNF 違反、重複 chunked、chunked のパラメータ、
/// 圧縮コーディングのパラメータ、送信者として禁止された BWS は `InvalidHeaderValue` に
/// する。quoted-string 内のカンマとセミコロンはリスト / パラメータの区切りとして扱わない。
/// 未知の transfer-coding の正当なパラメータは受理する。デコーダー (受信者) は BWS を受理するが、
/// この送信者向け検証は拒否する。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 10.1.4 と
/// RFC 9112 Section 6.1 / Section 6.3 item 4 / Section 7.1 / Section 7.2 に基づく。
/// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
fn transfer_encoding_for_response(
    headers: &[(HeaderName, String)],
) -> Result<TransferEncodingResult, EncodeError> {
    parse_transfer_encoding_for_response_sender(headers).map_err(transfer_encoding_error)
}

/// decoder の Transfer-Encoding エラーを encoder のエラーに変換する。
fn transfer_encoding_error(error: Error) -> EncodeError {
    EncodeError::InvalidHeaderValue {
        name: "Transfer-Encoding".to_string(),
        value: error.to_string(),
    }
}

/// Transfer-Encoding ヘッダーの version 制約を検証する
///
/// RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 でのみ定義される
/// RFC 2326 Section 5: RTSP では Transfer-Encoding は定義されない
///
/// Transfer-Encoding ヘッダーが存在し、version が HTTP/1.1 完全一致でない場合は
/// `InvalidHeaderValue` を返す。呼び出し側で既存の Transfer-Encoding、
/// Content-Length、ステータスコード、CONNECT の検証が済んでいる前提で呼ぶ。
/// 空の Transfer-Encoding もヘッダー存在として拒否する。
///
/// 本実装は本リリース時点の RFC 9112 Section 6.1 と RFC 2326 Section 5 に基づく。
/// 将来の RFC 改訂や erratum で規則が変更される可能性がある。
fn validate_transfer_encoding_version(
    headers: &[(HeaderName, String)],
    version: &str,
) -> Result<(), EncodeError> {
    if version != "HTTP/1.1" && has_transfer_encoding_header(headers) {
        return Err(EncodeError::InvalidHeaderValue {
            name: "Transfer-Encoding".to_string(),
            value: "Transfer-Encoding is only defined for HTTP/1.1".to_string(),
        });
    }
    Ok(())
}

/// Host ヘッダーの詳細バリデーション (リクエスト用)
///
/// RFC 9112 Section 3.2:
/// - HTTP/1.1 リクエストには Host ヘッダーが必須
/// - Host ヘッダーは重複してはならない
/// - Host ヘッダーの値は有効な authority でなければならない
fn validate_host_header(request: &Request) -> Result<(), EncodeError> {
    let host_headers: Vec<&str> = HttpHead::headers(request)
        .iter()
        .filter(|(name, _)| *name == "Host")
        .map(|(_, value)| value.as_str())
        .collect();

    // RFC 9112 Section 3.2: Host ヘッダーの欠落が 400 必須なのは HTTP/1.1 のみ。
    // HTTP/1.0 では Host は任意だが、存在する場合は重複・不正値を検証する。
    // 判定はデコーダーと共通の関数を使い、食い違いを防ぐ。
    if requires_host_header(request.version()) && host_headers.is_empty() {
        return Err(EncodeError::MissingHostHeader);
    }

    if host_headers.len() > 1 {
        return Err(EncodeError::DuplicateHostHeader);
    }

    // HTTP/1.0 で Host がない場合は、以下の authority 整合性検証もスキップする。
    let Some(&host_value) = host_headers.first() else {
        return Ok(());
    };
    // 空の Host ヘッダーは許可 (RFC 9112 Section 3.2: 空の field-value は許可)
    if !host_value.is_empty() && Host::parse(host_value).is_err() {
        return Err(EncodeError::InvalidHostHeader {
            value: host_value.to_string(),
        });
    }

    // RFC 9112 Section 3.2: absolute-form の場合、Host は authority と同一でなければならない (MUST)
    // RFC 3986 Section 3.2: authority は scheme 直後の "//" がある場合だけ存在する。
    let is_absolute = matches!(
        detect_request_target_form(request.uri()),
        Ok(RequestTargetForm::Absolute)
    );
    let parsed_uri = if is_absolute {
        Uri::parse(request.uri()).ok()
    } else {
        None
    };
    let authority = parsed_uri
        .as_ref()
        .and_then(Uri::authority)
        .filter(|authority| !authority.is_empty());

    if let Some(authority) = authority {
        let host_port = if let Some(at_pos) = authority.rfind('@') {
            &authority[at_pos + 1..]
        } else {
            authority
        };
        if !host_port.eq_ignore_ascii_case(host_value) {
            return Err(EncodeError::HostAuthorityMismatch {
                host: host_value.to_string(),
                authority: host_port.to_string(),
            });
        }
    }

    // RFC 9112 Section 3.2: CONNECT (authority-form) の場合、
    // Host は request-target の authority と意味的に一致しなければならない (MUST)
    // RFC 9110 Section 7.2: Host = uri-host [ ":" port ] (port は省略可能)
    // RFC 9112 Section 3.2.3 / RFC 9110 Section 9.3.6 の例:
    //   CONNECT www.example.com:80 HTTP/1.1
    //   Host: www.example.com
    if request.method() == "CONNECT"
        && let Some(colon_pos) = request.uri().rfind(':')
    {
        let target_host = &request.uri()[..colon_pos];
        let target_port_str = &request.uri()[colon_pos + 1..];

        // CONNECT の authority は常に存在するため、Host は非空でなければならない
        if host_value.is_empty() {
            return Err(EncodeError::HostAuthorityMismatch {
                host: host_value.to_string(),
                authority: request.uri().to_string(),
            });
        }

        if let Ok(parsed_host) = Host::parse(host_value) {
            // host 部分の比較 (case-insensitive)
            if !parsed_host.host().eq_ignore_ascii_case(target_host) {
                return Err(EncodeError::HostAuthorityMismatch {
                    host: host_value.to_string(),
                    authority: request.uri().to_string(),
                });
            }

            // Host にポートが指定されている場合、request-target のポートと一致するか確認
            if let Some(host_port) = parsed_host.port()
                && let Ok(target_port) = target_port_str.parse::<u16>()
                && host_port != target_port
            {
                return Err(EncodeError::HostAuthorityMismatch {
                    host: host_value.to_string(),
                    authority: request.uri().to_string(),
                });
            }
        }
    }

    // RFC 9112 Section 3.2: authority がない target URI では Host を空にしなければならない (MUST)
    // urn:isbn:xxx や、scheme 直後が "//" でない absolute-URI が該当する
    if is_absolute && authority.is_none() && !host_value.is_empty() {
        return Err(EncodeError::NonEmptyHostWithoutAuthority {
            host: host_value.to_string(),
            uri: request.uri().to_string(),
        });
    }

    Ok(())
}

/// RFC 9110 Section 4.2.4: http/https URI の userinfo を検出して拒否する
///
/// 送信者は http/https URI に userinfo を生成してはならない (MUST NOT)
/// 他のスキームには適用しない
fn reject_http_userinfo(uri: &str) -> Result<(), EncodeError> {
    let lower = uri.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Ok(());
    }
    let after_scheme = match uri.find("://") {
        Some(i) => &uri[i + 3..],
        None => return Ok(()),
    };
    let end = after_scheme.find(['/', '?']).unwrap_or(after_scheme.len());
    let authority = &after_scheme[..end];
    if authority.contains('@') {
        return Err(EncodeError::UserinfoInHttpUri {
            uri: uri.to_string(),
        });
    }
    Ok(())
}

/// RFC 9110 Section 4.2.1/4.2.2: http/https URI の空 host を検出して拒否する
///
/// 送信者は空 host 識別子を持つ http/https URI を生成してはならない (MUST NOT)
fn reject_http_empty_host(uri: &str) -> Result<(), EncodeError> {
    let lower = uri.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Ok(());
    }
    let after_scheme = match uri.find("://") {
        Some(i) => &uri[i + 3..],
        None => return Ok(()),
    };
    let end = after_scheme.find(['/', '?']).unwrap_or(after_scheme.len());
    let authority = &after_scheme[..end];
    // userinfo を除外して host 部分を取得
    let host_port = if let Some(at_pos) = authority.rfind('@') {
        &authority[at_pos + 1..]
    } else {
        authority
    };
    // host が空 (authority 自体が空、またはポートのみ)
    if host_port.is_empty() || host_port.starts_with(':') {
        return Err(EncodeError::EmptyHostInHttpUri {
            uri: uri.to_string(),
        });
    }
    Ok(())
}

/// RFC 9110 Section 4.2.1/4.2.2: http/https URI は "://" を含まなければならない
///
/// http-URI  = "http"  "://" authority path-abempty [ "?" query ]
/// https-URI = "https" "://" authority path-abempty [ "?" query ]
fn reject_http_without_authority_prefix(uri: &str) -> Result<(), EncodeError> {
    if let Some(colon_pos) = uri.find(':') {
        let scheme = &uri[..colon_pos];
        if (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && !uri[colon_pos..].starts_with("://")
        {
            return Err(EncodeError::InvalidRequestTarget {
                uri: uri.to_string(),
            });
        }
    }
    Ok(())
}

/// Content-Length ヘッダーの ABNF 検証と重複行の拒否 (RFC 9110 Section 8.6 / Section 5.3)
///
/// 全 Content-Length ヘッダーを出現順に走査し:
/// 1. OWS 除去後の各値が 1*DIGIT で u64 として解釈可能であることを検証 →
///    違反なら InvalidContentLengthValue
/// 2. すでに有効な Content-Length ヘッダー行を処理済みなら、値の一致・不一致を
///    問わず DuplicateContentLength
/// 3. 検証済みの値を `Option<u64>` で返す
///
/// RFC 9110 Section 5.3: 送信者は同名フィールド行を重複生成してはならない (MUST NOT)。
/// Content-Length はカンマ区切りリストを許さないため、同じ値でも複数行を拒否する。
/// 受信側 (デコーダー) は RFC 9112 Section 6.3 item 5 の例外として同一値の重複行を
/// 受理するが、送信側は重複行を生成しない。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.3 / 8.6 に基づく。将来の RFC 改訂や
/// erratum で規則が変更される可能性がある。
fn validate_content_length_headers(
    headers: &[(HeaderName, String)],
) -> Result<Option<u64>, EncodeError> {
    let mut content_length: Option<u64> = None;

    for (name, value) in headers {
        if name != "Content-Length" {
            continue;
        }
        // RFC 9110 Section 5.6.3 OWS = *( SP / HTAB ) のみ除去する。
        // str::trim() は Unicode 空白 (NBSP 等) も除去するため使用しない。
        let trimmed = trim_ows(value);
        // RFC 9110 Section 8.6: Content-Length = 1*DIGIT
        if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
            return Err(EncodeError::InvalidContentLengthValue {
                value: value.clone(),
            });
        }
        let parsed =
            trimmed
                .parse::<u64>()
                .map_err(|_| EncodeError::InvalidContentLengthValue {
                    value: value.clone(),
                })?;

        if content_length.is_some() {
            return Err(EncodeError::DuplicateContentLength);
        }
        content_length = Some(parsed);
    }

    Ok(content_length)
}

/// レスポンスの Content-Length を検証する
///
/// Transfer-Encoding と Content-Length の共存は呼び出し側で拒否済みである。
/// RFC 9110 Section 8.6 と Section 5.3 に従い、Content-Length の ABNF 検証と
/// 重複ヘッダー行の拒否を 304 を含むすべてのレスポンスで行う。
/// Content-Length ヘッダー行が 2 行以上ある場合は、値の一致・不一致を問わず
/// `DuplicateContentLength` を返す。
/// 重複を検出するまでの行に ABNF 違反または u64 として解釈できない値がある場合は
/// `InvalidContentLengthValue` を優先する。
/// `response_status_has_body` が true のステータス (1xx / 204 / 304 以外) では
/// ボディ長との一致も検証する。`omit_body(true)` は HEAD 応答で Content-Length が
/// 表現長を示すケースのため、body が空のときだけ一致検証をスキップする。
/// body == None は body 長 0 として扱う。
/// 304 は message body を持たない (RFC 9112 Section 6.3 item 1) ため、ABNF 検証と
/// 重複ヘッダー行の拒否だけを行い、ボディ長との一致検証は行わない。
///
/// 1xx / 204 の Content-Length 禁止と 205 の先頭 Content-Length が 0 であることは
/// 呼び出し側で確認済みである。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.3 / 8.6 と RFC 9112 Section 6.3 item 1 に
/// 基づく。将来の RFC 改訂や erratum で規則が変更される可能性がある。
fn validate_response_content_length(response: &Response) -> Result<(), EncodeError> {
    let Some(header_value) = validate_content_length_headers(HttpHead::headers(response))? else {
        return Ok(());
    };
    if !response_status_has_body(response.status_code()) {
        return Ok(());
    }
    let body_not_omitted = !response.is_body_omitted();
    let body_length = response.body_bytes().map(<[u8]>::len).unwrap_or(0) as u64;
    let should_validate = body_not_omitted || body_length != 0;
    if should_validate && header_value != body_length {
        return Err(EncodeError::ContentLengthMismatch {
            header_value,
            body_length,
        });
    }
    Ok(())
}

/// CONNECT リクエストのフレーミングを検証する
///
/// 呼び出し側で Transfer-Encoding の構文検証と競合検出、Content-Length の ABNF 検証と
/// 重複ヘッダー行の拒否が済んでいる前提で呼ぶ。CONNECT の受理・拒否の詳細は
/// `encode_request` と `encode_request_headers` の doc を参照する。
///
/// RFC 9110 Section 9.3.6: "A CONNECT request message does not have content."
///
/// 本実装は本リリース時点の RFC 9110 Section 9.3.6 に基づく。将来の
/// RFC 改訂や erratum で規則が変更される可能性がある。
fn validate_connect_request_framing(
    request: &Request,
    content_length: Option<u64>,
) -> Result<(), EncodeError> {
    if request.method() != "CONNECT" {
        return Ok(());
    }

    // RFC 9110 Section 9.3.6: CONNECT リクエストは content を持たない
    if request.has_header("Transfer-Encoding") {
        return Err(EncodeError::ConnectRequestWithContent);
    }

    if content_length.is_some_and(|length| length != 0) {
        return Err(EncodeError::ConnectRequestWithContent);
    }

    if request.body_bytes().is_some_and(|body| !body.is_empty()) {
        return Err(EncodeError::ConnectRequestWithContent);
    }

    Ok(())
}

/// リクエストをエンコード
///
/// RFC 9112 Section 3.2: HTTP/1.1 リクエストには Host ヘッダーが必須
/// RFC 9112 Section 6.2: Transfer-Encoding と Content-Length は同時に送信してはならない
///
/// `Transfer-Encoding: chunked` が指定されている場合、body の有無に関わらず
/// chunked フレーミング (終端チャンクを含む) でエンコードする。リクエストでは
/// chunked 以外の Transfer-Encoding は拒否する。
/// Transfer-Encoding の未対応コーディングと chunked が最終でない値は
/// `InvalidHeaderValue` で拒否する。HTTP/1.1 の非 CONNECT リクエストでは
/// `gzip, chunked` を `Error::UnsupportedTransferCoding` の Display、`gzip` や
/// `chunked, gzip` を framing fault のメッセージにし、CONNECT と HTTP/1.1 以外では
/// 既存の unsupported coding メッセージを維持する。空の Transfer-Encoding は
/// `empty or unsupported Transfer-Encoding` になる。パラメータ ABNF 違反、
/// chunked と圧縮コーディングのパラメータ、送信者として禁止された BWS も
/// `InvalidHeaderValue` になる。
/// Transfer-Encoding ヘッダーは HTTP/1.1 完全一致以外の version では拒否する
/// (RFC 9112 Section 6.1)。
///
/// # CONNECT リクエスト
///
/// RFC 9110 Section 9.3.6 に従い、CONNECT リクエストはヘッダーのみ、単一の
/// `Content-Length: 0` ヘッダー、空ボディだけを受理する。Transfer-Encoding、
/// 0 以外の Content-Length、空でないボディはエラーになる。複数の Content-Length
/// ヘッダー行は同じ値でも `DuplicateContentLength` (重複を検出するまでの行に
/// ABNF 違反または u64 として解釈できない値がある場合は `InvalidContentLengthValue`)、
/// カンマ区切り `0, 0` は `InvalidContentLengthValue`、Transfer-Encoding の未対応
/// coding や空値は `InvalidHeaderValue` になる。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 9.3.6 / Section 10.1.4 と
/// RFC 9112 Section 6.1 / Section 7.1 / Section 7.2 に基づく。将来の RFC 改訂や
/// erratum で規則が変更される可能性がある。
pub fn encode_request(request: &Request) -> Result<Vec<u8>, EncodeError> {
    // フィールドバリデーション
    validate_request_fields(request)?;

    // RFC 9110 Section 4.2.4: http/https URI の userinfo を拒否する
    reject_http_userinfo(request.uri())?;

    // RFC 9110 Section 4.2.1/4.2.2: http/https URI の空 host を拒否する
    reject_http_empty_host(request.uri())?;

    // Host ヘッダーの詳細バリデーション
    validate_host_header(request)?;

    // Transfer-Encoding の構文検証と分類。リクエストでは chunked のみ許可する。
    let transfer_encoding_chunked = transfer_encoding_for_request(request)?;

    // RFC 9112 Section 6.2: Transfer-Encoding と Content-Length の同時送信は禁止
    if request.has_header("Transfer-Encoding") && request.has_header("Content-Length") {
        return Err(EncodeError::ConflictingTransferEncodingAndContentLength);
    }

    // Content-Length ヘッダーの ABNF 検証と重複ヘッダー行の拒否
    let content_length = if !transfer_encoding_chunked {
        validate_content_length_headers(HttpHead::headers(request))?
    } else {
        None
    };

    // RFC 9110 Section 9.3.6: CONNECT リクエストに content を含む入力を拒否する
    validate_connect_request_framing(request, content_length)?;

    // RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 完全一致以外で拒否する
    validate_transfer_encoding_version(HttpHead::headers(request), request.version())?;

    // Content-Length ヘッダーの値と body.len() の整合性を検証
    // body == None の場合は body 長 0 として扱う
    // CONNECT でここに到達するのは Content-Length: 0 と空ボディの組み合わせだけなので
    // この検証は必ず成功する。
    if let Some(header_value) = content_length {
        let body_length = request.body_bytes().map(<[u8]>::len).unwrap_or(0) as u64;
        if header_value != body_length {
            return Err(EncodeError::ContentLengthMismatch {
                header_value,
                body_length,
            });
        }
    }

    let mut buf = allocate_encode_buffer(estimate_request_capacity(request));

    // リクエスト行: METHOD SP URI SP VERSION CRLF
    buf.extend_from_slice(request.method().as_bytes());
    buf.push(b' ');
    buf.extend_from_slice(request.uri().as_bytes());
    buf.push(b' ');
    buf.extend_from_slice(request.version().as_bytes());
    buf.extend_from_slice(b"\r\n");

    for (name, value) in HttpHead::headers(request) {
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(b": ");
        buf.extend_from_slice(value.as_bytes());
        buf.extend_from_slice(b"\r\n");
    }

    // Content-Length (body == Some の場合、Content-Length / Transfer-Encoding 未指定なら自動付与)
    // RFC 9110 Section 8.6: メソッド意味論で content が想定されるかは呼び出し側の判断とする。
    // body == Some(vec![]) なら Content-Length: 0、body == None なら自動付与しない。
    if let Some(body) = request.body_bytes()
        && !request.has_header("Content-Length")
        && !request.has_header("Transfer-Encoding")
    {
        buf.extend_from_slice(b"Content-Length: ");
        write_usize_decimal(&mut buf, body.len());
        buf.extend_from_slice(b"\r\n");
    }

    // ヘッダー終端の空行
    buf.extend_from_slice(b"\r\n");

    if transfer_encoding_chunked {
        // TE が chunked の場合、body の有無に関わらず chunked フレーミングを
        // 完結させる。body が None / 空でも終端チャンクを送る。
        let body = request.body_bytes().unwrap_or(&[]);
        buf.extend_from_slice(&encode_chunks(&[body]));
    } else if let Some(body) = request.body_bytes() {
        buf.extend_from_slice(body);
    }

    Ok(buf)
}

/// レスポンスをエンコード
///
/// RFC 9112 Section 6.1: 1xx / 204 レスポンスに Transfer-Encoding を含めてはならない
/// RFC 9112 Section 6.2: Transfer-Encoding と Content-Length は同時に送信してはならない
///
/// # Transfer-Encoding
///
/// 1xx / 204 / 304 と `omit_body(true)` ではボディを送信しないため、body も終端チャンクも
/// 出力しない。Transfer-Encoding は 1xx / 204 では RFC 9112 Section 6.1 により禁止され、
/// 205 では RFC 9110 Section 15.3.6 の content 禁止に基づく既存実装の制約として拒否する。
/// それ以外の経路では、`Transfer-Encoding: chunked` が指定されていれば body の有無に
/// 関わらず chunked フレーミング (終端チャンクを含む) でエンコードし、chunked 以外の
/// Transfer-Encoding なら body を close-delimited として生のまま送る。chunked 以外の
/// Transfer-Encoding では呼び出し側がレスポンス後に接続を close する責務を持つ。
/// Transfer-Encoding ヘッダーは HTTP/1.1 完全一致以外の version では拒否する
/// (RFC 9112 Section 6.1)。
/// パラメータ ABNF 違反、chunked と圧縮コーディングのパラメータ、送信者として禁止された
/// BWS は `InvalidHeaderValue` で拒否する。
/// Transfer-Encoding の構文検証が通った場合、1xx / 204 / 空ボディの 205 の禁止は
/// version 検査より先に判定し、205 の非空ボディは `ForbiddenBodyFor205` が先行する。
///
/// # Content-Length の自動付与
///
/// Content-Length と Transfer-Encoding がなく、ボディを許すステータス
/// (1xx / 204 / 304 以外。205 を含む) で `omit_body(true)` でない場合、
/// `body=None` でも `Content-Length: 0` を自動付与する (RFC 9110 Section 8.6 の SHOULD)。
/// `body=None` は「ボディを送る意図がない」のまま維持されるが、ボディを許すステータスの
/// ワイヤ上では `body=Some(vec![])` と同じ `Content-Length: 0` になる。
/// 1xx / 204 / 304 は Content-Length を自動付与しない。205 は content 禁止
/// (RFC 9110 Section 15.3.6) と既存実装の Content-Length 0 制限に合わせて
/// `Content-Length: 0` を付与する。
/// `omit_body(true)` かつ body が `None` または `Some(vec![])` の場合は自動付与しない。
/// `body=Some(非空)` なら `omit_body(true)` でも body 長から自動付与する。
///
/// # HEAD 応答の再エンコード
///
/// エンコーダーはリクエストメソッドの情報を持たないため、HEAD 応答をデコードして
/// 再エンコードする場合は呼び出し側が常に `omit_body(true)` を設定する。
/// `omit_body(true)` を設定しない場合、Content-Length / Transfer-Encoding の有無と
/// ステータスによって次のように変わる (1xx / 204 / 205 / 304 の既存の検証と制限は優先される):
/// - Content-Length も Transfer-Encoding もない場合、1xx / 204 / 304 では
///   `Content-Length` を自動付与しない。それ以外のボディを許すステータス (205 を含む) では
///   `Content-Length: 0` を自動付与する。HEAD 応答の Content-Length は GET 相当の
///   表現長でなければならない (RFC 9110 Section 8.6) ため、表現長が 0 でない場合は誤りになる。
/// - 既存の Content-Length N がある場合、1xx / 204 では `ForbiddenContentLength`、
///   205 では前後の OWS を除いた値が `0` なら受理・それ以外は `ForbiddenContentLength`、304 では
///   ABNF 検証と重複ヘッダー行の検証のみで受理する。それ以外のボディを許すステータスでは、
///   N = 0 なら一致検証を通過し、N != 0 なら `omit_body(false)` の一致検証で
///   `ContentLengthMismatch` になる。
/// - Transfer-Encoding の構文検証が通った場合、1xx / 204 / 205 では `ForbiddenTransferEncoding`、
///   304 ではボディを送信しないため終端チャンクを出力しない。
///   それ以外のボディを許すステータスでは chunked なら終端チャンクを出力し、
///   chunked 以外なら close-delimited のまま body を出力しない。
///
/// `omit_body(true)` を設定した場合は chunked 終端チャンク出力を抑止し、body が空
/// (`None` または `Some(vec![])`) なら Content-Length の自動付与も抑止し、body が非空なら
/// body 長から自動付与する。ボディを許すステータスと 304 では既存の Content-Length を
/// 保持または手動設定できる。1xx / 204 では Content-Length が禁止、205 の非空ボディは
/// `ForbiddenBodyFor205`、205 では前後の OWS を除いた Content-Length が `0` の場合のみ許可、205 の Transfer-Encoding は
/// 禁止のままである。
///
/// # CONNECT 2xx レスポンスについて
///
/// RFC 9110 Section 9.3.6 により、CONNECT リクエストへの 2xx レスポンスには
/// Transfer-Encoding / Content-Length を含めてはならない (MUST NOT)。
/// Content-Length については Section 8.6、Transfer-Encoding については
/// RFC 9112 Section 6.1 にも同趣旨の規定がある。
/// しかし、エンコーダーはリクエストメソッドの情報を持たないため、この制約は
/// 呼び出し側アプリケーションの責務とする。CONNECT 2xx の `body=None` レスポンスを
/// 再エンコードする場合は、呼び出し側が `omit_body(true)` または
/// `encode_response_headers` で Content-Length の自動付与を避け、
/// Transfer-Encoding / Content-Length ヘッダーを持たないことを保証する。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 8.6 / Section 9.3.6 /
/// Section 10.1.4 / Section 15.3.6 と RFC 9112 Section 6.1 / Section 6.3 /
/// Section 7.1 / Section 7.2 に基づく。将来の RFC 改訂や erratum で規則が
/// 変更される可能性がある。
pub fn encode_response(response: &Response) -> Result<Vec<u8>, EncodeError> {
    // フィールドバリデーション
    validate_response_fields(response)?;

    // Transfer-Encoding の構文検証。レスポンスでは chunked 以外も
    // close-delimited として許可される。
    let transfer_encoding_result = transfer_encoding_for_response(HttpHead::headers(response))?;

    // RFC 9112 Section 6.2: Transfer-Encoding と Content-Length の同時送信は禁止
    if response.has_header("Transfer-Encoding") && response.has_header("Content-Length") {
        return Err(EncodeError::ConflictingTransferEncodingAndContentLength);
    }

    // RFC 9112 Section 6.1: 1xx / 204 レスポンスに Transfer-Encoding は禁止
    let is_1xx_or_204 =
        (100..200).contains(&response.status_code()) || response.status_code() == 204;
    if is_1xx_or_204 && response.has_header("Transfer-Encoding") {
        return Err(EncodeError::ForbiddenTransferEncoding {
            status_code: response.status_code(),
        });
    }

    // RFC 9110 Section 8.6: 1xx / 204 レスポンスに Content-Length は禁止
    if is_1xx_or_204 && response.has_header("Content-Length") {
        return Err(EncodeError::ForbiddenContentLength {
            status_code: response.status_code(),
        });
    }

    // RFC 9110 Section 15.3.6: 205 Reset Content はボディを生成してはならない
    // body == Some(non-empty) のときのみ違反。Some(vec![]) と None は許容する。
    if response.status_code() == 205 {
        if response.body_bytes().is_some_and(|b| !b.is_empty()) {
            return Err(EncodeError::ForbiddenBodyFor205);
        }
        if response.has_header("Transfer-Encoding") {
            return Err(EncodeError::ForbiddenTransferEncoding { status_code: 205 });
        }
        // RFC 9110 Section 15.3.6: 205 は content を生成してはならない。
        // 既存実装は 205 の Content-Length を 0 に限定する
        // (RFC 9110 Section 8.6 に 205 固有の Content-Length 制約はない)。
        // 本実装は本リリース時点の RFC 9110 Section 15.3.6 に基づく。
        // 将来の RFC 改訂や erratum で規則が変更される可能性がある。
        // OWS は SP / HTAB のみ (RFC 9110 Section 5.6.3) なので trim_ows を使う。
        // str::trim() は NBSP (U+00A0) 等の Unicode 空白も除去するため、
        // 防御層の一貫性を確保する目的で trim_ows に統一する。
        if let Some(cl) = response.get_header("Content-Length")
            && trim_ows(cl) != "0"
        {
            return Err(EncodeError::ForbiddenContentLength { status_code: 205 });
        }
    }

    let body_will_be_encoded =
        response_status_has_body(response.status_code()) && !response.is_body_omitted();

    // Content-Length を検証する。304 でも ABNF 検証と重複ヘッダー行の拒否を行い、
    // ボディ長との一致検証は message body を持つステータスに限る
    // (詳細は `validate_response_content_length` の doc を参照)。
    validate_response_content_length(response)?;

    // RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 完全一致以外で拒否する
    validate_transfer_encoding_version(HttpHead::headers(response), HttpHead::version(response))?;

    let mut buf = allocate_encode_buffer(estimate_response_capacity(response));

    // ステータス行: VERSION SP STATUS-CODE SP REASON-PHRASE CRLF
    buf.extend_from_slice(HttpHead::version(response).as_bytes());
    buf.push(b' ');
    write_usize_decimal(&mut buf, response.status_code() as usize);
    buf.push(b' ');
    buf.extend_from_slice(response.reason_phrase().as_bytes());
    buf.extend_from_slice(b"\r\n");

    for (name, value) in HttpHead::headers(response) {
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(b": ");
        buf.extend_from_slice(value.as_bytes());
        buf.extend_from_slice(b"\r\n");
    }

    // Content-Length 自動付与
    // body=None でもボディを許すステータスでは Content-Length: 0 を付与し、
    // 1xx / 204 / 304 と omit_body(true) + 空ボディでは付与しない
    // (詳細は `should_auto_emit_content_length_for_response` の doc を参照する)。
    // 容量見積もりと判定ロジックを統一するため、`should_auto_emit_content_length_for_response`
    // を介して判定する (条件がずれると過小確保で再確保が発生する)
    if should_auto_emit_content_length_for_response(response) {
        let len = response.body_bytes().map(<[u8]>::len).unwrap_or(0);
        buf.extend_from_slice(b"Content-Length: ");
        write_usize_decimal(&mut buf, len);
        buf.extend_from_slice(b"\r\n");
    }

    // ヘッダー終端の空行
    buf.extend_from_slice(b"\r\n");

    // RFC 9110 Section 6.4.1: 1xx/204/304 はボディを含めてはならない
    // HEAD レスポンスでは omit_body: true としてボディ送信を抑止する
    if body_will_be_encoded {
        match transfer_encoding_result {
            TransferEncodingResult::Chunked => {
                // TE が chunked の場合、body の有無に関わらず終端チャンクまで
                // エンコードする。body が None / 空でも終端チャンクを送る。
                let body = response.body_bytes().unwrap_or(&[]);
                buf.extend_from_slice(&encode_chunks(&[body]));
            }
            TransferEncodingResult::Other | TransferEncodingResult::None => {
                // chunked 以外の TE は close-delimited であり、body は生のまま送る。
                // 呼び出し側は接続を close する責務を持つ。
                if let Some(body) = response.body_bytes() {
                    buf.extend_from_slice(body);
                }
            }
        }
    }

    Ok(buf)
}

impl Request {
    /// リクエストをバイト列にエンコード
    ///
    /// 構築時バリデーションで弾かれる構文上の不正値を含まない Request でも、
    /// 意味論的な RFC 違反 (Host 欠落、Content-Length 不一致、Transfer-Encoding と
    /// Content-Length の競合等) は encode 時に検出され `Err` を返す。
    ///
    /// RFC 9112 Section 3.2: HTTP/1.1 リクエストには Host ヘッダーが必須
    /// RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 完全一致の version でのみ許可
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        encode_request(self)
    }
}

impl Response {
    /// レスポンスをバイト列にエンコード
    ///
    /// 構築時バリデーションで弾かれる構文上の不正値を含まない Response でも、
    /// 意味論的な RFC 違反 (Content-Length 不一致、1xx/204 への Transfer-Encoding 等)
    /// は encode 時に検出され `Err` を返す。
    ///
    /// `body=None` のレスポンスでは、ボディを許すステータスかつ Content-Length /
    /// Transfer-Encoding なし、`omit_body(true)` でない場合に `Content-Length: 0` を
    /// 自動付与する。詳細と HEAD / CONNECT 2xx の再エンコード注意は `encode_response` の
    /// doc を参照。
    ///
    /// RFC 9112 Section 6.1: 1xx / 204 レスポンスに Transfer-Encoding を含めてはならない
    /// RFC 9112 Section 6.2: Transfer-Encoding と Content-Length は同時に送信してはならない
    /// RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 完全一致の version でのみ許可
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        encode_response(self)
    }
}

/// Chunked Transfer Encoding 用のチャンクをエンコード
///
/// データを HTTP chunked 形式にエンコードします。
/// 空のデータを渡すと終端チャンク (0\r\n\r\n) を生成します。
pub fn encode_chunk(data: &[u8]) -> Vec<u8> {
    if data.is_empty() {
        // 終端チャンク
        let mut buf = Vec::with_capacity(5);
        buf.extend_from_slice(b"0\r\n\r\n");
        return buf;
    }

    // 1 チャンクは `hex(最大 16) + CRLF(2) + data + CRLF(2) = data.len() + 20` バイト
    // 攻撃者制御の `data.len()` で wraparound を起こさないよう checked_add でフォールバック
    let cap = data.len().checked_add(20);
    let mut buf = match cap {
        Some(c) => Vec::with_capacity(c),
        None => Vec::new(),
    };

    // チャンクサイズ (16進数)
    write_hex_usize(&mut buf, data.len());
    buf.extend_from_slice(b"\r\n");
    // チャンクデータ
    buf.extend_from_slice(data);
    // CRLF
    buf.extend_from_slice(b"\r\n");

    buf
}

/// 複数のデータを chunked 形式でエンコード
///
/// すべてのチャンクを結合し、終端チャンクも追加します。
pub fn encode_chunks(chunks: &[&[u8]]) -> Vec<u8> {
    // 容量見積もり: 各チャンク `data.len() + 20` の総和 + 終端チャンク 5 バイト
    // 攻撃者制御のサイズで wraparound しないよう checked_add でフォールバックする
    let cap = encode_chunks_capacity(chunks);
    let mut buf = match cap {
        Some(c) => Vec::with_capacity(c),
        None => Vec::new(),
    };

    for chunk in chunks {
        // 空チャンクは zero-length chunk (last-chunk) と同じ意味になるため、
        // ここでは出力せず、末尾の終端チャンクだけを送る。
        if chunk.is_empty() {
            continue;
        }
        write_hex_usize(&mut buf, chunk.len());
        buf.extend_from_slice(b"\r\n");
        buf.extend_from_slice(chunk);
        buf.extend_from_slice(b"\r\n");
    }

    // 終端チャンク
    buf.extend_from_slice(b"0\r\n\r\n");

    buf
}

/// `encode_chunks` の出力容量を `checked_add` で見積もる
/// オーバーフロー時は `None` を返し、呼び出し側は `Vec::new()` にフォールバックする
fn encode_chunks_capacity(chunks: &[&[u8]]) -> Option<usize> {
    let mut total: usize = 0;
    for chunk in chunks {
        let per = chunk.len().checked_add(20)?;
        total = total.checked_add(per)?;
    }
    total.checked_add(5)
}

/// リクエストヘッダーのみをエンコード (ボディなし)
///
/// Chunked Transfer Encoding を使う場合に便利です。
/// ヘッダー送信後に `encode_chunk` でボディを送信できます。
///
/// RFC 9112 Section 3.2: HTTP/1.1 リクエストには Host ヘッダーが必須
/// RFC 9112 Section 6.2: Transfer-Encoding と Content-Length は同時に送信してはならない
/// Transfer-Encoding の未対応コーディングと chunked が最終でない値は
/// `InvalidHeaderValue` で拒否する。HTTP/1.1 の非 CONNECT リクエストでは
/// `gzip, chunked` を `Error::UnsupportedTransferCoding` の Display、`gzip` や
/// `chunked, gzip` を framing fault のメッセージにし、CONNECT と HTTP/1.1 以外では
/// 既存の unsupported coding メッセージを維持する。空の Transfer-Encoding は
/// `empty or unsupported Transfer-Encoding` になる。パラメータ ABNF 違反、
/// chunked と圧縮コーディングのパラメータ、送信者として禁止された BWS も
/// `InvalidHeaderValue` になる。
/// Transfer-Encoding ヘッダーは HTTP/1.1 完全一致以外の version では拒否する
/// (RFC 9112 Section 6.1)。
///
/// # CONNECT リクエスト
///
/// RFC 9110 Section 9.3.6 に従い、CONNECT リクエストはヘッダーのみ、単一の
/// `Content-Length: 0` ヘッダー、空ボディだけを受理する。Transfer-Encoding、
/// 0 以外の Content-Length、空でないボディはエラーになる。複数の Content-Length
/// ヘッダー行は同じ値でも `DuplicateContentLength` (重複を検出するまでの行に
/// ABNF 違反または u64 として解釈できない値がある場合は `InvalidContentLengthValue`)、
/// カンマ区切り `0, 0` は `InvalidContentLengthValue`、Transfer-Encoding の未対応
/// coding や空値は `InvalidHeaderValue` になる。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 9.3.6 / Section 10.1.4 と
/// RFC 9112 Section 6.1 / Section 7.1 / Section 7.2 に基づく。将来の RFC 改訂や
/// erratum で規則が変更される可能性がある。
pub fn encode_request_headers(request: &Request) -> Result<Vec<u8>, EncodeError> {
    // フィールドバリデーション
    validate_request_fields(request)?;

    // RFC 9110 Section 4.2.4: http/https URI の userinfo を拒否する
    reject_http_userinfo(request.uri())?;

    // RFC 9110 Section 4.2.1/4.2.2: http/https URI の空 host を拒否する
    reject_http_empty_host(request.uri())?;

    // Host ヘッダーの詳細バリデーション
    validate_host_header(request)?;

    // Transfer-Encoding の構文検証と分類。リクエストでは chunked のみ許可する。
    // ヘッダーのみのエンコードでは chunked フレーミングの有無を使わない。
    transfer_encoding_for_request(request)?;

    // RFC 9112 Section 6.2: Transfer-Encoding と Content-Length の同時送信は禁止
    if request.has_header("Transfer-Encoding") && request.has_header("Content-Length") {
        return Err(EncodeError::ConflictingTransferEncodingAndContentLength);
    }

    // Content-Length の ABNF 検証と重複ヘッダー行の拒否
    let content_length = if !request.has_header("Transfer-Encoding") {
        validate_content_length_headers(HttpHead::headers(request))?
    } else {
        None
    };

    // RFC 9110 Section 9.3.6: CONNECT リクエストに content を含む入力を拒否する
    validate_connect_request_framing(request, content_length)?;

    // RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 完全一致以外で拒否する
    validate_transfer_encoding_version(HttpHead::headers(request), request.version())?;

    // Content-Length の値とボディ長の整合性を検証
    // CONNECT でここに到達するのは Content-Length: 0 と空ボディの組み合わせだけなので
    // この検証は必ず成功する。
    if let Some(header_value) = content_length {
        let body_length = request.body_bytes().map(<[u8]>::len).unwrap_or(0) as u64;
        if header_value != body_length {
            return Err(EncodeError::ContentLengthMismatch {
                header_value,
                body_length,
            });
        }
    }

    let mut buf = Vec::new();

    // リクエスト行: METHOD SP URI SP VERSION CRLF
    buf.extend_from_slice(request.method().as_bytes());
    buf.push(b' ');
    buf.extend_from_slice(request.uri().as_bytes());
    buf.push(b' ');
    buf.extend_from_slice(request.version().as_bytes());
    buf.extend_from_slice(b"\r\n");

    for (name, value) in HttpHead::headers(request) {
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(b": ");
        buf.extend_from_slice(value.as_bytes());
        buf.extend_from_slice(b"\r\n");
    }

    // ヘッダー終端の空行
    buf.extend_from_slice(b"\r\n");

    Ok(buf)
}

/// レスポンスヘッダーのみをエンコード (ボディなし)
///
/// Chunked Transfer Encoding を使う場合に便利です。
/// ヘッダー送信後に `encode_chunk` でボディを送信できます。
///
/// RFC 9112 Section 6.1: 1xx / 204 レスポンスに Transfer-Encoding を含めてはならない
/// RFC 9112 Section 6.2: Transfer-Encoding と Content-Length は同時に送信してはならない
/// Transfer-Encoding ヘッダーは HTTP/1.1 完全一致以外の version では拒否する
/// (RFC 9112 Section 6.1)。
/// パラメータ ABNF 違反、chunked と圧縮コーディングのパラメータ、送信者として禁止された
/// BWS は `InvalidHeaderValue` で拒否する。
/// Transfer-Encoding の構文検証が通った場合、1xx / 204 / 205 の禁止は version 検査より先に判定する。
/// 1xx / 204 は RFC 9112 Section 6.1、
/// 205 は RFC 9110 Section 15.3.6 の content 禁止に基づく本実装の制約として
/// Transfer-Encoding を拒否する。205 はボディを見ないため `ForbiddenTransferEncoding` になる。
///
/// 本関数は Content-Length を自動付与しない。`body=None` 200 でも Content-Length を
/// 付与しない点が `encode_response` の `body=None` 自動付与と異なる。
/// 既存の Content-Length は `encode_response` と同じ検証を受ける (1xx / 204 の禁止、
/// 205 の 0 以外の禁止と 304 の例外を含む。詳細は `encode_response` の doc を参照する)。
///
/// # CONNECT 2xx レスポンスについて
///
/// RFC 9110 Section 9.3.6 により、CONNECT リクエストへの 2xx レスポンスには
/// Transfer-Encoding / Content-Length を含めてはならない (MUST NOT)。
/// Content-Length については Section 8.6、Transfer-Encoding については
/// RFC 9112 Section 6.1 にも同趣旨の規定がある。
/// 本関数は Content-Length を自動付与しないが、既存の Transfer-Encoding /
/// Content-Length ヘッダーはそのまま出力するため、呼び出し側が両方を持たないことを
/// 保証する。
///
/// 本実装は本リリース時点の RFC 9110 Section 5.6.3 / Section 8.6 / Section 9.3.6 /
/// Section 10.1.4 / Section 15.3.6 と RFC 9112 Section 6.1 / Section 6.3 /
/// Section 7.1 / Section 7.2 に基づく。将来の RFC 改訂や erratum で規則が
/// 変更される可能性がある。
pub fn encode_response_headers(response: &Response) -> Result<Vec<u8>, EncodeError> {
    // フィールドバリデーション
    validate_response_fields(response)?;

    // Transfer-Encoding の構文検証。レスポンスでは chunked 以外も
    // close-delimited として許可される。
    transfer_encoding_for_response(HttpHead::headers(response))?;

    // RFC 9112 Section 6.2: Transfer-Encoding と Content-Length の同時送信は禁止
    if response.has_header("Transfer-Encoding") && response.has_header("Content-Length") {
        return Err(EncodeError::ConflictingTransferEncodingAndContentLength);
    }

    // RFC 9112 Section 6.1: 1xx / 204 レスポンスに Transfer-Encoding は禁止
    let is_1xx_or_204 =
        (100..200).contains(&response.status_code()) || response.status_code() == 204;
    if is_1xx_or_204 && response.has_header("Transfer-Encoding") {
        return Err(EncodeError::ForbiddenTransferEncoding {
            status_code: response.status_code(),
        });
    }

    // RFC 9110 Section 8.6: 1xx / 204 レスポンスに Content-Length は禁止
    if is_1xx_or_204 && response.has_header("Content-Length") {
        return Err(EncodeError::ForbiddenContentLength {
            status_code: response.status_code(),
        });
    }

    // 205 は RFC 9110 Section 15.3.6 の content 禁止に基づく既存実装の制約として
    // Transfer-Encoding を拒否する (RFC 9112 Section 6.1 の禁止対象は 1xx / 204 と CONNECT 2xx)。
    if response.status_code() == 205 && response.has_header("Transfer-Encoding") {
        return Err(EncodeError::ForbiddenTransferEncoding { status_code: 205 });
    }

    // RFC 9110 Section 15.3.6: 205 は content を生成してはならない。
    // 既存実装は 205 の Content-Length を 0 に限定する
    // (RFC 9110 Section 8.6 に 205 固有の Content-Length 制約はない)。
    // 本実装は本リリース時点の RFC 9110 Section 15.3.6 に基づく。
    // 将来の RFC 改訂や erratum で規則が変更される可能性がある。
    // OWS は SP / HTAB のみ (RFC 9110 Section 5.6.3) なので trim_ows を使う。
    // str::trim() は NBSP (U+00A0) 等の Unicode 空白も除去するため、
    // 防御層の一貫性を確保する目的で trim_ows に統一する。
    if response.status_code() == 205
        && let Some(cl) = response.get_header("Content-Length")
        && trim_ows(cl) != "0"
    {
        return Err(EncodeError::ForbiddenContentLength { status_code: 205 });
    }

    // Content-Length を検証する。304 でも ABNF 検証と重複ヘッダー行の拒否を行い、
    // ボディ長との一致検証は message body を持つステータスに限る
    // (詳細は `validate_response_content_length` の doc を参照)。
    validate_response_content_length(response)?;

    // RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 完全一致以外で拒否する
    validate_transfer_encoding_version(HttpHead::headers(response), HttpHead::version(response))?;

    let mut buf = Vec::new();

    // ステータス行: VERSION SP STATUS-CODE SP REASON-PHRASE CRLF
    buf.extend_from_slice(HttpHead::version(response).as_bytes());
    buf.push(b' ');
    write_usize_decimal(&mut buf, response.status_code() as usize);
    buf.push(b' ');
    buf.extend_from_slice(response.reason_phrase().as_bytes());
    buf.extend_from_slice(b"\r\n");

    for (name, value) in HttpHead::headers(response) {
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(b": ");
        buf.extend_from_slice(value.as_bytes());
        buf.extend_from_slice(b"\r\n");
    }

    // ヘッダー終端の空行
    buf.extend_from_slice(b"\r\n");

    Ok(buf)
}

impl Request {
    /// ヘッダーのみをエンコード (Chunked Transfer Encoding 用)
    ///
    /// 構築時バリデーションで弾かれる構文上の不正値を含まない Request でも、
    /// 意味論的な RFC 違反 (Host 欠落、Transfer-Encoding と Content-Length の競合等) は
    /// encode 時に検出され `Err` を返す。
    ///
    /// RFC 9112 Section 3.2: HTTP/1.1 リクエストには Host ヘッダーが必須
    /// RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 完全一致の version でのみ許可
    pub fn encode_headers(&self) -> Result<Vec<u8>, EncodeError> {
        encode_request_headers(self)
    }
}

impl Response {
    /// ヘッダーのみをエンコード (Chunked Transfer Encoding 用)
    ///
    /// RFC 違反のヘッダー組み合わせがある場合は encode 時に検出され `Err` を返す。
    /// Content-Length は自動付与しない。詳細は `encode_response_headers` の doc を
    /// 参照する。
    ///
    /// RFC 9112 Section 6.1: 1xx / 204 レスポンスに Transfer-Encoding を含めてはならない
    /// RFC 9112 Section 6.2: Transfer-Encoding と Content-Length は同時に送信してはならない
    /// RFC 9112 Section 6.1: Transfer-Encoding は HTTP/1.1 完全一致の version でのみ許可
    pub fn encode_headers(&self) -> Result<Vec<u8>, EncodeError> {
        encode_response_headers(self)
    }
}

/// レスポンスエンコーダー (圧縮対応)
///
/// # 型パラメータ
///
/// - `C`: 圧縮器の型。デフォルトは `NoCompression`（圧縮なし）。
///
/// # 使い方
///
/// ## 圧縮なし（既存 API 互換）
///
/// ```rust
/// use shiguredo_http11::ResponseEncoder;
///
/// let encoder = ResponseEncoder::new();
/// ```
///
/// ## 圧縮あり
///
/// ```ignore
/// use shiguredo_http11::ResponseEncoder;
///
/// let mut encoder = ResponseEncoder::with_compressor(GzipCompressor::new());
/// let mut output = vec![0u8; 8192];
/// let status = encoder.compress_body(body_data, &mut output)?;
/// // output[..status.produced()] に圧縮データ
/// ```
#[derive(Debug)]
pub struct ResponseEncoder<C: Compressor = NoCompression> {
    compressor: C,
}

impl Default for ResponseEncoder<NoCompression> {
    fn default() -> Self {
        Self::new()
    }
}

impl ResponseEncoder<NoCompression> {
    /// 新しいエンコーダーを作成
    pub fn new() -> Self {
        Self {
            compressor: NoCompression::new(),
        }
    }
}

impl<C: Compressor> ResponseEncoder<C> {
    /// 圧縮器付きでエンコーダーを作成
    pub fn with_compressor(compressor: C) -> Self {
        Self { compressor }
    }

    /// ボディを圧縮（ストリーミング）
    ///
    /// # 引数
    /// - `input`: 圧縮する入力データ
    /// - `output`: 圧縮データを書き込む出力バッファ
    ///
    /// # 戻り値
    /// - `Continue`: 処理継続中、入力がすべて消費された
    /// - `OutputFull`: 出力バッファが満杯、再度呼び出す必要あり
    pub fn compress_body(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        self.compressor.compress(input, output)
    }

    /// 圧縮を終了
    ///
    /// 残りの圧縮データをフラッシュする。
    ///
    /// # 引数
    /// - `output`: 残りの圧縮データを書き込む出力バッファ
    ///
    /// # 戻り値
    /// - `Complete`: 圧縮完了
    /// - `OutputFull`: 出力バッファが満杯、再度呼び出す必要あり
    pub fn finish(&mut self, output: &mut [u8]) -> Result<CompressionStatus, CompressionError> {
        self.compressor.finish(output)
    }

    /// 圧縮器をリセット
    pub fn reset(&mut self) {
        self.compressor.reset();
    }
}

/// リクエストエンコーダー (圧縮対応)
///
/// # 型パラメータ
///
/// - `C`: 圧縮器の型。デフォルトは `NoCompression`（圧縮なし）。
///
/// # 使い方
///
/// ## 圧縮なし（既存 API 互換）
///
/// ```rust
/// use shiguredo_http11::RequestEncoder;
///
/// let encoder = RequestEncoder::new();
/// ```
///
/// ## 圧縮あり
///
/// ```ignore
/// use shiguredo_http11::RequestEncoder;
///
/// let mut encoder = RequestEncoder::with_compressor(GzipCompressor::new());
/// let mut output = vec![0u8; 8192];
/// let status = encoder.compress_body(body_data, &mut output)?;
/// // output[..status.produced()] に圧縮データ
/// ```
#[derive(Debug)]
pub struct RequestEncoder<C: Compressor = NoCompression> {
    compressor: C,
}

impl Default for RequestEncoder<NoCompression> {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestEncoder<NoCompression> {
    /// 新しいエンコーダーを作成
    pub fn new() -> Self {
        Self {
            compressor: NoCompression::new(),
        }
    }
}

impl<C: Compressor> RequestEncoder<C> {
    /// 圧縮器付きでエンコーダーを作成
    pub fn with_compressor(compressor: C) -> Self {
        Self { compressor }
    }

    /// ボディを圧縮（ストリーミング）
    ///
    /// # 引数
    /// - `input`: 圧縮する入力データ
    /// - `output`: 圧縮データを書き込む出力バッファ
    ///
    /// # 戻り値
    /// - `Continue`: 処理継続中、入力がすべて消費された
    /// - `OutputFull`: 出力バッファが満杯、再度呼び出す必要あり
    pub fn compress_body(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<CompressionStatus, CompressionError> {
        self.compressor.compress(input, output)
    }

    /// 圧縮を終了
    ///
    /// 残りの圧縮データをフラッシュする。
    ///
    /// # 引数
    /// - `output`: 残りの圧縮データを書き込む出力バッファ
    ///
    /// # 戻り値
    /// - `Complete`: 圧縮完了
    /// - `OutputFull`: 出力バッファが満杯、再度呼び出す必要あり
    pub fn finish(&mut self, output: &mut [u8]) -> Result<CompressionStatus, CompressionError> {
        self.compressor.finish(output)
    }

    /// 圧縮器をリセット
    pub fn reset(&mut self) {
        self.compressor.reset();
    }
}

/// 容量見積もりが実際の出力長以上であることを検証する内部テスト
///
/// `estimate_request_capacity` / `estimate_response_capacity` はプライベート関数なので
/// 外部テストから直接呼べない。このモジュールに置くことで容量見積もりの正しさを
/// 確実に担保する (過小確保で再確保が起きると最適化の意味を失うため)。
#[cfg(test)]
mod capacity_tests {
    use super::*;
    use crate::header_name::HeaderName;
    use crate::method::Method;
    use crate::request::Request;
    use crate::response::Response;
    use crate::status_code::StatusCode;

    fn assert_request_capacity_sufficient(req: &Request) {
        let est = estimate_request_capacity(req).expect("容量見積もりがオーバーフロー");
        let out = encode_request(req).expect("エンコード失敗");
        assert!(
            est >= out.len(),
            "見積もり {} < 出力 {}: req={req:?}",
            est,
            out.len(),
        );
    }

    fn assert_response_capacity_sufficient(res: &Response) {
        let est = estimate_response_capacity(res).expect("容量見積もりがオーバーフロー");
        let out = encode_response(res).expect("エンコード失敗");
        assert!(
            est >= out.len(),
            "見積もり {} < 出力 {}: res={res:?}",
            est,
            out.len(),
        );
    }

    #[test]
    fn test_request_capacity_simple_get() {
        let req = Request::new(Method::GET, "/")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)");
        assert_request_capacity_sufficient(&req);
    }

    #[test]
    fn test_request_capacity_post_with_body_auto_content_length() {
        let req = Request::new(Method::POST, "/api")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)")
            .body(b"hello world".to_vec());
        assert_request_capacity_sufficient(&req);
    }

    #[test]
    fn test_request_capacity_post_with_explicit_content_length() {
        let req = Request::new(Method::POST, "/api")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Content-Length"), "11")
            .expect("エンコードは成功するはず (実装バグ)")
            .body(b"hello world".to_vec());
        assert_request_capacity_sufficient(&req);
    }

    #[test]
    fn test_request_capacity_post_with_transfer_encoding_no_auto() {
        let req = Request::new(Method::POST, "/api")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("エンコードは成功するはず (実装バグ)")
            .body(b"hello".to_vec());
        assert_request_capacity_sufficient(&req);
    }

    #[test]
    fn test_request_capacity_many_headers() {
        let mut req = Request::new(Method::GET, "/")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)");
        for i in 0..50 {
            req = req
                .header(
                    HeaderName::new(alloc::format!("x-custom-{i}"))
                        .expect("エンコードは成功するはず (実装バグ)"),
                    alloc::format!("value-{i}-with-some-padding"),
                )
                .expect("エンコードは成功するはず (実装バグ)");
        }
        assert_request_capacity_sufficient(&req);
    }

    #[test]
    fn test_request_capacity_empty_body_auto_content_length_zero() {
        let req = Request::new(Method::POST, "/")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)")
            .body(Vec::new());
        assert_request_capacity_sufficient(&req);
    }

    #[test]
    fn test_request_capacity_no_body() {
        let req = Request::new(Method::GET, "/path/to/resource?q=1")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)");
        assert_request_capacity_sufficient(&req);
    }

    #[test]
    fn test_response_capacity_simple_ok() {
        let res = Response::with_status(StatusCode::OK).body(b"hello".to_vec());
        assert_response_capacity_sufficient(&res);
    }

    #[test]
    fn test_response_capacity_no_body_status() {
        // 1xx / 204 / 304 は body を含めない
        for &code in &[100u16, 204, 304] {
            let res = Response::new(code, "Reason").expect("エンコードは成功するはず (実装バグ)");
            assert_response_capacity_sufficient(&res);
        }
    }

    #[test]
    fn test_response_capacity_body_none_auto_content_length() {
        // body=None でもボディを許すステータス (205 を含む) では Content-Length: 0 を
        // 自動付与するため、その分の容量を見積もる
        for &code in &[200u16, 205, 400, 500] {
            let res = Response::new(code, "Reason").expect("エンコードは成功するはず (実装バグ)");
            assert_response_capacity_sufficient(&res);
        }
    }

    #[test]
    fn test_response_capacity_omit_body_with_content_length() {
        let res = Response::with_status(StatusCode::OK)
            .header(HeaderName::from_static(b"Content-Length"), "100")
            .expect("エンコードは成功するはず (実装バグ)")
            .omit_body(true);
        assert_response_capacity_sufficient(&res);
    }

    #[test]
    fn test_response_capacity_with_transfer_encoding() {
        let res = Response::with_status(StatusCode::OK)
            .header(HeaderName::from_static(b"Transfer-Encoding"), "chunked")
            .expect("エンコードは成功するはず (実装バグ)");
        assert_response_capacity_sufficient(&res);
    }

    #[test]
    fn test_response_capacity_many_headers() {
        let mut res = Response::with_status(StatusCode::OK).body(vec![b'X'; 1024]);
        for i in 0..50 {
            res = res
                .header(
                    HeaderName::new(alloc::format!("x-custom-{i}"))
                        .expect("エンコードは成功するはず (実装バグ)"),
                    alloc::format!("value-{i}-with-some-padding"),
                )
                .expect("エンコードは成功するはず (実装バグ)");
        }
        assert_response_capacity_sufficient(&res);
    }

    #[test]
    fn test_response_capacity_status_code_3_digit_boundary() {
        // status_code は 100..=599、見積もりは 3 桁固定なので過小確保にならない
        for &code in &[100u16, 200, 599] {
            let res = Response::new(code, "Phrase")
                .expect("エンコードは成功するはず (実装バグ)")
                .body(b"body".to_vec());
            assert_response_capacity_sufficient(&res);
        }
    }

    #[test]
    fn test_request_capacity_normal_input_does_not_panic() {
        // 巨大なヘッダー長をシミュレートするのは現実不可能なので、
        // ここではオーバーフロー時のフォールバックパス (`Vec::new()`) が
        // パニックしないことを通常入力で確認する。
        // 実際のオーバーフロー検出は fuzz_encode_request で網羅する。
        let req = Request::new(Method::GET, "/")
            .expect("エンコードは成功するはず (実装バグ)")
            .header(HeaderName::from_static(b"Host"), "example.com")
            .expect("エンコードは成功するはず (実装バグ)");
        let _ = encode_request(&req).expect("エンコードは成功するはず (実装バグ)");
    }
}

/// `validate_response_fields` の reason-phrase absent 経路のカバレッジ補填テスト。
///
/// 構築時バリデーション (`Response::new` / `with_version`) では空 reason_phrase は
/// 拒否されるため、`Response::from_raw_parts` (`pub(crate)`) 経由で空 reason_phrase
/// を持つ Response を構築し、`encode_response` が空文字列を absent として受理する
/// ことを確認する (reverse proxy の transparent forward 経路の RFC 9112 Section 4 準拠)。
///
/// 他の検証分岐 (status_code, header name, header value 等) は `from_raw_parts` の
/// `debug_assert!` 契約と `validate_response_fields` の検査が同等のため、debug ビルド
/// (テスト時) では `from_raw_parts` 側の `debug_assert!` で先に弾かれる。これらの分岐
/// は release ビルドの最終防御線として機能するが、debug テスト経路では到達不能。
#[cfg(test)]
mod validate_response_fields_tests {
    use super::*;
    use crate::response::Response;
    use alloc::string::ToString;

    #[test]
    fn test_validate_response_fields_empty_reason_phrase_is_accepted() {
        let res =
            Response::from_raw_parts("HTTP/1.1".to_string(), 200, String::new(), Vec::new(), None);
        let encoded = encode_response(&res).expect("エンコードは成功するはず (実装バグ)");
        // status-line は "HTTP/1.1 200 \r\n" (status-code の後に SP 1 個 + CRLF)
        assert!(encoded.starts_with(b"HTTP/1.1 200 \r\n"));
    }
}
