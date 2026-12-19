//! 接続タスク回収の integration test
//!
//! accept ループが完了した接続タスクを `JoinSet` から回収することを、デバッグログで確認する。

#![cfg(not(windows))]

mod helpers;

use std::time::Duration;

use helpers::{
    ensure_curl, generate_self_signed, run_curl, spawn_http_server_with_debug,
    spawn_https_server_with_debug,
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::ChildStderr;

/// 完了タスク回収ログの待機タイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(7);

/// 完了タスク回収ログが出力されることを確認する
async fn assert_reaped_log(stderr: BufReader<ChildStderr>) {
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
}

#[tokio::test(flavor = "current_thread")]
async fn accept_loop_reaps_finished_connection_tasks() {
    ensure_curl();
    let (server, stderr) = spawn_http_server_with_debug().await;

    let out = run_curl([
        "-sS",
        "-i",
        "-H",
        "Connection: close",
        &server.http_url("/"),
    ])
    .await;
    assert_eq!(out.status, 0, "curl 実行が失敗: stderr={}", out.stderr);
    assert_reaped_log(stderr).await;
}

#[tokio::test(flavor = "current_thread")]
async fn tls_accept_loop_reaps_finished_connection_tasks() {
    ensure_curl();
    let (_dir, cert, key) = generate_self_signed();
    let (server, stderr) = spawn_https_server_with_debug(&cert, &key).await;
    let resolve = format!("localhost:{}:127.0.0.1", server.port);

    let out = run_curl([
        "-sS",
        "-i",
        "-H",
        "Connection: close",
        "--cacert",
        cert.to_str().expect("証明書パスが UTF-8 であるべき"),
        "--resolve",
        &resolve,
        &server.https_url("/"),
    ])
    .await;
    assert_eq!(out.status, 0, "curl 実行が失敗: stderr={}", out.stderr);
    assert_reaped_log(stderr).await;
}
