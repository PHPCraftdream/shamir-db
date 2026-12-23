use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use shamir_collections::THasher;

use super::{
    build_prod_factory, LazyWireSource, ReplicatorCreds, ReplicatorPassword, UpstreamPins,
};

const ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 20_001);

fn creds() -> ReplicatorCreds {
    ReplicatorCreds {
        user: "replicator".to_string(),
        password: ReplicatorPassword::from("unit-only"),
        server_name: "localhost".to_string(),
        pins: Arc::new(super::PinPolicy {
            configured: UpstreamPins::default(),
            learned: scc::HashMap::with_hasher(THasher::default()),
        }),
    }
}

#[test]
fn factory_dial_options_preserve_auth_pin_and_deadline_settings() {
    let source = LazyWireSource::new(format!("tcp://{ADDR}"), creds());
    let opts = LazyWireSource::dial_options(&source.creds, ADDR, None);
    assert_eq!(opts.addr, ADDR);
    assert_eq!(opts.server_name, "localhost");
    assert_eq!(opts.username, "replicator");
    assert!(opts.accept_new_host);
    assert!(opts.trusted_pin.is_none());
    assert_eq!(opts.connect_timeout, Some(Duration::from_secs(10)));
    assert_eq!(opts.handshake_timeout, None);
    assert_eq!(opts.request_timeout, Some(Duration::from_secs(35)));
}

#[test]
fn factory_dial_options_pin_a_known_key() {
    let opts = LazyWireSource::dial_options(&creds(), ADDR, Some([7; 32]));
    assert_eq!(opts.trusted_pin, Some([7; 32]));
    assert!(!opts.accept_new_host);
}

#[test]
fn factory_requires_both_credentials() {
    let password = || Some(ReplicatorPassword::from("unit-only"));
    assert!(build_prod_factory(
        Some("replicator".to_string()),
        password(),
        "localhost".to_string(),
        UpstreamPins::default(),
    )
    .is_some());
    assert!(build_prod_factory(
        Some("replicator".to_string()),
        None,
        "localhost".to_string(),
        UpstreamPins::default(),
    )
    .is_none());
    assert!(build_prod_factory(
        None,
        password(),
        "localhost".to_string(),
        UpstreamPins::default(),
    )
    .is_none());
}
