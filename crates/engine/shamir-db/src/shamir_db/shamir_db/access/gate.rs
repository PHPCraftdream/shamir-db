use shamir_collections::TFxMap;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::access::{AccessError, Action, Actor, Mode, ResourceMeta, ResourcePath};
use crate::query::batch::{AccessGate, BatchOp};

use super::super::ShamirDb;

#[async_trait::async_trait]
impl AccessGate for ShamirDb {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), AccessError> {
        self.authorize_access(actor, path, action).await
    }
}

impl ShamirDb {
    /// Who may read the field dictionary of a repository: `Read` on the
    /// repository, or `Read` or `Write` on one of its tables. Ids are small
    /// and can be probed, so no part of a dictionary is secret from someone
    /// who works with any of it. The refusal is that of the repository.
    pub async fn authorize_dictionary_read(
        &self,
        actor: &Actor,
        db: &str,
        repo: &str,
    ) -> Result<(), AccessError> {
        self.authorize_dictionary(
            (actor, db, repo),
            Action::Read,
            &[Action::Read, Action::Write],
        )
        .await
    }

    /// Who may register field names in a repository: `Write` on the
    /// repository or on one of its tables. The refusal is that of the
    /// repository.
    pub async fn authorize_dictionary_write(
        &self,
        actor: &Actor,
        db: &str,
        repo: &str,
    ) -> Result<(), AccessError> {
        self.authorize_dictionary((actor, db, repo), Action::Write, &[Action::Write])
            .await
    }

    async fn authorize_dictionary(
        &self,
        (actor, db, repo): (&Actor, &str, &str),
        on_store: Action,
        on_a_table: &[Action],
    ) -> Result<(), AccessError> {
        let store = ResourcePath::store(db, repo);
        let Err(denial) = self.authorize_access(actor, &store, on_store).await else {
            return Ok(());
        };
        if self.allows_on_a_table(actor, db, repo, on_a_table).await {
            Ok(())
        } else {
            Err(denial)
        }
    }

    /// Whether `actor` may take one of `actions` on some table of `repo`.
    async fn allows_on_a_table(
        &self,
        actor: &Actor,
        db: &str,
        repo: &str,
        actions: &[Action],
    ) -> bool {
        let Some(instance) = self.get_db(db).and_then(|db| db.get_repo(repo)) else {
            return false;
        };
        for table in instance.list_table_names() {
            let path = ResourcePath::table(db, repo, table);
            for &action in actions {
                if self.authorize_access(actor, &path, action).await.is_ok() {
                    return true;
                }
            }
        }
        false
    }

    /// Whether a network server may pass an admin `op` of a non-superuser on to
    /// the engine. Schema rules are refused by their handler without `Manage` on
    /// the table. Compiling `shamir` source, which stays in process, needs
    /// `Execute` on `compiler://`. Rust source runs on the host behind a scan
    /// that is no sandbox: it, validators, uploaded bytes and grants of egress or
    /// secrets do not pass.
    pub async fn admitted_by_rights(&self, actor: &Actor, op: &BatchOp) -> bool {
        let compiles_shamir = match op {
            BatchOp::SetTableSchema(_)
            | BatchOp::AddSchemaRule(_)
            | BatchOp::RemoveSchemaRule(_) => return true,
            BatchOp::CreateFunction(op) => {
                op.lang.as_deref() == Some("shamir")
                    && op.source.is_some()
                    && op.wasm.is_none()
                    && op.net_grants.is_empty()
                    && op.secret_grants.is_empty()
            }
            BatchOp::CheckFunction(op) => {
                let spec = &op.check_function;
                spec.lang.as_deref() == Some("shamir")
                    && spec.source.is_some()
                    && spec.wasm.is_none()
            }
            _ => return false,
        };
        compiles_shamir
            && self
                .authorize_access(actor, &ResourcePath::WasmCompiler, Action::Execute)
                .await
                .is_ok()
    }
}

/// Build one access-tree node as a [`QueryValue`] map, resolving the
/// owner/group ids to names via the supplied lookups. Callers attach
/// `children` afterwards (leaf nodes keep the empty list; functions drop it).
pub(super) fn access_node(
    name: &str,
    kind: &str,
    meta: &ResourceMeta,
    name_of: &TFxMap<u64, String>,
    group_name_of: &TFxMap<u64, String>,
) -> QueryValue {
    let owner_id = meta.owner.to_owner_id();
    let mut m = new_map();
    m.insert("name".to_string(), QueryValue::Str(name.to_string()));
    m.insert("kind".to_string(), QueryValue::Str(kind.to_string()));
    m.insert("owner".to_string(), QueryValue::Int(owner_id as i64));
    m.insert(
        "owner_name".to_string(),
        name_of
            .get(&owner_id)
            .map(|n| QueryValue::Str(n.clone()))
            .unwrap_or(QueryValue::Null),
    );
    m.insert(
        "group".to_string(),
        meta.group
            .map(|g| QueryValue::Int(g as i64))
            .unwrap_or(QueryValue::Null),
    );
    m.insert(
        "group_name".to_string(),
        meta.group
            .and_then(|g| group_name_of.get(&g))
            .map(|n| QueryValue::Str(n.clone()))
            .unwrap_or(QueryValue::Null),
    );
    m.insert("mode".to_string(), QueryValue::Int(meta.mode as i64));
    m.insert(
        "setuid".to_string(),
        QueryValue::Bool(Mode::is_setuid(meta.mode)),
    );
    m.insert("children".to_string(), QueryValue::List(Vec::new()));
    QueryValue::Map(m)
}
