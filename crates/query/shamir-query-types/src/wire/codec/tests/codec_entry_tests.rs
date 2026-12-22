//! The network-admission flag of the codec entry points: scope, restore and thread locality.

use crate::wire::codec::{
    is_network_admission, local_decode, local_encode, wire_decode, wire_encode,
};
use serde::{Deserialize, Serialize};

struct Probe;
impl Serialize for Probe {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(is_network_admission())
    }
}
struct DecodeProbe(bool);
impl<'de> Deserialize<'de> for DecodeProbe {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        bool::deserialize(deserializer).map(|_| DecodeProbe(is_network_admission()))
    }
}

#[test]
fn admission_follows_the_entry_point_and_restores_after_nesting_and_panics() {
    assert!(!is_network_admission());
    assert_eq!(wire_encode(&Probe).unwrap(), [0xc3]);
    assert_eq!(local_encode(&Probe).unwrap(), [0xc2]);
    assert!(wire_decode::<DecodeProbe>(&[0xc3]).unwrap().0);
    assert!(!local_decode::<DecodeProbe>(&[0xc3]).unwrap().0);
    assert!(!is_network_admission());

    struct Nested;
    impl Serialize for Nested {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            assert!(is_network_admission());
            let local = local_encode(&Probe).map_err(serde::ser::Error::custom)?;
            assert_eq!(local, [0xc2]);
            assert!(is_network_admission());
            assert!(!std::thread::spawn(is_network_admission).join().unwrap());
            serializer.serialize_u8(1)
        }
    }
    assert_eq!(wire_encode(&Nested).unwrap(), [1]);
    assert!(!is_network_admission());

    struct PanicProbe;
    impl Serialize for PanicProbe {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            panic!("panic while admission is active")
        }
    }
    let unwind = std::panic::catch_unwind(|| {
        let _ = wire_encode(&PanicProbe);
    });
    assert!(unwind.is_err());
    assert!(!is_network_admission());

    struct PanicDecode;
    impl<'de> Deserialize<'de> for PanicDecode {
        fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
            panic!("panic while decode admission is active")
        }
    }
    let unwind = std::panic::catch_unwind(|| {
        let _ = wire_decode::<PanicDecode>(&[0xc0]);
    });
    assert!(unwind.is_err());
    assert!(!is_network_admission());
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
//   (wire/codec/external_enum.rs) and the `WireCodec` enum derive
//   (shamir-wire-derive/src/lib.rs) both call `deserialize_any`, whose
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
