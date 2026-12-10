//! Pre-decode body classification for the wire protocol.

pub mod numeric_caps;
pub mod raw_cursor;
pub mod reply;
pub use reply::encode as reply_encode;
pub mod request_decode;
pub mod root_sniff;

pub use reply::encode::{
    encode_reply, parse_body_codec_header, BodyCodecHeaderError, ReplyEncodeError,
    BODY_CODEC_HEADER,
};
pub use reply::{decode_db_response, ReplyDecodeError};
pub use request_decode::{decode_db_request, DecodedRequest, RequestDecodeError};
pub use root_sniff::{sniff_root, BodyCodec, RootSniffError};

#[cfg(test)]
mod tests;
