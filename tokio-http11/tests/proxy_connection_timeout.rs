//! reverse proxy の接続タイムアウトの結合テスト
//!
//! - downstream の slowloris が `request_header_timeout` で切断されること
//! - downstream のボディ停止と送信継続が `request_body_timeout` で切断されること
//! - upstream のレスポンスヘッダー停止が `response_header_timeout` で切断されること
//! - upstream のレスポンスボディ停止が `response_body_timeout` で切断されること
//! - `read_timeout` が downstream と upstream の read に適用されること
//! - downstream が読まない場合に `write_timeout` で切断され permit が解放されること
//! - タイムアウト後に接続数セマフォの permit が解放されること
//! - 101 Upgrade トンネルの接続全体のアイドルタイムアウトと `write_timeout` を検証すること

use std::net::SocketAddr;
use std::time::Duration;

use shiguredo_tokio_http11::proxy::ProxyConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

mod helpers;

use helpers::{
    abort_task, accept_and_read_headers, assert_connection_closed, open_upgrade_tunnel,
    read_until_close, start_reverse_proxy_with_config, wait_for_second_connection,
    write_101_response,
};

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// 接続が閉じることを短時間で確認するためのタイムアウト
const SHORT_TIMEOUT: Duration = Duration::from_secs(2);
/// 遅いクライアントの送信間隔
const SLOW_INTERVAL: Duration = Duration::from_millis(30);
/// 書き込み停止・書き込み進行のテストで使う大きなボディのサイズ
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

/// 受信バッファを小さくした upstream 用のリスナーを起動する
async fn spawn_upstream_listener_with_recv_buffer(size: u32) -> (TcpListener, u16) {
    let socket = TcpSocket::new_v4().expect("上流ソケットの作成は成功するはず (実装バグ)");
    socket
        .set_recv_buffer_size(size)
        .expect("受信バッファサイズの設定は成功するはず (実装バグ)");
    socket
        .bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .expect("上流ソケットの bind は成功するはず (実装バグ)");
    let listener = socket
        .listen(1024)
        .expect("上流ソケットの listen は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();
    (listener, port)
}

/// 接続が閉じるのを待ち、EOF または接続リセットであることを確認する
async fn assert_tunnel_closed(stream: &mut TcpStream, read_timeout: Duration) {
    let mut chunk = [0u8; 1024];
    let result = tokio::time::timeout(read_timeout, stream.read(&mut chunk))
        .await
        .expect("101 トンネルがタイムアウト内に閉じなかった (実装バグ)");
    match result {
        Ok(0) => {}
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
        Ok(n) => panic!("101 トンネルが閉じる前に {n} バイト受信した (実装バグ)"),
        Err(e) => panic!("101 トンネルの読み取りが失敗した: {e} (実装バグ)"),
    }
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
    // 解放されている。
    wait_for_second_connection(proxy_port).await;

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

/// 101 トンネルは両方向にデータが流れないと read_timeout で閉じ permit を解放する
#[tokio::test(flavor = "current_thread")]
async fn upgrade_tunnel_idle_timeout_closes_connection_and_releases_permit() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut first = accept_and_read_headers(&listener).await;
        write_101_response(&mut first).await;
        // クライアントも upstream も何も送らず、proxy が両接続を閉じるのを待つ。
        assert_tunnel_closed(&mut first, READ_TIMEOUT).await;
        drop(first);

        // 2 接続目は新しい upstream 接続として処理される。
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
        read_timeout: Duration::from_millis(500),
        write_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;

    let (mut client, leftover) = open_upgrade_tunnel(proxy_port).await;
    assert!(
        leftover.is_empty(),
        "101 直後にトンネルデータを受信していない: {leftover:?}"
    );
    assert_tunnel_closed(&mut client, SHORT_TIMEOUT).await;

    wait_for_second_connection(proxy_port).await;
    abort_task(upstream_task).await;
}

/// 片方向だけが活性のトンネルは接続全体の read_timeout を超えて維持される
#[tokio::test(flavor = "current_thread")]
async fn upgrade_tunnel_one_way_activity_keeps_connection_open() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(&listener).await;
        write_101_response(&mut conn).await;
        // クライアントは何も送らず、upstream からだけデータを流し続ける。
        // 受信しない downstream→upstream 方向は、方向ごとの read_timeout なら
        // 500 ms で切断されるが、upstream→downstream の受信で接続全体の idle
        // 期限が延長されるため維持される。
        for byte in b"abcdefgh" {
            conn.write_all(&[*byte])
                .await
                .expect("上流のトンネルデータ送信は成功するはず (実装バグ)");
            conn.flush()
                .await
                .expect("上流のトンネルデータ flush は成功するはず (実装バグ)");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // 送信を止めると、接続全体のアイドルタイムアウトで proxy が接続を閉じる。
        assert_tunnel_closed(&mut conn, READ_TIMEOUT).await;
    });
    let config = ProxyConfig {
        read_timeout: Duration::from_millis(500),
        write_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;

    let (mut client, leftover) = open_upgrade_tunnel(proxy_port).await;
    let mut received = leftover;
    let mut buf = [0u8; 1024];
    while received.len() < 8 {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut buf))
            .await
            .expect("上流のトンネルデータ受信がタイムアウトした (実装バグ)")
            .expect("上流のトンネルデータ受信は成功するはず (実装バグ)");
        assert!(n > 0, "片方向活性のトンネルが途中で切断された (実装バグ)");
        received.extend_from_slice(&buf[..n]);
    }
    assert_eq!(
        received, b"abcdefgh",
        "片方向活性のトンネルデータが欠落または破損している (実装バグ)"
    );
    assert_tunnel_closed(&mut client, SHORT_TIMEOUT).await;
    abort_task(upstream_task).await;
}

/// 書き込み処理が実行中の間は反対方向の read_timeout で打ち切られない
#[tokio::test(flavor = "current_thread")]
async fn upgrade_tunnel_active_write_keeps_connection_open() {
    // upstream の受信バッファを小さくして、proxy の書き込みが詰まる状態を作る。
    let (listener, upstream_port) = spawn_upstream_listener_with_recv_buffer(4096).await;
    let upstream_task = tokio::spawn(async move {
        let mut conn = accept_and_read_headers(&listener).await;
        write_101_response(&mut conn).await;
        // proxy の書き込みが開始されたことを確認してから読み取りを止める。
        let mut buf = [0u8; 4096];
        let first = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut buf))
            .await
            .expect("最初のトンネルデータ受信がタイムアウトした (実装バグ)")
            .expect("最初のトンネルデータ受信は成功するはず (実装バグ)");
        assert!(first > 0, "トンネルが開始前に切断された (実装バグ)");
        // read_timeout (200 ms) より長く読み取らず、proxy の upstream への
        // 書き込み処理を実行中のままにする。
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut received = first;
        while received < LARGE_BODY_SIZE {
            let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut buf))
                .await
                .expect("上流のトンネルデータ受信がタイムアウトした (実装バグ)")
                .expect("上流のトンネルデータ受信は成功するはず (実装バグ)");
            assert!(
                n > 0,
                "書き込み進行中のトンネルが途中で切断された (実装バグ)"
            );
            received += n;
        }
        assert_eq!(
            received, LARGE_BODY_SIZE,
            "書き込み進行中のトンネルデータが欠落または破損している (実装バグ)"
        );
        conn.write_all(b"done")
            .await
            .expect("上流の完了通知送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("上流の完了通知 flush は成功するはず (実装バグ)");
    });
    let config = ProxyConfig {
        read_timeout: Duration::from_millis(200),
        write_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;

    let (mut client, leftover) = open_upgrade_tunnel(proxy_port).await;
    assert!(
        leftover.is_empty(),
        "101 直後にトンネルデータを受信していない: {leftover:?}"
    );
    let data = vec![b'x'; LARGE_BODY_SIZE];
    tokio::time::timeout(READ_TIMEOUT * 2, client.write_all(&data))
        .await
        .expect("トンネルデータの送信がタイムアウトした (実装バグ)")
        .expect("トンネルデータの送信は成功するはず (実装バグ)");
    client
        .flush()
        .await
        .expect("トンネルデータの flush は成功するはず (実装バグ)");

    let mut received = Vec::new();
    let mut buf = [0u8; 1024];
    while !received.ends_with(b"done") {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut buf))
            .await
            .expect("書き込み進行後の応答受信がタイムアウトした (実装バグ)")
            .expect("書き込み進行後の応答受信は成功するはず (実装バグ)");
        assert!(
            n > 0,
            "書き込み進行中のトンネルが途中で切断された (実装バグ)"
        );
        received.extend_from_slice(&buf[..n]);
    }
    assert_eq!(
        received, b"done",
        "書き込み進行後の応答が一致しない (実装バグ)"
    );
    abort_task(upstream_task).await;
}

/// 片方向が EOF になった後、残った方向が idle になると read_timeout で閉じる
#[tokio::test(flavor = "current_thread")]
async fn upgrade_tunnel_idle_timeout_after_half_close_closes_connection() {
    let (listener, upstream_port) = spawn_upstream_listener().await;
    let upstream_task = tokio::spawn(async move {
        let mut first = accept_and_read_headers(&listener).await;
        write_101_response(&mut first).await;
        // クライアントの書き込み側 EOF が upstream へ伝わる。
        let mut buf = [0u8; 1024];
        let n = tokio::time::timeout(READ_TIMEOUT, first.read(&mut buf))
            .await
            .expect("クライアントの half-close 待ちがタイムアウトした (実装バグ)")
            .expect("上流の読み取りは成功するはず (実装バグ)");
        assert_eq!(
            n, 0,
            "クライアントの half-close が upstream へ伝わっていない (実装バグ)"
        );
        // upstream は何も送らず、書き込み側も閉じない。残った方向が idle に
        // なると proxy が read_timeout で接続を閉じる。first は保持する。

        let mut second = accept_and_read_headers(&listener).await;
        second
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("上流の応答送信は成功するはず (実装バグ)");
        second
            .flush()
            .await
            .expect("上流の応答 flush は成功するはず (実装バグ)");
        drop(first);
    });
    let config = ProxyConfig {
        max_connections: 1,
        read_timeout: Duration::from_millis(500),
        write_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;

    let (mut client, leftover) = open_upgrade_tunnel(proxy_port).await;
    assert!(
        leftover.is_empty(),
        "101 直後にトンネルデータを受信していない: {leftover:?}"
    );
    client
        .shutdown()
        .await
        .expect("クライアントの書き込み側 shutdown は成功するはず (実装バグ)");
    assert_tunnel_closed(&mut client, SHORT_TIMEOUT).await;

    wait_for_second_connection(proxy_port).await;
    abort_task(upstream_task).await;
}

/// 101 トンネルは書き込みが詰まると write_timeout で閉じ permit を解放する
#[tokio::test(flavor = "current_thread")]
async fn upgrade_tunnel_write_timeout_closes_connection_and_releases_permit() {
    // upstream の受信バッファを小さくして、書き込みの詰まりを確実に再現する。
    let (listener, upstream_port) = spawn_upstream_listener_with_recv_buffer(4096).await;
    let upstream_task = tokio::spawn(async move {
        let mut first = accept_and_read_headers(&listener).await;
        write_101_response(&mut first).await;
        // 1 接続目はクライアントからのデータを読まない。proxy の upstream への
        // 書き込みが詰まり、write_timeout でトンネルが終了する。first は
        // 保持したまま読み取りを行わない。

        // 2 接続目は新しい upstream 接続として処理される。
        let mut second = accept_and_read_headers(&listener).await;
        second
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("上流の応答送信は成功するはず (実装バグ)");
        second
            .flush()
            .await
            .expect("上流の応答 flush は成功するはず (実装バグ)");
        // first を保持したまま終了し、読み取り側を止める。
        drop(first);
    });
    let config = ProxyConfig {
        max_connections: 1,
        read_timeout: Duration::from_secs(30),
        write_timeout: Duration::from_millis(200),
        ..Default::default()
    };
    let (_proxy, proxy_port) = start_reverse_proxy_with_config(upstream_port, config).await;

    let (mut client, leftover) = open_upgrade_tunnel(proxy_port).await;
    assert!(
        leftover.is_empty(),
        "101 直後にトンネルデータを受信していない: {leftover:?}"
    );
    let data = vec![b'x'; LARGE_BODY_SIZE];
    // proxy の upstream への書き込みを詰まらせる。write_timeout で proxy が
    // 接続を閉じるため、write_all はエラーまたは完了で返る。
    let _ = tokio::time::timeout(READ_TIMEOUT, client.write_all(&data)).await;
    assert_tunnel_closed(&mut client, SHORT_TIMEOUT).await;

    wait_for_second_connection(proxy_port).await;
    abort_task(upstream_task).await;
}
