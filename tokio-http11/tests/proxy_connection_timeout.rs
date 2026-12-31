//! reverse proxy の接続タイムアウトの結合テスト
//!
//! - downstream の slowloris が `request_header_timeout` で切断されること
//! - downstream のボディ停止が `request_body_timeout` で切断されること
//! - upstream のレスポンスヘッダー停止が `response_header_timeout` で切断されること
//! - upstream のレスポンスボディ停止が `response_body_timeout` で切断されること
//! - `read_timeout` が各 read に適用されること
//! - downstream が読まない場合に `write_timeout` で切断されること
//! - タイムアウト後に接続数セマフォの permit が解放されること

use std::time::Duration;

use shiguredo_tokio_http11::proxy::ProxyConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

mod helpers;

use helpers::{assert_connection_closed, find_header_end, start_reverse_proxy_with_config};

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// 遅いクライアントの送信間隔
const SLOW_INTERVAL: Duration = Duration::from_millis(50);
/// 書き込み停止のテストで返す大きなレスポンスのサイズ
const LARGE_BODY_SIZE: usize = 16 * 1024 * 1024;

/// upstream 用のリスナーを起動する
async fn spawn_upstream_listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("上流リスナーの bind は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();
    (listener, port)
}

/// 1 接続を受け付けてリクエストヘッダー終端まで読み取る
async fn accept_and_read_headers(listener: TcpListener) -> TcpStream {
    let (mut conn, _) = listener
        .accept()
        .await
        .expect("上流への接続受付は成功するはず (実装バグ)");
    let mut received = Vec::new();
    let mut buf = [0u8; 4096];
    while find_header_end(&received).is_none() {
        let n = conn
            .read(&mut buf)
            .await
            .expect("上流のリクエスト受信は成功するはず (実装バグ)");
        assert!(n > 0, "上流へのリクエストが途中で切断された (実装バグ)");
        received.extend_from_slice(&buf[..n]);
    }
    conn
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

/// downstream の slowloris は request_header_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn slow_downstream_header_is_closed_at_request_header_timeout() {
    // upstream には接続しないので、受け付けないリスナーだけ用意する。
    let (_listener, upstream_port) = spawn_upstream_listener().await;
    let config = ProxyConfig {
        request_header_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");

    // 先頭の 1 バイトでリクエストヘッダーのデッドラインを開始させ、1 バイトずつ送る。
    // 10 バイトで 500 ms かかるため request_header_timeout (200 ms) を超える。
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
    for &byte in request.iter().take(10) {
        if stream.write_all(&[byte]).await.is_err() {
            break;
        }
        tokio::time::sleep(SLOW_INTERVAL).await;
    }

    assert_connection_closed(&mut stream, READ_TIMEOUT).await;
}

/// downstream のボディ停止は request_body_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn downstream_body_stall_is_closed_at_request_body_timeout() {
    let (_listener, upstream_port) = spawn_upstream_listener().await;
    let config = ProxyConfig {
        request_body_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");

    stream
        .write_all(b"POST /upload HTTP/1.1\r\nHost: example.com\r\nContent-Length: 10\r\n\r\nx")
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

/// upstream のレスポンスヘッダー停止は response_header_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn upstream_response_header_stall_is_closed_at_response_header_timeout() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let _conn = accept_and_read_headers(listener).await;
        // レスポンスを返さずに待つ。
        tokio::time::sleep(Duration::from_secs(10)).await;
    });
    let config = ProxyConfig {
        response_header_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    assert_connection_closed(&mut client, READ_TIMEOUT).await;
    upstream_task.abort();
    let _ = upstream_task.await;
}

/// upstream のレスポンスボディ停止は response_body_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn upstream_response_body_stall_is_closed_at_response_body_timeout() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(listener).await;
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nx")
            .await
            .expect("上流の応答送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("上流の応答 flush は成功するはず (実装バグ)");
        // 残りのボディを送らずに待つ。
        tokio::time::sleep(Duration::from_secs(10)).await;
    });
    let config = ProxyConfig {
        response_body_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    assert_connection_closed(&mut client, READ_TIMEOUT).await;
    upstream_task.abort();
    let _ = upstream_task.await;
}

/// read_timeout は各 read に適用される
#[tokio::test(flavor = "current_thread")]
async fn read_timeout_is_applied_to_upstream_response() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(listener).await;
        // ヘッダーを途中まで送り、残りを送らずに待つ。
        conn.write_all(b"HTTP/1.1 200 OK\r\n")
            .await
            .expect("上流の応答送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("上流の応答 flush は成功するはず (実装バグ)");
        tokio::time::sleep(Duration::from_secs(10)).await;
    });
    let config = ProxyConfig {
        response_header_timeout: Duration::from_secs(5),
        read_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    assert_connection_closed(&mut client, READ_TIMEOUT).await;
    upstream_task.abort();
    let _ = upstream_task.await;
}

/// downstream が読まないと write_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn write_timeout_closes_connection_when_downstream_does_not_read() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(listener).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {LARGE_BODY_SIZE}\r\nConnection: close\r\n\r\n"
        );
        if conn.write_all(head.as_bytes()).await.is_ok() {
            let body = vec![b'x'; LARGE_BODY_SIZE];
            let _ = conn.write_all(&body).await;
            let _ = conn.flush().await;
        }
    });
    let config = ProxyConfig {
        write_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    // 応答を読まずに待ち、write_timeout の経過後に接続が閉じることを確認する。
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_connection_closed(&mut client, READ_TIMEOUT).await;
    upstream_task.abort();
    let _ = upstream_task.await;
}

/// タイムアウト後に接続数セマフォの permit が解放される
#[tokio::test(flavor = "current_thread")]
async fn permit_is_released_after_request_header_timeout() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(listener).await;
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("上流の応答送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("上流の応答 flush は成功するはず (実装バグ)");
    });
    let config = ProxyConfig {
        max_connections: 1,
        request_header_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;

    // 1 接続目はヘッダーを完成させず、request_header_timeout で切断される。
    let mut slow = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    slow.write_all(b"G")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    assert_connection_closed(&mut slow, READ_TIMEOUT).await;
    // 接続タスクの終了と permit の drop を待つ。
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 2 接続目が受理されれば permit が解放されている。
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    let response = read_until_close(&mut client).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "タイムアウト後に次の接続が受理されるはず (実装バグ)"
    );
    assert!(
        response.ends_with(b"ok"),
        "2 接続目の応答ボディが一致しない (実装バグ)"
    );

    upstream_task.abort();
    let _ = upstream_task.await;
}
