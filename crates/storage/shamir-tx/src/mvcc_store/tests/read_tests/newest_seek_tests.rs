//! Finding the newest version of a key does not walk the older ones.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::types::Store;

use crate::mvcc_store::tests::gc::helpers::make_gate;
use crate::mvcc_store::tests::gc::test_stores::counting_store::CountingStore;
use crate::mvcc_store::MvccStore;
use crate::version_codec::encode_version_key;

#[tokio::test]
async fn newest_version_is_found_in_a_fixed_number_of_entries() {
    for versions in [100u64, 10_000] {
        let history = Arc::new(CountingStore::new());
        for version in 1..=versions {
            let value = Bytes::from(version.to_string());
            history
                .set(encode_version_key(b"k", version).into(), value)
                .await
                .unwrap();
        }
        let mvcc = MvccStore::new(history.clone(), make_gate());

        history.range_entries.store(0, Ordering::Relaxed);
        let newest = mvcc.scan_history_newest(b"k", u64::MAX).await.unwrap();
        assert_eq!(newest.map(|(version, _)| version), Some(versions));
        assert!(history.range_entries.load(Ordering::Relaxed) <= 4);

        history.range_entries.store(0, Ordering::Relaxed);
        let published = mvcc.seek_latest_published(b"k", versions - 1).await;
        assert_eq!(published.unwrap(), Some(versions - 1));
        assert!(history.range_entries.load(Ordering::Relaxed) <= 4);

        assert_eq!(mvcc.seek_latest_published(b"k", 0).await.unwrap(), None);
    }
}
