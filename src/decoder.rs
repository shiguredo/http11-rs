//! HTTP/1.1 デコーダーモジュール
//!
//! Sans I/O 設計に基づくストリーミングデコーダーを提供する。利用方法はクレート
//! 全体のドキュメント (crate root) を参照。

mod body;
mod buffer;
mod head;
mod phase;
mod request;
mod response;

// 公開 API
pub use body::{BodyKind, BodyProgress};
// クレート内部 API (encoder が TE 解析と存在判定を共有する)
pub(crate) use body::{
    RequestTransferEncoding, TransferEncodingResult, has_transfer_encoding_header,
    parse_transfer_encoding_for_request_sender, parse_transfer_encoding_for_response_sender,
};
pub use head::{HttpHead, RequestHead, ResponseHead};
pub use request::RequestDecoder;
pub use response::ResponseDecoder;
