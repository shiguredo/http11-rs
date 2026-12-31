//! integration test の共通ヘルパー
//!
//! - `nginx:1.27-alpine` をコンテナ IP 直結で起動する (published port 経由は使わない。理由は「接続方式について」参照)
//! - カスタム `nginx.conf` を `/etc/nginx/conf.d/default.conf` に bind mount した構成も組める
//! - コンテナは `ContainerAsync` の Drop で自動停止する
//! - Tokio ベースサーバーを in-process で起動し、curl で検証する
//! - reverse proxy の 101 Upgrade トンネルとタイムアウトテスト用のヘルパーを提供する
//! - tracing のログをテスト内で確認する
//!
//! # 接続方式について (published port を使わずコンテナ IP 直結にする理由)
//!
//! shiguredo_container の macOS バックエンド (Apple Container) では、published port の
//! 転送をホスト側のフォワーダが担う。このフォワーダは、クライアントの読み込みが遅いと
//! 大容量レスポンスのボディを途中で切り捨て、正常な EOF を返す (途中切断) ことがある
//! (curl 等の高速な読み込みでは再現しない)。Linux (Docker) では再現しない。この制約は
//! container-rs 側でも macOS の既知の制約として文書化されている。
//!
//! 本テストは shiguredo_tokio_http11 の HTTP/1.1 処理の検証が目的であり、接続先が published port
//! かコンテナ IP 直結かは本質に関係しない。そこでフォワーダを迂回するため、テストは
//! 常にコンテナ IP に直接接続する。コンテナ IP 直結は macOS (Apple Container) でも
//! Linux (Docker のブリッジ) でもホストから到達可能で、大容量レスポンスの途中切断が
//! 起きない。
//!
//! `with_exposed_port` は従来どおり宣言する (コンテナ設定としてポートを公開しておく
//! 標準的な形を保つ)。テストはこの公開ポートには接続せず、コンテナ IP 宛てに接続する。
//!
//! # 可視性について
//!
//! 各テストバイナリは独立した crate としてビルドされ、`mod helpers;` で本ファイル全体を
//! 取り込む。`spawn_nginx_default` は nginx_basic でのみ、`spawn_nginx_with_files` は
//! nginx_streaming / nginx_upload でのみ使用されるため、どのバイナリでも必ずどちらか
//! 一方が未使用と判定される。
//!
//! `pub fn` の未使用は `#[expect(dead_code)]` で満たせない (pub は外部公開の可能性が
//! あるとみなされるため) ことから、テストバイナリ内で閉じることを明示する
//! `pub(crate)` にする。`#[expect]` は「このファイル内で dead_code が発生する」ことを
//! 宣言するもので、将来すべての関数が全バイナリから使われるようになった場合は
//! `unfulfilled_lint_expectations` で気づける。

#![expect(dead_code)]

use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use shiguredo_container::core::{IntoContainerPort, Mount, WaitFor};
use shiguredo_container::runners::AsyncRunner;
use shiguredo_container::{ContainerAsync, GenericImage, ImageExt};

use std::ffi::OsStr;
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use shiguredo_http11::{EncodeError, HttpHead, Request, Response, StatusCode};
use shiguredo_tokio_http11::proxy::{ProxyConfig, serve_proxy};
use shiguredo_tokio_http11::server::compression::{
    EncodingChoice, compress_body, encoding_header, select_encoding,
};
use shiguredo_tokio_http11::server::date::format_http_date;
use shiguredo_tokio_http11::server::tls::load_tls_acceptor;
use shiguredo_tokio_http11::server::{Handler, ServerConfig, serve_http, serve_https};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tracing::subscriber::DefaultGuard;

/// 起動完了とみなす nginx のログメッセージ
///
/// nginx 1.27 alpine は master プロセスが `notice: start worker processes` を出した時点で
/// listen socket を bind 済み。stdout / stderr どちらに出るかは構成依存のため両方を待つ。
const NGINX_READY_LOG: &str = "start worker processes";

/// nginx コンテナイメージ (タグはバージョンを固定して再現性を担保する)
const NGINX_IMAGE_NAME: &str = "nginx";
const NGINX_IMAGE_TAG: &str = "1.27-alpine";

/// nginx コンテナがリッスンする内部ポート (HTTP)
const NGINX_INTERNAL_PORT: u16 = 80;

/// 一時ファイル名をプロセス内で一意にするための連番
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// プロセス ID と連番から衝突しないファイル名の接尾辞を作る
fn unique_suffix() -> String {
    let count = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}_{}", std::process::id(), count)
}

/// ホスト側の一時設定ファイル。Drop 時に削除する。
///
/// `nginx.conf` を bind mount (macOS は virtiofs / Linux は Docker) でコンテナ起動前に
/// 見せるため、ホスト側の実ファイルがコンテナ稼働中も存在し続ける必要がある。
/// `NginxHandle` の `_container` より後に drop される (フィールド宣言順) ことで、
/// コンテナ停止後に確実に削除される。
struct TempConfigFile {
    path: PathBuf,
}

impl TempConfigFile {
    /// 内容を一時ディレクトリへ書き出し、ガードを返す
    fn write(contents: &[u8]) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "shiguredo_tokio_http11_nginx_conf_{}.conf",
            unique_suffix()
        ));
        fs::write(&path, contents)?;
        Ok(Self { path })
    }

    /// ホスト側の絶対パスを返す
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempConfigFile {
    fn drop(&mut self) {
        // テスト終了時の後始末なので、削除に失敗しても黙る (残っても害は小さい)
        let _ = fs::remove_file(&self.path);
    }
}

/// 起動済み nginx コンテナへのハンドル
///
/// `ContainerAsync` を保持することで Drop 時に shiguredo_container が自動的に
/// コンテナを停止 / 削除する。`container_ip` はコンテナ自身の IP アドレスで、
/// published port を介さず直接接続するために使う (理由はモジュール冒頭の「接続方式について」参照)。
pub(crate) struct NginxHandle {
    // Drop 時にコンテナを停止するためフィールドとして保持する (直接参照はしない)
    _container: ContainerAsync<GenericImage>,
    // bind mount のソース (ホスト一時ファイル)。コンテナの後 (宣言順) に drop され、削除される
    _config_file: Option<TempConfigFile>,
    /// コンテナの IP アドレス (スパウン時に解決済み)
    container_ip: IpAddr,
}

impl NginxHandle {
    /// `http://{コンテナ IP}:80/path` 形式の URL を組み立てる
    ///
    /// published port (127.0.0.1:ランダム) ではなくコンテナ IP 直結にする。
    /// 理由はモジュール冒頭の「接続方式について」を参照。
    pub(crate) fn http_url(&self, path: &str) -> String {
        format!(
            "http://{}:{}{}",
            self.container_ip, NGINX_INTERNAL_PORT, path
        )
    }
}

/// `nginx:1.27-alpine` をデフォルト構成で起動する
///
/// `with_exposed_port` はコンテナ設定としてポートを公開しておくための宣言であり、
/// テストはこれには接続しない (コンテナ IP 直結。理由はモジュール冒頭の「接続方式について」参照)。
pub(crate) async fn spawn_nginx_default() -> NginxHandle {
    let image = GenericImage::new(NGINX_IMAGE_NAME, NGINX_IMAGE_TAG)
        .with_exposed_port(NGINX_INTERNAL_PORT.tcp())
        .with_wait_for(WaitFor::message_on_either_std(NGINX_READY_LOG));
    spawn(image.into(), None).await
}

/// カスタム `nginx.conf` を `/etc/nginx/conf.d/default.conf` に bind mount して起動する
///
/// nginx の Docker イメージは `/etc/nginx/conf.d/*.conf` を `http {}` ブロック内で `include` するため、
/// `default.conf` を上書きすればデフォルト server 定義を完全に置き換えられる。
///
/// 設定ファイルは nginx master が**起動時に**読むため、`with_copy_to` では使えない。
/// shiguredo_container の `with_copy_to` は macOS (Apple Container) では start 後に
/// 投入される (Linux は create 後・start 前) ため、macOS では設定が反映されない競合が
/// 起きる。ホスト一時ファイルに書き出して bind mount すれば、macOS (virtiofs) /
/// Linux (Docker) とも起動前に見える。
///
/// `files` は `(コンテナ内パス, 内容)` の組のスライス。`/usr/share/nginx/html/` 配下に
/// 静的ファイルを置きたい場合や、テスト用 fixture を仕込みたい場合に使う。静的ファイルは
/// リクエスト時に読まれるため、`with_copy_to` で十分である (start 内で投入完了後に
/// ready 待機へ進むため、テストのリクエスト時には必ず存在する)。
pub(crate) async fn spawn_nginx_with_files(conf: &str, files: &[(&str, Vec<u8>)]) -> NginxHandle {
    let config_file = TempConfigFile::write(conf.as_bytes()).expect("一時ファイルの書き込みに失敗");
    let mut request = GenericImage::new(NGINX_IMAGE_NAME, NGINX_IMAGE_TAG)
        .with_exposed_port(NGINX_INTERNAL_PORT.tcp())
        .with_wait_for(WaitFor::message_on_either_std(NGINX_READY_LOG))
        .with_mount(Mount::bind_mount(
            config_file.path().to_string_lossy().into_owned(),
            "/etc/nginx/conf.d/default.conf",
        ));
    for (path, content) in files {
        request = request.with_copy_to(path.to_string(), content.clone());
    }
    spawn(request, Some(config_file)).await
}

/// コンテナを起動し、コンテナ IP を解決して `NginxHandle` にまとめる
async fn spawn(
    request: shiguredo_container::ContainerRequest<GenericImage>,
    config_file: Option<TempConfigFile>,
) -> NginxHandle {
    let container = request.start().await.expect("nginx コンテナの起動に失敗");
    // テストは published port ではなくコンテナ IP 直結で接続する
    // (理由はモジュール冒頭の「接続方式について」参照)。macOS の published port
    // フォワーダは遅い消費者への大容量レスポンスを途中で切断するため、これを迂回する。
    let container_ip = container
        .get_bridge_ip_address()
        .await
        .expect("nginx コンテナ IP の取得に失敗");
    NginxHandle {
        _container: container,
        _config_file: config_file,
        container_ip,
    }
}

/// ログを内部バッファへ記録する購読者
pub(crate) struct LogCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
    _guard: DefaultGuard,
}

impl LogCapture {
    /// デバッグログを記録する購読者を現在のスレッドに設定する
    ///
    /// 返り値の `LogCapture` を保持している間だけ購読者が有効になる。
    pub(crate) fn new() -> Self {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer_buffer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || SharedWriter(writer_buffer.clone()))
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        Self {
            buffer,
            _guard: guard,
        }
    }

    /// 指定した文字列がログに出力されるまで待つ
    pub(crate) async fn wait_for(&self, needle: &str, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.contains(needle) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn contains(&self, needle: &str) -> bool {
        let buffer = self
            .buffer
            .lock()
            .expect("ログバッファのロックは成功するはず (実装バグ)");
        buffer
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }
}

/// ログのバイト列を共有バッファへ書き込むライター
#[derive(Clone)]
struct SharedWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut buffer = self
            .0
            .lock()
            .expect("ログバッファのロックは成功するはず (実装バグ)");
        buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// テスト用アプリケーションのハンドラー
///
/// サンプルサーバーが提供していた HTML / JSON / echo エンドポイントと
/// 圧縮コンテンツネゴシエーションを、サーバーライブラリのテスト用に再現する。
/// HEAD 応答の Content-Length 非付与を確認する `/head-no-content-length` も提供する。
struct TestApp;

impl Handler for TestApp {
    async fn handle(&self, request: Request) -> Result<Response, shiguredo_tokio_http11::Error> {
        Ok(build_response(&request)?)
    }
}

fn build_response(request: &Request) -> Result<Response, EncodeError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // RFC 9110 準拠の Date ヘッダー (IMF-fixdate 形式)
    let date = format_http_date(now);

    // RFC 9110 Section 9.3.2: HEAD レスポンスは通常 GET と同じヘッダーを返すが、
    // Content-Length 等を省略する場合がある。ボディは送信しない。
    // RFC 9110 Section 9.1: メソッドトークンは case-sensitive。
    let is_head = request.method() == "HEAD";

    // Accept-Encoding ヘッダーから圧縮方式を選択
    let accept_encoding = HttpHead::headers(request)
        .iter()
        .find(|(name, _)| name == "Accept-Encoding")
        .map(|(_, value)| value.as_str());

    let encoding_choice = accept_encoding
        .map(select_encoding)
        .unwrap_or(EncodingChoice::Identity);
    if matches!(encoding_choice, EncodingChoice::NotAcceptable) {
        let response = Response::with_status(StatusCode::NOT_ACCEPTABLE)
            .header("Date", &date)?
            .header("Content-Length", "0")?
            .header("Vary", "Accept-Encoding")?;
        return Ok(response);
    }
    let encoding = match encoding_choice {
        EncodingChoice::Encoding(encoding) => Some(encoding),
        EncodingChoice::Identity | EncodingChoice::NotAcceptable => None,
    };

    let response = match request.uri() {
        "/" => {
            let body_content = r#"<!DOCTYPE html>
<html>
<head><title>shiguredo_http11 Server</title></head>
<body>
<h1>Welcome to shiguredo_http11 Server</h1>
<p>This server is powered by shiguredo_http11 library.</p>
<ul>
<li><a href="/info">/info</a> - Server information</li>
<li><a href="/echo">/echo</a> - Echo request details</li>
</ul>
</body>
</html>
"#;
            build_compressed_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                body_content.as_bytes(),
                &date,
                encoding,
            )?
        }
        "/info" => {
            let body_content = format!(
                r#"{{"server":"shiguredo_http11","version":"0.1.0","timestamp":{}}}"#,
                now
            );
            build_compressed_response(
                StatusCode::OK,
                "application/json",
                body_content.as_bytes(),
                &date,
                encoding,
            )?
        }
        "/head-no-content-length" => {
            // HEAD 応答で Content-Length を自動付与しないことを検証する。
            // GET では固定の本文を返す。
            let response = Response::with_status(StatusCode::OK)
                .header("Date", &date)?
                .header("Content-Type", "text/plain; charset=utf-8")?;
            if is_head {
                response
            } else {
                response.body(b"head-body".to_vec())
            }
        }
        "/echo" => {
            // HEAD リクエストの /echo は空のボディで Content-Length: 0 を返す
            // (実際の GET レスポンスはリクエストに依存するため)
            if is_head {
                let head_response = Response::with_status(StatusCode::OK)
                    .header("Date", &date)?
                    .header("Content-Type", "text/plain; charset=utf-8")?
                    .header("Content-Length", "0")?
                    .header("Server", "shiguredo_http11/0.1.0")?;
                return Ok(head_response);
            }

            let mut body = format!(
                "Method: {}\nURI: {}\nVersion: {}\n\nHeaders:\n",
                request.method(),
                request.uri(),
                request.version()
            );

            for (name, value) in HttpHead::headers(request) {
                body.push_str(&format!("  {}: {}\n", name, value));
            }

            if let Some(req_body) = request.body_bytes()
                && !req_body.is_empty()
            {
                body.push_str(&format!("\nBody ({} bytes):\n", req_body.len()));
                if let Ok(text) = std::str::from_utf8(req_body) {
                    body.push_str(text);
                } else {
                    body.push_str("[binary data]");
                }
            }

            build_compressed_response(
                StatusCode::OK,
                "text/plain; charset=utf-8",
                body.as_bytes(),
                &date,
                encoding,
            )?
        }
        _ => {
            let body_content = "404 Not Found\n";
            build_compressed_response(
                StatusCode::NOT_FOUND,
                "text/plain",
                body_content.as_bytes(),
                &date,
                encoding,
            )?
        }
    };

    Ok(response)
}

/// 圧縮対応のレスポンスを構築
fn build_compressed_response(
    status: StatusCode,
    content_type: &str,
    body: &[u8],
    date: &str,
    encoding: Option<&str>,
) -> Result<Response, EncodeError> {
    // 圧縮を試みる
    let (final_body, content_encoding) = if let Some(enc) = encoding {
        match compress_body(body, enc) {
            Ok(compressed) => {
                // 圧縮後のサイズが元より小さい場合のみ圧縮を使用
                if compressed.len() < body.len() {
                    (compressed, Some(encoding_header(enc)))
                } else {
                    (body.to_vec(), None)
                }
            }
            Err(_) => (body.to_vec(), None),
        }
    } else {
        (body.to_vec(), None)
    };

    let mut response = Response::with_status(status)
        .header("Date", date)?
        .header("Content-Type", content_type)?
        .header("Content-Length", final_body.len().to_string())?
        .header("Server", "shiguredo_http11/0.1.0")?
        .header("Vary", "Accept-Encoding")?;

    if let Some(enc) = content_encoding {
        response = response.header("Content-Encoding", enc)?;
    }

    Ok(response.body(final_body))
}

/// 起動済みサーバーへのハンドル
pub(crate) struct ServerHandle {
    pub(crate) port: u16,
    task: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// HTTP URL を組み立てる
    pub(crate) fn http_url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }

    /// HTTPS URL を組み立てる (host は localhost、curl --resolve と組み合わせる前提)
    pub(crate) fn https_url(&self, path: &str) -> String {
        format!("https://localhost:{}{}", self.port, path)
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// HTTP サーバーをランダムポートで起動する
pub(crate) async fn spawn_http_server() -> ServerHandle {
    spawn_server_with_config(None, ServerConfig::default()).await
}

/// 設定を指定して HTTP サーバーをランダムポートで起動する
pub(crate) async fn spawn_http_server_with_config(config: ServerConfig) -> ServerHandle {
    spawn_server_with_config(None, config).await
}

/// デバッグログを記録しながら HTTP サーバーを起動する
pub(crate) async fn spawn_http_server_with_debug() -> (ServerHandle, LogCapture) {
    let logs = LogCapture::new();
    let server = spawn_server_with_config(None, ServerConfig::default()).await;
    (server, logs)
}

/// HTTPS サーバーをランダムポートで起動する
pub(crate) async fn spawn_https_server(cert_path: &Path, key_path: &Path) -> ServerHandle {
    let acceptor = load_tls_acceptor(cert_path, key_path)
        .expect("TLS アクセプターの構築は成功するはず (実装バグ)");
    spawn_server_with_config(Some(acceptor), ServerConfig::default()).await
}

/// デバッグログを記録しながら HTTPS サーバーを起動する
pub(crate) async fn spawn_https_server_with_debug(
    cert_path: &Path,
    key_path: &Path,
) -> (ServerHandle, LogCapture) {
    let logs = LogCapture::new();
    let server = spawn_https_server(cert_path, key_path).await;
    (server, logs)
}

/// サーバーを in-process で起動する
async fn spawn_server_with_config(
    acceptor: Option<TlsAcceptor>,
    config: ServerConfig,
) -> ServerHandle {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("テストサーバーの bind は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("テストサーバーの local_addr は成功するはず (実装バグ)")
        .port();
    let task = tokio::spawn(async move {
        let result = match acceptor {
            Some(acceptor) => {
                serve_https(listener, acceptor, TestApp, std::future::pending(), config).await
            }
            None => serve_http(listener, TestApp, std::future::pending(), config).await,
        };
        if let Err(e) = result {
            panic!("テストサーバーがエラーで終了した: {e} (実装バグ)");
        }
    });
    ServerHandle {
        port,
        task: Some(task),
    }
}

/// curl の実行結果
pub(crate) struct CurlOutput {
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
    pub(crate) status: i32,
}

impl CurlOutput {
    /// stdout を UTF-8 文字列として参照する (検証用)
    pub(crate) fn stdout_string(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// curl が PATH 上にあるか確認する。無ければ panic で即座に失敗する。
///
/// プロジェクト規約「`#[ignore]` を使わない」に従い、環境差での skip ではなく
/// 明示的に失敗させて原因を分かりやすくする。
pub(crate) fn ensure_curl() {
    let status = std::process::Command::new("curl")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(s) if s.success() => {}
        _ => panic!("これらの結合テストは curl が必要"),
    }
}

/// curl を引数列で実行する (内部で spawn_blocking)
pub(crate) async fn run_curl<I, S>(args: I) -> CurlOutput
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<std::ffi::OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    tokio::task::spawn_blocking(move || {
        let output = std::process::Command::new("curl")
            .args(&args)
            .output()
            .expect("curl の実行に失敗");
        CurlOutput {
            stdout: output.stdout,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            status: output.status.code().unwrap_or(-1),
        }
    })
    .await
    .expect("curl の spawn_blocking タスクが失敗")
}

/// 自己署名証明書を一時ディレクトリに生成する
///
/// SAN に `DNS:localhost` と `IP:127.0.0.1` を入れて curl の hostname 検証を通過させる。
/// 戻り値: (一時ディレクトリのガード, cert.pem のパス, key.pem のパス)
pub(crate) fn generate_self_signed() -> (TempDir, PathBuf, PathBuf) {
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, "localhost");
    params.subject_alt_names = vec![
        SanType::DnsName(
            "localhost"
                .try_into()
                .expect("静的な SAN DNS 名は妥当であるべき"),
        ),
        SanType::IpAddress(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
    ];
    let key_pair = KeyPair::generate().expect("鍵ペアの生成に失敗");
    let cert = params
        .self_signed(&key_pair)
        .expect("自己署名証明書の生成に失敗");

    let dir = tempfile::tempdir().expect("一時ディレクトリの作成に失敗");
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    std::fs::write(&cert_path, cert.pem()).expect("cert.pem の書き込みに失敗");
    std::fs::write(&key_path, key_pair.serialize_pem()).expect("key.pem の書き込みに失敗");

    (dir, cert_path, key_path)
}

/// レスポンスのヘッダー文字列から `name: value` の値を取得する (case-insensitive)
pub(crate) fn find_header<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    for line in headers.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case(name)
        {
            return Some(v.trim());
        }
    }
    None
}

/// curl `-i` で取得した「ヘッダー + 空行 + ボディ」の出力を分割する
///
/// HTTP/1.x のレスポンス形式に従い、最初に出現する `\r\n\r\n` または `\n\n` で分ける。
pub(crate) fn split_headers_body(raw: &[u8]) -> (String, Vec<u8>) {
    let crlf = b"\r\n\r\n";
    let lf = b"\n\n";
    if let Some(pos) = find_subsequence(raw, crlf) {
        let headers = String::from_utf8_lossy(&raw[..pos]).into_owned();
        let body = raw[pos + crlf.len()..].to_vec();
        (headers, body)
    } else if let Some(pos) = find_subsequence(raw, lf) {
        let headers = String::from_utf8_lossy(&raw[..pos]).into_owned();
        let body = raw[pos + lf.len()..].to_vec();
        (headers, body)
    } else {
        (String::from_utf8_lossy(raw).into_owned(), Vec::new())
    }
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// テストサーバー起動やログ待機で使う共通タイムアウト
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(7);

/// サーバーのログに完了タスク回収のログが出るまで待つ
pub(crate) async fn assert_reaped_log(logs: &LogCapture) {
    let reaped = logs.wait_for("Reaped finished task", READ_TIMEOUT).await;
    assert!(reaped, "完了した接続タスクの回収ログが出力されなかった");
}

/// テスト終了時に reverse proxy タスクを必ず停止するガード
pub(crate) struct ProxyProcess(Option<JoinHandle<()>>);

impl Drop for ProxyProcess {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

/// reverse proxy を in-process で起動する
pub(crate) async fn start_reverse_proxy(upstream_port: u16) -> (ProxyProcess, u16) {
    let (proxy, port, _) = start_reverse_proxy_with_options(upstream_port, None, false).await;
    (proxy, port)
}

/// 同時接続数上限を指定して reverse proxy を起動する
pub(crate) async fn start_reverse_proxy_with_max_connections(
    upstream_port: u16,
    max_connections: usize,
) -> (ProxyProcess, u16) {
    let (proxy, port, _) =
        start_reverse_proxy_with_options(upstream_port, Some(max_connections), false).await;
    (proxy, port)
}

/// デバッグログを記録しながら reverse proxy を起動する
pub(crate) async fn start_reverse_proxy_with_debug(
    upstream_port: u16,
) -> (ProxyProcess, u16, LogCapture) {
    let (proxy, port, logs) = start_reverse_proxy_with_options(upstream_port, None, true).await;
    (
        proxy,
        port,
        logs.expect("デバッグ起動ではログキャプチャを取得できるはず (実装バグ)"),
    )
}

/// reverse proxy を in-process で起動する
pub(crate) async fn start_reverse_proxy_with_options(
    upstream_port: u16,
    max_connections: Option<usize>,
    debug: bool,
) -> (ProxyProcess, u16, Option<LogCapture>) {
    let logs = if debug { Some(LogCapture::new()) } else { None };
    let config = ProxyConfig {
        upstream_url: format!("http://127.0.0.1:{upstream_port}"),
        max_connections: max_connections.unwrap_or_else(|| ProxyConfig::default().max_connections),
        ..Default::default()
    };
    spawn_reverse_proxy(config, logs).await
}

/// 設定を指定して reverse proxy を in-process で起動する
///
/// `upstream_url` は `upstream_port` の値で上書きする。
pub(crate) async fn start_reverse_proxy_with_config(
    upstream_port: u16,
    mut config: ProxyConfig,
) -> (ProxyProcess, u16) {
    config.upstream_url = format!("http://127.0.0.1:{upstream_port}");
    let (proxy, port, _) = spawn_reverse_proxy(config, None).await;
    (proxy, port)
}

/// reverse proxy を in-process で起動する
async fn spawn_reverse_proxy(
    config: ProxyConfig,
    logs: Option<LogCapture>,
) -> (ProxyProcess, u16, Option<LogCapture>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("テスト reverse proxy の bind は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("テスト reverse proxy の local_addr は成功するはず (実装バグ)")
        .port();
    let task = tokio::spawn(async move {
        if let Err(e) = serve_proxy(listener, config, std::future::pending()).await {
            panic!("テスト reverse proxy がエラーで終了した: {e} (実装バグ)");
        }
    });
    (ProxyProcess(Some(task)), port, logs)
}

/// ヘッダー終端 (`\r\n\r\n`) の位置を返す
pub(crate) fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// 接続が閉じるまで読み取り、`read_timeout` 以内に閉じた場合の受信バイト列を返す
///
/// `read_timeout` は読み取り全体に対する期限で、読み取りごとの期限ではない。
pub(crate) async fn read_until_close(stream: &mut TcpStream, read_timeout: Duration) -> Vec<u8> {
    let collected = tokio::time::timeout(read_timeout, async {
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match stream.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => data.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                Err(e) => panic!("接続の読み取りが予期しないエラーになった: {e} (実装バグ)"),
            }
        }
        data
    })
    .await;
    match collected {
        Ok(data) => data,
        Err(_) => panic!("接続がタイムアウト内に閉じなかった (実装バグ)"),
    }
}

/// 接続が閉じるまで読み取り、`read_timeout` 以内に閉じることを確認する
pub(crate) async fn assert_connection_closed(stream: &mut TcpStream, read_timeout: Duration) {
    let _ = read_until_close(stream, read_timeout).await;
}

/// テストタスクを中止し、panic していないことを確認する
pub(crate) async fn abort_task(task: tokio::task::JoinHandle<()>) {
    task.abort();
    match task.await {
        Ok(()) => {}
        Err(e) if e.is_cancelled() => {}
        Err(e) => panic!("テストタスクが panic した: {e} (実装バグ)"),
    }
}

/// ヘッダー行に指定した行が完全一致で含まれるか確認する (大文字小文字は区別しない)
pub(crate) fn has_header_line(header_block: &[u8], expected: &str) -> bool {
    String::from_utf8_lossy(header_block)
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case(expected))
}

/// Upgrade リクエスト
pub(crate) const UPGRADE_REQUEST: &[u8] =
    b"GET /ws HTTP/1.1\r\nHost: example.com\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";

/// 101 Switching Protocols 応答
pub(crate) const UPGRADE_RESPONSE: &[u8] =
    b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";

/// 接続からリクエストヘッダー終端まで読み取る
pub(crate) async fn read_request_headers(conn: &mut TcpStream) -> Vec<u8> {
    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    while find_header_end(&received).is_none() {
        let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut chunk))
            .await
            .expect("上流のリクエスト受信がタイムアウトした (実装バグ)")
            .expect("上流のリクエスト受信は成功するはず (実装バグ)");
        assert!(n > 0, "上流へのリクエストが途中で切断された (実装バグ)");
        received.extend_from_slice(&chunk[..n]);
    }
    received
}

/// 1 接続を受け付けてリクエストヘッダー終端まで読み取る
pub(crate) async fn accept_and_read_headers(listener: &TcpListener) -> TcpStream {
    let (mut conn, _) = tokio::time::timeout(READ_TIMEOUT, listener.accept())
        .await
        .expect("上流の接続受付がタイムアウトした (実装バグ)")
        .expect("上流への接続受付は成功するはず (実装バグ)");
    let _ = read_request_headers(&mut conn).await;
    conn
}

/// upstream へ 101 Switching Protocols 応答を返す
pub(crate) async fn write_101_response(conn: &mut TcpStream) {
    conn.write_all(UPGRADE_RESPONSE)
        .await
        .expect("101 応答の送信は成功するはず (実装バグ)");
    conn.flush()
        .await
        .expect("101 応答の flush は成功するはず (実装バグ)");
}

/// クライアントから Upgrade リクエストを送り、101 応答のヘッダーを読み取る
///
/// 101 のヘッダー終端以降に同時に受信したバイト列を返す。
pub(crate) async fn open_upgrade_tunnel(proxy_port: u16) -> (TcpStream, Vec<u8>) {
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(UPGRADE_REQUEST)
        .await
        .expect("Upgrade リクエストの送信は成功するはず (実装バグ)");
    client
        .flush()
        .await
        .expect("Upgrade リクエストの flush は成功するはず (実装バグ)");

    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    while find_header_end(&received).is_none() {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut chunk))
            .await
            .expect("101 応答の受信がタイムアウトした (実装バグ)")
            .expect("101 応答の受信は成功するはず (実装バグ)");
        assert!(n > 0, "101 応答が届く前に接続が閉じた (実装バグ)");
        received.extend_from_slice(&chunk[..n]);
    }
    let header_end =
        find_header_end(&received).expect("101 応答のヘッダー終端が見つからない (実装バグ)");
    assert!(
        received.starts_with(b"HTTP/1.1 101 "),
        "101 応答が先頭にない: {:?}",
        String::from_utf8_lossy(&received)
    );
    assert!(
        has_header_line(&received[..header_end], "Connection: upgrade"),
        "101 応答に Connection: upgrade が含まれない (実装バグ)"
    );
    assert!(
        has_header_line(&received[..header_end], "Upgrade: websocket"),
        "101 応答に Upgrade: websocket が含まれない (実装バグ)"
    );
    (client, received[header_end + 4..].to_vec())
}

/// 2 接続目のリクエストが 200 と `ok` で応答されるまで試行する
///
/// permit が解放されるまで accept ループが超過接続を破棄するため、固定時間待たずに
/// 期限付きで試行を繰り返す。呼び出し側の upstream タスクが新しい接続で応答する前提。
pub(crate) async fn wait_for_second_connection(proxy_port: u16) {
    let deadline = tokio::time::Instant::now() + READ_TIMEOUT;
    loop {
        let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
            .await
            .expect("reverse proxy への接続は成功するはず (実装バグ)");
        if client
            .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
            .await
            .is_ok()
        {
            let response = read_until_close(&mut client, Duration::from_secs(1)).await;
            if response.starts_with(b"HTTP/1.1 200 ") {
                assert!(
                    response.ends_with(b"ok"),
                    "2 接続目の応答ボディが一致しない (実装バグ)"
                );
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "タイムアウト後に次の接続が受理されるはず (実装バグ)"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
