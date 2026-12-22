//! A named encoder called during a wire encode inherits the active wire-mode flag, a hazard.

use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

struct Probe;
impl Serialize for Probe {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(is_wire_mode())
    }
}
impl<'de> Deserialize<'de> for Probe {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        assert!(is_wire_mode());
        bool::deserialize(deserializer).map(|_| Probe)
    }
}

#[test]
fn mode_is_default_off_and_restores_after_nested_calls_and_named_encoding() {
    assert!(!is_wire_mode());
    let before_named = rmp_serde::to_vec_named(&Probe).unwrap();
    assert!(!rmp_serde::from_slice::<bool>(&before_named).unwrap());
    assert!(!is_wire_mode());

    struct Nested;
    impl Serialize for Nested {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            assert!(is_wire_mode());
            let named = rmp_serde::to_vec_named(&Probe).map_err(serde::ser::Error::custom)?;
            assert!(rmp_serde::from_slice::<bool>(&named).map_err(serde::ser::Error::custom)?);
            crate::wire::codec::wire_encode(&Probe).map_err(serde::ser::Error::custom)?;
            assert!(is_wire_mode());
            assert!(!std::thread::spawn(is_wire_mode).join().unwrap());
            serializer.serialize_u8(1)
        }
    }
    assert_eq!(wire_encode(&Nested).unwrap(), [1]);
    assert!(!is_wire_mode());
    let after_named = rmp_serde::to_vec_named(&Probe).unwrap();
    assert!(!rmp_serde::from_slice::<bool>(&after_named).unwrap());
    assert!(!is_wire_mode());

    struct PanicProbe;
    impl Serialize for PanicProbe {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            panic!("panic while wire mode is active")
        }
    }
    let unwind = std::panic::catch_unwind(|| {
        let _ = wire_encode(&PanicProbe);
    });
    assert!(unwind.is_err());
    assert!(!is_wire_mode());

    struct PanicDecode;
    impl<'de> Deserialize<'de> for PanicDecode {
        fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
            panic!("panic while wire decode mode is active")
        }
    }
    let unwind = std::panic::catch_unwind(|| {
        let _ = wire_decode::<PanicDecode>(&[0xc0]);
    });
    assert!(unwind.is_err());
    assert!(!is_wire_mode());

    let other_thread = std::thread::spawn(is_wire_mode).join().unwrap();
    assert!(!other_thread);
}

#[test]
fn decode_entry_installs_and_restores_wire_mode() {
    let _: Probe = wire_decode(&[0xc3]).unwrap();
    assert!(!is_wire_mode());
}

#[test]
fn mode_cell_is_thread_local() {
    assert!(!is_wire_mode());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _ = wire_encode(&true).unwrap();
            assert!(!is_wire_mode());
        });
    });
    assert!(!is_wire_mode());
}

// Depth-budget mirror evidence (rmp-serde 1.3.1 registry source
// `rmp-serde-1.3.1/src/decode.rs`):
// - `depth_count!` (decode.rs:51-61) decrements the 1024-slot budget and
//   restores it at container end; `deserialize_any` charges arrays
//   (decode.rs:558-574), maps (decode.rs:575-596), and ext values
//   (decode.rs:607-617).
// - `deserialize_enum` (decode.rs:665-683) reads the one-entry wrapper
//   map's length with `marker_to_len` and calls `visit_enum` WITHOUT
//   `depth_count!`, so a map-shaped enum decoded through serde's enum path
//   does not consume the mirror's map level.
// - The numeric wire's map-shaped enums bypass that path: `external_enum!`
//   (wire/codec/external_enum.rs:127) and the `WireCodec` enum derive
//   (shamir-wire-derive/src/lib.rs:290) both call `deserialize_any`, whose
//   map branch IS counted, so `scan_budget` agrees with rmp-serde for them.
//   A plain serde-derived enum with payload variants (e.g. `At` in
//   `read/clause/temporal.rs`) takes `deserialize_enum`; `scan_budget`
//   conservatively over-counts its wrapper map by one level (the 256-level
//   raw request preflight masks this on network paths).
#[test]
fn many_sibling_containers_do_not_exhaust_the_nesting_budget() {
    // rmp-serde's depth budget is a NESTING limit (restored when a container
    // ends): thousands of sibling containers are legal wire bytes.
    let value: Vec<Vec<u64>> = (0..3000u64).map(|index| vec![index, index + 1]).collect();
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(wire_decode::<Vec<Vec<u64>>>(&bytes).unwrap(), value);
}
