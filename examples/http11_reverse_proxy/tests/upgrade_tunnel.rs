//! reverse proxy の Upgrade 101、通常 HTTP 転送、接続ライフサイクルの結合テスト

use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStderr, Command};

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// 早期プロトコルデータの長さ
///
/// 101 ヘッダーやリクエストヘッダーと合わせてプロキシの初回 read に含まれやすくし、
/// バッファ済みデータの転送経路を検証する。
const EARLY_DATA_LEN: usize = 16 * 1024;
const CLIENT_EARLY_DATA: &[u8] = &[b'C'; EARLY_DATA_LEN];
const UPSTREAM_EARLY_DATA: &[u8] = &[b'U'; EARLY_DATA_LEN];

/// テスト終了時に reverse proxy 子プロセスを必ず停止するガード
struct ProxyProcess(Option<Child>);

impl Drop for ProxyProcess {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.start_kill();
        }
    }
}

/// reverse proxy を子プロセスとして起動し、`LISTENING_PORT` から待受ポートを取得する
async fn start_reverse_proxy(upstream_port: u16) -> (ProxyProcess, u16) {
    let (proxy, port, _) = start_reverse_proxy_with_options(upstream_port, None, false).await;
    (proxy, port)
}

/// 同時接続数上限を指定して reverse proxy を起動する
async fn start_reverse_proxy_with_max_connections(
    upstream_port: u16,
    max_connections: usize,
) -> (ProxyProcess, u16) {
    let (proxy, port, _) =
        start_reverse_proxy_with_options(upstream_port, Some(max_connections), false).await;
    (proxy, port)
}

/// デバッグログと stderr の読み取りを有効にして reverse proxy を起動する
async fn start_reverse_proxy_with_debug(
    upstream_port: u16,
) -> (ProxyProcess, u16, BufReader<ChildStderr>) {
    let (proxy, port, stderr) = start_reverse_proxy_with_options(upstream_port, None, true).await;
    (
        proxy,
        port,
        stderr.expect("デバッグ起動では stderr を取得できるはず (実装バグ)"),
    )
}

/// reverse proxy を子プロセスとして起動し、`LISTENING_PORT` から待受ポートを取得する
async fn start_reverse_proxy_with_options(
    upstream_port: u16,
    max_connections: Option<usize>,
    debug: bool,
) -> (ProxyProcess, u16, Option<BufReader<ChildStderr>>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_http11_reverse_proxy"));
    command
        .arg("--port")
        .arg("0")
        .arg("--upstream")
        .arg(format!("http://127.0.0.1:{upstream_port}"));
    if let Some(max_connections) = max_connections {
        command
            .arg("--max-connections")
            .arg(max_connections.to_string());
    }
    if debug {
        command.arg("--debug").stderr(Stdio::piped());
    } else {
        command.stderr(Stdio::inherit());
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("reverse proxy の起動は成功するはず (実装バグ)");
    let stdout = child
        .stdout
        .take()
        .expect("reverse proxy の stdout を取得できるはず (実装バグ)");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let n = tokio::time::timeout(READ_TIMEOUT, reader.read_line(&mut line))
        .await
        .expect("LISTENING_PORT の読み取りがタイムアウトした")
        .expect("LISTENING_PORT の読み取りは成功するはず (実装バグ)");
    assert!(
        n > 0,
        "reverse proxy の起動前に stdout が閉じられた (実装バグ)"
    );
    let port_text = line
        .trim()
        .strip_prefix("LISTENING_PORT=")
        .unwrap_or_else(|| {
            panic!(
                "reverse proxy が LISTENING_PORT 以外の行を stdout に出力した: {:?}",
                line
            )
        });
    let port = port_text
        .parse::<u16>()
        .expect("LISTENING_PORT の数値変換は成功するはず (実装バグ)");
    let stderr = if debug {
        Some(BufReader::new(child.stderr.take().expect(
            "reverse proxy の stderr を取得できるはず (実装バグ)",
        )))
    } else {
        None
    };
    (ProxyProcess(Some(child)), port, stderr)
}

/// ヘッダー終端 (`\r\n\r\n`) の位置を返す
fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// ヘッダー行に指定した行が完全一致で含まれるか確認する (大文字小文字は区別しない)
fn has_header_line(header_block: &[u8], expected: &str) -> bool {
    String::from_utf8_lossy(header_block)
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case(expected))
}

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
        let mut response =
            b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n"
                .to_vec();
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
    let mut request = b"GET /ws HTTP/1.1\r\nHost: example.com\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n".to_vec();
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

/// accept ループが完了した接続タスクを回収すること
#[tokio::test]
async fn accept_loop_reaps_finished_connection_tasks() {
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
    });

    let (proxy, proxy_port, stderr) = start_reverse_proxy_with_debug(upstream_port).await;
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
    while find_header_end(&received).is_none() || !received.ends_with(b"ok") {
        let n = tokio::time::timeout(READ_TIMEOUT, client.read(&mut chunk))
            .await
            .expect("200 応答の受信がタイムアウトした")
            .expect("200 応答の受信は成功するはず (実装バグ)");
        assert!(n > 0, "200 応答が途中で切断された");
        received.extend_from_slice(&chunk[..n]);
    }
    tokio::time::timeout(READ_TIMEOUT, upstream_task)
        .await
        .expect("上流タスクが時間内に終了しなかった")
        .expect("上流タスクがパニックした");

    let mut lines = stderr.lines();
    let reaped = tokio::time::timeout(READ_TIMEOUT, async {
        loop {
            match lines.next_line().await {
                Ok(Some(line)) if line.contains("Reaped finished task") => break true,
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => break false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(reaped, "完了した接続タスクの回収ログが出力されなかった");
    drop(proxy);
}

/// `--max-connections` の範囲外の値が起動時に拒否されること
#[tokio::test]
async fn max_connections_out_of_range_is_rejected() {
    let invalid_values = [
        "0".to_string(),
        (tokio::sync::Semaphore::MAX_PERMITS + 1).to_string(),
    ];
    for invalid in invalid_values {
        let output = Command::new(env!("CARGO_BIN_EXE_http11_reverse_proxy"))
            .arg("--max-connections")
            .arg(&invalid)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .expect("reverse proxy の起動は成功するはず (実装バグ)");
        assert!(
            !output.status.success(),
            "--max-connections {invalid} が受理された"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("--max-connections must be between 1 and"),
            "--max-connections {invalid} のエラーメッセージが想定外: {stderr}"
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
    let mut request = b"GET /ws HTTP/1.1\r\nHost: example.com\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n".to_vec();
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
