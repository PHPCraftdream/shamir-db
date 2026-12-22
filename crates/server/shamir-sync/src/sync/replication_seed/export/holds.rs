use std::path::Path;

use shamir_db::engine::repo::SeedHold;

use crate::replication_seed::error::invalid;
use crate::replication_seed::maintenance_open::MaintenanceOpen;
use crate::replication_seed::SeedError;

/// The journal holds of a stopped source repository, after cancelling
/// `release` (a hold id as listed) when one is given.
pub async fn seed_holds(
    data_dir: &Path,
    db: &str,
    repo: &str,
    release: Option<&str>,
) -> Result<Vec<SeedHold>, SeedError> {
    let source = MaintenanceOpen::open(data_dir).await?;
    let repo = source
        .db
        .get_db(db)
        .and_then(|database| database.get_repo(repo))
        .ok_or_else(|| invalid("unknown repository"))?;
    let info = repo.tx_info_store().await?;
    if let Some(id) = release {
        if !SeedHold::release(&info, id).await? {
            return Err(invalid("no journal hold with this id"));
        }
    }
    Ok(SeedHold::list(&info).await?)
}
