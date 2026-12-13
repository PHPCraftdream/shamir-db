/// Pinned numeric reply-record identifiers. IDs 0–2 and 4–8 are currently
/// supported; ID 3 is reserved for the legacy seed status shape and is
/// refused on every path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ReplyTypeId {
    /// Export-start receipt.
    ExportStartReceipt = 0,
    /// Export-status receipt.
    ExportStatusReceipt = 1,
    /// Export-cancel receipt.
    ExportCancelReceipt = 2,
    /// Reserved for the not-live seed repository status shape.
    SeedRepositoryStatusReserved = 3,
    /// Changes-since response.
    ChangesSinceResponseDeferred = 4,
    /// Schema-migration apply result.
    SchemaMigrationApplyResultDeferred = 5,
    /// Schema-migration plan result.
    SchemaMigrationPlanResultDeferred = 6,
    /// Schema-migration status result.
    SchemaMigrationStatusResultDeferred = 7,
    /// Real replication status (the live `{subscriptions: [row...]}`
    /// envelope; the reserved ID 3 stays forbidden).
    SeedRepositoryStatusLive = 8,
}

impl ReplyTypeId {
    /// Return the pinned unsigned wire id.
    pub(crate) const fn id(self) -> u8 {
        self as u8
    }
}
