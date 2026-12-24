//! A stream ends with its first short batch, without one more trip to fjall.

use crate::storage_fjall::FjallRepo;
use crate::types::{RecordKey, Repo, Store};
use bytes::Bytes;
use futures::StreamExt;

fn key(name: &str) -> RecordKey {
    RecordKey::from(Bytes::from(name.to_owned()))
}

/// A key written after the short batch would show up if the stream asked again.
#[tokio::test]
async fn a_short_batch_ends_every_stream() {
    let dir = tempfile::tempdir().unwrap();
    let repo = FjallRepo::new(dir.path()).unwrap();
    let store = repo.store_get("short-batch").await.unwrap();
    for name in ["k1", "k2", "k3"] {
        store
            .set(key(name), Bytes::from_static(b"v"))
            .await
            .unwrap();
    }

    let mut streams = [
        store.iter_stream(10),
        store.scan_prefix_stream(Bytes::from_static(b"k"), 10),
        store.iter_range_stream(None, None, 10),
        store.iter_range_stream_reverse(Some(Bytes::from_static(b"k")), None, 10),
    ];
    for stream in &mut streams {
        assert_eq!(stream.next().await.unwrap().unwrap().len(), 3);
    }
    // After every first batch: above the forward cursors, below the reverse one.
    for name in ["k4", "k0"] {
        store
            .set(key(name), Bytes::from_static(b"v"))
            .await
            .unwrap();
    }
    for stream in &mut streams {
        assert!(stream.next().await.is_none());
    }
}
