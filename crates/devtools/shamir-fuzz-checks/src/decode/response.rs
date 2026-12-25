use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::preflight::raw_cursor::walk_raw_body;
use shamir_query_types::wire::preflight::{check_numeric_root, decode_db_response, encode_reply};
use shamir_query_types::wire::DbResponse;

/// `decode_db_response`: no panic, a stable round trip, and a preflight that
/// accepts whatever the full decoder reads.
pub fn check(data: &[u8]) -> bool {
    let decoded = decode_db_response(data);
    if let Ok(response) = &decoded {
        let first = encode_reply(response).expect("a decoded reply encodes");
        let again = decode_db_response(&first).expect("an encoded reply decodes");
        let second = encode_reply(&again).expect("a decoded reply encodes");
        assert_eq!(first, second, "reply bytes change on a second round trip");
        assert_eq!(format!("{response:?}"), format!("{again:?}"));
    }
    if check_numeric_root(data).is_ok() && walk_raw_body(data).is_ok() {
        assert_eq!(
            wire_decode::<DbResponse>(data).is_ok(),
            decoded.is_ok(),
            "preflight and full decoder disagree"
        );
    }
    decoded.is_ok()
}
