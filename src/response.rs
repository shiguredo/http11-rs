//! HTTP レスポンスの構築とフィールド参照

use crate::decoder::HttpHead;
use crate::error::EncodeError;
use crate::header_name::HeaderName;
use crate::status_code::{StatusClass, StatusCode};
use crate::validate::{
    is_valid_field_value, is_valid_protocol_version, is_valid_reason_phrase, is_valid_status_code,
};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// HTTP レスポンス
///
/// `body` フィールドは「ボディなし」と「明示的な空ボディ」を区別する。
/// - `None`: ボディを送る意図がない。`encode_response` ではボディを許すステータス
///   (1xx / 204 / 304 以外。205 を含む) で、Content-Length と Transfer-Encoding がなく、
///   `omit_body(true)` でない場合に `Content-Length: 0` を自動付与する
///   (`body_bytes()` では `Some(vec![])` と区別できるが、ボディを許すステータスのワイヤ上は
///   どちらも `Content-Length: 0` になる)
/// - `Some(vec![])`: 明示的に空ボディ。`encode_response` では `None` と同じ条件で
///   `Content-Length: 0` を自動付与する (1xx / 204 / 304 と `omit_body(true)` では付与しない。
///   条件は `encode_response` の doc を参照する)
/// - `Some(data)`: 通常のボディ。`encode_response` では Content-Length と Transfer-Encoding が
///   なく、ボディを許すステータス (1xx / 204 / 304 以外) なら `omit_body(true)` でも body 長から
///   `Content-Length: N` を自動付与する。205 の非空ボディは `ForbiddenBodyFor205` になる
///
/// `encode_response_headers` は Content-Length を自動付与しない。ヘッダーとボディを
/// 別に送る用途では `body=None` 200 でも Content-Length を付与しない。既存の Content-Length は
/// `encode_response` と同じ検証を受ける (1xx / 204 の禁止、205 の 0 以外の禁止と
/// 304 の例外を含む。詳細は `encode_response` の doc を参照する)。
///
/// `omit_body` は body の有無とは直交する。HEAD レスポンスのように
/// メッセージボディを送らない場合に使う
/// (RFC 9110 Section 9.3.2 / RFC 9110 Section 6.4.1)。
/// `Content-Length` は表現長として残す。
///
/// HEAD 応答をデコードして再エンコードする場合は、呼び出し側が常に
/// `omit_body(true)` を設定する。設定しない場合、ボディを許すステータス
/// (1xx / 204 / 304 以外。205 を含む) では Content-Length / Transfer-Encoding に応じて
/// `Content-Length: 0` の自動付与、`ContentLengthMismatch`、chunked の終端チャンク出力が
/// 起きる。1xx / 204 / 205 / 304 の既存の検証と制限は優先される。
/// CONNECT への 2xx 応答は RFC 9110 Section 9.3.6 により Transfer-Encoding と
/// Content-Length を含めてはならないため、再エンコードでは `encode_response_headers` を
/// 使うか、body が空 (`None` または `Some(vec![])`) の場合は `omit_body(true)` を使って
/// 自動付与を避け、両ヘッダーを持たないことを保証する。
///
/// 注: 1xx/204/304 はエンコーダーが自動的にボディを抑止するため
/// `omit_body` の設定は不要。
/// 注: 304 は 1xx/204 と異なり Transfer-Encoding / Content-Length ヘッダーの
/// 設定が拒否されないが、ボディ送出自体は抑止される (条件は `encode_response` の doc を
/// 参照する)。
/// 304 の Content-Length はエンコード時に ABNF 検証と重複ヘッダー行の検証が行われる
/// (RFC 9110 Section 8.6 / Section 5.3)。ボディ長との一致検証は行われない
/// (RFC 9112 Section 6.3 item 1)。
/// 本実装は本リリース時点の RFC 9110 Section 5.3 / 8.6 / 9.3.2 / 9.3.6 / 15.3.6 と
/// RFC 9112 Section 6.1 / 6.3 item 1 に基づく。将来の RFC 改訂や erratum で規則が
/// 変更される可能性がある。詳細は `encode_response` の doc を参照する。
/// また encoder 側への移譲が検討されており、将来撤去される可能性がある。
///
/// 全フィールドは非公開で、構築時バリデーション付きの `new` / `with_version` /
/// `header` / `add_header` / `set_header` 経由でのみ操作できる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    version: String,
    status_code: u16,
    reason_phrase: String,
    headers: Vec<(HeaderName, String)>,
    body: Option<Vec<u8>>,
    // ボディ送信を抑止するフラグ (HEAD レスポンス用)
    //
    // HEAD レスポンスはメッセージボディを送信しない (RFC 9110 Section 9.3.2 MUST NOT /
    // RFC 9110 Section 6.4.1 "never include content")。
    // 1xx/204/304 はエンコーダーが自動的にボディを抑止するため、本フラグの設定は不要。
    // `pub fn omit_body(omit: bool)` 経由でのみ設定可能。
    //
    // 注: encoder 側のフラグへの移譲が検討されており、
    // 本フィールドは将来撤去される可能性がある。
    omit_body: bool,
}

impl HttpHead for Response {
    fn version(&self) -> &str {
        &self.version
    }

    fn headers(&self) -> &[(HeaderName, String)] {
        &self.headers
    }
}

impl Response {
    /// 新しいレスポンスを作成 (HTTP/1.1)
    ///
    /// バリデーション順序: status_code → reason_phrase。
    /// 失敗時は最初に検出されたエラーを返す。
    ///
    /// `status_code` は RFC 9110 Section 15 (100..=599) を要求する
    /// (将来 RFC が範囲を改訂する可能性あり)。
    /// `reason_phrase` は RFC 9112 Section 4 の `1*( HTAB / SP / VCHAR / obs-text )` を要求する。
    /// ただし、reason-phrase absent (`HTTP/1.1 200 \r\n`) を再送信できるよう、
    /// 空文字列も許容する。
    ///
    /// version は `"HTTP/1.1"` 固定のため、`is_valid_protocol_version` は呼び出さない
    /// (固定値が常に検証を通過するため)。
    ///
    /// # 引数の文字集合制限 (既存の API 制限を継承)
    ///
    /// `reason_phrase: impl Into<String>` は Rust の `String` / `&str` (UTF-8 不変条件) を要求するため、
    /// RFC 9112 Section 4 の `obs-text = %x80-FF` のうち UTF-8 として valid なシーケンスのみ
    /// を表現可能。任意バイト列の obs-text を渡す API は提供しない。
    ///
    /// 注: `.into()` はバリデーション前に実行されるため、無効な `status_code` でも
    /// `reason_phrase` のアロケーションが発生する。これは `impl Into<String>` で
    /// 所有値のムーブを受け付けるためのトレードオフである。
    pub fn new(status_code: u16, reason_phrase: impl Into<String>) -> Result<Self, EncodeError> {
        let reason_phrase = reason_phrase.into();
        if !is_valid_status_code(status_code) {
            return Err(EncodeError::InvalidStatusCode { code: status_code });
        }
        if !reason_phrase.is_empty() && !is_valid_reason_phrase(&reason_phrase) {
            return Err(EncodeError::InvalidReasonPhrase {
                phrase: reason_phrase,
            });
        }
        Ok(Self {
            version: "HTTP/1.1".to_string(),
            status_code,
            reason_phrase,
            headers: Vec::new(),
            body: None,
            omit_body: false,
        })
    }

    /// IANA 登録済みの `StatusCode` から Response を作成 (HTTP/1.1)
    ///
    /// `StatusCode` は const 値で構成されており、すべての構築時バリデーションを
    /// 通過することが静的に保証されているため、本コンストラクタは infallible である。
    ///
    /// version は `"HTTP/1.1"` 固定。`reason_phrase` は `StatusCode` の
    /// `canonical_reason` を使用する。カスタムバージョンや任意の reason phrase が
    /// 必要な場合は `Response::with_version` または `Response::new` を使うこと。
    pub fn with_status(status: StatusCode) -> Self {
        // 以下の不変条件はすべて構築時に静的に保証されるため `with_version` の
        // バリデーションは確実に通過する:
        // - version: リテラル `"HTTP/1.1"` は `is_valid_protocol_version` を通過する
        // - status_code: `StatusCode` は 100..=599 範囲内 (`new_const` の assert 済み)
        // - canonical_reason: IANA 登録の ASCII 文字列で `is_valid_reason_phrase` を通過する
        Self::with_version("HTTP/1.1", status.code(), status.canonical_reason())
            .expect("StatusCode constants are always valid by construction")
    }

    /// カスタムバージョンでレスポンスを作成
    ///
    /// バリデーション順序: version → status_code → reason_phrase。
    /// 失敗時は最初に検出されたエラーを返す。
    ///
    /// `version` は `is_valid_protocol_version` で検証する。
    /// HTTP の場合は RFC 9112 Section 2.3 の
    /// `HTTP-version = %s"HTTP" "/" DIGIT "." DIGIT` に完全一致する必要がある。
    /// RTSP バージョン (RTSP/1.0 等) と独自プロトコルの受理範囲は既存のまま維持する。
    ///
    /// 注: HTTP-version は case-sensitive であり、`http/1.1` や `HTTP/1.10` は
    /// 受理しない。RTSP など HTTP 以外のプロトコルの `DIGIT+` (1 桁以上) は
    /// RFC 7826 Section 20.2.2 の対応であり、HTTP の `DIGIT "." DIGIT`
    /// (各 1 桁) より広い。
    ///
    /// 本実装は本リリース時点の RFC 9112 Section 2.3 に基づく。将来の RFC 改訂や
    /// erratum で HTTP-version の構文が変更される可能性がある。
    ///
    /// 注: `.into()` はバリデーション前に実行されるため、無効な入力でも
    /// アロケーションが発生する。これは `impl Into<String>` で所有値のムーブを
    /// 受け付けるためのトレードオフである。
    pub fn with_version(
        version: impl Into<String>,
        status_code: u16,
        reason_phrase: impl Into<String>,
    ) -> Result<Self, EncodeError> {
        let version = version.into();
        let reason_phrase = reason_phrase.into();
        if !is_valid_protocol_version(&version) {
            return Err(EncodeError::InvalidVersion { version });
        }
        if !is_valid_status_code(status_code) {
            return Err(EncodeError::InvalidStatusCode { code: status_code });
        }
        if !reason_phrase.is_empty() && !is_valid_reason_phrase(&reason_phrase) {
            return Err(EncodeError::InvalidReasonPhrase {
                phrase: reason_phrase,
            });
        }
        Ok(Self {
            version,
            status_code,
            reason_phrase,
            headers: Vec::new(),
            body: None,
            omit_body: false,
        })
    }

    /// 検証済みの生フィールドから Response を構築 (デコーダー内部用)
    ///
    /// デコーダー側で既にバリデーション済みのフィールドを直接受け取る。
    /// コンストラクタのバリデーションはスキップする。
    /// 外部クレートからはアクセス不可 (`pub(crate)`)。
    ///
    /// # 不変条件 (呼び出し側の責務)
    ///
    /// 呼び出し側 (decoder) は以下の不変条件をすべて満たすフィールドのみを渡すこと:
    /// - `version`: `is_valid_protocol_version` を通過済み
    /// - `status_code`: `is_valid_status_code` を通過済み (RFC 9110 Section 15: 100..=599)
    /// - `reason_phrase`: 空文字列 (RFC 9112 Section 4: reason-phrase absent) または
    ///   `is_valid_reason_phrase` を通過済み
    /// - `headers`: 各エントリが `is_valid_header_name` / `is_valid_field_value` を通過済み
    ///
    /// `omit_body` は受信側 Response では常に `false` に固定する (`omit_body` は
    /// 送信側専用フラグであり、HEAD レスポンス受信時の「body なし」状態は
    /// `body == None` で表現される)。
    ///
    /// 引数は所有値 (`String` / `Vec`) を受け取る。decoder 側 (`ResponseHead`) が
    /// 所有値を保持しているため、move による zero-copy 構築が可能。
    ///
    /// 注: 命名は標準ライブラリの unsafe 慣習 (`Vec::from_raw_parts` 等) と表面的に
    /// 衝突するが、本関数は unsafe ではない。`pub(crate)` のため外部公開 API には
    /// 影響しない。
    pub(crate) fn from_raw_parts(
        version: String,
        status_code: u16,
        reason_phrase: String,
        headers: Vec<(HeaderName, String)>,
        body: Option<Vec<u8>>,
    ) -> Self {
        // debug ビルドのみで契約を検査する。release では検証スキップ (decoder 経路の最適化)。
        // 契約違反は decoder のバグであり、release で発覚した場合は encoder 側の
        // 二重バリデーション (`validate_response_fields`) が最後の防御線となる。
        debug_assert!(
            crate::validate::is_valid_protocol_version(&version),
            "from_raw_parts: invalid version: {version:?}"
        );
        debug_assert!(
            crate::validate::is_valid_status_code(status_code),
            "from_raw_parts: invalid status_code: {status_code}"
        );
        debug_assert!(
            reason_phrase.is_empty() || crate::validate::is_valid_reason_phrase(&reason_phrase),
            "from_raw_parts: invalid reason_phrase: {reason_phrase:?}"
        );
        debug_assert!(
            headers
                .iter()
                .all(|(_, v)| crate::validate::is_valid_field_value(v)),
            "from_raw_parts: invalid header(s)"
        );
        Self {
            version,
            status_code,
            reason_phrase,
            headers,
            body,
            omit_body: false,
        }
    }

    /// ボディ送信を抑止する (ビルダーパターン)
    ///
    /// HEAD リクエストへのレスポンスでメッセージボディを送信しない場合に使用する
    /// (RFC 9110 Section 9.3.2 / RFC 9110 Section 6.4.1)。
    ///
    /// 1xx/204/304 レスポンスはエンコーダーが自動的にボディを抑止するため、
    /// 本メソッドの呼び出しは不要。
    ///
    /// `body` に非空データが設定されている場合、Content-Length は
    /// body 長から自動付与される (ただしボディ実体は送信されない)。
    /// `body: Some(vec![])` の場合は Content-Length の自動付与も抑止される。
    /// `body: None` の場合は Content-Length の自動付与も抑止される。
    /// 任意の Content-Length を指定したい場合は、本メソッド呼び出し後に
    /// `header("Content-Length", value)?` で手動設定する。
    /// HEAD 応答をデコードして再エンコードする場合は常に本メソッドを true で呼ぶ。
    /// `body=None` のまま `omit_body(false)` で再エンコードすると、ボディを許すステータスでは
    /// Content-Length / Transfer-Encoding に応じて `Content-Length: 0` の自動付与、
    /// `ContentLengthMismatch`、chunked の終端チャンク出力が起きる。
    /// 1xx / 204 / 205 / 304 の既存の検証と制限は優先される。
    /// 詳細は `encode_response` の doc を参照する。
    pub fn omit_body(mut self, omit: bool) -> Self {
        self.omit_body = omit;
        self
    }

    /// ヘッダーを追加 (ビルダーパターン)
    ///
    /// 名前は RFC 9110 Section 5.1 の field-name = token (1*tchar、RFC 9110 Section 5.6.2)、
    /// 値は RFC 9110 Section 5.5 の field-value を満たす必要がある。
    /// CR/LF/NUL は RFC 9110 Section 5.5 で「invalid and dangerous」と明示され、
    /// MUST either reject or replace と定義されているため拒否する。
    ///
    /// # 値の文字集合制限 (既存の API 制限を継承)
    ///
    /// `value: impl Into<String>` は Rust の `String` / `&str` (UTF-8 不変条件) を要求するため、
    /// RFC 9110 Section 5.5 の `obs-text = %x80-FF` のうち UTF-8 として valid な
    /// シーケンスのみ表現可能。
    pub fn header(
        mut self,
        name: impl TryInto<HeaderName, Error: Into<EncodeError>>,
        value: impl Into<String>,
    ) -> Result<Self, EncodeError> {
        self.add_header(name, value)?;
        Ok(self)
    }

    /// ボディを設定 (ビルダーパターン)
    ///
    /// 空 `Vec` を渡した場合は「明示的な空ボディ」として扱われ、`encode_response` では
    /// ボディを許すステータスで Content-Length と Transfer-Encoding がなく
    /// `omit_body(true)` でない場合に `Content-Length: 0` が自動付与される
    /// (1xx / 204 / 304 と `omit_body(true)` では付与しない)。
    /// `body=None` でも `encode_response` はボディを許すステータスで Content-Length と
    /// Transfer-Encoding がなく `omit_body(true)` でない場合に `Content-Length: 0` を
    /// 自動付与するため、`body=None` と `Some(vec![])` のワイヤ上の区別はなくなる。
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// ボディなしを明示 (ビルダーパターン)
    ///
    /// `body = None` に設定する。builder チェイン中に `body()` を呼んだ後で
    /// ボディを取り消す場合に使用する。
    ///
    /// 注: `omit_body(true)` (ボディ送信抑止) とは異なる操作である。
    /// `without_body()` は body フィールド自体を None にする。`encode_response` では
    /// ボディを許すステータスで Content-Length と Transfer-Encoding がなく
    /// `omit_body(true)` でない場合に `Content-Length: 0` を自動付与するため、
    /// `body=None` と `Some(vec![])` のワイヤ上の区別はなくなる。
    /// `omit_body(true)` は body は保持したままメッセージボディの送信のみ抑止する。
    /// 自動付与の条件と既存 Content-Length の検証は `encode_response` の doc を参照する。
    /// HEAD レスポンスで Content-Length を残しつつボディを送らない用途に使う。
    pub fn without_body(mut self) -> Self {
        self.body = None;
        self
    }

    /// ヘッダーを追加 (mutator)
    ///
    /// 戻り値は `Result<&mut Self, EncodeError>` でチェイン可能。
    /// バリデーション成功後にのみ `headers` に追加される (失敗時は self 不変)。
    ///
    /// 注: `.into()` はバリデーション前に実行されるため、無効な入力でも
    /// アロケーションが発生する。これは `impl Into<String>` で所有値のムーブを
    /// 受け付けるためのトレードオフである。
    pub fn add_header(
        &mut self,
        name: impl TryInto<HeaderName, Error: Into<EncodeError>>,
        value: impl Into<String>,
    ) -> Result<&mut Self, EncodeError> {
        let name: HeaderName = name.try_into().map_err(Into::into)?;
        let value = value.into();
        if !is_valid_field_value(&value) {
            return Err(EncodeError::InvalidHeaderValue {
                name: name.to_string(),
                value,
            });
        }
        self.headers.push((name, value));
        Ok(self)
    }

    /// 指定した名前の既存ヘッダーを全削除し、新規に追加する
    ///
    /// 同名 (case-insensitive) のヘッダーをすべて削除した後、
    /// 指定した name/value で新規追加する。呼び出し後、対象ヘッダーは末尾に位置する
    /// (元の位置は保存しない)。
    ///
    /// バリデーションが失敗した場合は既存ヘッダーは変更されない (アトミック性の保証)。
    ///
    /// 戻り値は `Result<&mut Self, EncodeError>` でチェイン可能。
    ///
    /// 注: Set-Cookie のように同名複数値が意味を持つヘッダーには使ってはならない。
    /// その場合は `add_header` を使うこと (RFC 6265 など)。
    ///
    /// 注: `.into()` はバリデーション前に実行されるため、無効な入力でも
    /// アロケーションが発生する。アトミック性 (self の状態変更不可) は依然として保たれる
    /// (`retain` / `push` はバリデーション成功後にのみ実行される)。
    pub fn set_header(
        &mut self,
        name: impl TryInto<HeaderName, Error: Into<EncodeError>>,
        value: impl Into<String>,
    ) -> Result<&mut Self, EncodeError> {
        let name: HeaderName = name.try_into().map_err(Into::into)?;
        // アトミック性のため、バリデーションを先に行う。
        let value = value.into();
        if !is_valid_field_value(&value) {
            return Err(EncodeError::InvalidHeaderValue {
                name: name.to_string(),
                value,
            });
        }
        self.headers.retain(|(n, _)| n != &name);
        self.headers.push((name, value));
        Ok(self)
    }

    /// ボディを設定 (mutator)
    ///
    /// 空 `Vec` を渡した場合は「明示的な空ボディ」として扱われ、`encode_response` では
    /// ボディを許すステータスで Content-Length と Transfer-Encoding がなく
    /// `omit_body(true)` でない場合に `Content-Length: 0` が自動付与される
    /// (1xx / 204 / 304 と `omit_body(true)` では付与しない)。
    /// `body` を `None` に戻す場合は `clear_body()` を使う。`body=None` でも
    /// `encode_response` はボディを許すステータスで Content-Length と Transfer-Encoding がなく
    /// `omit_body(true)` でない場合に `Content-Length: 0` を自動付与する。
    pub fn set_body(&mut self, body: impl Into<Vec<u8>>) -> &mut Self {
        self.body = Some(body.into());
        self
    }

    /// ボディを削除 (mutator)
    ///
    /// `body` を `None` に設定する。`body_bytes()` では `None` になり、明示的な空ボディ
    /// `Some(vec![])` とは区別される。
    /// ただし `encode_response` では、ボディを許すステータスで Content-Length と
    /// Transfer-Encoding がなく `omit_body(true)` でない場合に `Content-Length: 0` を
    /// 自動付与するため、ボディを許すステータスのワイヤ上では `set_body(Vec::new())` と同じ出力になる。
    pub fn clear_body(&mut self) -> &mut Self {
        self.body = None;
        self
    }

    /// ボディ送信抑止フラグを設定 (mutator)
    ///
    /// HEAD レスポンスではヘッダーのみ送信し、メッセージボディを送信しない
    /// (RFC 9110 Section 9.3.2 / RFC 9110 Section 6.4.1)。
    /// Content-Length は表現長として残しつつメッセージボディを送信しない場合に使用する
    /// (HEAD レスポンスで Content-Length を送信できる根拠は RFC 9110 Section 8.6:
    /// MUST NOT send Content-Length unless its field value equals the decimal number
    /// of octets that would have been sent in the content if the same request had used GET)。
    /// 本フラグを true にすると、メッセージボディの送信と chunked 終端チャンク出力を
    /// 抑止する。body が空 (`None` または `Some(vec![])`) のときは Content-Length の
    /// 自動付与も抑止する。
    pub fn set_omit_body(&mut self, omit: bool) -> &mut Self {
        self.omit_body = omit;
        self
    }

    /// プロトコルバージョンを取得 (例: `"HTTP/1.1"`)
    pub fn version(&self) -> &str {
        &self.version
    }

    /// ステータスコードを取得
    pub fn status_code(&self) -> u16 {
        self.status_code
    }

    /// reason-phrase を取得
    pub fn reason_phrase(&self) -> &str {
        &self.reason_phrase
    }

    /// ボディを取得
    ///
    /// 注: builder メソッド `body(data)` と名前を区別するため `body_bytes` と命名している。
    /// Rust の inherent impl では `&self` getter と `mut self` builder の同名併存は許されない。
    pub fn body_bytes(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    /// ボディ送信抑止フラグを取得 (HEAD レスポンス用)
    ///
    /// RFC 9110 Section 6.4.1 / RFC 9110 Section 9.3.2 に基づき、
    /// HEAD リクエストへのレスポンスでメッセージボディを送信しない場合に `true` を返す。
    /// 1xx/204/304 等、エンコーダーが自動的にボディを抑止するレスポンスでは
    /// 本フラグは常に `false` のままでも問題ない。
    pub fn is_body_omitted(&self) -> bool {
        self.omit_body
    }

    /// ヘッダーを取得 (大文字小文字を区別しない)
    pub fn get_header(&self, name: &str) -> Option<&str> {
        HttpHead::get_header(self, name)
    }

    /// 指定した名前のヘッダーをすべて取得
    pub fn get_headers(&self, name: &str) -> Vec<&str> {
        HttpHead::get_headers(self, name)
    }

    /// ヘッダーが存在するか確認
    pub fn has_header(&self, name: &str) -> bool {
        HttpHead::has_header(self, name)
    }

    /// ステータスコードのクラス分類を返す。
    ///
    /// RFC 9110 Section 15 に基づく分類。
    #[must_use]
    pub fn status_class(&self) -> StatusClass {
        // `Response` は構築時に 100..=599 が保証されているため必ず `Some` を返す。
        StatusClass::from_status_code(self.status_code())
            .expect("Response::status_code is validated to 100..=599 at construction")
    }

    /// Connection ヘッダーの値を取得 (RFC 9110 Section 7.6.1)
    ///
    /// 最初の `Connection` ヘッダー値をそのままの `&str` で返す。
    /// カンマ区切りトークンリストの分割は行わない。
    /// `close` / `keep-alive` 等のトークン判定は `is_keep_alive()` が行う。
    /// 戻り値から自前でトークン分割する場合は `split(',')` を使用すること。
    ///
    /// `Connection` ヘッダーが存在しない場合は `None` を返す。
    pub fn connection(&self) -> Option<&str> {
        HttpHead::connection(self)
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
    /// 3. それ以外 → `version` が `"HTTP/1.1"` 完全一致のときのみ `true` (RTSP/1.1 等は対象外)
    ///
    /// `Connection` ヘッダーはカンマ区切りトークンリストとして扱う
    /// (RFC 9110 Section 7.6.1)。
    ///
    /// 注: HTTP/1.1 でも `Connection: close` が指定された場合は keep-alive にならない。
    /// HTTP/1.0 で `Connection: keep-alive` がない場合も keep-alive にならない。
    /// RFC 9112 Section 9.3 の HTTP/1.0 keep-alive 持続に含まれる proxy 条件
    /// (recipient is not a proxy OR message is a response) は本メソッドでは区別しない。
    /// これは上位層の責務である。
    ///
    /// 詳細は委譲先 `HttpHead::is_keep_alive` を参照。
    pub fn is_keep_alive(&self) -> bool {
        HttpHead::is_keep_alive(self)
    }

    /// `Content-Length` ヘッダーの値を取得
    /// (RFC 9110 Section 8.6 / RFC 9112 Section 6.2)
    ///
    /// 最初の `Content-Length` ヘッダー値を `u64` としてパースして返す。
    /// 複数ヘッダーが存在しても最初の値のみ参照する
    /// (RFC 9110 Section 5.3 により、`Content-Length` の複数フィールド行生成は
    /// そもそも禁止されている)。
    ///
    /// 値がパース不能な場合は `None` を返す。
    ///
    /// 注: `Content-Length` の型は `u64` で、RFC 9110 Section 8.6 の
    /// 「整数変換オーバーフロー防止 (Section 17.5)」要件に基づく。
    /// RFC 9110 Section 17.5 (Attacks via Protocol Element Length) は
    /// 算術オーバーフロー・DoS の一般的脅威を論じている。
    ///
    /// Transfer-Encoding と Content-Length の排他関係 (RFC 9112 Section 6.2:
    /// MUST NOT send Content-Length in any message that contains Transfer-Encoding)
    /// は本メソッドの責務外であり、呼び出し側で判定する。
    ///
    /// 注: Transfer-Encoding が存在する場合、メッセージ長の決定には
    /// Content-Length ではなく Transfer-Encoding を優先する
    /// (RFC 9112 Section 6.3)。フレーミングには `is_chunked()` や
    /// デコーダーの `BodyKind` を使うこと。
    ///
    /// 詳細は委譲先 `HttpHead::content_length` を参照。
    pub fn content_length(&self) -> Result<Option<u64>, crate::Error> {
        HttpHead::content_length(self)
    }

    /// Transfer-Encoding が chunked かどうかを判定 (RFC 9112 Section 6.3)
    ///
    /// 全 `Transfer-Encoding` ヘッダーを走査し、RFC 9110 Section 5.3 に従い
    /// 単一のトークンリストとして扱い、最後のトークンが `chunked` かどうかを確認する。
    /// RFC 9112 Section 6.3 #4 の "chunked transfer coding is the final encoding" に基づく。
    ///
    /// 例:
    /// - `Transfer-Encoding: chunked` → `true`
    /// - `Transfer-Encoding: gzip, chunked` → `true`
    /// - `Transfer-Encoding: chunked, gzip` → `false`
    ///
    /// 受信者向け検証でヘッダー値が不正な場合は false を返す。未対応コーディングを含むだけでは
    /// false にせず、chunked が最後なら true を返す。RFC 9110 Section 5.6.3 の BWS
    /// (`=` 前後の OWS) は受理する。
    ///
    /// `encode()` / `encode_headers()` は送信者向け検証を使うため、BWS を含む
    /// Transfer-Encoding は `InvalidHeaderValue` で拒否される。
    ///
    /// 詳細は委譲先 `HttpHead::is_chunked` を参照。
    pub fn is_chunked(&self) -> bool {
        HttpHead::is_chunked(self)
    }
}
