//! Strict schema for the optional `security.rest_listener` block: absent
//! and disabled sections keep parsing, an enabled section needs a valid
//! socket `addr` and a canonical lowercase `authority`, and unknown keys
//! are refused naming the key.

use crate::config::{Config, ConfigError};

fn base_config() -> String {
    concat!(
        "data_dir: /var/lib/shamir-db\n",
        "kdf_defaults: {\n",
        "    memory_kb: 131072\n",
        "    time: 4\n",
        "    parallelism: 1\n",
        "    argon2_version: 19\n",
        "}\n",
        "listeners: [\n",
        "    {\n",
        "        kind: tcp\n",
        "        addr: 127.0.0.1:7340\n",
        "        profile: tls_exporter\n",
        "    }\n",
        "]\n",
        "tls: {\n",
        "    cert_path: cert.pem\n",
        "    key_path: key.pem\n",
        "}\n",
    )
    .to_string()
}

fn rest_config(security_block: &str) -> String {
    format!(
        "{}\nsecurity: {{\n    rest_listener: {{\n{}    }}\n}}\n",
        base_config(),
        security_block
    )
}

#[test]
fn absent_rest_listener_parses_and_is_none() {
    let cfg: Config =
        ktav::from_str(&base_config()).expect("config without rest_listener must parse");
    cfg.validate().expect("must validate");
    assert!(cfg.security.rest_listener.is_none());
}

#[test]
fn disabled_rest_listener_parses_and_is_some_disabled() {
    let source = rest_config("        enabled: false\n");
    let cfg: Config = ktav::from_str(&source).expect("disabled rest_listener must parse");
    cfg.validate().expect("disabled section must validate");
    let rest = cfg
        .security
        .rest_listener
        .expect("rest_listener block must be Some");
    assert!(!rest.enabled);
}

#[test]
fn enabled_rest_listener_parses_and_derives_audience() {
    let source = rest_config(
        "        enabled: true\n        addr: 127.0.0.1:0\n        authority: localhost:8443\n",
    );
    let cfg: Config = ktav::from_str(&source).expect("enabled rest_listener must parse");
    cfg.validate().expect("enabled section must validate");
    let rest = cfg
        .security
        .rest_listener
        .expect("rest_listener block must be Some");
    assert!(rest.enabled);
    assert_eq!(rest.addr, "127.0.0.1:0");
    let server = shamir_transport_http::RestServerConfig::new(rest.authority.clone())
        .expect("canonical authority must build a RestServerConfig");
    assert_eq!(server.audience(), "rest:localhost:8443");
}

#[test]
fn enabled_rest_listener_requires_non_empty_addr() {
    let source = rest_config("        enabled: true\n        authority: localhost:8443\n");
    let cfg: Config =
        ktav::from_str(&source).expect("enabled rest_listener without addr must parse");
    let err = cfg
        .validate()
        .expect_err("missing addr must fail validation");
    match err {
        ConfigError::Validation(msg) => {
            assert!(msg.contains("rest_listener"), "message: {msg}");
            assert!(msg.contains("addr"), "message: {msg}");
        }
        other => panic!("expected Validation error, got {other:?}"),
    }
}

#[test]
fn enabled_rest_listener_rejects_unparseable_addr() {
    let source = rest_config(
        "        enabled: true\n        addr: not-an-addr\n        authority: localhost:8443\n",
    );
    let cfg: Config = ktav::from_str(&source).expect("rest_listener with bad addr must parse");
    let err = cfg.validate().expect_err("bad addr must fail validation");
    match err {
        ConfigError::Validation(msg) => {
            assert!(msg.contains("rest_listener.addr"), "message: {msg}");
        }
        other => panic!("expected Validation error, got {other:?}"),
    }
}

#[test]
fn enabled_rest_listener_rejects_non_canonical_authority() {
    let source = rest_config(
        "        enabled: true\n        addr: 127.0.0.1:0\n        authority: Localhost:8443\n",
    );
    let cfg: Config = ktav::from_str(&source).expect("rest_listener with bad authority must parse");
    let err = cfg.validate().expect_err("uppercase authority must fail");
    match err {
        ConfigError::Validation(msg) => {
            assert!(msg.contains("rest_listener.authority"), "message: {msg}");
        }
        other => panic!("expected Validation error, got {other:?}"),
    }
}

#[test]
fn unknown_key_inside_rest_listener_is_refused_naming_the_key() {
    let source = rest_config(
        "        enabled: true\n        addr: 127.0.0.1:0\n        authority: localhost:8443\n        tls: false\n",
    );
    let err = ktav::from_str::<Config>(&source)
        .expect_err("unknown key inside rest_listener must be refused");
    let rendered = err.to_string();
    assert!(rendered.contains("tls"), "error: {rendered}");
}
