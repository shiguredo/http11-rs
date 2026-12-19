//! HTTP/HTTPS サーバーの最小デモ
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
//! このサンプルはリクエストの URI を含む固定のテキストを返すだけの最小構成。
//! Keep-Alive、リクエストボディのストリーミング、圧縮などの実装は
//! `shiguredo_tokio_http11::server` を参照。

use shiguredo_http11::{Request, Response, StatusCode};
use shiguredo_tokio_http11::server::date::format_http_date;
use shiguredo_tokio_http11::server::tls::load_tls_acceptor;
use shiguredo_tokio_http11::server::{Handler, ServerConfig, serve_http, serve_https};
use tokio::net::TcpListener;
use tracing::info;

struct ServerOptions {
    port: u16,
    tls: bool,
    debug: bool,
    cert_path: Option<String>,
    key_path: Option<String>,
}

/// リクエスト URI を本文に含めるだけの最小ハンドラー
struct AppHandler;

impl Handler for AppHandler {
    async fn handle(&self, request: Request) -> Result<Response, shiguredo_tokio_http11::Error> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let body = format!("Hello, {}!\n", request.uri());
        let response = Response::with_status(StatusCode::OK)
            .header("Date", format_http_date(now))?
            .header("Content-Length", body.len().to_string())?
            .header("Content-Type", "text/plain; charset=utf-8")?
            .header(
                "Server",
                concat!("shiguredo_http11/", env!("CARGO_PKG_VERSION")),
            )?
            .body(body)
            .omit_body(request.method() == "HEAD");
        Ok(response)
    }
}

#[tokio::main]
async fn main() -> Result<(), shiguredo_tokio_http11::Error> {
    let options = parse_args()?;

    // tracing は stderr に出力する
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
    let addr = listener.local_addr()?;
    let config = ServerConfig::default();

    if options.tls {
        let cert_path = options
            .cert_path
            .as_deref()
            .ok_or("--cert is required for TLS")?;
        let key_path = options
            .key_path
            .as_deref()
            .ok_or("--key is required for TLS")?;
        let acceptor = load_tls_acceptor(cert_path, key_path)?;

        info!(addr = %addr, "HTTPS server listening");
        serve_https(listener, acceptor, AppHandler, shutdown_signal(), config).await?;
    } else {
        info!(addr = %addr, "HTTP server listening");
        serve_http(listener, AppHandler, shutdown_signal(), config).await?;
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
