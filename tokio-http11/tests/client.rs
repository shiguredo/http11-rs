//! Tokio ベースの HTTP client の結合テスト

use std::time::Duration;

use shiguredo_http11::Request;
use shiguredo_tokio_http11::client::http_request;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// 平文 HTTP の 1 リクエスト / 1 レスポンスが非同期に処理されること
#[tokio::test]
async fn http_request_receives_response() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("テストサーバーの bind は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("テストサーバーの local_addr は成功するはず (実装バグ)")
        .port();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener
            .accept()
            .await
            .expect("テストサーバーの接続受付は成功するはず (実装バグ)");
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream
                .read(&mut buf)
                .await
                .expect("テストサーバーのリクエスト受信は成功するはず (実装バグ)");
            assert!(n > 0, "テストサーバーへのリクエストが途中で切断された");
            request.extend_from_slice(&buf[..n]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("テストサーバーの応答送信は成功するはず (実装バグ)");
        stream
            .flush()
            .await
            .expect("テストサーバーの応答 flush は成功するはず (実装バグ)");
    });

    let request = Request::new("GET", "/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header("Host", "127.0.0.1")
        .expect("Host ヘッダーの設定は成功するはず (実装バグ)")
        .header("Connection", "close")
        .expect("Connection ヘッダーの設定は成功するはず (実装バグ)");
    let request_bytes = request
        .encode()
        .expect("リクエストのエンコードは成功するはず (実装バグ)");

    let response = tokio::time::timeout(
        READ_TIMEOUT,
        http_request("127.0.0.1", port, "GET", &request_bytes),
    )
    .await
    .expect("クライアントの受信がタイムアウトした")
    .expect("HTTP リクエストは成功するはず (実装バグ)");
    assert_eq!(response.status_code(), 200);
    assert_eq!(
        response.body_bytes().unwrap_or(&[]),
        b"ok",
        "レスポンスボディが一致しない"
    );

    tokio::time::timeout(READ_TIMEOUT, server)
        .await
        .expect("テストサーバーが時間内に終了しなかった")
        .expect("テストサーバーがパニックした");
}
