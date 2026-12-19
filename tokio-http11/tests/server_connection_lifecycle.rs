//! 接続タスク回収の integration test
//!
//! accept ループが完了した接続タスクを `JoinSet` から回収することを、デバッグログで確認する。

#![cfg(not(windows))]

mod helpers;

use helpers::{
    assert_reaped_log, ensure_curl, generate_self_signed, run_curl, spawn_http_server_with_debug,
    spawn_https_server_with_debug,
};

#[tokio::test(flavor = "current_thread")]
async fn accept_loop_reaps_finished_connection_tasks() {
    ensure_curl();
    let (server, logs) = spawn_http_server_with_debug().await;

    let out = run_curl([
        "-sS",
        "-i",
        "-H",
        "Connection: close",
        &server.http_url("/"),
    ])
    .await;
    assert_eq!(out.status, 0, "curl 実行が失敗: stderr={}", out.stderr);
    assert_reaped_log(&logs).await;
}

#[tokio::test(flavor = "current_thread")]
async fn tls_accept_loop_reaps_finished_connection_tasks() {
    ensure_curl();
    let (_dir, cert, key) = generate_self_signed();
    let (server, logs) = spawn_https_server_with_debug(&cert, &key).await;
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
    assert_reaped_log(&logs).await;
}
