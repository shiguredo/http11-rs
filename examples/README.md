# examples

`shiguredo_tokio_http11` を利用する CLI サンプルです。引数解析には noargs、TLS には rustls を使用しています。

```bash
# client
cargo run -p examples --bin client -- https://example.com/

# server (HTTP)
cargo run -p examples --bin server -- --port 8080

# server (HTTPS)
cargo run -p examples --bin server -- --port 8443 --tls --cert cert.pem --key key.pem

# proxy
cargo run -p examples --bin proxy -- --port 8888 --upstream https://example.com
```

オプションは各バイナリの `--help` を参照してください。
