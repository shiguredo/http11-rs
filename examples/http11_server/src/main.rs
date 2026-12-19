//! HTTP/HTTPS サーバーの例 (tokio + tokio-rustls)
//!
//! 使い方:
//!   # HTTP サーバー (ポート 8080)
//!   cargo run -p http11_server
//!
//!   # HTTPS サーバー (ポート 8443)
//!   cargo run -p http11_server -- --tls --cert cert.pem --key key.pem
//!
//! テスト用の自己署名証明書の作成:
//!   openssl req -x509 -newkey rsa:4096 -keyout key.pem -out cert.pem -days 365 -nodes \
//!     -subj "/CN=localhost"
//!
//! 圧縮対応:
//!   クライアントの Accept-Encoding ヘッダーに基づいて gzip, deflate, zstd で圧縮します。
//!   優先順位: zstd > gzip > deflate
//!
//! ストリーミング API:
//!   このサンプルは decode() 一括 API ではなく、
//!   decode_headers() + peek_body() / consume_body() / progress() を
//!   使用したストリーミング API の実装例です。
//!   詳細は本ソースコードを参照してください。

mod compressor;

use std::io::Write;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use shiguredo_http11::{EncodeError, HttpHead, Request, Response, StatusCode};
use shiguredo_tokio_http11::server::{
    Handler, ServerConfig as HttpServerConfig, serve_http, serve_https,
};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use compressor::{EncodingChoice, compress_body, encoding_header, select_encoding};
use tracing::info;

struct ServerOptions {
    port: u16,
    tls: bool,
    debug: bool,
    cert_path: Option<String>,
    key_path: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), shiguredo_tokio_http11::Error> {
    let options = parse_args()?;

    // tracing は stderr に出す。stdout はテストハーネスが parse する
    // `LISTENING_PORT=<port>` 出力専用にしてログとの混在を避ける
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(if options.debug {
            tracing::Level::DEBUG
        } else {
            tracing::Level::INFO
        })
        .init();

    // `--port 0` を指定すると OS にランダム割当させられる
    let bind_addr = format!("0.0.0.0:{}", options.port);
    let listener = TcpListener::bind(&bind_addr).await?;
    let local_addr = listener.local_addr()?;
    // テストハーネスが parse する machine-readable な行を stdout に出す
    println!("LISTENING_PORT={}", local_addr.port());
    // 子プロセス pipe 経由で確実に届けるため flush する。
    // 失敗するとテスト側が LISTENING_PORT を読めずタイムアウトでハングするため expect で明示的に panic する
    std::io::stdout().flush().expect("stdout flush failed");
    let addr = local_addr.to_string();

    if options.tls {
        let cert_path = options
            .cert_path
            .as_ref()
            .ok_or("--cert is required for TLS")?;
        let key_path = options
            .key_path
            .as_ref()
            .ok_or("--key is required for TLS")?;

        let config = load_tls_config(cert_path, key_path)?;
        let acceptor = TlsAcceptor::from(Arc::new(config));

        info!(addr = %addr, "HTTPS server listening");
        serve_https(
            listener,
            acceptor,
            AppHandler,
            shutdown_signal(),
            HttpServerConfig::default(),
        )
        .await?;
    } else {
        info!(addr = %addr, "HTTP server listening");
        serve_http(
            listener,
            AppHandler,
            shutdown_signal(),
            HttpServerConfig::default(),
        )
        .await?;
    }

    Ok(())
}

/// CTRL+C (SIGINT) または SIGTERM (Unix) を待ち受ける
///
/// RFC 9112 Section 9.5: graceful close を意図する server はシグナルを監視し
/// 適切に応答すべき (SHOULD)。
async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

fn parse_args() -> Result<ServerOptions, shiguredo_tokio_http11::Error> {
    let mut args = noargs::raw_args();
    args.metadata_mut().app_name = "http11_server";

    // --help フラグ
    noargs::HELP_FLAG.take_help(&mut args);

    // --version フラグ
    let version_flag: bool = noargs::flag("version")
        .short('V')
        .doc("Show version")
        .take(&mut args)
        .is_present();
    if version_flag {
        println!("{}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }

    // --tls フラグ
    let tls: bool = noargs::flag("tls")
        .doc("Enable HTTPS")
        .take(&mut args)
        .is_present();

    // --debug フラグ
    let debug: bool = noargs::flag("debug")
        .doc("Enable debug logging")
        .take(&mut args)
        .is_present();

    // --port オプション (デフォルトは TLS の有無で変わる)
    let default_port = if tls { "8443" } else { "8080" };
    let port: u16 = noargs::opt("port")
        .short('p')
        .doc("Port to listen on (default: 8080, or 8443 with --tls)")
        .default(default_port)
        .take(&mut args)
        .then(|o| o.value().parse())
        .map_err(|e| format!("{:?}", e))?;

    // --cert オプション
    let cert_path: Option<String> = noargs::opt("cert")
        .doc("Path to certificate file (PEM)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))
        .map_err(|e| format!("{:?}", e))?;

    // --key オプション
    let key_path: Option<String> = noargs::opt("key")
        .doc("Path to private key file (PEM)")
        .take(&mut args)
        .present_and_then(|o| Ok::<_, &str>(o.value().to_string()))
        .map_err(|e| format!("{:?}", e))?;

    // 未知の引数があればエラー、ヘルプが返されたら表示
    if let Some(help) = args.finish().map_err(|e| format!("{:?}", e))? {
        print!("{}", help);
        std::process::exit(0);
    }

    Ok(ServerOptions {
        port,
        tls,
        debug,
        cert_path,
        key_path,
    })
}

fn load_tls_config(
    cert_path: &str,
    key_path: &str,
) -> Result<ServerConfig, shiguredo_tokio_http11::Error> {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_file_iter(cert_path)?.collect::<Result<Vec<_>, _>>()?;

    if certs.is_empty() {
        return Err("No certificates found in cert file".into());
    }

    let key = PrivateKeyDer::from_pem_file(key_path)?;

    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;

    Ok(config)
}

/// サンプルアプリケーションのハンドラー
struct AppHandler;

impl Handler for AppHandler {
    async fn handle(&self, request: Request) -> Result<Response, shiguredo_tokio_http11::Error> {
        Ok(build_response(&request)?)
    }
}

fn build_response(request: &Request) -> Result<Response, EncodeError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // RFC 9110 準拠の Date ヘッダー (IMF-fixdate 形式)
    let date = format_http_date(now);

    // RFC 9110 Section 9.3.2: HEAD レスポンスは GET と同じヘッダーを返すがボディは送信しない
    // RFC 9110 Section 9.1: メソッドトークンは case-sensitive。
    let is_head = request.method() == "HEAD";

    // Accept-Encoding ヘッダーから圧縮方式を選択
    let accept_encoding = HttpHead::headers(request)
        .iter()
        .find(|(name, _)| name == "Accept-Encoding")
        .map(|(_, value)| value.as_str());

    let encoding_choice = accept_encoding
        .map(select_encoding)
        .unwrap_or(EncodingChoice::Identity);
    if matches!(encoding_choice, EncodingChoice::NotAcceptable) {
        let response = Response::with_status(StatusCode::NOT_ACCEPTABLE)
            .header("Date", &date)?
            .header("Content-Length", "0")?
            .header("Vary", "Accept-Encoding")?;
        return Ok(response);
    }
    let encoding = match encoding_choice {
        EncodingChoice::Encoding(encoding) => Some(encoding),
        EncodingChoice::Identity | EncodingChoice::NotAcceptable => None,
    };

    let response = match request.uri() {
        "/" => {
            let body_content = r#"<!DOCTYPE html>
<html>
<head><title>shiguredo_http11 Server</title></head>
<body>
<h1>Welcome to shiguredo_http11 Server</h1>
<p>This server is powered by shiguredo_http11 library.</p>
<ul>
<li><a href="/info">/info</a> - Server information</li>
<li><a href="/echo">/echo</a> - Echo request details</li>
</ul>
</body>
</html>
"#;
            build_compressed_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                body_content.as_bytes(),
                &date,
                is_head,
                encoding,
            )?
        }
        "/info" => {
            let body_content = format!(
                r#"{{"server":"shiguredo_http11","version":"0.1.0","timestamp":{}}}"#,
                now
            );
            build_compressed_response(
                StatusCode::OK,
                "application/json",
                body_content.as_bytes(),
                &date,
                is_head,
                encoding,
            )?
        }
        "/echo" => {
            // HEAD リクエストの /echo は空のボディで Content-Length: 0 を返す
            // (実際の GET レスポンスはリクエストに依存するため)
            if is_head {
                let head_response = Response::with_status(StatusCode::OK)
                    .header("Date", &date)?
                    .header("Content-Type", "text/plain; charset=utf-8")?
                    .header("Content-Length", "0")?
                    .header("Server", "shiguredo_http11/0.1.0")?
                    .omit_body(true);
                return Ok(head_response);
            }

            let mut body = format!(
                "Method: {}\nURI: {}\nVersion: {}\n\nHeaders:\n",
                request.method(),
                request.uri(),
                request.version()
            );

            for (name, value) in HttpHead::headers(request) {
                body.push_str(&format!("  {}: {}\n", name, value));
            }

            if let Some(req_body) = request.body_bytes()
                && !req_body.is_empty()
            {
                body.push_str(&format!("\nBody ({} bytes):\n", req_body.len()));
                if let Ok(text) = std::str::from_utf8(req_body) {
                    body.push_str(text);
                } else {
                    body.push_str("[binary data]");
                }
            }

            build_compressed_response(
                StatusCode::OK,
                "text/plain; charset=utf-8",
                body.as_bytes(),
                &date,
                false,
                encoding,
            )?
        }
        _ => {
            let body_content = "404 Not Found\n";
            build_compressed_response(
                StatusCode::NOT_FOUND,
                "text/plain",
                body_content.as_bytes(),
                &date,
                is_head,
                encoding,
            )?
        }
    };

    Ok(response)
}

/// 圧縮対応のレスポンスを構築
fn build_compressed_response(
    status: StatusCode,
    content_type: &str,
    body: &[u8],
    date: &str,
    is_head: bool,
    encoding: Option<&str>,
) -> Result<Response, EncodeError> {
    // 圧縮を試みる
    let (final_body, content_encoding) = if let Some(enc) = encoding {
        match compress_body(body, enc) {
            Ok(compressed) => {
                // 圧縮後のサイズが元より小さい場合のみ圧縮を使用
                if compressed.len() < body.len() {
                    (compressed, Some(encoding_header(enc)))
                } else {
                    (body.to_vec(), None)
                }
            }
            Err(_) => (body.to_vec(), None),
        }
    } else {
        (body.to_vec(), None)
    };

    let mut response = Response::with_status(status)
        .header("Date", date)?
        .header("Content-Type", content_type)?
        .header("Content-Length", final_body.len().to_string())?
        .header("Server", "shiguredo_http11/0.1.0")?
        .header("Vary", "Accept-Encoding")?;

    if let Some(enc) = content_encoding {
        response = response.header("Content-Encoding", enc)?;
    }

    Ok(response.body(final_body).omit_body(is_head))
}

/// RFC 9110 準拠の IMF-fixdate 形式で日付を生成
fn format_http_date(timestamp: u64) -> String {
    // 日曜日始まりの曜日配列
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    // Unix epoch (1970-01-01) は木曜日 (= 4)
    let days_since_epoch = timestamp / 86400;
    let day_of_week = ((days_since_epoch + 4) % 7) as usize;

    // 年月日を計算
    let mut remaining_days = days_since_epoch as i64;
    let mut year = 1970i32;

    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if remaining_days < days_in_year {
            break;
        }
        remaining_days -= days_in_year;
        year += 1;
    }

    let mut month = 0usize;
    let days_in_months = if is_leap_year(year) {
        [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    } else {
        [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    };

    for (i, &days) in days_in_months.iter().enumerate() {
        if remaining_days < days as i64 {
            month = i;
            break;
        }
        remaining_days -= days as i64;
    }

    let day = remaining_days + 1;

    // 時分秒を計算
    let time_of_day = timestamp % 86400;
    let hour = time_of_day / 3600;
    let minute = (time_of_day % 3600) / 60;
    let second = time_of_day % 60;

    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        DAYS[day_of_week], day, MONTHS[month], year, hour, minute, second
    )
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}
