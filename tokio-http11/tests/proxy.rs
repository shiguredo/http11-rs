//! reverse proxy の Upgrade 101、通常 HTTP 転送、接続ライフサイクルの結合テスト
//!
//! - 101 のバッファ済みデータ転送、早期データ、half-close、upstream 接続の非再利用
//! - 通常 HTTP 転送、接続数上限、接続ライフサイクル

use std::time::Duration;

use shiguredo_tokio_http11::proxy::{ProxyConfig, serve_proxy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

mod helpers;

use helpers::{
    UPGRADE_REQUEST, UPGRADE_RESPONSE, find_header_end, has_header_line, open_upgrade_tunnel,
    read_request_headers, read_until_close, start_reverse_proxy,
    start_reverse_proxy_with_max_connections, write_101_response,
};

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// 早期プロトコルデータの長さ
///
/// 101 ヘッダーやリクエストヘッダーと合わせてプロキシの初回 read に含まれやすくし、
/// バッファ済みデータの転送経路を検証する。
const EARLY_DATA_LEN: usize = 16 * 1024;
const CLIENT_EARLY_DATA: &[u8] = &[b'C'; EARLY_DATA_LEN];
const UPSTREAM_EARLY_DATA: &[u8] = &[b'U'; EARLY_DATA_LEN];

/// 101 のヘッダーと同時に届いた上流のプロトコルデータと、リクエストヘッダーと
/// 同時に届いたクライアントのプロトコルデータが両方向とも欠落しないこと
#[tokio::test]
async fn upgrade_101_preserves_buffered_data_both_directions() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("上流リスナーの bind は成功するはず (実装バグ)");
    let upstream_port = upstream_listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();

    let upstream_task = tokio::spawn(async move {
        let (mut conn, _) = upstream_listener
            .accept()
            .await
            .expect("上流への接続受付は成功するはず (実装バグ)");
        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];

        // reverse proxy からのリクエストヘッダーを受信する
        let header_end = loop {
            let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut chunk))
                .await
                .expect("上流のリクエスト受信がタイムアウトした")
                .expect("上流のリクエスト受信は成功するはず (実装バグ)");
            assert!(n > 0, "上流へのリクエストが途中で切断された");
            received.extend_from_slice(&chunk[..n]);
            if let Some(pos) = find_header_end(&received) {
                break pos;
            }
        };
        assert!(
            has_header_line(&received[..header_end], "Connection: upgrade"),
            "上流へ Connection: upgrade が転送されていない"
        );
        assert!(
            has_header_line(&received[..header_end], "Upgrade: websocket"),
            "上流へ Upgrade: websocket が転送されていない"
        );

        // 101 を返す前にクライアントの早期データが上流へ届いていないことを確認する
        assert!(
            received[header_end + 4..].is_empty(),
            "101 応答前にクライアントの早期データが上流へ転送された"
        );
        match tokio::time::timeout(Duration::from_millis(100), conn.read(&mut chunk)).await {
            Ok(Ok(0)) => panic!("上流の接続が 101 応答前に切断された"),
            Ok(Ok(n)) => {
                panic!("101 応答前にクライアントの早期データが上流へ届いた: {n} バイト")
            }
            Ok(Err(e)) => panic!("101 応答前の上流読み取りが失敗した: {e}"),
            Err(_) => {}
        }

        // 101 のヘッダーとプロトコルデータを 1 回の write で返す
        let mut response = UPGRADE_RESPONSE.to_vec();
        response.extend_from_slice(UPSTREAM_EARLY_DATA);
        conn.write_all(&response)
            .await
            .expect("101 応答の送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("101 応答の flush は成功するはず (実装バグ)");

        // 101 受信後に reverse proxy から転送されたクライアントのプロトコルデータを受信する
        let mut protocol_data = Vec::new();
        while protocol_data.len() < CLIENT_EARLY_DATA.len() {
            let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut chunk))
                .await
                .expect("クライアントのプロトコルデータ受信がタイムアウトした")
                .expect("クライアントのプロトコルデータ受信は成功するはず (実装バグ)");
            assert!(
                n > 0,
                "クライアントのプロトコルデータが上流へ転送されなかった"
            );
            protocol_data.extend_from_slice(&chunk[..n]);
        }
        protocol_data
    });

    let (proxy, proxy_port) = start_reverse_proxy(upstream_port).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    // リクエストヘッダーとクライアントのプロトコルデータを 1 回の write で送る
    let mut request = UPGRADE_REQUEST.to_vec();
    request.extend_from_slice(CLIENT_EARLY_DATA);
    client
        .write_all(&request)
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    client
        .flush()
        .await
        .expect("リクエストの flush は成功するはず (実装バグ)");

    // 101 のヘッダーと上流のプロトコルデータを受信する
    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    while !received
        .windows(UPSTREAM_EARLY_DATA.len())
        .any(|w| w == UPSTREAM_EARLY_DATA)
    {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut chunk))
            .await
            .expect("101 応答の受信がタイムアウトした")
            .expect("101 応答の受信は成功するはず (実装バグ)");
        assert!(n > 0, "101 応答と上流のプロトコルデータを受信できなかった");
        received.extend_from_slice(&chunk[..n]);
    }
    assert!(
        received.starts_with(b"HTTP/1.1 101 "),
        "101 応答が先頭にない: {:?}",
        String::from_utf8_lossy(&received)
    );
    let header_end =
        find_header_end(&received).expect("101 応答のヘッダー終端が見つからない (実装バグ)");
    assert!(
        has_header_line(&received[..header_end], "Connection: upgrade"),
        "101 応答に Connection: upgrade が含まれない"
    );
    assert!(
        has_header_line(&received[..header_end], "Upgrade: websocket"),
        "101 応答に Upgrade: websocket が含まれない"
    );
    assert_eq!(
        &received[header_end + 4..],
        UPSTREAM_EARLY_DATA,
        "上流のプロトコルデータが欠落または破損している"
    );

    let protocol_data = tokio::time::timeout(READ_TIMEOUT, upstream_task)
        .await
        .expect("上流タスクが時間内に終了しなかった")
        .expect("上流タスクがパニックした");
    assert_eq!(
        protocol_data, CLIENT_EARLY_DATA,
        "クライアントのプロトコルデータが欠落または破損している"
    );
    drop(proxy);
}

/// downstream の同時接続数が上限を超えたら拒否され、接続終了で permit が解放されること
#[tokio::test]
async fn connection_limit_rejects_excess_and_releases_permit() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("上流リスナーの bind は成功するはず (実装バグ)");
    let upstream_port = upstream_listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();
    // 上流は許可された 1 リクエストだけに 200 を返す
    let upstream_task = tokio::spawn(async move {
        let (mut conn, _) = upstream_listener
            .accept()
            .await
            .expect("上流への接続受付は成功するはず (実装バグ)");
        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];
        while find_header_end(&received).is_none() {
            let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut chunk))
                .await
                .expect("上流のリクエスト受信がタイムアウトした")
                .expect("上流のリクエスト受信は成功するはず (実装バグ)");
            assert!(n > 0, "上流へのリクエストが途中で切断された");
            received.extend_from_slice(&chunk[..n]);
        }
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("200 応答の送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("200 応答の flush は成功するはず (実装バグ)");
    });

    let (proxy, proxy_port) = start_reverse_proxy_with_max_connections(upstream_port, 2).await;

    // 2 本の接続を開いたままにして permit を保持させる
    let mut first = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    let mut second = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    // 1 本目と 2 本目が受理され、まだ切断されていないことを確認する
    for (label, stream) in [("1 本目", &mut first), ("2 本目", &mut second)] {
        let mut probe = [0u8; 8];
        match tokio::time::timeout(Duration::from_millis(100), stream.read(&mut probe)).await {
            Err(_) => {}
            Ok(Ok(0)) => panic!("{label}の接続が上限内でも拒否された"),
            Ok(Ok(n)) => panic!("{label}の接続に予期しないデータが届いた: {n} バイト"),
            Ok(Err(e)) => panic!("{label}の接続確認の読み取りが失敗した: {e}"),
        }
    }

    // 上限を超えた 3 本目は accept 直後に拒否される
    let mut third = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    let mut buf = [0u8; 8];
    match tokio::time::timeout(READ_TIMEOUT, third.read(&mut buf)).await {
        Ok(Ok(0)) => {}
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
        Ok(Ok(n)) => panic!("上限超過時に接続が拒否されず {n} バイト受信した"),
        Ok(Err(e)) => panic!("上限超過時の読み取りが失敗した: {e}"),
        Err(_) => panic!("上限超過時に接続が拒否されなかった"),
    }

    // 1 本を閉じて permit が解放された後は新しい接続で HTTP リクエストが処理される
    drop(first);
    let recovered = tokio::time::timeout(READ_TIMEOUT, async {
        loop {
            let mut candidate = TcpStream::connect(("127.0.0.1", proxy_port))
                .await
                .expect("reverse proxy への接続は成功するはず (実装バグ)");
            let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n";
            let mut response = Vec::new();
            let mut buf = [0u8; 4096];
            if candidate.write_all(request).await.is_ok() && candidate.flush().await.is_ok() {
                loop {
                    match candidate.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            response.extend_from_slice(&buf[..n]);
                            if response.ends_with(b"ok") {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
            if response.starts_with(b"HTTP/1.1 200 ") && response.ends_with(b"ok") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if recovered.is_err() {
        upstream_task.abort();
        panic!("permit 解放後に新しい接続が受理されなかった");
    }
    tokio::time::timeout(READ_TIMEOUT, upstream_task)
        .await
        .expect("上流タスクが時間内に終了しなかった")
        .expect("上流タスクがパニックした");

    drop(second);
    drop(third);
    drop(proxy);
}

/// `max_connections` の範囲外の値が拒否されること
#[tokio::test]
async fn max_connections_out_of_range_is_rejected() {
    let invalid_values = [0, tokio::sync::Semaphore::MAX_PERMITS + 1];
    for invalid in invalid_values {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("テスト reverse proxy の bind は成功するはず (実装バグ)");
        let config = ProxyConfig {
            max_connections: invalid,
            ..Default::default()
        };
        let error = serve_proxy(listener, config, std::future::pending())
            .await
            .expect_err("範囲外の max_connections は拒否されるはず (実装バグ)");
        assert!(
            error
                .to_string()
                .contains("max_connections must be between 1 and"),
            "max_connections {invalid} のエラーメッセージが想定外: {error}"
        );
    }
}

/// Upgrade を拒否した上流へクライアントの早期データを転送しないこと
#[tokio::test]
async fn upgrade_rejection_does_not_forward_early_data() {
    // Upgrade を拒否した上流が HTTP リクエストとして解釈し得るサイズの早期データ
    const REJECTED_EARLY_DATA: &[u8] = b"GET /smuggled HTTP/1.1\r\nHost: evil\r\n\r\n";

    let upstream_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("上流リスナーの bind は成功するはず (実装バグ)");
    let upstream_port = upstream_listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();

    let upstream_task = tokio::spawn(async move {
        let (mut conn, _) = upstream_listener
            .accept()
            .await
            .expect("上流への接続受付は成功するはず (実装バグ)");
        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut chunk))
                .await
                .expect("上流のリクエスト受信がタイムアウトした")
                .expect("上流のリクエスト受信は成功するはず (実装バグ)");
            assert!(n > 0, "上流へのリクエストが途中で切断された");
            received.extend_from_slice(&chunk[..n]);
            if let Some(pos) = find_header_end(&received) {
                break pos;
            }
        };
        assert!(
            received[header_end + 4..].is_empty(),
            "101 以外の応答を返す前にクライアントの早期データが上流へ転送された"
        );
        match tokio::time::timeout(Duration::from_millis(100), conn.read(&mut chunk)).await {
            Ok(Ok(0)) => panic!("上流の接続が応答前に切断された"),
            Ok(Ok(n)) => {
                panic!("101 以外の応答でクライアントの早期データが上流へ届いた: {n} バイト")
            }
            Ok(Err(e)) => panic!("応答前の上流読み取りが失敗した: {e}"),
            Err(_) => {}
        }
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok")
            .await
            .expect("200 応答の送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("200 応答の flush は成功するはず (実装バグ)");
        received[header_end + 4..].to_vec()
    });

    let (proxy, proxy_port) = start_reverse_proxy(upstream_port).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    let mut request = UPGRADE_REQUEST.to_vec();
    request.extend_from_slice(REJECTED_EARLY_DATA);
    client
        .write_all(&request)
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    client
        .flush()
        .await
        .expect("リクエストの flush は成功するはず (実装バグ)");

    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    while find_header_end(&received).is_none() || !received.ends_with(b"ok") {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut chunk))
            .await
            .expect("200 応答の受信がタイムアウトした")
            .expect("200 応答の受信は成功するはず (実装バグ)");
        assert!(n > 0, "200 応答が途中で切断された");
        received.extend_from_slice(&chunk[..n]);
    }
    assert!(
        received.starts_with(b"HTTP/1.1 200 OK\r\n"),
        "200 応答が先頭にない: {:?}",
        String::from_utf8_lossy(&received)
    );
    let header_end =
        find_header_end(&received).expect("200 応答のヘッダー終端が見つからない (実装バグ)");
    assert_eq!(
        &received[header_end + 4..],
        b"ok",
        "200 応答のボディが一致しない"
    );

    let forwarded = tokio::time::timeout(READ_TIMEOUT, upstream_task)
        .await
        .expect("上流タスクが時間内に終了しなかった")
        .expect("上流タスクがパニックした");
    assert!(
        forwarded.is_empty(),
        "101 以外の応答でクライアントの早期データが上流へ転送された"
    );
    drop(proxy);
}

/// absolute-form のリクエストが origin-form と upstream の Host で転送されること
#[tokio::test]
async fn absolute_form_request_is_forwarded_as_origin_form() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("上流リスナーの bind は成功するはず (実装バグ)");
    let upstream_port = upstream_listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();

    let upstream_task = tokio::spawn(async move {
        let (mut conn, _) = upstream_listener
            .accept()
            .await
            .expect("上流への接続受付は成功するはず (実装バグ)");
        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];
        while find_header_end(&received).is_none() {
            let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut chunk))
                .await
                .expect("上流のリクエスト受信がタイムアウトした")
                .expect("上流のリクエスト受信は成功するはず (実装バグ)");
            assert!(n > 0, "上流へのリクエストが途中で切断された");
            received.extend_from_slice(&chunk[..n]);
        }
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("200 応答の送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("200 応答の flush は成功するはず (実装バグ)");
        received
    });

    let (proxy, proxy_port) = start_reverse_proxy(upstream_port).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(
            b"GET http://example.com/path?next=https://example.org/ HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n",
        )
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    client
        .flush()
        .await
        .expect("リクエストの flush は成功するはず (実装バグ)");

    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    while find_header_end(&received).is_none() || !received.ends_with(b"ok") {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut chunk))
            .await
            .expect("200 応答の受信がタイムアウトした")
            .expect("200 応答の受信は成功するはず (実装バグ)");
        assert!(n > 0, "200 応答が途中で切断された");
        received.extend_from_slice(&chunk[..n]);
    }
    let client_header_end =
        find_header_end(&received).expect("200 応答のヘッダー終端が見つからない (実装バグ)");
    assert!(
        received.starts_with(b"HTTP/1.1 200 OK\r\n"),
        "200 応答が先頭にない: {:?}",
        String::from_utf8_lossy(&received)
    );
    assert_eq!(
        &received[client_header_end + 4..],
        b"ok",
        "200 応答のボディが一致しない"
    );

    let upstream_request = tokio::time::timeout(READ_TIMEOUT, upstream_task)
        .await
        .expect("上流タスクが時間内に終了しなかった")
        .expect("上流タスクがパニックした");
    let upstream_header_end = find_header_end(&upstream_request)
        .expect("上流リクエストのヘッダー終端が見つからない (実装バグ)");
    let request_head = String::from_utf8_lossy(&upstream_request[..upstream_header_end]);
    assert!(
        request_head.starts_with("GET /path?next=https://example.org/ HTTP/1.1\r\n"),
        "absolute-form が origin-form に変換されていない: {request_head}"
    );
    let upstream_host = format!("Host: 127.0.0.1:{upstream_port}");
    assert!(
        has_header_line(&upstream_request[..upstream_header_end], &upstream_host),
        "upstream の Host ヘッダーが upstream のホストになっていない: {request_head}"
    );
    assert!(
        !has_header_line(
            &upstream_request[..upstream_header_end],
            "Host: example.com"
        ),
        "元の Host ヘッダーが残っている: {request_head}"
    );
    drop(proxy);
}

/// Upgrade でない通常の HTTP リクエストとレスポンスが転送されること
#[tokio::test]
async fn normal_http_forwarding_still_works() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("上流リスナーの bind は成功するはず (実装バグ)");
    let upstream_port = upstream_listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();

    let upstream_task = tokio::spawn(async move {
        let (mut conn, _) = upstream_listener
            .accept()
            .await
            .expect("上流への接続受付は成功するはず (実装バグ)");
        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];
        while find_header_end(&received).is_none() {
            let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut chunk))
                .await
                .expect("上流のリクエスト受信がタイムアウトした")
                .expect("上流のリクエスト受信は成功するはず (実装バグ)");
            assert!(n > 0, "上流へのリクエストが途中で切断された");
            received.extend_from_slice(&chunk[..n]);
        }
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
            .await
            .expect("200 応答の送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("200 応答の flush は成功するはず (実装バグ)");
    });

    let (proxy, proxy_port) = start_reverse_proxy(upstream_port).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
        .await
        .expect("リクエストの送信は成功するはず (実装バグ)");
    client
        .flush()
        .await
        .expect("リクエストの flush は成功するはず (実装バグ)");

    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    while find_header_end(&received).is_none() || !received.ends_with(b"hello") {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut chunk))
            .await
            .expect("応答の受信がタイムアウトした")
            .expect("応答の受信は成功するはず (実装バグ)");
        assert!(n > 0, "応答が途中で切断された");
        received.extend_from_slice(&chunk[..n]);
    }
    assert!(
        received.starts_with(b"HTTP/1.1 200 OK\r\n"),
        "200 応答が先頭にない: {:?}",
        String::from_utf8_lossy(&received)
    );
    let header_end =
        find_header_end(&received).expect("200 応答のヘッダー終端が見つからない (実装バグ)");
    assert_eq!(
        &received[header_end + 4..],
        b"hello",
        "200 応答のボディが一致しない"
    );

    tokio::time::timeout(READ_TIMEOUT, upstream_task)
        .await
        .expect("上流タスクが時間内に終了しなかった")
        .expect("上流タスクがパニックした");
    drop(proxy);
}

/// 片方向が EOF になっても、逆方向のトンネル転送が継続する
#[tokio::test]
async fn upgrade_101_half_close_keeps_reverse_direction() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("上流リスナーの bind は成功するはず (実装バグ)");
    let upstream_port = upstream_listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();

    let upstream_task = tokio::spawn(async move {
        let (mut conn, _) = upstream_listener
            .accept()
            .await
            .expect("上流への接続受付は成功するはず (実装バグ)");
        let request = read_request_headers(&mut conn).await;
        let header_end =
            find_header_end(&request).expect("リクエストのヘッダー終端が見つからない (実装バグ)");
        assert!(
            has_header_line(&request[..header_end], "Connection: upgrade"),
            "上流へ Connection: upgrade が転送されていない (実装バグ)"
        );
        write_101_response(&mut conn).await;

        // クライアントの書き込み側 EOF が proxy から upstream へ伝わる。
        let mut buf = [0u8; 1024];
        let n = tokio::time::timeout(READ_TIMEOUT, conn.read(&mut buf))
            .await
            .expect("クライアントの EOF 待ちがタイムアウトした (実装バグ)")
            .expect("上流の読み取りは成功するはず (実装バグ)");
        assert_eq!(
            n, 0,
            "クライアントの half-close が upstream へ伝わっていない (実装バグ)"
        );

        // EOF 後も reverse proxy は逆方向 (upstream → client) の転送を継続する。
        conn.write_all(b"after-eof")
            .await
            .expect("EOF 後の upstream 送信は成功するはず (実装バグ)");
        conn.flush()
            .await
            .expect("EOF 後の upstream flush は成功するはず (実装バグ)");
        conn.shutdown()
            .await
            .expect("upstream の書き込み側 shutdown は成功するはず (実装バグ)");
    });

    let (proxy, proxy_port) = start_reverse_proxy(upstream_port).await;
    let (mut client, leftover) = open_upgrade_tunnel(proxy_port).await;
    assert!(
        leftover.is_empty(),
        "101 直後にトンネルデータを受信していない: {leftover:?}"
    );
    client
        .shutdown()
        .await
        .expect("クライアントの書き込み側 shutdown は成功するはず (実装バグ)");

    let mut received = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut buf))
            .await
            .expect("EOF 後の逆方向データ受信がタイムアウトした (実装バグ)")
            .expect("クライアントの読み取りは成功するはず (実装バグ)");
        if n == 0 {
            break;
        }
        received.extend_from_slice(&buf[..n]);
    }
    assert_eq!(
        received, b"after-eof",
        "half-close 後の逆方向データが欠落または破損している (実装バグ)"
    );

    tokio::time::timeout(READ_TIMEOUT, upstream_task)
        .await
        .expect("上流タスクが時間内に終了しなかった (実装バグ)")
        .expect("上流タスクがパニックした (実装バグ)");
    drop(proxy);
}

/// 101 トンネル終了後は upstream 接続を再利用しない
#[tokio::test]
async fn upgrade_101_connection_is_not_reused() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("上流リスナーの bind は成功するはず (実装バグ)");
    let upstream_port = upstream_listener
        .local_addr()
        .expect("上流リスナーの local_addr は成功するはず (実装バグ)")
        .port();

    let upstream_task = tokio::spawn(async move {
        let (mut first, _) = upstream_listener
            .accept()
            .await
            .expect("1 接続目の受付は成功するはず (実装バグ)");
        let _ = read_request_headers(&mut first).await;
        write_101_response(&mut first).await;

        // クライアントの切断後、proxy から upstream へ EOF が伝わる。
        let mut buf = [0u8; 1024];
        let n = tokio::time::timeout(READ_TIMEOUT, first.read(&mut buf))
            .await
            .expect("1 接続目の EOF 待ちがタイムアウトした (実装バグ)")
            .expect("1 接続目の読み取りは成功するはず (実装バグ)");
        assert_eq!(
            n, 0,
            "クライアント切断が upstream へ伝わっていない (実装バグ)"
        );
        first
            .shutdown()
            .await
            .expect("1 接続目の書き込み側 shutdown は成功するはず (実装バグ)");
        drop(first);

        // 2 接続目が新しい upstream 接続として処理される。
        let (mut second, _) = upstream_listener
            .accept()
            .await
            .expect("2 接続目の受付は成功するはず (実装バグ)");
        let _ = read_request_headers(&mut second).await;
        second
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("2 接続目の応答送信は成功するはず (実装バグ)");
        second
            .flush()
            .await
            .expect("2 接続目の応答 flush は成功するはず (実装バグ)");
    });

    let (proxy, proxy_port) = start_reverse_proxy(upstream_port).await;
    let (client, _) = open_upgrade_tunnel(proxy_port).await;
    drop(client);

    // 1 接続目のトンネル終了後、2 接続目の通常リクエストが新しい
    // upstream 接続で処理される。
    let mut second_client = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("reverse proxy への接続は成功するはず (実装バグ)");
    second_client
        .write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
        .await
        .expect("2 接続目のリクエスト送信は成功するはず (実装バグ)");
    let response = read_until_close(&mut second_client, READ_TIMEOUT).await;
    assert!(
        response.starts_with(b"HTTP/1.1 200 "),
        "2 接続目が正常な HTTP 応答を受け取れない: {:?}",
        String::from_utf8_lossy(&response)
    );
    assert!(
        response.ends_with(b"ok"),
        "2 接続目の応答ボディが一致しない (実装バグ)"
    );

    tokio::time::timeout(READ_TIMEOUT, upstream_task)
        .await
        .expect("上流タスクが時間内に終了しなかった (実装バグ)")
        .expect("上流タスクがパニックした (実装バグ)");
    drop(proxy);
}
