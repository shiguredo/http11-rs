//! HTTP/1.1 リバースプロキシの例（接続プール対応）
//!
//! 使い方:
//!   cargo run -p http11_reverse_proxy -- --port 8888 --upstream https://example.com
//!   curl http://localhost:8888/

use std::io::Write as _;

use shiguredo_tokio_http11::proxy::{ProxyConfig, serve_proxy};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

#[tokio::main]
async fn main() -> Result<(), shiguredo_tokio_http11::Error> {
    let mut args = noargs::raw_args();
    args.metadata_mut().app_name = "http11_reverse_proxy";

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

    // --debug フラグ
    let debug: bool = noargs::flag("debug")
        .doc("Enable debug logging")
        .take(&mut args)
        .is_present();

    // --port オプション
    let port: u16 = noargs::opt("port")
        .short('p')
        .doc("Port to listen on (default: 8888)")
        .default("8888")
        .take(&mut args)
        .then(|o| o.value().parse())
        .map_err(|e| format!("{:?}", e))?;

    // --upstream オプション
    let upstream_url: String = noargs::opt("upstream")
        .short('u')
        .doc(concat!(
            "Upstream URL with scheme (http or https) and optional port\n",
            "Default: https://example.com\n",
            "Examples: http://internal:8080, https://[::1]:8443"
        ))
        .default("https://example.com")
        .take(&mut args)
        .then(|o| Ok::<_, &str>(o.value().to_string()))
        .map_err(|e| format!("{:?}", e))?;

    // --max-connections オプション
    let max_connections: usize = noargs::opt("max-connections")
        .doc("Maximum number of downstream connections (default: 1024)")
        .default("1024")
        .take(&mut args)
        .then(|o| o.value().parse())
        .map_err(|e| format!("{:?}", e))?;
    if max_connections == 0 || max_connections > Semaphore::MAX_PERMITS {
        return Err(format!(
            "--max-connections must be between 1 and {}",
            Semaphore::MAX_PERMITS
        )
        .into());
    }

    // 未知の引数があればエラー、ヘルプが返されたら表示
    if let Some(help) = args.finish().map_err(|e| format!("{:?}", e))? {
        print!("{}", help);
        std::process::exit(0);
    }

    // tracing の初期化
    // tracing は stderr に出す。stdout はテストハーネスが parse する
    // LISTENING_PORT=<port> 出力専用にしてログとの混在を避ける
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(if debug {
            tracing::Level::DEBUG
        } else {
            tracing::Level::INFO
        })
        .init();

    let bind_addr = format!("0.0.0.0:{}", port);
    let listener = TcpListener::bind(&bind_addr).await?;
    let local_addr = listener.local_addr()?;
    println!("LISTENING_PORT={}", local_addr.port());
    std::io::stdout().flush().expect("stdout flush failed");

    let config = ProxyConfig {
        upstream_url,
        max_connections,
        ..Default::default()
    };
    serve_proxy(listener, config, shutdown_signal()).await?;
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
