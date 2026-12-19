# RFC 9931 と CONNECT の新要件を README / SKILL に反映する

- Created: 2026-12-19
- Completed: {YYYY-MM-DD}
- Branch: feature/update-rfc9931-docs
- Polished: {YYYY-MM-DD}

## 目的

RFC 9112 は 2026 年 3 月発行の RFC 9931 によって更新され、HTTP/1.1 の CONNECT に新しい MUST が追加されている。
リポジトリには `refs/rfc9931.txt` がありコードも参照しているが、README の「規格書」と `skills/shiguredo-http11/SKILL.md` に RFC 9931 の記載がない。
また、ライブラリのドキュメントは CONNECT 拒否時に `reset()` で通常モードに戻る選択肢を書いているが、proxy server は拒否時に接続を閉じる MUST がある。
利用者向けドキュメントを最新仕様に合わせる。

## 根拠

- RFC 9112 の Datatracker ページは "Updated by RFC 9931" と表示している。
  - <https://datatracker.ietf.org/doc/rfc9112/>
- RFC 9931 Section 8
  - "Proxy clients that send CONNECT requests on behalf of untrusted TCP clients MUST do one or both of the following: 1. Wait for a 2xx (Successful) response before forwarding any TCP payload data. 2. Send a "Connection: close" request header."
  - "As a mitigation, proxy servers MUST close the underlying connection when rejecting a CONNECT request without processing any further requests on that connection. This requirement applies whether or not the request includes a "close" connection option."
  - "As a performance optimization, proxy servers MAY disable this mitigation if the client is known to wait for a 2xx (Successful) response before forwarding untrusted TCP payload data"
- RFC 9931 Section 6.3 は HTTP/1.x で UDP パケットを楽観的に送信することを MUST NOT とするよう RFC 9298 を更新している。
- `refs/rfc9931.txt` はリポジトリに存在し、`src/upgrade.rs`、`src/decoder/phase.rs`、`src/decoder/request.rs`、`src/decoder/response.rs` が RFC 9931 を参照している。
- `src/decoder/request.rs` の `RequestDecoder::is_tunnel` のドキュメントは、CONNECT 失敗時に「接続をクローズするか、`reset()` でデコーダーをリセットして通常モードに戻す」としている。proxy server が CONNECT を拒否する場合、RFC 9931 Section 8 の MUST は接続を閉じることであり、reset して後続リクエストを処理してはならない。

## 現状

- `README.md` の「規格書」一覧は RFC 9112 を掲載しているが、RFC 9931 と「RFC 9931 により更新」の注記がない。
- `skills/shiguredo-http11/SKILL.md` の RFC 準拠表も RFC 9931 を掲載していない。CONNECT の節は RFC 9110 Section 9.3.6 だけを参照している。
- README と SKILL には、proxy client が CONNECT で 2xx を待つか `Connection: close` を送る MUST、proxy server が拒否時に接続を閉じる MUST が書かれていない。
- RFC 6265bis のドラフトは `refs/` にあるが README / SKILL は RFC 6265 のみを記載している。

## 設計方針

- README の「規格書」に RFC 9931 を追加し、RFC 9112 に "RFC 9931 により更新" の注記を追加する。
- SKILL.md の RFC 準拠表と CONNECT の説明に RFC 9931 を追加し、proxy client と proxy server の MUST を明記する。
- `RequestDecoder::is_tunnel` のドキュメントを、proxy server が CONNECT を拒否する場合は接続を閉じる (RFC 9931 Section 8) という方針に修正する。`reset()` は非 proxy の origin server など、RFC 9931 の proxy server 要件が適用されない文脈でのみ使うことを明記する。
- README の「既知の制限事項」に、CONNECT クライアント側の wait-for-2xx 要件をライブラリが強制しないこと、利用者が `ResponseDecoder` の 2xx を確認してからデータを転送する必要があることを記載する。
- RFC 6265bis などの参照の不整合は、この issue の範囲で直すか別 issue にするかを決める。少なくとも RFC 9931 の追記と CONNECT 要件の記載を優先する。

## 完了条件

- README の「規格書」に RFC 9931 と RFC 9112 の更新関係が記載されている
- SKILL.md に RFC 9931 Section 8 の CONNECT 要件が記載されている
- `RequestDecoder::is_tunnel` のドキュメントが RFC 9931 の proxy server MUST と矛盾しない
- ライブラリが CONNECT クライアント側の 2xx 待ち要件を強制しないことが利用者向けに説明されている
- RFC 6265bis の扱いが未解決なら、別途対応することを明記している
- ドキュメントの変更が markdownlint の規約に従っている
- `CHANGES.md` の `## develop` に `[UPDATE]` を追記する
