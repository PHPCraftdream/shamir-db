use shamir_connect::common::envelope::ResponseEnvelope;

use crate::common::{boot, NAMED_PING};
use crate::numeric::native_wire::RawNative;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wire_matrix_cutover_named_request_is_refused_before_mutation() {
    let matrix = boot().await;
    assert!(
        shamir_query_types::wire::preflight::decode_db_request(NAMED_PING).is_ok(),
        "captured named request is valid"
    );
    let addr = matrix.plain;
    let envelope_bytes = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(addr).expect("raw client SCRAM handshake");
        let response = raw.request(1, NAMED_PING).expect("named Ping refusal");
        raw.close();
        response.res_envelope_bytes
    })
    .await
    .expect("raw refusal task");
    let envelope =
        ResponseEnvelope::from_msgpack(&envelope_bytes).expect("numeric response envelope");
    assert_eq!(envelope.request_id, Some(1));
    let decoded = shamir_query_types::wire::codec::wire_decode::<
        shamir_query_types::wire::DbResponse,
    >(&envelope.res)
    .expect("numeric refusal body decodes");
    assert!(matches!(
        decoded,
        shamir_query_types::wire::DbResponse::Error { ref code, ref message }
            if code == "invalid_request" && message == "numeric request required"
    ));
    matrix.shutdown().await;
}
