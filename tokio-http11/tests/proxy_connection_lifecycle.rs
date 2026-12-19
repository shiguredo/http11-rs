//! reverse proxy の接続タスク回収の integration test
//!
//! accept ループが完了した接続タスクを `JoinSet` から回収することを、デバッグログで確認する。

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

mod helpers;

use helpers::{find_header_end, start_reverse_proxy_with_debug};

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// accept ループが完了した接続タスクを回収すること
#[tokio::test(flavor = "current_thread")]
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

    let (proxy, proxy_port, logs) = start_reverse_proxy_with_debug(upstream_port).await;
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

    let reaped = logs.wait_for("Reaped finished task", READ_TIMEOUT).await;
    assert!(reaped, "完了した接続タスクの回収ログが出力されなかった");
    drop(proxy);
}
