//! Tokio ベースの HTTP client の結合テスト

use std::time::Duration;

use shiguredo_http11::{Request, Response};
use shiguredo_tokio_http11::client::{
    ClientConfig, http_request, http_request_with_config, https_request_with_config,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket};
use tokio::task::JoinHandle;

/// テスト内の I/O 待ちタイムアウト
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// GET リクエストを構築してエンコードする
fn build_get_request() -> Vec<u8> {
    Request::new("GET", "/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header("Host", "127.0.0.1")
        .expect("Host ヘッダーの設定は成功するはず (実装バグ)")
        .header("Connection", "close")
        .expect("Connection ヘッダーの設定は成功するはず (実装バグ)")
        .encode()
        .expect("リクエストのエンコードは成功するはず (実装バグ)")
}

/// リクエストのヘッダー終端まで読み取る
async fn read_request_headers<S>(stream: &mut S)
where
    S: AsyncRead + Unpin,
{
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
}

/// ローカルホストの空きポートでリスナーを bind する
async fn bind_local_listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("テストサーバーの bind は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("テストサーバーの local_addr は成功するはず (実装バグ)")
        .port();
    (listener, port)
}

/// テストサーバータスクを中断し、パニックしていないことを確認する
async fn abort_server(server: JoinHandle<()>) {
    server.abort();
    match server.await {
        Err(e) if e.is_cancelled() => {}
        Err(e) => panic!("テストサーバーがパニックした: {e} (実装バグ)"),
        Ok(()) => {}
    }
}

/// 1 接続だけ受け付けて固定の応答を返すローカルサーバーを起動する
async fn spawn_single_response_server(response: impl AsRef<[u8]>) -> (u16, JoinHandle<()>) {
    let response = response.as_ref().to_vec();
    let (listener, port) = bind_local_listener().await;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener
            .accept()
            .await
            .expect("テストサーバーの接続受付は成功するはず (実装バグ)");
        read_request_headers(&mut stream).await;
        stream
            .write_all(&response)
            .await
            .expect("テストサーバーの応答送信は成功するはず (実装バグ)");
        stream
            .flush()
            .await
            .expect("テストサーバーの応答 flush は成功するはず (実装バグ)");
    });
    (port, server)
}

/// Content-Encoding ヘッダーとボディから固定レスポンスを組み立てる
fn response_with_encoding(encoding_values: &[&str], body: &[u8]) -> Vec<u8> {
    let mut response = b"HTTP/1.1 200 OK\r\n".to_vec();
    for value in encoding_values {
        response.extend_from_slice(format!("Content-Encoding: {value}\r\n").as_bytes());
    }
    response.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    response.extend_from_slice(b"Connection: close\r\n\r\n");
    response.extend_from_slice(body);
    response
}

/// 1 接続 1 応答のローカルサーバーへリクエストを送り、結果を返す
async fn request_single_response(response: Vec<u8>) -> Result<Response, String> {
    let (port, server) = spawn_single_response_server(response).await;
    let request_bytes = build_get_request();
    let result = tokio::time::timeout(
        READ_TIMEOUT,
        http_request("127.0.0.1", port, "GET", &request_bytes),
    )
    .await
    .expect("クライアントの受信がタイムアウトした (実装バグ)")
    .map_err(|e| e.to_string());
    abort_server(server).await;
    result
}

/// 平文 HTTP の 1 リクエスト / 1 レスポンスが非同期に処理されること
#[tokio::test]
async fn http_request_receives_response() {
    let (port, server) = spawn_single_response_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
    )
    .await;
    let request_bytes = build_get_request();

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
        "レスポンスボディが一致しない (実装バグ)"
    );

    tokio::time::timeout(READ_TIMEOUT, server)
        .await
        .expect("テストサーバーが時間内に終了しなかった")
        .expect("テストサーバーがパニックした");
}

/// 複数の Content-Encoding ヘッダーが受信順に処理される
#[tokio::test]
async fn multiple_content_encoding_headers_are_decoded_in_order() {
    let original = b"multiple Content-Encoding header values ".repeat(20);
    let gzip = noflate::gzip::compress(&original)
        .expect("テストデータの gzip 圧縮は成功するはず (実装バグ)");
    let response = request_single_response(response_with_encoding(&["identity", "gzip"], &gzip))
        .await
        .expect("複数の Content-Encoding ヘッダーの応答は成功するはず (実装バグ)");
    assert_eq!(
        response.body_bytes().unwrap_or(&[]),
        original.as_slice(),
        "identity と gzip の複数ヘッダーが 1 回だけ展開されるはず (実装バグ)"
    );

    let deflate = noflate::zlib::compress(&gzip)
        .expect("テストデータの deflate 圧縮は成功するはず (実装バグ)");
    let response = request_single_response(response_with_encoding(&["gzip", "deflate"], &deflate))
        .await
        .expect("2 つの非 identity ヘッダーの応答は成功するはず (実装バグ)");
    assert_eq!(
        response.body_bytes().unwrap_or(&[]),
        original.as_slice(),
        "2 つの非 identity ヘッダーが受信順に展開されるはず (実装バグ)"
    );
}

/// Content-Encoding のチェーンが逆順に展開される
#[tokio::test]
async fn chained_content_encoding_is_decoded_in_reverse_order() {
    let original = b"chained Content-Encoding value ".repeat(20);
    let gzip = noflate::gzip::compress(&original)
        .expect("テストデータの gzip 圧縮は成功するはず (実装バグ)");

    let deflate = noflate::zlib::compress(&gzip)
        .expect("テストデータの deflate 圧縮は成功するはず (実装バグ)");
    let response = request_single_response(response_with_encoding(&["gzip, deflate"], &deflate))
        .await
        .expect("gzip, deflate のチェーン応答は成功するはず (実装バグ)");
    assert_eq!(
        response.body_bytes().unwrap_or(&[]),
        original.as_slice(),
        "gzip, deflate が逆順に展開されるはず (実装バグ)"
    );

    let zstd = shiguredo_zstd::encoder::encode(&gzip)
        .expect("テストデータの zstd 圧縮は成功するはず (実装バグ)");
    let response = request_single_response(response_with_encoding(&["gzip, zstd"], &zstd))
        .await
        .expect("gzip, zstd のチェーン応答は成功するはず (実装バグ)");
    assert_eq!(
        response.body_bytes().unwrap_or(&[]),
        original.as_slice(),
        "gzip, zstd が逆順に展開されるはず (実装バグ)"
    );
}

/// 未知の Content-Encoding はエラーになる
#[tokio::test]
async fn unknown_content_encoding_is_rejected() {
    let error = request_single_response(response_with_encoding(&["br"], b"ok"))
        .await
        .expect_err("未知の Content-Encoding は失敗するはず (実装バグ)");
    assert!(
        error.contains("unsupported Content-Encoding: br"),
        "未知のコーディングのエラーメッセージが異なる: {error} (実装バグ)"
    );
}

/// Content-Encoding の前に付いた Unicode 空白は OWS として受理されない
#[tokio::test]
async fn content_encoding_with_non_ascii_ows_is_rejected() {
    let error = request_single_response(response_with_encoding(&["\u{00A0}gzip"], b"ok"))
        .await
        .expect_err("Unicode 空白を含む Content-Encoding は失敗するはず (実装バグ)");
    assert!(
        error.contains("invalid Content-Encoding"),
        "不正な Content-Encoding のエラーメッセージが異なる: {error} (実装バグ)"
    );
    assert!(
        !error.contains('\u{00A0}'),
        "エラーメッセージに Unicode 空白が含まれてはならない: {error} (実装バグ)"
    );
}

/// 設定を指定した平文 HTTP の 1 リクエスト / 1 レスポンスが期限内に成功する
#[tokio::test]
async fn http_request_with_config_receives_response() {
    let (port, server) = spawn_single_response_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
    )
    .await;
    let request_bytes = build_get_request();
    let config = ClientConfig {
        total_timeout: Duration::from_secs(2),
    };

    let response = tokio::time::timeout(
        READ_TIMEOUT,
        http_request_with_config("127.0.0.1", port, "GET", &request_bytes, config),
    )
    .await
    .expect("クライアントの受信がタイムアウトした")
    .expect("HTTP リクエストは成功するはず (実装バグ)");
    assert_eq!(response.status_code(), 200);
    assert_eq!(
        response.body_bytes().unwrap_or(&[]),
        b"ok",
        "レスポンスボディが一致しない (実装バグ)"
    );

    tokio::time::timeout(READ_TIMEOUT, server)
        .await
        .expect("テストサーバーが時間内に終了しなかった")
        .expect("テストサーバーがパニックした");
}

/// 1 バイトずつ遅れて届く応答は総時間上限を超えると失敗する
#[tokio::test]
async fn http_request_with_config_total_timeout_for_slow_response() {
    let (listener, port) = bind_local_listener().await;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener
            .accept()
            .await
            .expect("テストサーバーの接続受付は成功するはず (実装バグ)");
        read_request_headers(&mut stream).await;
        if stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        for _ in 0..100 {
            // クライアントがタイムアウトで切断すると write が失敗する
            if stream.write_all(b"x").await.is_err() {
                break;
            }
            if stream.flush().await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let request_bytes = build_get_request();
    let config = ClientConfig {
        total_timeout: Duration::from_secs(1),
    };

    let result = tokio::time::timeout(
        READ_TIMEOUT,
        http_request_with_config("127.0.0.1", port, "GET", &request_bytes, config),
    )
    .await
    .expect("クライアントが時間内に終了しなかった");
    let err = result.expect_err("総時間上限を超えた応答は失敗するはず (実装バグ)");
    assert!(
        err.to_string().contains("total timeout exceeded"),
        "総時間上限のエラーメッセージが異なる: {err} (実装バグ)"
    );

    abort_server(server).await;
}

/// ヘッダー後にボディが届かない応答は個別タイムアウトを待たずに総時間上限で失敗する
#[tokio::test]
async fn http_request_with_config_total_timeout_for_stalled_response() {
    let (listener, port) = bind_local_listener().await;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener
            .accept()
            .await
            .expect("テストサーバーの接続受付は成功するはず (実装バグ)");
        read_request_headers(&mut stream).await;
        // ヘッダーだけを送り、ボディを送らずに待機する
        if stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        if stream.flush().await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    });
    let request_bytes = build_get_request();
    let config = ClientConfig {
        total_timeout: Duration::from_secs(1),
    };

    let result = tokio::time::timeout(
        READ_TIMEOUT,
        http_request_with_config("127.0.0.1", port, "GET", &request_bytes, config),
    )
    .await
    .expect("クライアントが時間内に終了しなかった");
    let err = result.expect_err("ボディが届かない応答は総時間上限で失敗するはず (実装バグ)");
    assert!(
        err.to_string().contains("total timeout exceeded"),
        "総時間上限のエラーメッセージが異なる: {err} (実装バグ)"
    );

    abort_server(server).await;
}

/// 送信が詰まる状況でも総時間上限で失敗する
#[tokio::test]
async fn http_request_with_config_total_timeout_for_blocked_write() {
    // サーバー側の受信バッファを小さくして、クライアントの write_all が
    // 確実に詰まるようにする。
    let socket =
        TcpSocket::new_v4().expect("テストサーバーのソケット作成は成功するはず (実装バグ)");
    socket
        .set_recv_buffer_size(4096)
        .expect("受信バッファサイズの設定は成功するはず (実装バグ)");
    socket
        .bind(
            "127.0.0.1:0"
                .parse()
                .expect("テストサーバーのアドレス解析は成功するはず (実装バグ)"),
        )
        .expect("テストサーバーの bind は成功するはず (実装バグ)");
    let listener = socket
        .listen(1)
        .expect("テストサーバーの listen は成功するはず (実装バグ)");
    let port = listener
        .local_addr()
        .expect("テストサーバーの local_addr は成功するはず (実装バグ)")
        .port();
    let server = tokio::spawn(async move {
        let (stream, _) = listener
            .accept()
            .await
            .expect("テストサーバーの接続受付は成功するはず (実装バグ)");
        // リクエストを読まずに待機し、クライアントの write_all を詰まらせる
        tokio::time::sleep(Duration::from_secs(10)).await;
        drop(stream);
    });
    // ソケットバッファを十分に超えるサイズのボディを送信する
    let body = vec![b'x'; 16 * 1024 * 1024];
    let request_bytes = Request::new("POST", "/")
        .expect("リクエストの構築は成功するはず (実装バグ)")
        .header("Host", "127.0.0.1")
        .expect("Host ヘッダーの設定は成功するはず (実装バグ)")
        .header("Content-Length", &body.len().to_string())
        .expect("Content-Length ヘッダーの設定は成功するはず (実装バグ)")
        .body(body)
        .encode()
        .expect("リクエストのエンコードは成功するはず (実装バグ)");
    let config = ClientConfig {
        total_timeout: Duration::from_millis(200),
    };

    let result = tokio::time::timeout(
        READ_TIMEOUT,
        http_request_with_config("127.0.0.1", port, "POST", &request_bytes, config),
    )
    .await
    .expect("クライアントが時間内に終了しなかった");
    let err = result.expect_err("送信が詰まる場合は総時間上限で失敗するはず (実装バグ)");
    assert!(
        err.to_string().contains("total timeout exceeded"),
        "総時間上限のエラーメッセージが異なる: {err} (実装バグ)"
    );

    abort_server(server).await;
}

/// 設定エラーは接続前に返り、リスナーへの接続が発生しない
#[tokio::test]
async fn client_config_validation_fails_before_connect() {
    let (listener, port) = bind_local_listener().await;
    let request_bytes = build_get_request();

    for (timeout, expected) in [
        (Duration::ZERO, "total_timeout must be greater than zero"),
        (Duration::MAX, "total_timeout is too large"),
    ] {
        let err = tokio::time::timeout(
            READ_TIMEOUT,
            http_request_with_config(
                "127.0.0.1",
                port,
                "GET",
                &request_bytes,
                ClientConfig {
                    total_timeout: timeout,
                },
            ),
        )
        .await
        .expect("設定エラーは時間内に返るはず (実装バグ)")
        .expect_err("設定エラーは接続前に返るはず (実装バグ)");
        assert_eq!(
            err.to_string(),
            expected,
            "HTTP 側の設定エラーメッセージが異なる (実装バグ)"
        );

        let err = tokio::time::timeout(
            READ_TIMEOUT,
            https_request_with_config(
                "127.0.0.1",
                port,
                "GET",
                &request_bytes,
                ClientConfig {
                    total_timeout: timeout,
                },
            ),
        )
        .await
        .expect("設定エラーは時間内に返るはず (実装バグ)")
        .expect_err("設定エラーは接続前に返るはず (実装バグ)");
        assert_eq!(
            err.to_string(),
            expected,
            "HTTPS 側の設定エラーメッセージが異なる (実装バグ)"
        );
    }

    let accept = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(
        accept.is_err(),
        "設定エラー時にリスナーへ接続してはならない (実装バグ)"
    );
}
