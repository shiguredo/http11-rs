//! server の接続タイムアウトの結合テスト
//!
//! - 1 バイトずつ送る slowloris が `request_header_timeout` で切断されること
//! - ボディ送信の停止が `request_body_timeout` で切断されること
//! - `keep_alive_timeout` がアイドル待機に限定され、ヘッダーの残りは `request_header_timeout` で受理されること
//! - クライアントが読まないと `write_timeout` で切断されること
//! - タイムアウト後に接続数セマフォの permit が解放されること

use std::time::Duration;

use shiguredo_http11::{Request, Response, StatusCode};
use shiguredo_tokio_http11::server::{Handler, ServerConfig, serve_http};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

mod helpers;

use helpers::{assert_connection_closed, spawn_http_server_with_config};

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// 遅いクライアントの送信間隔
const SLOW_INTERVAL: Duration = Duration::from_millis(50);
/// 書き込み停止のテストで返す大きなレスポンスのサイズ
const LARGE_BODY_SIZE: usize = 16 * 1024 * 1024;

/// 大きなレスポンスを返すハンドラー
struct LargeResponseHandler;

impl Handler for LargeResponseHandler {
    async fn handle(&self, _request: Request) -> Result<Response, shiguredo_tokio_http11::Error> {
        let body = vec![b'x'; LARGE_BODY_SIZE];
        let len = body.len();
        let response = Response::with_status(StatusCode::OK)
            .header("Content-Length", &len.to_string())?
            .body(body);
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
    let task = tokio::spawn(async move {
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
    });
    (port, task)
}

/// 接続が閉じるまで読み取って、受信したバイト列を返す
async fn read_until_close(stream: &mut TcpStream) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut buf))
            .await
            .expect("応答の受信がタイムアウトした (実装バグ)")
            .expect("応答の受信は成功するはず (実装バグ)");
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
    }
    data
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

    // 先頭の 1 バイトでヘッダーのデッドラインを開始させ、1 バイトずつ送る。
    // 10 バイトで 500 ms かかるため request_header_timeout (200 ms) を超える。
    let request = b"GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    for &byte in request.iter().take(10) {
        if stream.write_all(&[byte]).await.is_err() {
            break;
        }
        tokio::time::sleep(SLOW_INTERVAL).await;
    }

    assert_connection_closed(&mut stream, READ_TIMEOUT).await;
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

    stream
        .write_all(b"POST /echo HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 10\r\n\r\nx")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    // 残りのボディを 50 ms ごとに 1 バイト送る。合計 450 ms で
    // request_body_timeout (200 ms) を超える。
    for _ in 0..9 {
        tokio::time::sleep(SLOW_INTERVAL).await;
        if stream.write_all(b"x").await.is_err() {
            break;
        }
    }

    assert_connection_closed(&mut stream, READ_TIMEOUT).await;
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

/// keep_alive_timeout を超えた後のヘッダーは request_header_timeout 以内なら受理される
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

    let response = read_until_close(&mut stream).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "request_header_timeout 以内の遅いヘッダーは受理されるはず (実装バグ)"
    );
}

/// クライアントが読まないと write_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn write_timeout_closes_connection_when_client_does_not_read() {
    let config = ServerConfig {
        write_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (port, server_task) = spawn_large_response_server(config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("テストサーバーへの接続は成功するはず (実装バグ)");
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    // 応答を読まずに待ち、write_timeout の経過後に接続が閉じることを確認する。
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_connection_closed(&mut stream, READ_TIMEOUT).await;

    server_task.abort();
    let _ = server_task.await;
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
    let response = read_until_close(&mut client).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "タイムアウト後に次の接続が受理されるはず (実装バグ)"
    );
}
