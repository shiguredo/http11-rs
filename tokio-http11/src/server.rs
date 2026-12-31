//! Tokio ベースの HTTP サーバー
//!
//! accept ループ、同時接続数制限、Keep-Alive、リクエストボディのストリーミング、
//! graceful shutdown を提供する。リクエストの処理は [`Handler`] 実装で行う。

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use shiguredo_http11::{
    BodyKind, BodyProgress, Method, Request, RequestDecoder, RequestHead, Response, StatusCode,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;
use tracing::{debug, error, info};

use crate::Error;

pub mod compression;
pub mod date;
pub mod tls;

/// Keep-Alive 接続で次のリクエストを待つタイムアウト
const DEFAULT_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(60);
/// リクエストのヘッダー受信開始から完了までの総時間上限
const DEFAULT_REQUEST_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// リクエストのヘッダー完了からボディ完了までの総時間上限
const DEFAULT_REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(300);
/// 1 回の write_all / flush のタイムアウト
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// 1 接続で処理する最大リクエスト数
const DEFAULT_MAX_REQUESTS: u32 = 1000;
/// graceful shutdown 時に実行中タスクを待つタイムアウト
const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
/// 同時接続数の上限
const DEFAULT_MAX_CONNECTIONS: usize = 1024;
/// TLS ハンドシェイクのタイムアウト
const DEFAULT_TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// 1 回の read で decoder へ読み込む最大バイト数
const READ_CHUNK: usize = 8192;

/// HTTP サーバーの設定
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Keep-Alive 接続で次のリクエストを待つタイムアウト
    ///
    /// 接続直後とリクエスト完了後に、次のリクエストの先頭バイトを待つ
    /// アイドル待機にだけ適用する。ヘッダー受信途中やボディ受信途中には
    /// 適用しない。既定値は 60 秒。
    pub keep_alive_timeout: Duration,
    /// リクエストのヘッダー受信開始から完了までの総時間上限
    ///
    /// 最初の 1 バイトを受信した時点から計測する。既定値は 30 秒。
    pub request_header_timeout: Duration,
    /// リクエストのヘッダー完了からボディ完了までの総時間上限
    ///
    /// ボディがないリクエストでは使用しない。既定値は 300 秒。
    pub request_body_timeout: Duration,
    /// 1 回の `write_all` / `flush` のタイムアウト
    ///
    /// 既定値は 30 秒。
    pub write_timeout: Duration,
    /// 1 接続で処理する最大リクエスト数
    pub max_requests: u32,
    /// 同時接続数の上限
    pub max_connections: usize,
    /// graceful shutdown 時に実行中タスクを待つタイムアウト
    pub shutdown_timeout: Duration,
    /// TLS ハンドシェイクのタイムアウト
    pub tls_handshake_timeout: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            keep_alive_timeout: DEFAULT_KEEP_ALIVE_TIMEOUT,
            request_header_timeout: DEFAULT_REQUEST_HEADER_TIMEOUT,
            request_body_timeout: DEFAULT_REQUEST_BODY_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            max_requests: DEFAULT_MAX_REQUESTS,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            tls_handshake_timeout: DEFAULT_TLS_HANDSHAKE_TIMEOUT,
        }
    }
}

impl ServerConfig {
    /// 設定値を検証する
    fn validate(&self) -> Result<(), Error> {
        if self.max_connections == 0 || self.max_connections > Semaphore::MAX_PERMITS {
            return Err(format!(
                "max_connections must be between 1 and {}",
                Semaphore::MAX_PERMITS
            )
            .into());
        }
        Ok(())
    }
}

/// HTTP リクエストのハンドラー
///
/// 実装側は受け取った [`Request`] から [`Response`] を返す。
/// 接続の Keep-Alive、`Connection: close` の付与、ボディのストリーミング、
/// `Expect: 100-continue` の処理、HEAD 応答のボディ送信抑止はサーバー側が担当する。
/// HEAD 応答では、サーバーがレスポンスの `omit_body` を true にしてボディ送信を抑止する。
/// ハンドラーは GET 相当の表現長を `Content-Length` として設定できる。
/// `body=None` の HEAD 応答では `Content-Length` を自動付与しないため、GET と同じ
/// ヘッダーを返したい場合はハンドラーが `Content-Length` を明示する。body が非空なら
/// body 長から `Content-Length` を自動付与する。
pub trait Handler: Send + Sync + 'static {
    /// リクエストを処理してレスポンスを返す
    fn handle(&self, request: Request) -> impl Future<Output = Result<Response, Error>> + Send;
}

/// 平文 HTTP サーバーを起動する
///
/// `shutdown` が完了するまで接続を受け付け、完了後は実行中の接続タスクを
/// `config.shutdown_timeout` まで待つ。タイムアウトした場合は残りのタスクを abort する。
pub async fn serve_http<H>(
    listener: TcpListener,
    handler: H,
    shutdown: impl Future<Output = ()>,
    config: ServerConfig,
) -> Result<(), Error>
where
    H: Handler,
{
    serve_inner(listener, None, handler, shutdown, config).await
}

/// HTTPS サーバーを起動する
///
/// TLS ハンドシェイクは `config.tls_handshake_timeout` で打ち切る。
/// それ以外の挙動は [`serve_http`] と同じ。
pub async fn serve_https<H>(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    handler: H,
    shutdown: impl Future<Output = ()>,
    config: ServerConfig,
) -> Result<(), Error>
where
    H: Handler,
{
    serve_inner(listener, Some(acceptor), handler, shutdown, config).await
}

async fn serve_inner<H>(
    listener: TcpListener,
    tls_acceptor: Option<TlsAcceptor>,
    handler: H,
    shutdown: impl Future<Output = ()>,
    config: ServerConfig,
) -> Result<(), Error>
where
    H: Handler,
{
    config.validate()?;

    let handler = Arc::new(handler);
    let shutting_down = Arc::new(AtomicBool::new(false));
    let connection_limit = Arc::new(Semaphore::new(config.max_connections));
    let mut tasks: JoinSet<()> = JoinSet::new();

    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            result = listener.accept() => {
                let (stream, peer_addr) = result?;
                let permit = match connection_limit.clone().try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => {
                        info!(peer_addr = %peer_addr, "Connection limit reached");
                        continue;
                    }
                };
                let handler = handler.clone();
                let shutting_down = shutting_down.clone();
                let tls_acceptor = tls_acceptor.clone();
                let config = config.clone();
                tasks.spawn(async move {
                    let _permit = permit;
                    if let Some(acceptor) = tls_acceptor {
                        match tokio::time::timeout(
                            config.tls_handshake_timeout,
                            acceptor.accept(stream),
                        )
                        .await
                        {
                            Ok(Ok(tls_stream)) => {
                                info!(peer_addr = %peer_addr, "TLS connection accepted");
                                if let Err(e) = handle_connection(
                                    tls_stream,
                                    handler,
                                    config,
                                    peer_addr,
                                    true,
                                    shutting_down,
                                )
                                .await
                                {
                                    error!(peer_addr = %peer_addr, error = %e, "TLS client error");
                                }
                            }
                            Ok(Err(e)) => {
                                error!(peer_addr = %peer_addr, error = %e, "TLS handshake error");
                            }
                            Err(_) => {
                                error!(peer_addr = %peer_addr, "TLS handshake timeout");
                            }
                        }
                    } else {
                        info!(peer_addr = %peer_addr, "Connection accepted");
                        if let Err(e) =
                            handle_connection(stream, handler, config, peer_addr, false, shutting_down)
                                .await
                        {
                            error!(peer_addr = %peer_addr, error = %e, "Client error");
                        }
                    }
                });
            }
            // 完了した接続タスクを回収して JoinSet の管理情報を解放する。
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

    info!("Shutting down gracefully, waiting for active connections");
    shutting_down.store(true, Ordering::SeqCst);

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

    info!("Server stopped");
    Ok(())
}

/// 現在時刻に `timeout` を加算した期限を返す
///
/// `checked_add` が失敗する極端な値では期限を設けない (`None`)。
fn deadline_after(timeout: Duration) -> Option<Instant> {
    Instant::now().checked_add(timeout)
}

/// デッドライン付きで 1 回読み取る
///
/// デッドラインが `None` の場合はタイムアウトなしで待つ。
/// 期限を過ぎている場合とタイムアウトした場合は待機を打ち切り `Ok(None)` を返す。
async fn read_until<S>(
    reader: &mut S,
    buf: &mut [u8],
    deadline: Option<Instant>,
) -> std::io::Result<Option<usize>>
where
    S: AsyncRead + Unpin,
{
    let Some(deadline) = deadline else {
        return reader.read(buf).await.map(Some);
    };
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return Ok(None);
    };
    if remaining.is_zero() {
        return Ok(None);
    }
    match tokio::time::timeout(remaining, reader.read(buf)).await {
        Ok(result) => result.map(Some),
        Err(_) => Ok(None),
    }
}

/// `write_timeout` 付きで `write_all` する
async fn write_all_with_timeout<W>(
    writer: &mut W,
    data: &[u8],
    timeout: Duration,
) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    match tokio::time::timeout(timeout, writer.write_all(data)).await {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "write timed out",
        )),
    }
}

/// `write_timeout` 付きで `flush` する
async fn flush_with_timeout<W>(writer: &mut W, timeout: Duration) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    match tokio::time::timeout(timeout, writer.flush()).await {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "write timed out",
        )),
    }
}

/// 書き込みがタイムアウトした場合はログを出して `Ok(false)` を返す
///
/// I/O エラーの場合は `Err` を返す。
async fn write_response<W>(
    writer: &mut W,
    bytes: &[u8],
    timeout: Duration,
    peer_addr: SocketAddr,
    tls: bool,
) -> Result<bool, Error>
where
    W: AsyncWrite + Unpin,
{
    match write_all_with_timeout(writer, bytes, timeout).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            info!(peer_addr = %peer_addr, tls = tls, "Write timeout");
            return Ok(false);
        }
        Err(e) => return Err(e.into()),
    }
    match flush_with_timeout(writer, timeout).await {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            info!(peer_addr = %peer_addr, tls = tls, "Write timeout");
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

/// 読み取り待機の種類 (タイムアウトのログに使う)
#[derive(Debug, Clone, Copy)]
enum ReadWait {
    /// 次リクエストの先頭バイト待ち (Keep-Alive)
    KeepAlive,
    /// リクエストヘッダーの受信
    RequestHeader,
    /// リクエストボディの受信
    RequestBody,
}

async fn handle_connection<S, H>(
    stream: S,
    handler: Arc<H>,
    config: ServerConfig,
    peer_addr: SocketAddr,
    tls: bool,
    shutting_down: Arc<AtomicBool>,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
    H: Handler,
{
    let (reader, writer) = tokio::io::split(stream);
    let mut reader = tokio::io::BufReader::with_capacity(8192, reader);
    let mut writer = BufWriter::with_capacity(65536, writer);

    let mut decoder = RequestDecoder::new();
    let mut conn_state = ConnectionState {
        request_count: 0,
        max_requests: config.max_requests,
        keep_alive_timeout: config.keep_alive_timeout,
        write_timeout: config.write_timeout,
    };
    let mut state = StreamingState::new();
    // リクエストヘッダーのデッドライン。最初の 1 バイトを受信した時点で開始する。
    // `header_started` は、次リクエストのヘッダー受信を開始したかどうかを表す。
    let mut header_started = false;
    let mut header_deadline: Option<Instant> = None;
    // リクエストボディのデッドライン。ヘッダー完了時に開始する。
    let mut body_deadline: Option<Instant> = None;

    loop {
        let want = decoder.available_buf().min(READ_CHUNK);
        if want == 0 {
            error!(peer_addr = %peer_addr, tls = tls, "Decoder buffer full");
            break;
        }
        let buf = decoder.mut_buf(want)?;
        let wait = if state.head.is_some() {
            ReadWait::RequestBody
        } else if header_started {
            ReadWait::RequestHeader
        } else {
            ReadWait::KeepAlive
        };
        let deadline = match wait {
            ReadWait::RequestBody => body_deadline,
            ReadWait::RequestHeader => header_deadline,
            ReadWait::KeepAlive => deadline_after(conn_state.keep_alive_timeout),
        };
        let n = match read_until(&mut reader, buf, deadline).await {
            Ok(Some(0)) => {
                decoder.advance_buf(0);
                info!(peer_addr = %peer_addr, tls = tls, "Connection closed by client");
                break;
            }
            Ok(Some(n)) => n,
            Ok(None) => {
                decoder.advance_buf(0);
                match wait {
                    ReadWait::KeepAlive => {
                        info!(peer_addr = %peer_addr, tls = tls, "Keep-Alive timeout")
                    }
                    ReadWait::RequestHeader => {
                        info!(peer_addr = %peer_addr, tls = tls, "Request header timeout")
                    }
                    ReadWait::RequestBody => {
                        info!(peer_addr = %peer_addr, tls = tls, "Request body timeout")
                    }
                }
                break;
            }
            Err(e) => {
                decoder.advance_buf(0);
                error!(peer_addr = %peer_addr, tls = tls, error = %e, "Read error");
                break;
            }
        };

        decoder.advance_buf(n);
        if matches!(wait, ReadWait::KeepAlive) {
            // 最初の 1 バイトを受信したので、リクエストヘッダーのデッドラインを開始する。
            header_started = true;
            header_deadline = deadline_after(config.request_header_timeout);
        }

        loop {
            if state.head.is_none() {
                match decoder.decode_headers()? {
                    Some((h, k)) => {
                        match expect_action(&h) {
                            ExpectAction::Unsupported => {
                                let response =
                                    Response::with_status(StatusCode::EXPECTATION_FAILED)
                                        .header("Content-Length", "0")?
                                        .header("Connection", "close")?;
                                write_response(
                                    &mut writer,
                                    &response.encode()?,
                                    config.write_timeout,
                                    peer_addr,
                                    tls,
                                )
                                .await?;
                                return Ok(());
                            }
                            ExpectAction::Continue => {
                                // ボディを持つリクエストでのみ 100 Continue を送る。
                                if matches!(k, BodyKind::ContentLength(_) | BodyKind::Chunked)
                                    && !write_response(
                                        &mut writer,
                                        b"HTTP/1.1 100 Continue\r\n\r\n",
                                        config.write_timeout,
                                        peer_addr,
                                        tls,
                                    )
                                    .await?
                                {
                                    return Ok(());
                                }
                            }
                            ExpectAction::None => {}
                        }
                        // ヘッダーが完了したので、ボディのデッドラインに切り替える。
                        header_started = false;
                        header_deadline = None;
                        body_deadline = deadline_after(config.request_body_timeout);
                        state.head = Some(h);
                        state.body_kind = Some(k);
                    }
                    None => break,
                }
            }

            let body_complete = stream_body(
                &mut decoder,
                state
                    .body_kind
                    .as_ref()
                    .expect("body_kind must be set alongside head"),
                &mut state.body,
            )?;

            if !body_complete {
                break;
            }

            let keep_alive = serve_request(
                &mut state,
                &mut conn_state,
                &handler,
                &mut writer,
                peer_addr,
                tls,
                shutting_down.load(Ordering::SeqCst),
            )
            .await?;
            if !keep_alive {
                return Ok(());
            }
            // 次のリクエストの待機に戻る。バッファに残ったデータは次のリクエストの
            // 先頭として扱い、すでに受信を開始したものとしてヘッダーのデッドラインを
            // 開始する。
            header_started = false;
            header_deadline = None;
            body_deadline = None;
            if !decoder.remaining().is_empty() {
                header_started = true;
                header_deadline = deadline_after(config.request_header_timeout);
            }
        }
    }

    Ok(())
}

/// Keep-Alive 接続の状態管理
struct ConnectionState {
    request_count: u32,
    max_requests: u32,
    keep_alive_timeout: Duration,
    write_timeout: Duration,
}

/// ストリーミングデコードの状態
struct StreamingState {
    head: Option<RequestHead>,
    body_kind: Option<BodyKind>,
    body: Option<Vec<u8>>,
}

impl StreamingState {
    fn new() -> Self {
        Self {
            head: None,
            body_kind: None,
            body: None,
        }
    }
}

/// HEAD リクエストへの応答ではメッセージボディを送信しないよう omit_body を設定する
fn set_omit_body_for_head(response: &mut Response, is_head: bool) {
    if is_head {
        response.set_omit_body(true);
    }
}

/// 1 リクエストを処理し、Keep-Alive を継続するかどうかを返す
async fn serve_request<H>(
    state: &mut StreamingState,
    conn_state: &mut ConnectionState,
    handler: &Arc<H>,
    writer: &mut (impl AsyncWrite + Unpin),
    peer_addr: SocketAddr,
    tls: bool,
    shutting_down: bool,
) -> Result<bool, Error>
where
    H: Handler,
{
    let h = state
        .head
        .take()
        .expect("head must be present when serve_request is called");
    let body_kind = state.body_kind.take();

    // 受理された CONNECT (ヘッダーのみ / Content-Length: 0) は本サーバー (非 proxy) では
    // 未対応のため 501 Not Implemented を返す。RFC 9110 Section 9.3.6 に従い、decoder は
    // 受理した CONNECT 受信時に Tunnel phase へ遷移し以降の decode_headers() がエラーに
    // なるため、必ず接続を閉じる。受理されない CONNECT (content を宣言する場合や
    // Content-Length / Transfer-Encoding が不正な場合) は decode_headers() が InvalidData
    // を返し、接続クローズのみ行う (HTTP 400 応答は未実装)。
    if matches!(body_kind, Some(BodyKind::Tunnel)) {
        info!(
            method = %h.method(),
            peer_addr = %peer_addr,
            tls = tls,
            "CONNECT rejected (not implemented)"
        );
        let response = Response::with_status(StatusCode::NOT_IMPLEMENTED)
            .header("Content-Length", "0")?
            .header("Connection", "close")?;
        write_response(
            writer,
            &response.encode()?,
            conn_state.write_timeout,
            peer_addr,
            tls,
        )
        .await?;
        return Ok(false);
    }

    // decoder を通過した時点で各フィールドは構文上有効なので、? 伝播で十分。
    let mut request = Request::with_version(
        Method::new(h.method().as_bytes()).expect("decoder-validated method"),
        h.uri(),
        h.version(),
    )?;
    for (name, value) in h.headers() {
        request.add_header(name.clone(), value)?;
    }
    let request = if let Some(body) = state.body.take() {
        request.body(body)
    } else {
        request
    };

    conn_state.request_count += 1;

    info!(
        method = %request.method(),
        uri = %request.uri(),
        version = %request.version(),
        peer_addr = %peer_addr,
        tls = tls,
        request_count = conn_state.request_count,
        "Request received"
    );

    let should_keep_alive =
        request.is_keep_alive() && conn_state.request_count < conn_state.max_requests;
    let is_head = request.method() == "HEAD";

    let mut response = handler.handle(request).await?;
    set_omit_body_for_head(&mut response, is_head);
    if !should_keep_alive || shutting_down {
        response.set_header("Connection", "close")?;
    }
    let response_bytes = response.encode()?;
    if !write_response(
        writer,
        &response_bytes,
        conn_state.write_timeout,
        peer_addr,
        tls,
    )
    .await?
    {
        return Ok(false);
    }

    if shutting_down {
        info!(peer_addr = %peer_addr, tls = tls, "Connection close (shutting down)");
        return Ok(false);
    }

    if !should_keep_alive {
        if conn_state.request_count >= conn_state.max_requests {
            info!(
                max_requests = conn_state.max_requests,
                peer_addr = %peer_addr,
                tls = tls,
                "Max requests reached"
            );
        } else {
            info!(peer_addr = %peer_addr, tls = tls, "Connection close");
        }
        return Ok(false);
    }

    Ok(true)
}

/// ボディをストリーミングで受信する
///
/// true を返す: ボディ受信完了
/// false を返す: 追加データが必要
fn stream_body(
    decoder: &mut RequestDecoder,
    body_kind: &BodyKind,
    buf: &mut Option<Vec<u8>>,
) -> Result<bool, shiguredo_http11::Error> {
    match body_kind {
        BodyKind::None | BodyKind::CloseDelimited | BodyKind::Tunnel => {
            *buf = None;
            Ok(true)
        }
        BodyKind::ContentLength(_) | BodyKind::Chunked => {
            let mut acc = buf.take().unwrap_or_default();
            loop {
                if let Some(data) = decoder.peek_body() {
                    acc.extend_from_slice(data);
                    let len = data.len();
                    match decoder.consume_body(len)? {
                        BodyProgress::Complete { .. } => {
                            *buf = Some(acc);
                            return Ok(true);
                        }
                        // NeedData (chunked CRLF 不足) でも内側ループ継続。
                        // 直後の peek_body() は None を返すため progress 分岐に fall through する。
                        BodyProgress::Advanced | BodyProgress::NeedData => continue,
                    }
                }
                match decoder.progress()? {
                    BodyProgress::Complete { .. } => {
                        *buf = Some(acc);
                        return Ok(true);
                    }
                    BodyProgress::Advanced => continue,
                    BodyProgress::NeedData => {
                        *buf = Some(acc);
                        return Ok(false);
                    }
                }
            }
        }
    }
}

/// `Expect` ヘッダーの処理結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectAction {
    /// Expect なし
    None,
    /// 100 Continue を送る
    Continue,
    /// 未対応の expectation (417)
    Unsupported,
}

/// OWS (SP / HTAB) のみを除去する。
fn trim_ows(value: &str) -> &str {
    value.trim_matches(|c| c == ' ' || c == '\t')
}

/// RFC 9110 Section 10.1.1 に基づき Expect ヘッダーを判定する。
fn expect_action(head: &RequestHead) -> ExpectAction {
    // HTTP/1.0 では Expect を無視する。
    if head.version() != "HTTP/1.1" {
        return ExpectAction::None;
    }

    let mut has_100_continue = false;
    for (name, value) in head.headers() {
        if name != "Expect" {
            continue;
        }
        for token in value.split(',') {
            let token = trim_ows(token);
            if token.is_empty() {
                return ExpectAction::Unsupported;
            }
            if token.eq_ignore_ascii_case("100-continue") {
                has_100_continue = true;
            } else {
                return ExpectAction::Unsupported;
            }
        }
    }

    if has_100_continue {
        ExpectAction::Continue
    } else {
        ExpectAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiguredo_http11::{Method, RequestHead};

    #[test]
    fn test_expect_action_continue() {
        let head = RequestHead::new(Method::POST, "/")
            .expect("RequestHead の構築は成功するはず (実装バグ)")
            .header("Expect", "100-continue")
            .expect("Expect の設定は成功するはず (実装バグ)");
        assert_eq!(expect_action(&head), ExpectAction::Continue);
    }

    #[test]
    fn test_expect_action_unsupported() {
        let head = RequestHead::new(Method::POST, "/")
            .expect("RequestHead の構築は成功するはず (実装バグ)")
            .header("Expect", "something-else")
            .expect("Expect の設定は成功するはず (実装バグ)");
        assert_eq!(expect_action(&head), ExpectAction::Unsupported);
    }

    #[test]
    fn test_expect_action_http10_ignored() {
        let head = RequestHead::with_version(Method::POST, "/", "HTTP/1.0")
            .expect("RequestHead の構築は成功するはず (実装バグ)")
            .header("Expect", "100-continue")
            .expect("Expect の設定は成功するはず (実装バグ)");
        assert_eq!(expect_action(&head), ExpectAction::None);
    }

    #[test]
    fn test_head_response_omits_body() {
        // HEAD 応答の Content-Length は GET 相当の表現長を保持し、ボディは送信しない
        let mut response = Response::with_status(StatusCode::OK)
            .header("Content-Length", "5")
            .expect("Content-Length の設定は成功するはず (実装バグ)")
            .body(b"hello".to_vec());
        set_omit_body_for_head(&mut response, true);
        let encoded = response
            .encode()
            .expect("エンコードは成功するはず (実装バグ)");
        assert!(String::from_utf8_lossy(&encoded).contains("Content-Length: 5\r\n"));
        assert!(encoded.ends_with(b"\r\n\r\n"));

        // body=None の HEAD 応答では Content-Length: 0 を自動付与しない
        let mut response = Response::with_status(StatusCode::OK);
        set_omit_body_for_head(&mut response, true);
        let encoded = response
            .encode()
            .expect("エンコードは成功するはず (実装バグ)");
        assert!(!String::from_utf8_lossy(&encoded).contains("Content-Length"));
    }

    #[test]
    fn test_non_head_response_keeps_body() {
        let mut response = Response::with_status(StatusCode::OK).body(b"hello".to_vec());
        set_omit_body_for_head(&mut response, false);
        let encoded = response
            .encode()
            .expect("エンコードは成功するはず (実装バグ)");
        assert!(encoded.ends_with(b"hello"));
    }
}
