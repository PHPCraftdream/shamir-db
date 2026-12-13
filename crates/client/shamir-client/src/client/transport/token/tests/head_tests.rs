use super::fake_server::{FakeServer, Scripted};
use shamir_query_types::wire::preflight::BodyCodec;

const FORBIDDEN: [&str; 7] = [
    "cookie",
    "origin",
    "expect",
    "connection",
    "transfer-encoding",
    "accept-encoding",
    "user-agent",
];

#[tokio::test]
async fn post_request_head_is_exact() {
    let server = FakeServer::start(vec![Scripted::pong()]).await;
    let transport = server.transport(None, None).await;

    let reply = transport
        .post_request(vec![1, 2, 3], BodyCodec::Named)
        .await
        .unwrap();

    assert_eq!(reply.status, 200);
    let heads = server.heads();
    assert_eq!(heads.len(), 1);
    let head = &heads[0];
    assert_eq!(head.request_line, "POST /shamir/v1/request HTTP/1.1");
    assert_eq!(head.values("authorization"), vec!["Bearer shk1.test"]);
    assert_eq!(head.values("content-type"), vec!["application/msgpack"]);
    assert_eq!(head.values("accept"), vec!["application/msgpack"]);
    assert_eq!(head.values("content-length"), vec!["3"]);
    assert_eq!(
        head.values("host"),
        vec![format!("127.0.0.1:{}", server.addr.port())]
    );
    for name in FORBIDDEN {
        assert!(head.values(name).is_empty(), "unexpected header {name}");
    }
    assert_eq!(
        head.names(),
        vec![
            "accept",
            "authorization",
            "content-length",
            "content-type",
            "host",
        ]
    );
}

#[tokio::test]
async fn ping_head_is_exact() {
    let server = FakeServer::start(vec![Scripted::pong()]).await;
    let transport = server.transport(None, None).await;

    let reply = transport.get_ping().await.unwrap();

    assert_eq!(reply.status, 200);
    let heads = server.heads();
    assert_eq!(heads.len(), 1);
    let head = &heads[0];
    assert_eq!(head.request_line, "GET /shamir/v1/ping HTTP/1.1");
    assert_eq!(head.values("authorization"), vec!["Bearer shk1.test"]);
    assert_eq!(
        head.values("host"),
        vec![format!("127.0.0.1:{}", server.addr.port())]
    );
    for name in FORBIDDEN {
        assert!(head.values(name).is_empty(), "unexpected header {name}");
    }
    assert!(head.values("content-type").is_empty());
    assert!(head
        .values("content-length")
        .iter()
        .all(|value| *value == "0"));
}

/// wire-dict-3: a `Named` request sends NO `x-shamir-body-codec` header
/// (the HTTP request stays byte-identical to the pre-codec client).
#[tokio::test]
async fn post_request_named_sends_no_codec_header() {
    let server = FakeServer::start(vec![Scripted::pong()]).await;
    let transport = server.transport(None, None).await;

    transport
        .post_request(vec![1, 2, 3], BodyCodec::Named)
        .await
        .unwrap();

    let heads = server.heads();
    assert_eq!(heads.len(), 1);
    assert!(heads[0].values("x-shamir-body-codec").is_empty());
}

/// wire-dict-3: a `Numeric` request sends `x-shamir-body-codec: numeric`
/// — the value `parse_body_codec_header` accepts for numeric.
#[tokio::test]
async fn post_request_numeric_sends_codec_header() {
    let server = FakeServer::start(vec![Scripted::pong()]).await;
    let transport = server.transport(None, None).await;

    transport
        .post_request(vec![1, 2, 3], BodyCodec::Numeric)
        .await
        .unwrap();

    let heads = server.heads();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].values("x-shamir-body-codec"), vec!["numeric"]);
}

/// The named GET keeps today's headerless bytes: NO
/// `x-shamir-body-codec` on `GET /shamir/v1/ping` (a stripping proxy
/// changes only the default of such a request, never a complete POST).
#[tokio::test]
async fn ping_get_named_sends_no_codec_header() {
    let server = FakeServer::start(vec![Scripted::pong()]).await;
    let transport = server.transport(None, None).await;

    transport
        .get_ping_with_codec(BodyCodec::Named)
        .await
        .unwrap();

    let heads = server.heads();
    assert_eq!(heads.len(), 1);
    let head = &heads[0];
    assert_eq!(head.request_line, "GET /shamir/v1/ping HTTP/1.1");
    assert!(head.values("x-shamir-body-codec").is_empty());
    assert!(head.values("content-type").is_empty());
    for name in FORBIDDEN {
        assert!(head.values(name).is_empty(), "unexpected header {name}");
    }
}

/// A numeric client's bodyless GET carries the selector: exactly one
/// `x-shamir-body-codec: numeric`, with the header set otherwise
/// unchanged (no content-type/accept on a GET, no forbidden headers).
#[tokio::test]
async fn ping_get_numeric_sends_exactly_one_codec_header() {
    let server = FakeServer::start(vec![Scripted::pong()]).await;
    let transport = server.transport(None, None).await;

    transport
        .get_ping_with_codec(BodyCodec::Numeric)
        .await
        .unwrap();

    let heads = server.heads();
    assert_eq!(heads.len(), 1);
    let head = &heads[0];
    assert_eq!(head.request_line, "GET /shamir/v1/ping HTTP/1.1");
    assert_eq!(head.values("x-shamir-body-codec"), vec!["numeric"]);
    assert!(head.values("content-type").is_empty());
    for name in FORBIDDEN {
        assert!(head.values(name).is_empty(), "unexpected header {name}");
    }
    assert_eq!(
        head.values("x-shamir-body-codec"),
        vec!["numeric"],
        "exactly one selector value, the ONLY header a numeric GET adds"
    );
}
