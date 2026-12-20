//! Reply id 16: the access-control tree.
//!
//! Database, repository, table and group names are object names (strings),
//! never field paths. The resource node is recursive: `children` is present on
//! resource nodes (empty list on leaves) and absent on function nodes, which
//! carry `builtin` instead. Every member is numeric; the structure is strict.

use crate::read::receipts::base::numeric_wire::numeric_serde_fields;

/// Reply id 16 payload (`{0: resources, 1: [functions], 2: principals}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessTreeReceipt {
    pub resources: AccessTreeNode,
    pub functions: Vec<AccessTreeNode>,
    pub principals: AccessPrincipals,
}

/// One resource or function node (members 0-9).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessTreeNode {
    pub name: String,
    pub kind: String,
    pub owner: u64,
    pub owner_name: Option<Option<String>>,
    pub group: Option<Option<u64>>,
    pub group_name: Option<Option<String>>,
    pub mode: u32,
    pub setuid: bool,
    pub children: Option<Option<Vec<AccessTreeNode>>>,
    pub builtin: Option<Option<bool>>,
}

/// Principals section (`{0: [users], 1: [groups]}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessPrincipals {
    pub users: Vec<AccessPrincipal>,
    pub groups: Vec<AccessGroup>,
}

/// One principal (`{0: id, 1: name}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessPrincipal {
    pub id: u64,
    pub name: String,
}

/// One group and its members (`{0: id, 1: name, 2: [members]}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AccessGroup {
    pub id: u64,
    pub name: String,
    pub members: Vec<AccessPrincipal>,
}

mod numeric {
    use serde::{Deserialize, Serialize};

    use super::{AccessGroup, AccessPrincipal, AccessPrincipals, AccessTreeNode};

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorAccessTree {
        pub resources: AccessTreeNode,
        pub functions: Vec<AccessTreeNode>,
        pub principals: AccessPrincipals,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorAccessTreeNode {
        pub name: String,
        pub kind: String,
        pub owner: u64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub owner_name: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub group: Option<Option<u64>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub group_name: Option<Option<String>>,
        pub mode: u32,
        pub setuid: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub children: Option<Option<Vec<AccessTreeNode>>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub builtin: Option<Option<bool>>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorAccessPrincipals {
        pub users: Vec<AccessPrincipal>,
        pub groups: Vec<AccessGroup>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorAccessPrincipal {
        pub id: u64,
        pub name: String,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorAccessGroup {
        pub id: u64,
        pub name: String,
        pub members: Vec<AccessPrincipal>,
    }
}

numeric_serde_fields!(
    AccessTreeReceipt,
    numeric,
    MirrorAccessTree,
    [resources, functions, principals]
);
numeric_serde_fields!(
    AccessTreeNode,
    numeric,
    MirrorAccessTreeNode,
    [name, kind, owner, owner_name, group, group_name, mode, setuid, children, builtin]
);
numeric_serde_fields!(
    AccessPrincipals,
    numeric,
    MirrorAccessPrincipals,
    [users, groups]
);
numeric_serde_fields!(AccessPrincipal, numeric, MirrorAccessPrincipal, [id, name]);
numeric_serde_fields!(AccessGroup, numeric, MirrorAccessGroup, [id, name, members]);
