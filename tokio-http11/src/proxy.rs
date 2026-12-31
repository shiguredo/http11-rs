//! Tokio ベースの HTTP/1.1 リバースプロキシ
//!
//! downstream からのリクエストを upstream へ転送し、レスポンスを返す。
//! 接続プール、Keep-Alive、Upgrade、absolute-form の request-target 変換、
//! 同時接続数制限、graceful shutdown を提供する。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::ConfigVerifierExt;
use shiguredo_http11::upgrade::Upgrade;
use shiguredo_http11::uri::Uri;
use shiguredo_http11::{
    BodyKind, BodyProgress, DecoderLimits, HeaderName, HttpHead, Request, RequestDecoder, Response,
    ResponseDecoder, ResponseHead, StatusCode, encode_chunk, encode_request_headers,
    encode_response_headers,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::Instant as TokioInstant;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tracing::{debug, error, info};

use crate::Error;
use crate::timeout::{deadline_after, flush_with_timeout, write_all_with_timeout};

/// リバースプロキシの設定
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    /// 転送先 upstream の URL
    pub upstream_url: String,
    /// downstream の同時接続数上限
    pub max_connections: usize,
    /// downstream のリクエストヘッダーを接続開始から受信完了するまでの総時間上限
    ///
    /// 既定値は 30 秒。
    pub request_header_timeout: Duration,
    /// downstream のリクエストヘッダー完了からボディ完了までの総時間上限
    ///
    /// 既定値は 300 秒。
    pub request_body_timeout: Duration,
    /// upstream へのリクエスト送信完了からレスポンスヘッダー完了までの総時間上限
    ///
    /// 既定値は 30 秒。
    pub response_header_timeout: Duration,
    /// upstream のレスポンスヘッダー完了からボディ完了までの総時間上限
    ///
    /// 既定値は 300 秒。
    pub response_body_timeout: Duration,
    /// read の待機タイムアウトと 101 後のトンネルのアイドルタイムアウト
    ///
    /// 通常の HTTP 処理では、各フェーズのデッドラインまでの残り時間とこの値の
    /// 短い方を 1 回の read に適用する。101 Switching Protocols 後のトンネル転送
    /// では、接続全体のアイドルタイムアウトとして適用する。downstream / upstream の
    /// いずれかでデータを受信したとき、または書き込みが完了したときに期限を更新し、
    /// データの受信も書き込み処理の実行もない状態がこの値の間続くと閉じる。書き込み
    /// 処理の実行中は `write_timeout` で有界なため、反対方向の read のアイドル
    /// タイムアウトでは打ち切らない。既定値は 30 秒。
    pub read_timeout: Duration,
    /// 1 回の `write_all` / `flush` と 101 後のトンネルの `shutdown` のタイムアウト
    ///
    /// 大きなリクエストや応答は分割して書き込むため、書き込みが進み続ける限り
    /// 送信全体の総時間は制限されない。101 Switching Protocols 後のトンネル転送の
    /// write / flush と、EOF 時およびタイムアウト・エラー時の shutdown にも適用する。
    /// 既定値は 30 秒。
    pub write_timeout: Duration,
    /// graceful shutdown 時に実行中タスクを待つタイムアウト
    pub shutdown_timeout: Duration,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            upstream_url: "https://example.com".to_string(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
            request_header_timeout: DEFAULT_REQUEST_HEADER_TIMEOUT,
            request_body_timeout: DEFAULT_REQUEST_BODY_TIMEOUT,
            response_header_timeout: DEFAULT_RESPONSE_HEADER_TIMEOUT,
            response_body_timeout: DEFAULT_RESPONSE_BODY_TIMEOUT,
            read_timeout: DEFAULT_READ_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            shutdown_timeout: Duration::from_secs(SHUTDOWN_TIMEOUT_SECS),
        }
    }
}

/// リバースプロキシを起動する
///
/// `shutdown` が完了するまで downstream の接続を受け付け、完了後は接続プールを
/// drain して実行中タスクを待機する。タイムアウトした場合は残りのタスクを abort する。
pub async fn serve_proxy(
    listener: TcpListener,
    config: ProxyConfig,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    if config.max_connections == 0 || config.max_connections > Semaphore::MAX_PERMITS {
        return Err(format!(
            "max_connections must be between 1 and {}",
            Semaphore::MAX_PERMITS
        )
        .into());
    }

    // upstream URL から scheme / host / port を抽出
    let upstream = parse_upstream_url(&config.upstream_url)?;
    let upstream_host_header = format_host_header(upstream.scheme, &upstream.host, upstream.port);
    let upstream = Arc::new(upstream);

    // TLS 設定を事前に作成
    let tls_config = Arc::new(ClientConfig::with_platform_verifier()?);
    let tls_connector = TlsConnector::from(tls_config);

    // 接続プールを作成 (状態は pool_task が単一所有し、mpsc チャネルで操作を依頼する)
    let pool_config = PoolConfig::default();
    let (pool_tx, pool_rx) = mpsc::channel::<PoolCmd>(POOL_CHANNEL_CAPACITY);
    let mut tasks: JoinSet<()> = JoinSet::new();
    tasks.spawn(pool_task(ConnectionPool::new(pool_config.clone()), pool_rx));

    // 定期的なクリーンアップタスク (CancellationToken で停止可能)
    let cancel_token = CancellationToken::new();
    let cleanup_pool = pool_tx.clone();
    let cleanup_cancel = cancel_token.clone();
    tasks.spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                _ = cleanup_cancel.cancelled() => break,
                _ = interval.tick() => {
                    // プールタスクが終了済みなら送信失敗するためその場合は終了する
                    if cleanup_pool.send(PoolCmd::Cleanup).await.is_err() {
                        break;
                    }
                }
            }
        }
        debug!("Cleanup task stopped");
    });

    let addr = listener.local_addr()?;
    info!(
        addr = %addr,
        upstream = %config.upstream_url,
        max_connections = config.max_connections,
        "Reverse proxy listening"
    );
    info!(
        max_connections_per_host = pool_config.max_connections_per_host,
        idle_timeout_secs = pool_config.idle_timeout_secs,
        max_lifetime_secs = pool_config.max_lifetime_secs,
        "Connection pool enabled"
    );

    tokio::pin!(shutdown);
    let connection_limit = Arc::new(Semaphore::new(config.max_connections));
    let timeouts = Timeouts::from_config(&config);

    loop {
        tokio::select! {
            result = listener.accept() => {
                let (socket, peer_addr) = result?;
                let permit = match connection_limit.clone().try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => {
                        info!(peer_addr = %peer_addr, "Connection limit reached");
                        continue;
                    }
                };
                let upstream = upstream.clone();
                let upstream_host_header = upstream_host_header.clone();
                let pool = pool_tx.clone();
                let tls_connector = tls_connector.clone();
                tasks.spawn(async move {
                    let _permit = permit;
                    if let Err(e) = handle_client(socket, &upstream, &upstream_host_header, pool, tls_connector, timeouts).await {
                        error!(peer_addr = %peer_addr, error = %e, "Client handler error");
                    }
                });
            }
            // 完了したタスクを回収して JoinSet の管理情報を解放する。
            // JoinSet が空のとき join_next() は即座に None を返すためガードする。
            result = tasks.join_next(), if !tasks.is_empty() => {
                match result {
                    Some(Ok(())) => debug!("Reaped finished task"),
                    Some(Err(e)) => error!(error = %e, "Task join error"),
                    None => {}
                }
            }
            _ = &mut shutdown => break,
        }
    }

    // Graceful shutdown
    info!("Shutting down gracefully, waiting for active connections");

    // クリーンアップタスクを停止する
    cancel_token.cancel();

    // 接続プール内の idle 接続を drain する
    let (drain_reply, drain_rx) = oneshot::channel();
    // プールタスクが既に終了している場合は送信失敗する (その場合は 0 件扱い)
    let _ = pool_tx.send(PoolCmd::Drain { reply: drain_reply }).await;
    let drained = drain_rx.await.unwrap_or(0);
    info!(drained_connections = drained, "Connection pool drained");

    // 実行中タスク (クリーンアップ + クライアント接続) の完了を待機する
    if tokio::time::timeout(config.shutdown_timeout, async {
        while tasks.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        info!("Shutdown timeout reached, aborting remaining tasks");
        tasks.abort_all();
        // abort 後の JoinError は期待動作のため無視する
        while tasks.join_next().await.is_some() {}
    }

    info!("Reverse proxy stopped");
    Ok(())
}

/// upstream の scheme
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Scheme {
    Http,
    Https,
}

impl Scheme {
    /// RFC 9110 Section 4.2.1 / 4.2.2 のデフォルトポート
    fn default_port(self) -> u16 {
        match self {
            Scheme::Http => 80,
            Scheme::Https => 443,
        }
    }
}

/// upstream URL から抽出した接続情報
#[derive(Debug, Clone)]
struct UpstreamUrl {
    scheme: Scheme,
    /// IPv6 リテラルは brackets を **含まない** 裸の host (例: "::1")
    host: String,
    port: u16,
}

impl UpstreamUrl {
    /// 接続プールキー
    fn key(&self) -> UpstreamKey {
        (self.scheme, self.host.clone(), self.port)
    }
}

/// 接続プールキー: scheme / host / port のタプル
type UpstreamKey = (Scheme, String, u16);

/// upstream URL をパースして scheme / host / port を抽出する
///
/// 受理する形式:
/// - `http://host[:port][/path][?query]`
/// - `https://host[:port][/path][?query]`
/// - IPv6 リテラルは `[host]` 形式 (例: `https://[::1]:8443/`)
///
/// path / query 部は upstream への接続に使用しない (クライアントの request-target は
/// リクエストごとに上流へ転送する)。
fn parse_upstream_url(url: &str) -> Result<UpstreamUrl, Error> {
    let uri = shiguredo_http11::uri::Uri::parse(url)?;
    let scheme = match uri.scheme().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("http") => Scheme::Http,
        Some("https") => Scheme::Https,
        _ => {
            return Err(
                format!("upstream URL must start with http:// or https://: {}", url).into(),
            );
        }
    };

    let host = uri
        .host()
        .ok_or_else(|| format!("upstream URL has empty host: {}", url))?;
    if host.is_empty() {
        return Err(format!("upstream URL has empty host: {}", url).into());
    }
    // RFC 3986 の IP-literal はブラケット付きで保持されるため、
    // TcpStream::connect に渡す裸のホストへ変換する。
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);

    let port = uri.port().unwrap_or(scheme.default_port());

    Ok(UpstreamUrl {
        scheme,
        host: host.to_string(),
        port,
    })
}

/// Host ヘッダー値を組み立てる (RFC 9110 Section 7.2)
///
/// - デフォルトポートは省略する (正書法)
/// - IPv6 リテラルはブラケット表記で構築する
fn format_host_header(scheme: Scheme, host: &str, port: u16) -> String {
    let host_part = if host.contains(':') {
        format!("[{}]", host)
    } else {
        host.to_string()
    };
    if port == scheme.default_port() {
        host_part
    } else {
        format!("{}:{}", host_part, port)
    }
}

/// upstream への接続。plaintext / TLS を保持する
///
/// `BufWriter` で wrap することで書き込みのシステムコール回数を抑える。
/// TLS バリアント (`rustls::ClientConnection` 内蔵) は plaintext の十数倍のサイズが
/// あるため `Box` でヒープに退避し、enum バリアント間のサイズ差を抑える。
enum UpstreamStream {
    Plain(BufWriter<TcpStream>),
    Tls(Box<BufWriter<TlsStream<TcpStream>>>),
}

impl AsyncRead for UpstreamStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            UpstreamStream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for UpstreamStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            UpstreamStream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            UpstreamStream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Plain(s) => Pin::new(s).poll_flush(cx),
            UpstreamStream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            UpstreamStream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// 接続プールの設定
#[derive(Debug, Clone)]
struct PoolConfig {
    /// ホストあたりの最大接続数
    max_connections_per_host: usize,
    /// アイドル接続のタイムアウト（秒）
    idle_timeout_secs: u64,
    /// 接続の最大生存時間（秒）
    max_lifetime_secs: u64,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_connections_per_host: 10,
            idle_timeout_secs: 60,
            max_lifetime_secs: 300,
        }
    }
}

/// プールされた接続
struct PooledConnection {
    stream: UpstreamStream,
    created_at: Instant,
    last_used: Instant,
}

impl PooledConnection {
    fn new(stream: UpstreamStream) -> Self {
        let now = Instant::now();
        Self {
            stream,
            created_at: now,
            last_used: now,
        }
    }

    /// 接続が有効かどうかを確認
    fn is_valid(&self, config: &PoolConfig) -> bool {
        let now = Instant::now();
        let idle_duration = now.duration_since(self.last_used);
        let lifetime = now.duration_since(self.created_at);

        idle_duration < Duration::from_secs(config.idle_timeout_secs)
            && lifetime < Duration::from_secs(config.max_lifetime_secs)
    }
}

/// 接続プール
///
/// 状態は単一タスク (pool_task) が所有し、mpsc チャネル経由で操作を依頼する。
/// Mutex / RwLock は使わないため、ロック保持時間・ロック順序 (デッドロック)・
/// await をまたいだ保持といった考慮が不要になる。
struct ConnectionPool {
    /// scheme / host / port ごとのアイドル接続
    ///
    /// 旧実装は host 文字列のみをキーにしていたため、`http://a:8080/` と
    /// `https://a:443/` のプールエントリが混在する経路があった。
    idle_connections: HashMap<UpstreamKey, Vec<PooledConnection>>,
    config: PoolConfig,
}

impl ConnectionPool {
    fn new(config: PoolConfig) -> Self {
        Self {
            idle_connections: HashMap::new(),
            config,
        }
    }

    /// プールからアイドル接続を取得 (所有タスク内で高速に実行)
    fn try_acquire(&mut self, key: &UpstreamKey) -> Option<PooledConnection> {
        if let Some(connections) = self.idle_connections.get_mut(key) {
            while let Some(mut conn) = connections.pop() {
                if conn.is_valid(&self.config) {
                    conn.last_used = Instant::now();
                    return Some(conn);
                }
                // 無効な接続は破棄
            }
        }
        None
    }

    /// 接続をプールに返却
    fn release(&mut self, key: UpstreamKey, conn: PooledConnection) {
        if !conn.is_valid(&self.config) {
            return;
        }

        let connections = self.idle_connections.entry(key).or_default();

        // 最大接続数を超えている場合は破棄
        if connections.len() >= self.config.max_connections_per_host {
            return;
        }

        connections.push(conn);
    }

    /// 期限切れの接続を削除
    fn cleanup_expired(&mut self) {
        for connections in self.idle_connections.values_mut() {
            connections.retain(|conn| conn.is_valid(&self.config));
        }
        self.idle_connections
            .retain(|_, connections| !connections.is_empty());
    }

    /// プールの統計情報を取得
    fn stats(&self) -> (usize, usize) {
        let endpoints = self.idle_connections.len();
        let connections: usize = self.idle_connections.values().map(|v| v.len()).sum();
        (endpoints, connections)
    }

    /// プール内の全 idle 接続を破棄し、drain した接続数を返す
    ///
    /// Shutdown 時に呼び出す。接続は drop することで OS レベルでクローズされる。
    /// TLS close_notify は tokio_rustls の Drop 実装に委ねる。
    fn drain(&mut self) -> usize {
        let count: usize = self.idle_connections.values().map(|v| v.len()).sum();
        self.idle_connections.clear();
        count
    }
}

/// 新規接続を作成 (プールタスク外で実行)。scheme で plaintext / TLS を分岐する。
async fn create_connection(
    scheme: Scheme,
    host: &str,
    port: u16,
    tls_connector: &TlsConnector,
) -> Result<PooledConnection, Box<dyn std::error::Error + Send + Sync>> {
    let tcp_stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| "upstream TCP connect timed out")??;
    let stream = match scheme {
        Scheme::Http => UpstreamStream::Plain(BufWriter::with_capacity(65536, tcp_stream)),
        Scheme::Https => {
            // RFC 6066 Section 3: SNI / TLS Server Name は裸の host (ブラケット無し) を使う
            let server_name = ServerName::try_from(host.to_string())?;
            let tls_stream = tokio::time::timeout(
                CONNECT_TIMEOUT,
                tls_connector.connect(server_name, tcp_stream),
            )
            .await
            .map_err(|_| "upstream TLS handshake timed out")??;
            UpstreamStream::Tls(Box::new(BufWriter::with_capacity(65536, tls_stream)))
        }
    };
    Ok(PooledConnection::new(stream))
}

/// 接続プールへの操作依頼 (mpsc チャネル経由)
enum PoolCmd {
    /// アイドル接続の取得。プールに無ければ None を応答し、依頼側で新規接続を作る
    Acquire {
        key: UpstreamKey,
        reply: oneshot::Sender<Option<PooledConnection>>,
    },
    /// 接続をプールへ返却
    Release {
        key: UpstreamKey,
        conn: PooledConnection,
    },
    /// 期限切れ接続の掃除 (定期クリーンアップタスクから依頼)
    Cleanup,
    /// 全アイドル接続の破棄 (Graceful shutdown)。破棄した接続数を oneshot で応答する
    Drain { reply: oneshot::Sender<usize> },
}

/// 接続プール操作用チャネルのバッファ数
const POOL_CHANNEL_CAPACITY: usize = 16;

/// 接続プールを所有する単一タスク
///
/// 状態の所有者を 1 箇所に定めるため、プールへの操作はすべてこのタスク経由で行う。
async fn pool_task(mut pool: ConnectionPool, mut rx: mpsc::Receiver<PoolCmd>) {
    while let Some(cmd) = rx.recv().await {
        match cmd {
            PoolCmd::Acquire { key, reply } => {
                // 依頼側が応答を待たずに drop した場合は送信失敗になるため無視する
                let _ = reply.send(pool.try_acquire(&key));
            }
            PoolCmd::Release { key, conn } => pool.release(key, conn),
            PoolCmd::Cleanup => {
                pool.cleanup_expired();
                let (hosts, conns) = pool.stats();
                debug!(hosts, connections = conns, "Pool cleanup done");
            }
            PoolCmd::Drain { reply } => {
                let _ = reply.send(pool.drain());
                break;
            }
        }
    }
    debug!("Pool task stopped");
}

/// 共有可能な接続プール (単一タスク所有 + mpsc チャネル)
type SharedPool = mpsc::Sender<PoolCmd>;

/// Graceful shutdown タイムアウト (秒)
const SHUTDOWN_TIMEOUT_SECS: u64 = 30;
/// downstream の同時接続数の既定上限 (server と同じ 1024)
///
/// RFC 9112 Section 9.4: 過剰な open connections のような DoS 的トラフィックを
/// 拒否できる。upstream 接続プールの idle 保持上限とは独立している。
const DEFAULT_MAX_CONNECTIONS: usize = 1024;
/// upstream への接続タイムアウト
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// downstream のリクエストヘッダーを接続開始から受信完了するまでの既定の総時間上限
const DEFAULT_REQUEST_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// downstream のリクエストボディの既定の総時間上限
const DEFAULT_REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(300);
/// upstream のレスポンスヘッダーの既定の総時間上限
const DEFAULT_RESPONSE_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// upstream のレスポンスボディの既定の総時間上限
const DEFAULT_RESPONSE_BODY_TIMEOUT: Duration = Duration::from_secs(300);
/// 通常の read の待機タイムアウトと 101 後のトンネルの接続全体のアイドルタイムアウトの既定値
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// 1 回の write_all / flush と 101 後のトンネルの shutdown の既定のタイムアウト
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// proxy のハンドラーが使うタイムアウト設定
#[derive(Debug, Clone, Copy)]
struct Timeouts {
    request_header: Duration,
    request_body: Duration,
    response_header: Duration,
    response_body: Duration,
    read: Duration,
    write: Duration,
}

impl Timeouts {
    fn from_config(config: &ProxyConfig) -> Self {
        Self {
            request_header: config.request_header_timeout,
            request_body: config.request_body_timeout,
            response_header: config.response_header_timeout,
            response_body: config.response_body_timeout,
            read: config.read_timeout,
            write: config.write_timeout,
        }
    }
}

/// デッドラインと `read_timeout` を適用して 1 回読み取る
///
/// デッドラインまでの残り時間と `read_timeout` の短い方を適用する。
/// 期限を過ぎている場合は待たずにタイムアウトのエラーを返す。
/// タイムアウトのエラーメッセージには `timeout_message` を使う。
async fn read_with_timeout<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut [u8],
    deadline: Option<TokioInstant>,
    read_timeout: Duration,
    timeout_message: &'static str,
) -> std::io::Result<usize> {
    let timeout = match deadline {
        None => read_timeout,
        Some(deadline) => match deadline.checked_duration_since(TokioInstant::now()) {
            Some(remaining) if !remaining.is_zero() => remaining.min(read_timeout),
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    timeout_message,
                ));
            }
        },
    };
    match tokio::time::timeout(timeout, reader.read(buf)).await {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            timeout_message,
        )),
    }
}

/// OWS (SP / HTAB) のみを除去する。
///
/// `str::trim()` は NBSP 等の Unicode 空白も除去するため、ライブラリの
/// `trim_ows` と解釈がずれる。Connection のトークン解析では ASCII OWS のみを
/// 除去する。
fn trim_ows(value: &str) -> &str {
    value.trim_matches(|c| c == ' ' || c == '\t')
}

/// `Expect: 100-continue` が含まれるか判定する。
fn has_expect_100_continue(headers: &[(HeaderName, String)]) -> bool {
    headers
        .iter()
        .any(|(name, value)| name == "Expect" && value.eq_ignore_ascii_case("100-continue"))
}

/// Upgrade リクエストか判定する。
///
/// RFC 9110 Section 7.8: `Connection: upgrade` と `Upgrade` の両方が必要。
/// HTTP/1.0 リクエストの Upgrade ヘッダーは MUST ignore する。
/// Upgrade ヘッダーの値に有効な protocol が 1 つ以上含まれることも必要。
fn is_upgrade_request(version: &str, headers: &[(HeaderName, String)]) -> bool {
    if version != "HTTP/1.1" {
        return false;
    }
    let has_upgrade_token =
        headers
            .iter()
            .filter(|(name, _)| name == "Connection")
            .any(|(_, value)| {
                value
                    .split(',')
                    .any(|token| trim_ows(token).eq_ignore_ascii_case("upgrade"))
            });
    let has_upgrade_header = headers.iter().any(|(name, value)| {
        name == "Upgrade"
            && Upgrade::parse(value).is_ok_and(|upgrade| !upgrade.protocols().is_empty())
    });
    has_upgrade_token && has_upgrade_header
}

/// 上流へ送る request-target の形式を変換する
///
/// http/https の absolute-form は origin-form に変換する (RFC 9112 Section 3.2.1 / 3.2.2)。
/// OPTIONS の absolute-form で path が空かつ query がない場合は `*` に変換する
/// (RFC 9112 Section 3.2.4)。origin-form、asterisk-form、その他のスキーム、
/// authority または host を持たない absolute-form、`Uri::parse` できない入力、fragment を含む
/// 入力はそのまま返す。RFC 9110 Section 9.1: メソッドトークンは case-sensitive のため
/// OPTIONS は完全一致で判定する。
/// 将来 RFC が改訂されて request-target の扱いが変更される可能性がある。
fn upstream_request_target(method: &str, target: &str) -> String {
    if target.starts_with('/') || target == "*" {
        return target.to_string();
    }
    let Ok(uri) = Uri::parse(target) else {
        return target.to_string();
    };
    let Some(scheme) = uri.scheme() else {
        return target.to_string();
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return target.to_string();
    }
    if uri.host().is_none_or(|host| host.is_empty()) || uri.fragment().is_some() {
        return target.to_string();
    }
    if method == "OPTIONS" && uri.path().is_empty() && uri.query().is_none() {
        return "*".to_string();
    }
    uri.origin_form()
}

async fn handle_client(
    mut socket: TcpStream,
    upstream: &UpstreamUrl,
    upstream_host_header: &str,
    pool: SharedPool,
    tls_connector: TlsConnector,
    timeouts: Timeouts,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // クライアントからリクエストヘッダーを受信
    let mut decoder = RequestDecoder::new();
    const READ_CHUNK: usize = 4096;
    let header_deadline = deadline_after(timeouts.request_header);
    let (req_head, req_body_kind) = loop {
        let want = decoder.available_buf().min(READ_CHUNK);
        if want == 0 {
            return Err("decoder buffer full".into());
        }
        let buf = decoder.mut_buf(want)?;
        let n = read_with_timeout(
            &mut socket,
            buf,
            header_deadline,
            timeouts.read,
            "request header timeout",
        )
        .await?;
        if n == 0 {
            decoder.advance_buf(0);
            debug!("client input is empty");
            return Ok(());
        }
        decoder.advance_buf(n);
        debug!(bytes = n, "Received bytes from client");

        if let Some(result) = decoder.decode_headers()? {
            break result;
        }
    };

    debug!(
        method = %req_head.method(),
        uri = %req_head.uri(),
        version = %req_head.version(),
        "Request line"
    );
    debug!(count = req_head.headers().len(), "Received headers");

    // リクエストヘッダーが完了した時点からボディのデッドラインを開始する。
    // Expect への応答書き込みに要した時間は、後続のボディ read の残り時間に
    // 含まれる。
    let body_deadline = deadline_after(timeouts.request_body);

    // CONNECT (RFC 9110 Section 9.3.6) のうち受理されたもの (ヘッダーのみ /
    // Content-Length: 0) は、reverse proxy の責務外 (任意宛先へのトンネル化は
    // forward proxy 機能) という設計判断により 405 Method Not Allowed で拒否する。
    // RFC 9110 Section 15.5.6 + Section 10.2.1: 405 では `Allow` ヘッダーで
    // 許可メソッド一覧を返す MUST。
    // decoder は受理した CONNECT 受信で Tunnel phase に遷移しているため後続の
    // decode_headers() / decode() / peek_body() は使えず、本判定を抜けると
    // ハンドラがハングする経路を持つ。受理されない CONNECT (content を宣言する場合や
    // Content-Length / Transfer-Encoding が不正な場合) は decode_headers() が InvalidData
    // を返し、接続クローズのみ行う (HTTP 400 応答は未実装)。
    if matches!(req_body_kind, BodyKind::Tunnel) {
        info!(method = %req_head.method(), "CONNECT rejected with 405 Method Not Allowed");
        let response = Response::with_status(StatusCode::METHOD_NOT_ALLOWED)
            .header(
                "Allow",
                "GET, HEAD, POST, PUT, DELETE, OPTIONS, PATCH, QUERY",
            )?
            .header("Content-Length", "0")?
            .header("Connection", "close")?;
        write_all_with_timeout(&mut socket, &response.encode()?, timeouts.write).await?;
        return Ok(());
    }

    // RFC 9110 Section 10.1.1: 100-continue を待つクライアントに対して、
    // ボディ読み取り前に 100 Continue を返す。proxy 自身が 100 を生成するため、
    // upstream へは Expect を転送しない (二重 100 を避ける)。
    let expect_100_continue = has_expect_100_continue(req_head.headers());
    if matches!(
        req_body_kind,
        BodyKind::ContentLength(_) | BodyKind::Chunked
    ) && expect_100_continue
    {
        write_all_with_timeout(
            &mut socket,
            b"HTTP/1.1 100 Continue\r\nVia: 1.1 http11_reverse_proxy\r\n\r\n",
            timeouts.write,
        )
        .await?;
        flush_with_timeout(&mut socket, timeouts.write).await?;
    }

    // リクエストボディとトレーラーを収集
    let mut request_body = Vec::new();
    let mut request_trailers = Vec::new();
    if !matches!(req_body_kind, BodyKind::None) {
        'outer: loop {
            loop {
                match decoder.peek_body() {
                    Some(data) => {
                        request_body.extend_from_slice(data);
                        let len = data.len();
                        match decoder.consume_body(len)? {
                            BodyProgress::Complete { trailers } => {
                                request_trailers = trailers;
                                break 'outer;
                            }
                            // NeedData (chunked CRLF 不足) でも内側ループ継続。
                            // 直後の peek_body() は None を返すため progress 分岐に進む。
                            BodyProgress::Advanced | BodyProgress::NeedData => {}
                        }
                    }
                    None => {
                        // peek_body() が None でも progress() で状態遷移を試みる
                        match decoder.progress()? {
                            BodyProgress::Complete { trailers } => {
                                request_trailers = trailers;
                                break 'outer;
                            }
                            BodyProgress::Advanced => continue,
                            // バッファ不足: 内側ループを抜けて I/O 読み取りに戻る
                            BodyProgress::NeedData => break,
                        }
                    }
                }
            }

            let want = decoder.available_buf().min(READ_CHUNK);
            if want == 0 {
                return Err("decoder buffer full".into());
            }
            let buf = decoder.mut_buf(want)?;
            let n = read_with_timeout(
                &mut socket,
                buf,
                body_deadline,
                timeouts.read,
                "request body timeout",
            )
            .await?;
            if n == 0 {
                decoder.advance_buf(0);
                // クライアントが切断した - 不完全なボディを upstream に送信してはいけない
                return Err("client disconnected during request body".into());
            }
            decoder.advance_buf(n);
        }
    }

    // Connection ヘッダーに列挙されたヘッダー名を収集 (into_parts() 前に実行)
    let connection_headers: Vec<String> = req_head
        .headers()
        .iter()
        .filter(|(name, _)| name == "Connection")
        .flat_map(|(_, value)| {
            value
                .split(',')
                .map(|s| trim_ows(s).to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .collect();

    let is_upgrade = is_upgrade_request(req_head.version(), req_head.headers());

    // RFC 9110 Section 7.8 / RFC 9931 Section 4.1: Upgrade の早期プロトコルデータは
    // 101 を受信するまで上流へ送らない。上流が Upgrade を拒否した場合に早期データが
    // 次の HTTP リクエストとして解釈される Request Smuggling を防ぐ本プロキシの
    // 防御設計である。101 を受信した場合のみ、101 ヘッダー転送後に上流へ送る。
    // 将来 RFC が改訂されて Upgrade の早期データの扱いが変更される可能性がある。
    let client_early_data = if is_upgrade {
        decoder.take_remaining()
    } else {
        Vec::new()
    };

    // 全フィールドを消費して取り出す
    // version は転送せず HTTP/1.1 固定 (RFC 9112 Section 2.3: 仲介者は自身の HTTP-version を送信 MUST)
    let (method, uri, _version, headers) = req_head.into_parts();
    // RFC 9112 Section 3.2.2: Host は request-target の authority と一致させる必要がある。
    // 本プロキシは gateway として upstream の Host へ差し替える (RFC 9110 Section 3.7) ため、
    // absolute-form の request-target は origin-form に変換して HostAuthorityMismatch を
    // 防ぐ。OPTIONS で path が空かつ query がない場合は `*` にする。
    let upstream_target = upstream_request_target(method.as_str(), &uri);
    let mut upstream_request = Request::new(method, upstream_target)?;

    // ヘッダーをコピー (hop-by-hop ヘッダー、Host、Content-Length は除外)
    // Content-Length は Transfer-Encoding 除外後に不整合が生じる可能性があるため除外し、
    // encoder の自動設定に任せる (RFC 9112 Section 6.3 対応)
    for (name, value) in headers {
        if name == "host" {
            continue;
        }
        if name == "content-length" {
            continue;
        }
        // proxy が 100 Continue を生成済みなので、upstream には転送しない。
        if name == "expect" && expect_100_continue {
            continue;
        }
        if is_hop_by_hop_header(&name, &connection_headers) && !(is_upgrade && name == "upgrade") {
            continue;
        }
        upstream_request.add_header(name, value)?;
    }

    upstream_request.add_header("Host", upstream_host_header)?;
    // RFC 9110 Section 7.6.3: 仲介者は Via を付与すべき (SHOULD)。
    upstream_request.add_header("Via", "1.1 http11_reverse_proxy")?;
    // Upgrade でない場合は Keep-Alive を使用して接続を再利用する。
    // Upgrade の場合は hop-by-hop な Connection / Upgrade を upstream へ引き継ぐ。
    if is_upgrade {
        upstream_request.add_header("Connection", "upgrade")?;
    } else {
        upstream_request.add_header("Connection", "keep-alive")?;
    }
    // 元リクエストにフレーミングがあった場合のみボディを引き継ぐ。
    // BodyKind::None なら upstream にもボディなしで送る (Content-Length 自動付与もしない)。
    let mut upstream_request = if matches!(req_body_kind, BodyKind::None) {
        upstream_request
    } else {
        upstream_request.body(request_body)
    };

    debug!(
        body_size = upstream_request.body_bytes().map(<[u8]>::len).unwrap_or(0),
        trailer_count = request_trailers.len(),
        "Upstream request body"
    );

    // トレーラーがある場合は chunked で再フレーミングする。HTTP/1.1 の
    // trailer は chunked の終端チャンク後にしか送れないため、Content-Length
    // によるフレーミングでは転送できない。
    let request_bytes = if request_trailers.is_empty() {
        upstream_request.encode()?
    } else {
        upstream_request.add_header("Transfer-Encoding", "chunked")?;
        if !upstream_request.has_header("Trailer") {
            let names = request_trailers
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            upstream_request.add_header("Trailer", &names)?;
        }

        let mut bytes = encode_request_headers(&upstream_request)?;
        let body = upstream_request.body_bytes().unwrap_or(&[]);
        if !body.is_empty() {
            bytes.extend_from_slice(&encode_chunk(body));
        }
        bytes.extend_from_slice(b"0\r\n");
        for (name, value) in &request_trailers {
            bytes.extend_from_slice(format!("{}: {}\r\n", name, value).as_bytes());
        }
        bytes.extend_from_slice(b"\r\n");
        bytes
    };

    let request_method = upstream_request.method().to_string();

    let forward_request = ForwardRequest {
        bytes: &request_bytes,
        early_data: &client_early_data,
        method: &request_method,
    };

    // 接続プールから接続を取得してリクエストを送信
    let result = stream_upstream_response_pooled(
        &mut socket,
        &forward_request,
        upstream,
        pool.clone(),
        &tls_connector,
        timeouts,
    )
    .await;

    // エラーの場合はログに出力
    if let Err(ref e) = result {
        debug!(error = %e, "Proxy forwarding error");
    }

    result
}

/// upstream へ転送するリクエストの情報
struct ForwardRequest<'a> {
    /// エンコード済みのリクエストバイト列
    bytes: &'a [u8],
    /// 101 を受信するまで保持したクライアントの早期データ
    early_data: &'a [u8],
    /// 元リクエストのメソッド (レスポンスのボディ判定に使う)
    method: &'a str,
}

async fn stream_upstream_response_pooled(
    downstream: &mut TcpStream,
    request: &ForwardRequest<'_>,
    upstream: &UpstreamUrl,
    pool: SharedPool,
    tls_connector: &TlsConnector,
    timeouts: Timeouts,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let start = Instant::now();
    let key = upstream.key();

    // まずプールへアイドル接続の取得を依頼する (状態はプールタスクが所有)
    let (acquire_reply, acquire_rx) = oneshot::channel();
    pool.send(PoolCmd::Acquire {
        // release でも key を使うためクローンする
        key: key.clone(),
        reply: acquire_reply,
    })
    .await
    .map_err(|_| "connection pool task is stopped")?;
    let (mut conn, from_pool) = match acquire_rx
        .await
        .map_err(|_| "connection pool task is stopped")?
    {
        Some(conn) => (conn, true),
        None => {
            // プールにアイドル接続がない場合は新規接続を作成 (プールタスク外で実行)
            let conn = create_connection(
                upstream.scheme,
                &upstream.host,
                upstream.port,
                tls_connector,
            )
            .await?;
            (conn, false)
        }
    };

    let acquire_time = start.elapsed();
    debug!(
        upstream_scheme = ?upstream.scheme,
        upstream_host = %upstream.host,
        upstream_port = upstream.port,
        acquire_time_ms = acquire_time.as_millis() as u64,
        source = if from_pool { "pool" } else { "new" },
        "Acquired connection"
    );

    // リクエスト送信とレスポンス受信
    let result =
        stream_response_on_connection(downstream, request, &mut conn.stream, timeouts).await;

    // 接続を再利用するかどうかを判定
    let should_reuse = match &result {
        Ok(reuse) => *reuse,
        Err(_) => false,
    };

    if should_reuse {
        conn.last_used = Instant::now();
        // プールタスクが終了済みなら送信失敗する (接続は drop で OS クローズされる)
        if pool.send(PoolCmd::Release { key, conn }).await.is_err() {
            debug!("connection dropped (pool task stopped)");
        } else {
            debug!("connection returned to pool");
        }
    } else {
        debug!("connection closed (not reusable)");
    }

    result.map(|_| ())
}

/// 1xx (Informational) レスポンスのヘッダーをダウンストリームへ転送する。
///
/// 1xx は最終応答ではないため、Content-Length / Transfer-Encoding を除去し、
/// ボディなしでヘッダーだけを送る。101 の場合は Upgrade / Connection を
/// 保持してトンネルへ切り替える。
async fn forward_informational_response(
    downstream: &mut BufWriter<&mut TcpStream>,
    head: &ResponseHead,
    keep_upgrade: bool,
    write_timeout: Duration,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut response = Response::new(head.status_code(), head.reason_phrase())?;
    response.set_omit_body(true);
    response.add_header("Via", "1.1 http11_reverse_proxy")?;

    for (name, value) in head.headers() {
        if name == "content-length" || name == "transfer-encoding" {
            continue;
        }
        if !keep_upgrade && is_hop_by_hop_header(name, &[]) {
            continue;
        }
        response.add_header(name.clone(), value)?;
    }

    let bytes = encode_response_headers(&response)?;
    write_all_with_timeout(downstream, &bytes, write_timeout).await?;
    flush_with_timeout(downstream, write_timeout).await?;
    Ok(())
}

/// 101 Switching Protocols 後のトンネルを双方向にコピーする
///
/// `read_timeout` は接続全体のアイドルタイムアウトとして使う。downstream / upstream の
/// いずれかの方向でデータを受信したとき、または書き込みを完了したときにアイドル期限を
/// 更新し、データの受信も書き込み処理の実行もない状態が `read_timeout` の間続く場合に
/// 終了する。書き込み処理の実行中は `write_timeout` で有界なため、反対方向の read の
/// アイドルタイムアウトでは打ち切らない。`write_timeout` は各方向の write / flush と
/// EOF 時の shutdown に適用する。
///
/// 片方向が EOF になった場合は、その方向の書き込み先を shutdown し、もう片方向の
/// 転送を継続する。タイムアウトまたは I/O エラーが発生した場合は、もう片方向の
/// 転送も中断し、downstream / upstream の書き込み先を `write_timeout` 以下で shutdown
/// してからエラーを返す。
///
/// 101 後のプロトコル移行は RFC 9110 Section 7.8 に基づく。接続全体のアイドル
/// タイムアウトと書き込みタイムアウトは、101 後のトンネルが接続枠を無期限に占有
/// するのを防ぐための本プロキシの設計判断である。RFC 9112 Section 9.5 は接続を
/// タイムアウトさせる場合の graceful close を SHOULD とするが、タイムアウトの存在や
/// 長さを要求していない。将来の RFC 改訂や erratum で 101 後のプロトコル移行の扱いが
/// 変更される可能性がある。
async fn copy_upgrade_tunnel(
    downstream: &mut TcpStream,
    upstream: &mut UpstreamStream,
    read_timeout: Duration,
    write_timeout: Duration,
) -> std::io::Result<()> {
    let activity = TunnelActivity::new();
    let result: std::io::Result<()> = {
        let (downstream_reader, downstream_writer) = tokio::io::split(&mut *downstream);
        let (upstream_reader, upstream_writer) = tokio::io::split(&mut *upstream);
        tokio::try_join!(
            copy_tunnel_direction(
                downstream_reader,
                upstream_writer,
                &activity,
                read_timeout,
                write_timeout,
            ),
            copy_tunnel_direction(
                upstream_reader,
                downstream_writer,
                &activity,
                read_timeout,
                write_timeout,
            ),
        )
        .map(|_| ())
    };
    if result.is_err() {
        // タイムアウトや I/O エラーでも graceful close を試みる。両方向の shutdown を
        // write_timeout 以下に制限し、接続タスクの終了を遅延させ続けない。
        let _ = tokio::join!(
            tokio::time::timeout(write_timeout, downstream.shutdown()),
            tokio::time::timeout(write_timeout, upstream.shutdown()),
        );
    }
    result
}

/// トンネル転送の 1 回の read で使うバッファサイズ
const TUNNEL_BUF_SIZE: usize = 8 * 1024;

/// トンネル転送の接続全体のアイドル期限を管理する
///
/// 2 つのコピー future は `try_join!` で同じタスク上でポーリングされる。共有状態は
/// `&TunnelActivity` を future に持たせるための interior mutability として
/// `AtomicU64` / `AtomicUsize` で持つ。同一タスク上でのみ更新するため `Relaxed` で
/// 十分であり、`TunnelActivity` 自体は `Sync` を保つ。
struct TunnelActivity {
    /// トンネル転送を開始した時刻
    start: TokioInstant,
    /// 最後にデータを受信した、または書き込みを完了した時刻 (開始からのナノ秒)
    ///
    /// 未記録の間は 0 として開始時刻から `read_timeout` を計測する。
    last_activity_nanos: AtomicU64,
    /// 進行中の書き込み数
    ///
    /// 書き込み中は `write_timeout` で有界なため、反対方向の read の
    /// アイドルタイムアウトでは接続を閉じない。
    active_writes: AtomicUsize,
}

impl TunnelActivity {
    /// トンネル転送の活動記録を作成する
    fn new() -> Self {
        Self {
            start: TokioInstant::now(),
            last_activity_nanos: AtomicU64::new(0),
            active_writes: AtomicUsize::new(0),
        }
    }

    /// データを受信した、または書き込みを完了した時刻を記録する
    fn record_activity(&self) {
        let nanos = self.start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        self.last_activity_nanos.store(nanos, Ordering::Relaxed);
    }

    /// 書き込みの開始を記録する
    fn begin_write(&self) {
        self.active_writes.fetch_add(1, Ordering::Relaxed);
    }

    /// 書き込みの終了を記録する
    fn end_write(&self) {
        self.active_writes.fetch_sub(1, Ordering::Relaxed);
    }

    /// 進行中の書き込みがあるかどうかを返す
    fn has_active_write(&self) -> bool {
        self.active_writes.load(Ordering::Relaxed) > 0
    }

    /// 次にアイドルタイムアウトするまでの残り時間を返す
    ///
    /// いずれかの方向でデータを受信するか書き込みを完了していれば期限が延びる。
    fn idle_remaining(&self, read_timeout: Duration) -> Duration {
        let last_activity = Duration::from_nanos(self.last_activity_nanos.load(Ordering::Relaxed));
        last_activity
            .saturating_add(read_timeout)
            .saturating_sub(self.start.elapsed())
    }

    /// read の待機に使うタイムアウトを返す
    ///
    /// 書き込み処理が実行中の場合は `write_timeout` で有界なため、反対方向の read の
    /// アイドルタイムアウトを保留する。
    fn read_wait_timeout(&self, read_timeout: Duration) -> Duration {
        if self.has_active_write() {
            read_timeout
        } else {
            self.idle_remaining(read_timeout)
        }
    }
}

/// トンネルの一方向をコピーする
///
/// read と write の進捗で接続全体のアイドル期限を更新し、write / flush と EOF 時の
/// shutdown は `write_timeout` で打ち切る。`ErrorKind::Interrupted` の read は再試行する。
async fn copy_tunnel_direction<R, W>(
    mut reader: R,
    mut writer: W,
    activity: &TunnelActivity,
    read_timeout: Duration,
    write_timeout: Duration,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; TUNNEL_BUF_SIZE];
    loop {
        let remaining = activity.read_wait_timeout(read_timeout);
        if remaining.is_zero() {
            return Err(tunnel_timeout_error("upgrade tunnel idle timeout"));
        }
        let n = match tokio::time::timeout(remaining, reader.read(&mut buf)).await {
            Ok(Ok(n)) => n,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                // もう片方向の受信でアイドル期限が延びている場合があるため、
                // 期限を再計算してタイムアウトかどうかを判定する。
                if activity.read_wait_timeout(read_timeout).is_zero() {
                    return Err(tunnel_timeout_error("upgrade tunnel idle timeout"));
                }
                continue;
            }
        };
        if n == 0 {
            match tokio::time::timeout(write_timeout, writer.shutdown()).await {
                Ok(result) => result?,
                Err(_) => {
                    return Err(tunnel_timeout_error("upgrade tunnel shutdown timeout"));
                }
            }
            return Ok(());
        }
        activity.record_activity();
        write_tunnel_chunk(&mut writer, &buf[..n], activity, write_timeout).await?;
        activity.record_activity();
    }
}

/// トンネルの書き込みと flush を行い、進行中の書き込みを記録する
async fn write_tunnel_chunk<W>(
    writer: &mut W,
    data: &[u8],
    activity: &TunnelActivity,
    write_timeout: Duration,
) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    activity.begin_write();
    let result = async {
        write_all_with_timeout(writer, data, write_timeout).await?;
        flush_with_timeout(writer, write_timeout).await
    }
    .await;
    activity.end_write();
    result
}

/// トンネルのタイムアウトエラーを作る
fn tunnel_timeout_error(message: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, message)
}

/// 接続上でリクエストを送信しレスポンスを転送
/// 戻り値: 接続を再利用可能かどうか
async fn stream_response_on_connection(
    downstream: &mut TcpStream,
    request: &ForwardRequest<'_>,
    upstream: &mut UpstreamStream,
    timeouts: Timeouts,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    // ダウンストリームをバッファリング（64KB バッファ）
    let mut downstream = BufWriter::with_capacity(65536, downstream);

    // リクエスト送信
    debug!(bytes = request.bytes.len(), "Upstream request bytes");
    write_all_with_timeout(upstream, request.bytes, timeouts.write).await?;
    // UpstreamStream は内部で BufWriter を保持しているため明示的に flush する必要がある。
    flush_with_timeout(upstream, timeouts.write).await?;
    // リクエスト送信完了時点から upstream のレスポンスヘッダーのデッドラインを開始する。
    let response_header_deadline = deadline_after(timeouts.response_header);

    // レスポンスヘッダーを受信
    let mut decoder = ResponseDecoder::with_limits(DecoderLimits {
        max_buffer_size: 256 * 1024,
        max_body_size: 50 * 1024 * 1024,
        ..Default::default()
    });

    // RFC 9112 Section 6.3: メッセージ長は元リクエストのメソッドに依存する
    // (HEAD はボディなし、CONNECT 2xx はトンネルモード)。
    // RFC 9110 Section 9.1: メソッドトークンは case-sensitive のため、
    // 小文字化等の変換をせずそのまま渡す。
    decoder.set_request_method(request.method);

    const READ_CHUNK: usize = 8192;

    let (resp_head, body_kind) = loop {
        // 既にバッファに最終応答が揃っている場合は、追加 read せずにデコードする。
        if let Some((head, body_kind)) = decoder.decode_headers()? {
            if (100..200).contains(&head.status_code()) {
                let is_101 = head.status_code() == 101;
                forward_informational_response(&mut downstream, &head, is_101, timeouts.write)
                    .await?;
                if is_101 {
                    // RFC 9110 Section 7.8: 101 Switching Protocols の後は HTTP ではなく
                    // トンネルになる。101 ヘッダーと同時に受信したバッファ済みデータを
                    // ダウンストリームへ転送し、101 受信まで保持したクライアントの早期
                    // データを上流へ転送してから、残りのバイトを双方向に転送する。
                    // 将来 RFC が改訂されて Upgrade の取り扱いが変更される可能性がある。
                    let leftover = decoder.take_remaining();
                    if !leftover.is_empty() {
                        debug!(
                            bytes = leftover.len(),
                            "Drained response decoder leftover bytes"
                        );
                        write_all_with_timeout(&mut downstream, &leftover, timeouts.write).await?;
                    }
                    flush_with_timeout(&mut downstream, timeouts.write).await?;
                    if !request.early_data.is_empty() {
                        debug!(
                            bytes = request.early_data.len(),
                            "Forwarding client early data to upstream"
                        );
                        write_all_with_timeout(upstream, request.early_data, timeouts.write)
                            .await?;
                        flush_with_timeout(upstream, timeouts.write).await?;
                    }
                    // RFC 9110 Section 7.8: 101 Switching Protocols の後はプロトコルが
                    // 切り替わる。接続全体のアイドルタイムアウト (read_timeout) と
                    // 書き込みタイムアウト (write_timeout) は、トンネルが接続枠を
                    // 無期限に占有するのを防ぐための本プロキシの設計判断である。
                    copy_upgrade_tunnel(
                        downstream.get_mut(),
                        upstream,
                        timeouts.read,
                        timeouts.write,
                    )
                    .await?;
                    return Ok(false);
                }
                continue;
            }
            break (head, body_kind);
        }

        let want = decoder.available_buf().min(READ_CHUNK);
        if want == 0 {
            return Err("decoder buffer full".into());
        }
        let dst = decoder.mut_buf(want)?;
        let n = read_with_timeout(
            upstream,
            dst,
            response_header_deadline,
            timeouts.read,
            "upstream response header timeout",
        )
        .await?;
        if n == 0 {
            decoder.advance_buf(0);
            return Err("upstream connection closed".into());
        }
        decoder.advance_buf(n);

        debug!(bytes = n, "Upstream received bytes");
    };
    // レスポンスヘッダー完了時点から upstream のレスポンスボディのデッドラインを開始する。
    let response_body_deadline = deadline_after(timeouts.response_body);

    debug!(
        version = %resp_head.version(),
        status_code = resp_head.status_code(),
        reason_phrase = %resp_head.reason_phrase(),
        "Upstream response"
    );

    // Keep-Alive かどうかで再利用可能性を判定
    let mut can_reuse = resp_head.is_keep_alive();

    // RFC 9112 Section 6.3: Content-Length も Transfer-Encoding: chunked もない場合、
    // 接続が閉じるまでをボディとする (close-delimited body)
    let is_close_delimited = matches!(body_kind, BodyKind::CloseDelimited);

    if is_close_delimited {
        can_reuse = false;
        debug!("Close-delimited body detected, connection will be closed");
    }

    // クライアントへレスポンスヘッダーを送信
    // Connection ヘッダーに列挙されたヘッダー名を収集 (into_parts() 前に実行)
    let connection_headers: Vec<String> = resp_head
        .headers()
        .iter()
        .filter(|(name, _)| name == "Connection")
        .flat_map(|(_, value)| {
            value
                .split(',')
                .map(|s| trim_ows(s).to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .collect();

    let use_chunked = matches!(body_kind, BodyKind::Chunked);
    // RFC 9110 Section 9.1: メソッドトークンは case-sensitive。
    let is_head = request.method == "HEAD";
    // HEAD の場合は元のヘッダーから Content-Length を取得 (RFC 9110 Section 9.3.2)
    // resp_head.content_length() は smuggling 検知 (mismatched 複数行 CL 等) で
    // Err を返すため、ここで伝播する。
    let content_length = match body_kind {
        BodyKind::ContentLength(len) => Some(len),
        BodyKind::None if is_head => resp_head.content_length()?,
        _ => None,
    };

    // 全フィールドを消費して取り出す
    // version は転送せず HTTP/1.1 固定 (RFC 9112 Section 2.3: 仲介者は自身の HTTP-version を送信 MUST)
    let (_version, status_code, reason_phrase, headers) = resp_head.into_parts();
    let mut response_for_headers = Response::new(status_code, reason_phrase)?;
    // RFC 9110 Section 7.6.3: 仲介者は Via を付与すべき (SHOULD)。
    response_for_headers.add_header("Via", "1.1 http11_reverse_proxy")?;
    // ボディはストリーミング転送するため、ここではヘッダーのみエンコードする。
    // omit_body(true) により encode_response_headers の Content-Length 整合性検証を
    // スキップさせる (ヘッダー先行送信パターン)。
    response_for_headers.set_omit_body(true);

    for (name, value) in headers {
        if is_hop_by_hop_header(&name, &connection_headers) {
            continue;
        }
        // Content-Length と Transfer-Encoding は body_kind に基づいて後で設定する
        if name == "content-length" || name == "transfer-encoding" {
            continue;
        }
        response_for_headers.add_header(name, value)?;
    }

    if let Some(len) = content_length {
        response_for_headers.add_header("Content-Length", len.to_string())?;
        debug!(content_length = len, "Using Content-Length");
    } else if use_chunked {
        response_for_headers.add_header("Transfer-Encoding", "chunked")?;
        debug!("using Transfer-Encoding: chunked");
    } else if is_close_delimited {
        // close-delimited body: 接続が閉じるまでがボディ
        response_for_headers.add_header("Connection", "close")?;
        debug!("using Connection: close (close-delimited body)");
    }

    let header_bytes = encode_response_headers(&response_for_headers)?;
    write_all_with_timeout(&mut downstream, &header_bytes, timeouts.write).await?;
    flush_with_timeout(&mut downstream, timeouts.write).await?;

    // close-delimited body の場合の処理:
    // 1. ヘッダー終端の直後に decoder 内部バッファに残ったボディ先頭バイトを
    //    `take_remaining()` で取り出して downstream に流す。TCP セグメント結合や
    //    TLS レコード境界で 1 read にヘッダー + ボディ先頭が同居するため、これを怠ると
    //    先頭バイトが永久に消失する (close-delimited は CL も TE もないため、
    //    欠落しても下流クライアントは「正常終了」と解釈してしまう検知不能な経路)。
    // 2. 続いて upstream から FIN (read == 0) まで直接転送する (大容量レスポンスでも
    //    メモリに蓄積しない)。
    // RFC 9112 Section 6.3 item 8: Content-Length / Transfer-Encoding なしでは
    // FIN が body 終端。
    if is_close_delimited {
        debug!("Streaming close-delimited body: drain decoder leftover then read until FIN");

        // 1. decoder 内部バッファに残っているボディ先頭バイトを下流に流す
        let leftover = decoder.take_remaining();
        let mut close_delimited_bytes = leftover.len();
        if !leftover.is_empty() {
            debug!(
                bytes = leftover.len(),
                "Drained decoder leftover body bytes"
            );
            write_all_with_timeout(&mut downstream, &leftover, timeouts.write).await?;
        }

        // 2. 続いて upstream から FIN まで直接転送
        let mut buf = [0u8; READ_CHUNK];
        loop {
            let n = read_with_timeout(
                upstream,
                &mut buf,
                response_body_deadline,
                timeouts.read,
                "upstream response body timeout",
            )
            .await?;
            if n == 0 {
                // upstream が閉じた = ボディ終了
                debug!(
                    total_bytes = close_delimited_bytes,
                    "Close-delimited body complete"
                );
                break;
            }
            write_all_with_timeout(&mut downstream, &buf[..n], timeouts.write).await?;
            close_delimited_bytes += n;
            debug!(bytes = n, "Close-delimited body chunk");
        }
        flush_with_timeout(&mut downstream, timeouts.write).await?;
        return Ok(can_reuse);
    }

    // ボディをストリーミング転送
    let mut total_body_bytes = 0usize;
    if !matches!(body_kind, BodyKind::None) {
        'outer: loop {
            loop {
                match decoder.peek_body() {
                    Some(data) => {
                        let len = data.len();
                        if use_chunked {
                            // 単一チャンクのフレーミングはライブラリの encode_chunk に委譲する
                            // (`size\r\n<data>\r\n` 形式、RFC 9112 Section 7.1)
                            write_all_with_timeout(
                                &mut downstream,
                                &encode_chunk(data),
                                timeouts.write,
                            )
                            .await?;
                        } else {
                            write_all_with_timeout(&mut downstream, data, timeouts.write).await?;
                        }
                        total_body_bytes += len;

                        match decoder.consume_body(len)? {
                            BodyProgress::Complete { trailers } => {
                                if use_chunked {
                                    write_last_chunk(&mut downstream, &trailers, timeouts.write)
                                        .await?;
                                }
                                debug!(total_bytes = total_body_bytes, "Body complete");
                                break 'outer;
                            }
                            // NeedData (chunked CRLF 不足) でも内側ループ継続。
                            // 直後の peek_body() は None を返すため progress 分岐に進む。
                            BodyProgress::Advanced | BodyProgress::NeedData => {}
                        }
                    }
                    None => {
                        match decoder.progress()? {
                            BodyProgress::Complete { trailers } => {
                                if use_chunked {
                                    write_last_chunk(&mut downstream, &trailers, timeouts.write)
                                        .await?;
                                }
                                debug!(total_bytes = total_body_bytes, "Body complete");
                                break 'outer;
                            }
                            BodyProgress::Advanced => continue,
                            // バッファ不足: 内側ループを抜けて I/O 読み取りに戻る
                            BodyProgress::NeedData => break,
                        }
                    }
                }
            }

            let want = decoder.available_buf().min(READ_CHUNK);
            if want == 0 {
                return Err("decoder buffer full".into());
            }
            let dst = decoder.mut_buf(want)?;
            let n = read_with_timeout(
                upstream,
                dst,
                response_body_deadline,
                timeouts.read,
                "upstream response body timeout",
            )
            .await?;
            if n == 0 {
                decoder.advance_buf(0);
                // upstream が予期せず切断 - 終端チャンクを送らずにエラーを返す
                // 不完全なレスポンスを完了扱いにしてはいけない
                debug!("upstream disconnected during response body");
                return Err("upstream disconnected during response body".into());
            }
            decoder.advance_buf(n);

            debug!(bytes = n, "Upstream body bytes");
        }
    }

    // バッファをフラッシュ
    flush_with_timeout(&mut downstream, timeouts.write).await?;

    debug!(total_bytes = total_body_bytes, "Response body streamed");

    Ok(can_reuse)
}

/// chunked 転送の終端 (`0\r\n<trailers>\r\n`) を downstream へ書き出す
///
/// trailers が空なら `encode_chunk(b"")` (= `0\r\n\r\n`) を流用する。
/// trailers がある場合は RFC 9112 Section 7.1.2 の trailer-section を手書きする
/// (ライブラリ側は encode_chunk に trailer を載せる API を提供していない)。
async fn write_last_chunk(
    downstream: &mut BufWriter<&mut TcpStream>,
    trailers: &[(HeaderName, String)],
    write_timeout: Duration,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if trailers.is_empty() {
        write_all_with_timeout(downstream, &encode_chunk(b""), write_timeout).await?;
        return Ok(());
    }
    let mut end_chunk = b"0\r\n".to_vec();
    for (name, value) in trailers {
        end_chunk.extend_from_slice(format!("{}: {}\r\n", name, value).as_bytes());
    }
    end_chunk.extend_from_slice(b"\r\n");
    write_all_with_timeout(downstream, &end_chunk, write_timeout).await?;
    Ok(())
}

fn is_hop_by_hop_header(name: &HeaderName, connection_headers: &[String]) -> bool {
    // HeaderName PartialEq<str> は case-insensitive
    if name == "connection"
        || name == "keep-alive"
        || name == "proxy-authenticate"
        || name == "proxy-authorization"
        || name == "proxy-connection"
        || name == "te"
        || name == "transfer-encoding"
        || name == "upgrade"
    {
        return true;
    }

    connection_headers.contains(&name.as_str().to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_upstream_url_http_default_port() {
        let parsed = parse_upstream_url("http://example.com/path")
            .expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(parsed.scheme, Scheme::Http);
        assert_eq!(parsed.host, "example.com");
        assert_eq!(parsed.port, 80);
    }

    #[test]
    fn test_parse_upstream_url_ipv6() {
        let parsed = parse_upstream_url("https://[::1]:8443/path")
            .expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(parsed.scheme, Scheme::Https);
        assert_eq!(parsed.host, "::1");
        assert_eq!(parsed.port, 8443);
    }

    #[test]
    fn test_parse_upstream_url_empty_port() {
        let parsed = parse_upstream_url("http://example.com:/path")
            .expect("URL のパースは成功するはず (実装バグ)");
        assert_eq!(parsed.host, "example.com");
        assert_eq!(parsed.port, 80);
    }

    #[test]
    fn test_parse_upstream_url_invalid_port() {
        assert!(parse_upstream_url("http://example.com:abc/").is_err());
        assert!(parse_upstream_url("http://example.com:99999/").is_err());
    }

    #[test]
    fn test_format_host_header() {
        assert_eq!(
            format_host_header(Scheme::Https, "example.com", 443),
            "example.com"
        );
        assert_eq!(
            format_host_header(Scheme::Http, "example.com", 8080),
            "example.com:8080"
        );
        assert_eq!(format_host_header(Scheme::Http, "::1", 80), "[::1]");
        assert_eq!(format_host_header(Scheme::Http, "::1", 8080), "[::1]:8080");
    }

    #[test]
    fn test_trim_ows_only_ascii_ows() {
        assert_eq!(trim_ows(" close "), "close");
        assert_eq!(trim_ows("close\u{00A0}"), "close\u{00A0}");
    }

    #[test]
    fn test_expect_and_upgrade_detection() {
        let headers = vec![
            (
                HeaderName::from_static(b"Expect"),
                "100-continue".to_string(),
            ),
            (
                HeaderName::from_static(b"Connection"),
                "Upgrade".to_string(),
            ),
            (HeaderName::from_static(b"Upgrade"), "websocket".to_string()),
        ];
        assert!(has_expect_100_continue(&headers));
        assert!(is_upgrade_request("HTTP/1.1", &headers));
        assert!(!is_upgrade_request("HTTP/1.0", &headers));

        let empty_upgrade = vec![
            (
                HeaderName::from_static(b"Connection"),
                "Upgrade".to_string(),
            ),
            (HeaderName::from_static(b"Upgrade"), String::new()),
        ];
        assert!(!is_upgrade_request("HTTP/1.1", &empty_upgrade));
    }

    /// http/https の absolute-form を origin-form へ変換する
    #[test]
    fn test_upstream_request_target_converts_absolute_form() {
        // query 付きの http absolute-form は path + query の origin-form になる
        assert_eq!(
            upstream_request_target("GET", "http://example.com/path?query=1"),
            "/path?query=1"
        );
        // https の absolute-form も origin-form になる
        assert_eq!(
            upstream_request_target("GET", "https://example.com/a/b"),
            "/a/b"
        );
        // scheme が大文字でも case-insensitive に判定する
        assert_eq!(
            upstream_request_target("GET", "HTTP://EXAMPLE.COM/path"),
            "/path"
        );
        // path がない absolute-form は origin-form の "/" になる
        assert_eq!(upstream_request_target("GET", "http://example.com"), "/");
    }

    /// OPTIONS の absolute-form を asterisk-form または origin-form へ変換する
    #[test]
    fn test_upstream_request_target_converts_options_asterisk() {
        // path が空かつ query がない場合は asterisk-form の "*" になる
        assert_eq!(
            upstream_request_target("OPTIONS", "http://example.com"),
            "*"
        );
        // query がある場合は "*" にせず origin-form の query 付き "/" にする
        assert_eq!(
            upstream_request_target("OPTIONS", "http://example.com?query=1"),
            "/?query=1"
        );
        // path がある場合は通常の origin-form になる
        assert_eq!(
            upstream_request_target("OPTIONS", "http://example.com/path"),
            "/path"
        );
    }

    /// origin-form と asterisk-form はそのまま維持する
    #[test]
    fn test_upstream_request_target_keeps_origin_and_asterisk_form() {
        // origin-form の path と query は変換しない
        assert_eq!(
            upstream_request_target("GET", "/path?query=1"),
            "/path?query=1"
        );
        // asterisk-form は変換しない
        assert_eq!(upstream_request_target("OPTIONS", "*"), "*");
    }

    /// 変換対象外の absolute-form と不正な入力はそのまま返す
    #[test]
    fn test_upstream_request_target_keeps_unsupported_absolute_form() {
        // http/https 以外のスキームは変換しない
        assert_eq!(
            upstream_request_target("GET", "urn:isbn:9784873119038"),
            "urn:isbn:9784873119038"
        );
        // authority がない absolute-form は変換しない
        assert_eq!(
            upstream_request_target("GET", "http:/missing-authority"),
            "http:/missing-authority"
        );
        // authority が空の absolute-form は変換しない
        assert_eq!(
            upstream_request_target("GET", "http:///empty-authority"),
            "http:///empty-authority"
        );
        // fragment を含む入力は変換しない
        assert_eq!(
            upstream_request_target("GET", "http://example.com/path#frag"),
            "http://example.com/path#frag"
        );
    }

    /// absolute-form の変換結果が upstream の Host ヘッダーでエンコードできる
    #[test]
    fn test_normalized_absolute_form_encodes_with_upstream_host() {
        let target = upstream_request_target("GET", "http://example.com/path");
        let request = Request::new("GET", target)
            .expect("リクエストの構築は成功するはず (実装バグ)")
            .header("Host", "upstream.example:8080")
            .expect("Host ヘッダーの設定は成功するはず (実装バグ)");
        let bytes = request
            .encode()
            .expect("リクエストのエンコードは成功するはず (実装バグ)");
        assert!(
            bytes.starts_with(b"GET /path HTTP/1.1\r\n"),
            "absolute-form が origin-form に変換されていない: {:?}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(
            bytes
                .windows(b"Host: upstream.example:8080\r\n".len())
                .any(|w| w == b"Host: upstream.example:8080\r\n"),
            "upstream の Host ヘッダーが出力されていない: {:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
}
