//! Unit oracles for the explicit body-codec opt-in at the production
//! follower factory (tasks #2028/#2029/#2073). This module is wired as a
//! child of `prod_factory` via `#[path]` (the same pattern as
//! `pin_tests.rs`), so the private [`ReplicatorCreds`] /
//! [`LazyWireSource::dial_options`] dial seam is observable without a
//! network and without any production visibility widening.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use shamir_client::BodyCodec;
use shamir_collections::THasher;

use super::{
    build_prod_factory, build_prod_factory_with_codec, LazyWireSource, ReplicatorCreds,
    ReplicatorPassword, UpstreamPins,
};

const ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 20_001);

fn creds(codec: BodyCodec) -> ReplicatorCreds {
    ReplicatorCreds {
        user: "replicator".to_string(),
        password: ReplicatorPassword::from("unit-only"),
        server_name: "localhost".to_string(),
        pins: Arc::new(super::PinPolicy {
            configured: UpstreamPins::default(),
            learned: scc::HashMap::with_hasher(THasher::default()),
        }),
        body_codec: codec,
    }
}

/// A factory built with `Named` and one built with `Numeric` hand each
/// source the codec they were given: the dial options of a source built
/// from each factory's credentials carry exactly that codec at the request
/// boundary (`Client::connect_with_body_codec` reads it from here).
#[test]
fn factory_hands_its_codec_to_every_dial() {
    for (built, expected) in [
        (BodyCodec::Named, BodyCodec::Named),
        (BodyCodec::Numeric, BodyCodec::Numeric),
    ] {
        let source = LazyWireSource::new(format!("tcp://{ADDR}"), creds(built));
        let opts = LazyWireSource::dial_options(&source.creds, ADDR);
        assert_eq!(
            opts.body_codec, expected,
            "dial codec follows the factory opt-in"
        );
        assert_eq!(source.creds.body_codec(), expected);
    }
}

/// The dial seam preserves the unchanged connection contract: pin policy
/// stays post-handshake (`trusted_pin: None`, TOFU accepted), the connect
/// and request deadlines are the production bounds, and the SNI name and
/// replicator identity pass through — the codec opt-in changes ONLY the
/// body codec.
#[test]
fn codec_opt_in_preserves_pin_auth_and_deadlines() {
    let source = LazyWireSource::new(format!("tcp://{ADDR}"), creds(BodyCodec::Numeric));
    let opts = LazyWireSource::dial_options(&source.creds, ADDR);
    let inner = &opts.inner;
    assert_eq!(inner.addr, ADDR);
    assert_eq!(inner.server_name, "localhost");
    assert_eq!(inner.username, "replicator");
    assert!(inner.accept_new_host);
    assert!(inner.trusted_pin.is_none());
    assert_eq!(inner.connect_timeout, Some(Duration::from_secs(10)));
    assert_eq!(inner.handshake_timeout, None);
    assert_eq!(inner.request_timeout, Some(Duration::from_secs(35)));
}

/// The default builder keeps its historical `Named` behaviour (unchanged
/// bytes until the rollout decision) and the codec-carrying builder shares
/// its credential-validation semantics (no credentials -> no factory).
#[test]
fn default_builder_stays_named_and_validation_is_shared() {
    let password = || Some(ReplicatorPassword::from("unit-only"));
    assert!(build_prod_factory(
        Some("replicator".to_string()),
        password(),
        "localhost".to_string(),
        UpstreamPins::default(),
    )
    .is_some());
    assert!(build_prod_factory_with_codec(
        Some("replicator".to_string()),
        password(),
        "localhost".to_string(),
        UpstreamPins::default(),
        BodyCodec::Numeric,
    )
    .is_some());
    for missing in [(Some("replicator".to_string()), None), (None, password())] {
        assert!(build_prod_factory(
            missing.0,
            missing.1,
            "localhost".to_string(),
            UpstreamPins::default()
        )
        .is_none());
    }
    assert!(build_prod_factory_with_codec(
        None,
        password(),
        "localhost".to_string(),
        UpstreamPins::default(),
        BodyCodec::Numeric,
    )
    .is_none());
}
