//! HTTP/HTTPS クライアントの例
//!
//! 使い方:
//!   cargo run -p examples --bin client -- https://example.com/
//!   cargo run -p examples --bin client -- http://httpbin.org/get
//!
//! 圧縮対応:
//!   Accept-Encoding ヘッダーで gzip, deflate, zstd を要求し、
//!   Content-Encoding ヘッダーに基づいてレスポンスボディを **ストリーミング展開** する。
//!   展開器の本体は `shiguredo_tokio_http11::client::decompressor` (Decompressor トレイト実装) で、
//!   `shiguredo_tokio_http11::client` が peek_body() / consume_body() と組み合わせて駆動する。
//!
//! ストリーミング API:
//!   このサンプルは decode() 一括 API ではなく、
//!   decode_headers() + peek_body() / consume_body() / progress() を
//!   使用する client API を利用している。

use shiguredo_http11::{HttpHead, Request, Response};
use shiguredo_tokio_http11::client::decompressor::supported_encodings;
use shiguredo_tokio_http11::client::{http_request, https_request};
use shiguredo_tokio_http11::parse_url;
use tracing::info;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    tracing_subscriber::fmt::init();

    let mut args = noargs::raw_args();
    args.metadata_mut().app_name = "client";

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

    // 位置引数: URL
    let url: String = noargs::arg("<URL>")
        .doc("URL to fetch (e.g., https://example.com/)")
        .example("https://example.com/")
        .take(&mut args)
        .then(|a| Ok::<_, &str>(a.value().to_string()))
        .map_err(|e| format!("{:?}", e))?;

    // 未知の引数があればエラー、ヘルプが返されたら表示
    if let Some(help) = args.finish().map_err(|e| format!("{:?}", e))? {
        print!("{}", help);
        return Ok(());
    }

    let parsed_url = parse_url(&url)?;
    let scheme = parsed_url.scheme();
    let host = parsed_url.connect_host();
    let port = parsed_url.port();

    info!(host, port, "Connecting");

    let mut request = Request::new("GET", parsed_url.path())?
        .header("Host", parsed_url.host_header())?
        .header("User-Agent", "shiguredo_http11/0.1.0")?
        .header("Accept", "*/*")?
        .header("Connection", "close")?;

    // 有効な圧縮形式があれば Accept-Encoding を追加
    let encodings = supported_encodings();
    if !encodings.is_empty() {
        request = request.header("Accept-Encoding", encodings)?;
    }

    let request_method = request.method().to_string();
    let request_bytes = request.encode()?;

    if scheme == "https" {
        let response = https_request(host, port, &request_method, &request_bytes).await?;
        print_response(&response);
    } else {
        let response = http_request(host, port, &request_method, &request_bytes).await?;
        print_response(&response);
    }

    Ok(())
}

fn print_response(response: &Response) {
    info!(
        version = HttpHead::version(response),
        status_code = response.status_code(),
        reason_phrase = response.reason_phrase(),
        "Response received"
    );

    for (name, value) in HttpHead::headers(response) {
        info!(name = name.as_str(), value, "Header");
    }

    // ボディは transport.rs で既にストリーミング展開済み
    let body: &[u8] = response.body_bytes().unwrap_or(&[]);

    if let Ok(text) = std::str::from_utf8(body) {
        if text.len() > 1000 {
            info!(total_bytes = body.len(), "Body truncated");
            // UTF-8 文字境界を越えない位置まで切り詰める
            println!("{}...", &text[..text.floor_char_boundary(1000)]);
        } else {
            println!("{}", text);
        }
    } else {
        info!(bytes = body.len(), "Binary body");
    }
}
