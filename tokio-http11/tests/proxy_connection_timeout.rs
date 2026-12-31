//! reverse proxy の接続タイムアウトの結合テスト
//!
//! - downstream の slowloris が `request_header_timeout` で切断されること
//! - downstream のボディ停止と送信継続が `request_body_timeout` で切断されること
//! - upstream のレスポンスヘッダー停止が `response_header_timeout` で切断されること
//! - upstream のレスポンスボディ停止が `response_body_timeout` で切断されること
//! - `read_timeout` が downstream と upstream の read に適用されること
//! - downstream が読まない場合に `write_timeout` で切断され permit が解放されること
//! - タイムアウト後に接続数セマフォの permit が解放されること

use std::net::SocketAddr;
use std::time::Duration;

use shiguredo_tokio_http11::proxy::ProxyConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

mod helpers;

use helpers::{
    abort_task, assert_connection_closed, find_header_end, read_until_close,
    start_reverse_proxy_with_config,
};

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// 接続が閉じることを短時間で確認するためのタイムアウト
const SHORT_TIMEOUT: Duration = Duration::from_secs(2);
/// 遅いクライアントの送信間隔
const SLOW_INTERVAL: Duration = Duration::from_millis(30);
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
async fn accept_and_read_headers(listener: &TcpListener) -> TcpStream {
    let (mut conn, _) = tokio::time::timeout(READ_TIMEOUT, listener.accept())
        .await
        .expect("上流の接続受付がタイムアウトした (実装バグ)")
        .expect("上流への接続受付は成功するはず (実装バグ)");
    let mut received = Vec::new();
    let mut buf = [0u8; 4096];
    while find_header_end(&received).is_none() {
        let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut buf))
            .await
            .expect("上流のリクエスト受信がタイムアウトした (実装バグ)")
            .expect("上流のリクエスト受信は成功するはず (実装バグ)");
        assert!(n > 0, "上流へのリクエストが途中で切断された (実装バグ)");
        received.extend_from_slice(&buf[..n]);
    }
    conn
}

/// downstream の slowloris は request_header_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn slow_downstream_header_is_closed_at_request_header_timeout() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let config = ProxyConfig {
        request_header_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");

    // 1 バイトの送信間隔 (30 ms) は request_header_timeout (200 ms) より短いが、
    // リクエスト全体では約 1.1 秒かかり 200 ms を超える。データが届くたびに
    // 期限が延長される実装なら受理されて upstream に転送される。
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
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
    let accepted = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(
        accepted.is_err(),
        "ヘッダーが完了していないリクエストは upstream に転送されないはず (実装バグ)"
    );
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

    // Content-Length の残りを送らずに待ち、ヘッダー完了から 200 ms で切断される。
    stream
        .write_all(b"POST /upload HTTP/1.1\r\nHost: example.com\r\nContent-Length: 100\r\n\r\nx")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    let response = read_until_close(&mut stream, READ_TIMEOUT).await;
    assert!(
        response.is_empty(),
        "request_body_timeout で切断される場合は応答を返さないはず (実装バグ)"
    );
}

/// downstream のボディを送り続けても request_body_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn slow_downstream_body_is_closed_at_request_body_timeout() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let config = ProxyConfig {
        request_body_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut stream = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");

    stream
        .write_all(b"POST /upload HTTP/1.1\r\nHost: example.com\r\nContent-Length: 100\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    // 1 バイトの送信間隔 (30 ms) は request_body_timeout (200 ms) より短いが、
    // ボディ全体では 3 秒かかり 200 ms を超える。データが届くたびに期限が
    // 延長される実装なら受理されて upstream に転送される。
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
    let accepted = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(
        accepted.is_err(),
        "ボディが完了していないリクエストは upstream に転送されないはず (実装バグ)"
    );
}

/// upstream のレスポンスヘッダー停止は response_header_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn upstream_response_header_stall_is_closed_at_response_header_timeout() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let _conn = accept_and_read_headers(&listener).await;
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

    let response = read_until_close(&mut client, READ_TIMEOUT).await;
    assert!(
        response.is_empty(),
        "response_header_timeout で切断される場合は応答を返さないはず (実装バグ)"
    );
    abort_task(upstream_task).await;
}

/// upstream のレスポンスボディ停止は response_body_timeout で切断される
#[tokio::test(flavor = "current_thread")]
async fn upstream_response_body_stall_is_closed_at_response_body_timeout() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(&listener).await;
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
    abort_task(upstream_task).await;
}

/// read_timeout は upstream のレスポンスヘッダーの read に適用される
#[tokio::test(flavor = "current_thread")]
async fn read_timeout_is_applied_to_upstream_response_header() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(&listener).await;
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
        // デッドラインより read_timeout が先に切れることを確認するため、
        // デッドラインは read_timeout より十分大きくする。
        response_header_timeout: Duration::from_secs(30),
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

    assert_connection_closed(&mut client, SHORT_TIMEOUT).await;
    abort_task(upstream_task).await;
}

/// read_timeout は upstream のレスポンスボディの read に適用される
#[tokio::test(flavor = "current_thread")]
async fn read_timeout_is_applied_to_upstream_response_body() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(&listener).await;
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
        response_header_timeout: Duration::from_secs(30),
        response_body_timeout: Duration::from_secs(30),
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

    assert_connection_closed(&mut client, SHORT_TIMEOUT).await;
    abort_task(upstream_task).await;
}

/// read_timeout は downstream のリクエストヘッダーの read に適用される
#[tokio::test(flavor = "current_thread")]
async fn read_timeout_is_applied_to_downstream_request_header() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let config = ProxyConfig {
        request_header_timeout: Duration::from_secs(30),
        read_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(b"G")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    assert_connection_closed(&mut client, SHORT_TIMEOUT).await;
    let accepted = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(
        accepted.is_err(),
        "ヘッダーが完了していないリクエストは upstream に転送されないはず (実装バグ)"
    );
}

/// read_timeout は downstream のリクエストボディの read に適用される
#[tokio::test(flavor = "current_thread")]
async fn read_timeout_is_applied_to_downstream_request_body() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let config = ProxyConfig {
        request_header_timeout: Duration::from_secs(30),
        request_body_timeout: Duration::from_secs(30),
        read_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(b"POST /upload HTTP/1.1\r\nHost: example.com\r\nContent-Length: 100\r\n\r\nx")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    assert_connection_closed(&mut client, SHORT_TIMEOUT).await;
    let accepted = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(
        accepted.is_err(),
        "ボディが完了していないリクエストは upstream に転送されないはず (実装バグ)"
    );
}

/// downstream が読まないと write_timeout で切断され permit が解放される
#[tokio::test(flavor = "current_thread")]
async fn write_timeout_closes_connection_when_downstream_does_not_read() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        // 1 接続目は大きなレスポンスを返す。downstream が読まないため proxy の
        // 書き込みが詰まる。
        let mut first = accept_and_read_headers(&listener).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {LARGE_BODY_SIZE}\r\nConnection: close\r\n\r\n"
        );
        if first.write_all(head.as_bytes()).await.is_ok() {
            let body = vec![b'x'; LARGE_BODY_SIZE];
            let _ = first.write_all(&body).await;
            let _ = first.flush().await;
        }
        // 2 接続目は小さなレスポンスを返す。
        let mut second = accept_and_read_headers(&listener).await;
        second
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("上流の応答送信は成功するはず (実装バグ)");
        second
            .flush()
            .await
            .expect("上流の応答 flush は成功するはず (実装バグ)");
    });
    let config = ProxyConfig {
        max_connections: 1,
        write_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;

    // 1 接続目は応答を読まずに保持する。write_timeout で接続タスクが終了しないと
    // permit が解放されず、2 接続目は受理されない。
    // クライアントの受信バッファを小さくして、proxy の書き込みが確実に詰まる
    // ようにする。
    let socket = TcpSocket::new_v4().expect("クライアントソケットの作成は成功するはず (実装バグ)");
    socket
        .set_recv_buffer_size(4096)
        .expect("受信バッファサイズの設定は成功するはず (実装バグ)");
    let mut stalled = socket
        .connect(SocketAddr::from(([127, 0, 0, 1], proxy_port)))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    stalled
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");

    // 2 接続目が応答を受け取れれば write_timeout で 1 接続目が終了し、permit が
    // 解放されている。accept ループは permit を取得できない接続をその場で
    // 破棄するため、固定時間待つのではなく期限付きで試行を繰り返す。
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
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "write_timeout で切断された後に次の接続が受理されるはず (実装バグ)"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    abort_task(upstream_task).await;
}

/// タイムアウト後に接続数セマフォの permit が解放される
#[tokio::test(flavor = "current_thread")]
async fn permit_is_released_after_request_header_timeout() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(&listener).await;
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
    let response = read_until_close(&mut client, READ_TIMEOUT).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "タイムアウト後に次の接続が受理されるはず (実装バグ)"
    );
    assert!(
        response.ends_with(b"ok"),
        "2 接続目の応答ボディが一致しない (実装バグ)"
    );

    abort_task(upstream_task).await;
}
