//! server の接続タイムアウトの結合テスト
//!
//! - 1 バイトずつ送る slowloris が `request_header_timeout` で切断されること
//! - ボディ送信の停止が `request_body_timeout` で切断されること
//! - `keep_alive_timeout` がアイドル待機に限定され、ヘッダーの残りは `request_header_timeout` で受理されること
//! - 次のリクエストとパイプラインされた次リクエストでも `request_header_timeout` が適用されること
//! - クライアントが読まないと `write_timeout` で切断され permit が解放されること
//! - タイムアウト後に接続数セマフォの permit が解放されること

use std::net::SocketAddr;
use std::time::Duration;

use shiguredo_http11::{Request, Response, StatusCode};
use shiguredo_tokio_http11::server::{Handler, ServerConfig, serve_http};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::JoinHandle;

mod helpers;

use helpers::{
    abort_task, assert_connection_closed, read_until_close, spawn_http_server_with_config,
};

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// 遅いクライアントの送信間隔
const SLOW_INTERVAL: Duration = Duration::from_millis(30);
/// 書き込み停止のテストで返す大きなレスポンスのサイズ
const LARGE_BODY_SIZE: usize = 16 * 1024 * 1024;

/// `/large` には大きなレスポンス、それ以外には小さなレスポンスを返すハンドラー
struct LargeResponseHandler;

impl Handler for LargeResponseHandler {
    async fn handle(&self, request: Request) -> Result<Response, shiguredo_tokio_http11::Error> {
        if request.uri() == "/large" {
            let body = vec![b'x'; LARGE_BODY_SIZE];
            let len = body.len();
            let response = Response::with_status(StatusCode::OK)
                .header("Content-Length", &len.to_string())?
                .body(body);
            return Ok(response);
        }
        let response = Response::with_status(StatusCode::OK)
            .header("Content-Length", "2")?
            .body(b"ok".to_vec());
        Ok(response)
    }
}

/// 大きなレスポンスを返す server を起動する
async fn spawn_large_response_server(config: ServerConfig) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("テストサーバーの bind は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("テストサーバーの local_addr は成功するはず (実装バグ)")
        .port();
    let task = spawn_large_response_server_on(listener, config);
    (port, task)
}

/// 指定したリスナーで大きなレスポンスを返す server を起動する
fn spawn_large_response_server_on(listener: TcpListener, config: ServerConfig) -> JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(e) = serve_http(
            listener,
            LargeResponseHandler,
            std::future::pending(),
            config,
        )
        .await
        {
            panic!("テストサーバーがエラーで終了した: {e} (実装バグ)");
        }
    })
}

/// Content-Length 分のボディまで 1 レスポンスを読み取る
async fn read_http_message(stream: &mut TcpStream) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut buf))
            .await
            .expect("応答の受信がタイムアウトした (実装バグ)")
            .expect("応答の受信は成功するはず (実装バグ)");
        assert!(n > 0, "応答が途中で切断された (実装バグ)");
        data.extend_from_slice(&buf[..n]);
        if let Some(header_end) = helpers::find_header_end(&data) {
            let headers = String::from_utf8_lossy(&data[..header_end]);
            let content_length = headers.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            });
            if let Some(len) = content_length
                && data.len() >= header_end + 4 + len
            {
                return data;
            }
        }
    }
}

/// 1 バイトずつ送る slowloris は request_header_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn slow_header_is_closed_at_request_header_timeout() {
    let config = ServerConfig {
        request_header_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let server = spawn_http_server_with_config(config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");

    // 1 バイトの送信間隔 (30 ms) は request_header_timeout (200 ms) より短いが、
    // リクエスト全体では約 1.7 秒かかり 200 ms を超える。データが届くたびに
    // 期限が延長される実装なら受理されて応答が返るため、応答がないことで
    // 総時間上限が効いていることを確認できる。
    let request = b"GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    for &byte in request {
        if stream.write_all(&[byte]).await.is_err() {
            break;
        }
        tokio::time::sleep(SLOW_INTERVAL).await;
    }

    let response = read_until_close(&mut stream, READ_TIMEOUT).await;
    assert!(
        response.is_empty(),
        "request_header_timeout を超えた slowloris は応答を返さずに切断されるはず (実装バグ)"
    );
}

/// ボディ送信の停止は request_body_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn stalled_body_is_closed_at_request_body_timeout() {
    let config = ServerConfig {
        request_body_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let server = spawn_http_server_with_config(config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");

    // Content-Length の残りを送らずに待ち、ヘッダー完了から 200 ms で切断される。
    stream
        .write_all(b"POST /echo HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 100\r\n\r\nx")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    let response = read_until_close(&mut stream, READ_TIMEOUT).await;
    assert!(
        response.is_empty(),
        "request_body_timeout で切断される場合は応答を返さないはず (実装バグ)"
    );
}

/// ボディを送り続けても request_body_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn slow_body_is_closed_at_request_body_timeout() {
    let config = ServerConfig {
        request_body_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let server = spawn_http_server_with_config(config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");

    stream
        .write_all(b"POST /echo HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 100\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    // 1 バイトの送信間隔 (30 ms) は request_body_timeout (200 ms) より短いが、
    // ボディ全体では 3 秒かかり 200 ms を超える。データが届くたびに期限が
    // 延長される実装なら受理されて応答が返るため、応答がないことで総時間上限が
    // 効いていることを確認できる。
    for _ in 0..100 {
        if stream.write_all(b"x").await.is_err() {
            break;
        }
        tokio::time::sleep(SLOW_INTERVAL).await;
    }

    let response = read_until_close(&mut stream, READ_TIMEOUT).await;
    assert!(
        response.is_empty(),
        "request_body_timeout を超えてボディを送り続けた場合は応答を返さずに切断されるはず (実装バグ)"
    );
}

/// 次のリクエストを送らないと keep_alive_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn keep_alive_idle_timeout_closes_connection() {
    let config = ServerConfig {
        keep_alive_timeout: Duration::from_millis(300),
        ..Default::default()
    };
    let server = spawn_http_server_with_config(config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");

    stream
        .write_all(b"GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    let response = read_http_message(&mut stream).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "1 件目の応答が 200 ではない (実装バグ)"
    );

    // 次のリクエストを送らずに待つと keep_alive_timeout で接続が閉じる。
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut buf))
        .await
        .expect("keep_alive_timeout で接続が閉じるはず (実装バグ)")
        .expect("読み取りは成功するはず (実装バグ)");
    assert_eq!(
        n, 0,
        "次のリクエストを待つ間に keep_alive_timeout で接続が閉じるはず (実装バグ)"
    );
}

/// keep_alive_timeout が 0 でも到着済みのリクエストは処理される
#[tokio::test(flavor = "current_thread")]
async fn zero_keep_alive_timeout_reads_request_already_received() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("テストサーバーの bind は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("テストサーバーの local_addr は成功するはず (実装バグ)")
        .port();
    let mut client = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");
    client
        .write_all(b"GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    // リクエストをサーバーの受信バッファへ届かせてから serve_http を起動する。
    tokio::time::sleep(Duration::from_millis(50)).await;

    let config = ServerConfig {
        keep_alive_timeout: Duration::ZERO,
        request_header_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let server_task = spawn_large_response_server_on(listener, config);

    let response = read_until_close(&mut client, READ_TIMEOUT).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "keep_alive_timeout が 0 でも到着済みのリクエストは処理されるはず (実装バグ)"
    );
    abort_task(server_task).await;
}

/// 最初のリクエストでもヘッダーの残りは request_header_timeout 以内なら受理される
#[tokio::test(flavor = "current_thread")]
async fn slow_header_within_request_header_timeout_is_accepted() {
    let config = ServerConfig {
        keep_alive_timeout: Duration::from_millis(300),
        request_header_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let server = spawn_http_server_with_config(config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");

    // 先頭の 1 バイトを keep_alive_timeout 以内に送り、残りのヘッダーを
    // keep_alive_timeout を超えて request_header_timeout 以内に送る。
    stream
        .write_all(b"G")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    tokio::time::sleep(Duration::from_millis(600)).await;
    stream
        .write_all(b"ET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    let response = read_until_close(&mut stream, READ_TIMEOUT).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "request_header_timeout 以内の遅いヘッダーは受理されるはず (実装バグ)"
    );
}

/// 次のリクエストでもヘッダーの残りは request_header_timeout 以内なら受理される
#[tokio::test(flavor = "current_thread")]
async fn slow_header_of_next_request_within_request_header_timeout_is_accepted() {
    let config = ServerConfig {
        keep_alive_timeout: Duration::from_millis(300),
        request_header_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let server = spawn_http_server_with_config(config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");

    stream
        .write_all(b"GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    let first = read_http_message(&mut stream).await;
    assert!(
        first.starts_with(b"HTTP/1.1 200 "),
        "1 件目の応答が 200 ではない (実装バグ)"
    );

    // 1 件目の応答後に次のリクエストの先頭 1 バイトを keep_alive_timeout 以内に送り、
    // 残りを keep_alive_timeout を超えて request_header_timeout 以内に送る。
    stream
        .write_all(b"G")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    tokio::time::sleep(Duration::from_millis(600)).await;
    stream
        .write_all(b"ET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    let second = read_until_close(&mut stream, READ_TIMEOUT).await;
    assert!(
        second.starts_with(b"HTTP/1.1 200 "),
        "次のリクエストの request_header_timeout 以内の遅いヘッダーは受理されるはず (実装バグ)"
    );
}

/// バッファ済みの次リクエストでも request_header_timeout が適用される
#[tokio::test(flavor = "current_thread")]
async fn pipelined_partial_request_uses_request_header_timeout() {
    let config = ServerConfig {
        keep_alive_timeout: Duration::from_millis(300),
        request_header_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let server = spawn_http_server_with_config(config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");

    // 1 件目のリクエストに続けて 2 件目の先頭 1 バイトを同じ書き込みで送る。
    // サーバーの decoder バッファには 2 件目の先頭が残った状態になる。
    stream
        .write_all(b"GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\nG")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    let first = read_http_message(&mut stream).await;
    assert!(
        first.starts_with(b"HTTP/1.1 200 "),
        "1 件目の応答が 200 ではない (実装バグ)"
    );

    // バッファ済みの 2 件目は keep_alive_timeout ではなく request_header_timeout で
    // 待つため、keep_alive_timeout を超えてから残りを送っても受理される。
    tokio::time::sleep(Duration::from_millis(600)).await;
    stream
        .write_all(b"ET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    let second = read_until_close(&mut stream, READ_TIMEOUT).await;
    assert!(
        second.starts_with(b"HTTP/1.1 200 "),
        "パイプラインされた次リクエストは受理されるはず (実装バグ)"
    );
}

/// クライアントが読まないと write_timeout で切断され permit が解放される
#[tokio::test(flavor = "current_thread")]
async fn write_timeout_closes_connection_when_client_does_not_read() {
    let config = ServerConfig {
        max_connections: 1,
        write_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (port, server_task) = spawn_large_response_server(config).await;

    // 1 接続目は 16 MiB の応答を読まずに保持する。write_timeout で接続タスクが
    // 終了しないと permit が解放されず、2 接続目は受理されない。
    // クライアントの受信バッファを小さくして、サーバーの書き込みが確実に詰まる
    // ようにする。
    let socket = TcpSocket::new_v4().expect("クライアントソケットの作成は成功するはず (実装バグ)");
    socket
        .set_recv_buffer_size(4096)
        .expect("受信バッファサイズの設定は成功するはず (実装バグ)");
    let mut stalled = socket
        .connect(SocketAddr::from(([127, 0, 0, 1], port)))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");
    stalled
        .write_all(b"GET /large HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    // 2 接続目が応答を受け取れれば write_timeout で 1 接続目が終了し、permit が
    // 解放されている。accept ループは permit を取得できない接続をその場で
    // 破棄するため、固定時間待つのではなく期限付きで試行を繰り返す。
    let deadline = tokio::time::Instant::now() + READ_TIMEOUT;
    loop {
        let mut client = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("テストサーバーへの接続は成功するはず (実装バグ)");
        if client
            .write_all(b"GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .is_ok()
        {
            let response = read_until_close(&mut client, Duration::from_secs(1)).await;
            if response.starts_with(b"HTTP/1.1 200 ") {
                assert!(
                    response.ends_with(b"ok"),
                    "2 接続目の応答ボディが一致しない (実装バグ)"
                );
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "write_timeout で切断された後に次の接続が受理されるはず (実装バグ)"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    abort_task(server_task).await;
}

/// タイムアウト後に接続数セマフォの permit が解放される
#[tokio::test(flavor = "current_thread")]
async fn permit_is_released_after_request_header_timeout() {
    let config = ServerConfig {
        max_connections: 1,
        request_header_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let server = spawn_http_server_with_config(config).await;

    // 1 接続目はヘッダーを完成させず、request_header_timeout で切断される。
    let mut slow = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");
    slow.write_all(b"G")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    assert_connection_closed(&mut slow, READ_TIMEOUT).await;
    // 接続タスクの終了と permit の drop を待つ。
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 2 接続目が受理されれば permit が解放されている。
    let mut client = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");
    client
        .write_all(b"GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    let response = read_until_close(&mut client, READ_TIMEOUT).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "タイムアウト後に次の接続が受理されるはず (実装バグ)"
    );
}
