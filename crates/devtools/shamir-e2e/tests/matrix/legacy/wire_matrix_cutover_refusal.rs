use super::fixture::captured_named_ping_body;
use crate::common::boot;
use crate::numeric::native_wire::RawNative;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wire_matrix_cutover_named_request_is_refused_before_mutation() {
    if std::env::var("SHAMIR_CUTOVER").as_deref() != Ok("1") {
        eprintln!("wire_matrix_cutover_named_request_is_refused_before_mutation: set SHAMIR_CUTOVER=1 to enable with lane C1");
        return;
    }

    let matrix = boot().await;
    assert!(
        shamir_query_types::wire::preflight::decode_db_request(captured_named_ping_body()).is_ok(),
        "captured named request is valid"
    );
    let addr = matrix.plain;
    let response = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(addr).expect("raw client SCRAM handshake");
        let response = raw
            .request(1, captured_named_ping_body())
            .expect("captured named Ping response");
        raw.close();
        response.res
    })
    .await
    .expect("raw refusal task");
    let decoded = shamir_query_types::wire::codec::wire_decode::<
        shamir_query_types::wire::DbResponse,
    >(&response)
    .expect("typed refusal response decodes");
    assert!(
        matches!(decoded, shamir_query_types::wire::DbResponse::Error { .. }),
        "strict candidate refuses named DB request before dispatch, got {decoded:?}"
    );
    matrix.shutdown().await;
}
