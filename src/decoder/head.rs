//! HTTP ヘッダー型の定義

use crate::error::{EncodeError, Error};
use crate::header_name::HeaderName;
use crate::method::Method;
use crate::status_code::StatusClass;
use crate::validate::{
    is_valid_field_value, is_valid_protocol_version, is_valid_reason_phrase,
    is_valid_request_target, is_valid_status_code, is_valid_token, trim_ows,
};
use alloc::string::String;
use alloc::vec::Vec;

/// HTTP ヘッダー操作のための共通トレイト
pub trait HttpHead {
    /// プロトコルバージョンを取得
    fn version(&self) -> &str;

    /// ヘッダーリストを取得
    fn headers(&self) -> &[(HeaderName, String)];

    /// ヘッダーを取得 (大文字小文字を区別しない)
    fn get_header(&self, name: &str) -> Option<&str> {
        self.headers()
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// 指定した名前のヘッダーをすべて取得
    fn get_headers(&self, name: &str) -> Vec<&str> {
        self.headers()
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// ヘッダーが存在するか確認
    fn has_header(&self, name: &str) -> bool {
        self.headers().iter().any(|(n, _)| n == name)
    }

    /// Connection ヘッダーの値を取得 (RFC 9110 Section 7.6.1)
    ///
    /// 最初の `Connection` ヘッダー値をそのままの `&str` で返す。
    /// カンマ区切りトークンリストの分割は行わない。
    /// 戻り値から自前でトークン分割する場合は `split(',')` を使用すること。
    /// `Connection` ヘッダーが存在しない場合は `None` を返す。
    fn connection(&self) -> Option<&str> {
        self.get_header("Connection")
    }

    /// キープアライブ接続かどうかを判定
    ///
    /// 判定ロジックは `Connection` ヘッダーのトークンリストを評価した後、
    /// プロトコルバージョンにフォールバックする:
    ///
    /// - RFC 9112 Section 9.3: 持続性の判定基準
    /// - RFC 9112 Section 9.6: close connection option の定義
    /// - RFC 9110 Section 7.6.1: Connection ヘッダーの定義
    /// - RFC 9110 Section 5.3: 複数ヘッダー行の結合規則
    ///
    /// 判定順序:
    ///
    /// 1. `Connection` ヘッダーのいずれかに `close` トークンが存在 → `false`
    ///    (`keep-alive` が同時に存在しても `close` が優先される)
    /// 2. `Connection` ヘッダーのいずれかに `keep-alive` トークンが存在 → `true`
    /// 3. それ以外 → `version` が `"HTTP/1.1"` 完全一致のときのみ `true`
    ///
    /// 注: HTTP/1.1 でも `Connection: close` が指定された場合は keep-alive にならない。
    /// HTTP/1.0 で `Connection: keep-alive` がない場合も keep-alive にならない。
    /// 本メソッドは HTTP プロトコルの persistent connection を判定する。RTSP
    /// (RFC 7826) など他プロトコルは persistent connection の意味論が異なるため、
    /// `RTSP/1.1` 等の version 文字列に対しては `Connection` ヘッダーで明示的に
    /// `keep-alive` が指定されない限り `false` を返す。RTSP の persistent
    /// connection 判定は上位層の責務である。
    /// RFC 9112 Section 9.3 の HTTP/1.0 keep-alive 持続に含まれる proxy 条件
    /// (recipient is not a proxy OR message is a response) は本メソッドでは区別しない。
    /// これは上位層の責務である。
    fn is_keep_alive(&self) -> bool {
        let mut has_keep_alive = false;
        // get_headers() を使わず headers().iter() で直接走査し allocation を回避する
        for (name, value) in self.headers() {
            if name != "Connection" {
                continue;
            }
            // カンマ区切りトークンリストとして解析
            // close トークンがあれば即座に false (close 優先)
            // OWS は SP / HTAB のみ (RFC 9110 Section 5.6.3) なので trim_ows を使う。
            // str::trim() は NBSP (U+00A0) 等の Unicode 空白も除去するため、
            // 前段プロキシ (ASCII OWS のみ) との解釈不一致で
            // HTTP Request Smuggling (CWE-444) の足場となる。
            for token in value.split(',') {
                let token = trim_ows(token);
                if token.eq_ignore_ascii_case("close") {
                    return false;
                }
                if token.eq_ignore_ascii_case("keep-alive") {
                    has_keep_alive = true;
                }
            }
        }

        if has_keep_alive {
            return true;
        }
        // HTTP/1.1 完全一致のみ persistent をデフォルトとする。
        // `ends_with("/1.1")` だと `RTSP/1.1` / `FOO/1.1` のような他プロトコルで
        // 誤って persistent 判定する経路が生じるため厳格化する。
        self.version() == "HTTP/1.1"
    }

    /// Content-Length ヘッダーの値を取得
    /// (RFC 9110 Section 8.6 / RFC 9112 Section 6.2)
    ///
    /// decoder 本体の `parse_content_length` を再利用し、OWS / カンマリスト /
    /// 複数行 / mismatched 値の解釈を decoder と統一する。
    ///
    /// 戻り値:
    /// - `Ok(None)`: `Content-Length` ヘッダーが存在しない
    /// - `Ok(Some(n))`: 単一値、または複数行で同値マージされた値
    /// - `Err(Error::InvalidData(...))`: 構文不正、mismatched 値、OWS 違反など
    ///   (HTTP Request Smuggling の兆候、呼出側は接続をクローズすべき)
    fn content_length(&self) -> Result<Option<u64>, Error> {
        crate::decoder::body::parse_content_length(self.headers())
    }

    /// Transfer-Encoding の最後が chunked かどうかを判定
    ///
    /// RFC 9112 Section 6.3: Transfer-Encoding の最後のエンコーディングが chunked
    /// であればメッセージボディは chunked フレーミングで転送される。
    ///
    /// `Transfer-Encoding: gzip, chunked` → true (最後が chunked)
    /// `Transfer-Encoding: chunked, gzip` → false (最後が chunked でない)
    /// `Transfer-Encoding: chunked` → true
    ///
    /// RFC 9110 Section 5.3: 複数の同名ヘッダーは結合して単一のリストとして扱う。
    fn is_chunked(&self) -> bool {
        // decoder の `parse_transfer_encoding_for_response` と同じ規則で検証する。
        // 不正な token、重複 chunked、chunked のパラメータは false を返す。
        let mut chunked_count = 0usize;
        let mut last_is_chunked = false;

        // get_headers() を使わず headers().iter() で直接走査し allocation を回避する
        for (name, value) in self.headers() {
            if name != "Transfer-Encoding" {
                continue;
            }
            // OWS は SP / HTAB のみ (RFC 9110 Section 5.6.3) なので trim_ows を使う。
            // str::trim() は NBSP (U+00A0) 等の Unicode 空白も除去するため、
            // 前段プロキシ (ASCII OWS のみ) との解釈不一致で
            // HTTP Request Smuggling (CWE-444) の足場となる。
            for token in value.split(',') {
                let token = trim_ows(token);
                if token.is_empty() {
                    continue;
                }
                let (base_coding, has_parameters) = match token.split_once(';') {
                    Some((base, _)) => (trim_ows(base), true),
                    None => (token, false),
                };
                if !is_valid_token(base_coding) {
                    return false;
                }
                if base_coding.eq_ignore_ascii_case("chunked") {
                    if has_parameters {
                        return false;
                    }
                    chunked_count += 1;
                    if chunked_count > 1 {
                        return false;
                    }
                    last_is_chunked = true;
                } else {
                    last_is_chunked = false;
                }
            }
        }
        chunked_count == 1 && last_is_chunked
    }
}

/// リクエストヘッダー（ボディなし）
///
/// `RequestDecoder::decode_headers` の戻り値として返される、デコード済みの
/// リクエストヘッダーを表す。フィールドは非公開で、`new` / `with_version` /
/// `header` 等のバリデート付き API 経由でのみ構築できる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestHead {
    /// HTTP メソッド (GET, POST, etc.)
    pub(crate) method: Method,
    /// リクエスト URI
    pub(crate) uri: String,
    /// プロトコルバージョン (HTTP/1.1、RTSP/1.0 等)
    pub(crate) version: String,
    /// ヘッダー
    pub(crate) headers: Vec<(HeaderName, String)>,
}

impl RequestHead {
    /// 新しい `RequestHead` を HTTP/1.1 で作成する (バリデート付き)
    ///
    /// テスト用途や、別経路で受信したヘッダー情報から `RequestHead` を構築したい
    /// 場合に利用する。`RequestDecoder` 経由で得た `RequestHead` には呼び出す
    /// 必要はない。
    pub fn new(
        method: impl TryInto<Method, Error: Into<EncodeError>>,
        uri: &str,
    ) -> Result<Self, EncodeError> {
        Self::with_version(method, uri, "HTTP/1.1")
    }

    /// 新しい `RequestHead` をバージョン指定付きで作成する (バリデート付き)
    ///
    /// HTTP の場合は RFC 9112 Section 2.3 の `HTTP-version` を厳格に検証する。
    /// RTSP など HTTP 以外のプロトコルバージョンは既存の受理範囲を維持する。
    ///
    /// 本実装は本リリース時点の RFC 9112 Section 2.3 に基づく。将来の RFC 改訂や
    /// erratum で HTTP-version の構文が変更される可能性がある。
    pub fn with_version(
        method: impl TryInto<Method, Error: Into<EncodeError>>,
        uri: &str,
        version: &str,
    ) -> Result<Self, EncodeError> {
        let method: Method = method.try_into().map_err(Into::into)?;
        if !is_valid_request_target(uri) {
            return Err(EncodeError::InvalidRequestTarget { uri: uri.into() });
        }
        if !is_valid_protocol_version(version) {
            return Err(EncodeError::InvalidVersion {
                version: version.into(),
            });
        }
        Ok(Self {
            method,
            uri: uri.into(),
            version: version.into(),
            headers: Vec::new(),
        })
    }

    /// ヘッダーを追加する (バリデート付き、ビルダー)
    pub fn header(
        mut self,
        name: impl TryInto<HeaderName, Error: Into<EncodeError>>,
        value: &str,
    ) -> Result<Self, EncodeError> {
        self.add_header(name, value)?;
        Ok(self)
    }

    /// ヘッダーを追加する (バリデート付き、可変借用)
    pub fn add_header(
        &mut self,
        name: impl TryInto<HeaderName, Error: Into<EncodeError>>,
        value: &str,
    ) -> Result<&mut Self, EncodeError> {
        let name: HeaderName = name.try_into().map_err(Into::into)?;
        if !is_valid_field_value(value) {
            return Err(EncodeError::InvalidHeaderValue {
                name: name.as_str().into(),
                value: value.into(),
            });
        }
        self.headers.push((name, value.into()));
        Ok(self)
    }

    /// HTTP メソッドを取得
    #[must_use]
    pub fn method(&self) -> &str {
        self.method.as_str()
    }

    /// リクエスト URI を取得
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// プロトコルバージョンを取得 (例: `"HTTP/1.1"`)。
    ///
    /// HTTP の場合は RFC 9112 Section 2.3 HTTP-version。RTSP など HTTP 以外の
    /// プロトコルバージョンも保持する。
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// ヘッダーリストを取得。
    ///
    /// RFC 9110 Section 5。順序は受信順を保持する。
    #[must_use]
    pub fn headers(&self) -> &[(HeaderName, String)] {
        &self.headers
    }

    /// 所有している Method を消費して取り出す
    #[must_use]
    pub fn into_method(self) -> Method {
        self.method
    }

    /// 所有している URI を消費して取り出す
    #[must_use]
    pub fn into_uri(self) -> String {
        self.uri
    }

    /// 所有しているプロトコルバージョンを消費して取り出す
    #[must_use]
    pub fn into_version(self) -> String {
        self.version
    }

    /// 所有しているヘッダーを消費して取り出す
    #[must_use]
    pub fn into_headers(self) -> Vec<(HeaderName, String)> {
        self.headers
    }

    /// 全フィールドを消費してタプルで取り出す
    ///
    /// 戻り値: `(method: Method, uri: String, version: String, headers: Vec<(HeaderName, String)>)`
    #[must_use]
    pub fn into_parts(self) -> (Method, String, String, Vec<(HeaderName, String)>) {
        (self.method, self.uri, self.version, self.headers)
    }

    /// `RequestDecoder` 内部からの構築用 (バリデーションスキップ)
    ///
    /// `RequestDecoder::decode_headers` は start-line / ヘッダーをデコード時に
    /// 各フィールドをバリデート済み (`is_valid_token` / `is_valid_request_target` /
    /// `is_valid_protocol_version` / `is_valid_header_name` / `is_valid_field_value`)
    /// であるため、ここで再検証は不要。
    ///
    /// 命名は標準ライブラリの unsafe 慣習 (`Vec::from_raw_parts` 等) と表面的に
    /// 衝突するが、本関数は unsafe ではない (整合性責任が呼出側にある点だけが
    /// 共通)。
    pub(crate) fn from_validated_parts(
        method: Method,
        uri: String,
        version: String,
        headers: Vec<(HeaderName, String)>,
    ) -> Self {
        debug_assert!(
            is_valid_request_target(&uri),
            "uri must be valid request-target"
        );
        debug_assert!(
            is_valid_protocol_version(&version),
            "version must be valid protocol version"
        );
        for (_, value) in &headers {
            debug_assert!(is_valid_field_value(value), "header value must be valid");
        }
        Self {
            method,
            uri,
            version,
            headers,
        }
    }
}

impl HttpHead for RequestHead {
    fn version(&self) -> &str {
        &self.version
    }

    fn headers(&self) -> &[(HeaderName, String)] {
        &self.headers
    }
}

/// レスポンスヘッダー（ボディなし）
///
/// `ResponseDecoder::decode_headers` の戻り値として返される、デコード済みの
/// レスポンスヘッダーを表す。フィールドは非公開で、`new` / `with_version` /
/// `header` 等のバリデート付き API 経由でのみ構築できる。これにより
/// `status_code` の不変条件 (RFC 9110 Section 15: 100..=599) が型レベルで
/// 保証され、`status_class()` の panic 経路を塞ぐ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseHead {
    /// プロトコルバージョン (HTTP/1.1、RTSP/1.0 等)
    pub(crate) version: String,
    /// ステータスコード (100..=599)
    pub(crate) status_code: u16,
    /// ステータスフレーズ (OK, Not Found, etc.)
    pub(crate) reason_phrase: String,
    /// ヘッダー
    pub(crate) headers: Vec<(HeaderName, String)>,
}

impl ResponseHead {
    /// 新しい `ResponseHead` を HTTP/1.1 で作成する (バリデート付き)
    ///
    /// テスト用途や、別経路で受信したヘッダー情報から `ResponseHead` を構築したい
    /// 場合に利用する。`ResponseDecoder` 経由で得た `ResponseHead` には呼び出す
    /// 必要はない。
    ///
    /// `reason_phrase` は空文字列を許容する (RFC 9112 Section 4 の absent 扱い)。
    pub fn new(status_code: u16, reason_phrase: &str) -> Result<Self, EncodeError> {
        Self::with_version("HTTP/1.1", status_code, reason_phrase)
    }

    /// 新しい `ResponseHead` をバージョン指定付きで作成する (バリデート付き)
    ///
    /// HTTP の場合は RFC 9112 Section 2.3 の `HTTP-version` を厳格に検証する。
    /// RTSP など HTTP 以外のプロトコルバージョンは既存の受理範囲を維持する。
    ///
    /// 本実装は本リリース時点の RFC 9112 Section 2.3 に基づく。将来の RFC 改訂や
    /// erratum で HTTP-version の構文が変更される可能性がある。
    pub fn with_version(
        version: &str,
        status_code: u16,
        reason_phrase: &str,
    ) -> Result<Self, EncodeError> {
        if !is_valid_protocol_version(version) {
            return Err(EncodeError::InvalidVersion {
                version: version.into(),
            });
        }
        if !is_valid_status_code(status_code) {
            return Err(EncodeError::InvalidStatusCode { code: status_code });
        }
        // reason-phrase 空文字列は absent 扱いで許容、非空ならバリデート
        if !reason_phrase.is_empty() && !is_valid_reason_phrase(reason_phrase) {
            return Err(EncodeError::InvalidReasonPhrase {
                phrase: reason_phrase.into(),
            });
        }
        Ok(Self {
            version: version.into(),
            status_code,
            reason_phrase: reason_phrase.into(),
            headers: Vec::new(),
        })
    }

    /// ヘッダーを追加する (バリデート付き、ビルダー)
    pub fn header(
        mut self,
        name: impl TryInto<HeaderName, Error: Into<EncodeError>>,
        value: &str,
    ) -> Result<Self, EncodeError> {
        self.add_header(name, value)?;
        Ok(self)
    }

    /// ヘッダーを追加する (バリデート付き、可変借用)
    pub fn add_header(
        &mut self,
        name: impl TryInto<HeaderName, Error: Into<EncodeError>>,
        value: &str,
    ) -> Result<&mut Self, EncodeError> {
        let name: HeaderName = name.try_into().map_err(Into::into)?;
        if !is_valid_field_value(value) {
            return Err(EncodeError::InvalidHeaderValue {
                name: name.as_str().into(),
                value: value.into(),
            });
        }
        self.headers.push((name, value.into()));
        Ok(self)
    }

    /// ステータスコードを取得 (100..=599 が保証される)
    #[must_use]
    pub fn status_code(&self) -> u16 {
        self.status_code
    }

    /// ステータスフレーズを取得 (空文字列は absent 扱い)
    #[must_use]
    pub fn reason_phrase(&self) -> &str {
        &self.reason_phrase
    }

    /// ステータスコードのクラス分類を返す。
    ///
    /// RFC 9110 Section 15 に基づく分類。
    ///
    /// フィールド非公開化と `new` / `with_version` のバリデーションにより
    /// `status_code` は 100..=599 が型レベルで保証されているため、
    /// `StatusClass::from_status_code` は必ず `Some` を返す。
    #[must_use]
    pub fn status_class(&self) -> StatusClass {
        StatusClass::from_status_code(self.status_code)
            .expect("status_code is in 100..=599 by construction invariant")
    }

    /// プロトコルバージョンを取得 (例: `"HTTP/1.1"`)。
    ///
    /// HTTP の場合は RFC 9112 Section 2.3 HTTP-version。RTSP など HTTP 以外の
    /// プロトコルバージョンも保持する。
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// ヘッダーリストを取得。
    ///
    /// RFC 9110 Section 5。順序は受信順を保持する。
    #[must_use]
    pub fn headers(&self) -> &[(HeaderName, String)] {
        &self.headers
    }

    /// 所有しているプロトコルバージョンを消費して取り出す
    #[must_use]
    pub fn into_version(self) -> String {
        self.version
    }

    /// 所有している reason-phrase を消費して取り出す
    #[must_use]
    pub fn into_reason_phrase(self) -> String {
        self.reason_phrase
    }

    /// 所有しているヘッダーを消費して取り出す
    #[must_use]
    pub fn into_headers(self) -> Vec<(HeaderName, String)> {
        self.headers
    }

    /// 全フィールドを消費してタプルで取り出す
    ///
    /// 戻り値: `(version: String, status_code: u16, reason_phrase: String, headers: Vec<(HeaderName, String)>)`
    #[must_use]
    pub fn into_parts(self) -> (String, u16, String, Vec<(HeaderName, String)>) {
        (
            self.version,
            self.status_code,
            self.reason_phrase,
            self.headers,
        )
    }

    /// `ResponseDecoder` 内部からの構築用 (バリデーションスキップ)
    ///
    /// `ResponseDecoder::decode_headers` は status-line / ヘッダーをデコード時に
    /// 各フィールドをバリデート済みであるため、ここで再検証は不要。
    ///
    /// 命名は標準ライブラリの unsafe 慣習 (`Vec::from_raw_parts` 等) と表面的に
    /// 衝突するが、本関数は unsafe ではない (整合性責任が呼出側にある点だけが
    /// 共通)。
    pub(crate) fn from_validated_parts(
        version: String,
        status_code: u16,
        reason_phrase: String,
        headers: Vec<(HeaderName, String)>,
    ) -> Self {
        debug_assert!(
            is_valid_protocol_version(&version),
            "version must be valid protocol version"
        );
        debug_assert!(
            is_valid_status_code(status_code),
            "status_code must be in 100..=599"
        );
        debug_assert!(
            reason_phrase.is_empty() || is_valid_reason_phrase(&reason_phrase),
            "reason_phrase must be valid or empty"
        );
        for (_, value) in &headers {
            debug_assert!(is_valid_field_value(value), "header value must be valid");
        }
        Self {
            version,
            status_code,
            reason_phrase,
            headers,
        }
    }
}

impl HttpHead for ResponseHead {
    fn version(&self) -> &str {
        &self.version
    }

    fn headers(&self) -> &[(HeaderName, String)] {
        &self.headers
    }
}
