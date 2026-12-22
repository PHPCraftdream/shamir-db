//! Guest-facing named `db_execute` request IR: the OLD named DTO spelling
//! the shamir-lang guest emits, decoded strictly into a shape
//! [`super::wire_lower::RequestLowerer`] can lower to the numeric
//! `BatchRequest` grammar. Decode refusals name the offending member or
//! alias, never a numeric field id.

use shamir_types::types::value::QueryValue;

/// One navigation step of a `$query` operand path (`"[0].user.id"`).
#[derive(Debug, Clone)]
pub(crate) enum NamedNavStep {
    Index(u64),
    Key(String),
}

/// A guest filter operand: a literal msgpack scalar, a `$fn` call, or a
/// `$query` reference to another op's row.
#[derive(Debug, Clone)]
pub(crate) enum NamedOperand {
    Literal(QueryValue),
    Fn(String, Vec<NamedOperand>),
    QueryRef {
        alias: String,
        steps: Vec<NamedNavStep>,
    },
}

/// Comparison operator of a `value_compare` filter.
#[derive(Debug, Clone, Copy)]
pub(crate) enum NamedCmp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}

/// Guest filter (`eq` / `and` / `value_compare`).
#[derive(Debug, Clone)]
pub(crate) enum NamedFilter {
    Eq {
        field: Vec<String>,
        value: NamedOperand,
    },
    And(Vec<NamedFilter>),
    ValueCompare {
        left: Box<NamedOperand>,
        cmp: NamedCmp,
        right: Box<NamedOperand>,
    },
}

/// One document value (insert `values` / update `set`): a plain msgpack
/// subtree with no executable markers, an executable node, or a container
/// that may hold executable nodes nested deeper.
#[derive(Debug, Clone)]
pub(crate) enum NamedDocValue {
    Plain(QueryValue),
    Fn(String, Vec<NamedDocValue>),
    QueryRef {
        alias: String,
        steps: Vec<NamedNavStep>,
    },
    Map(Vec<(String, NamedDocValue)>),
    List(Vec<NamedDocValue>),
}

/// One guest batch entry.
#[derive(Debug, Clone)]
pub(crate) enum NamedEntry {
    Read {
        alias: String,
        table: String,
        filter: Option<NamedFilter>,
        when: Option<NamedFilter>,
        abort_on_skip: bool,
    },
    Insert {
        alias: String,
        table: String,
        values: Vec<NamedDocValue>,
        when: Option<NamedFilter>,
        abort_on_skip: bool,
    },
    Update {
        alias: String,
        table: String,
        filter: NamedFilter,
        set: NamedDocValue,
    },
    Delete {
        alias: String,
        table: String,
        filter: NamedFilter,
    },
}

/// The decoded guest `db_execute` request.
#[derive(Debug, Clone)]
pub(crate) struct NamedRequest {
    pub(crate) id: u64,
    pub(crate) transactional: bool,
    pub(crate) entries: Vec<NamedEntry>,
}

/// Strict decode refusal. Display messages name the offending member or
/// alias text, never a numeric field id.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NamedDecodeError {
    #[error("db_execute request is not a msgpack map")]
    NotAMap,
    #[error("db_execute request member {0:?} is missing")]
    Missing(&'static str),
    #[error("db_execute request member {0:?} {1}")]
    Member(&'static str, &'static str),
    #[error("db_execute request carries an unknown member {0:?}")]
    UnknownKey(String),
    #[error("query alias {0:?} is not a valid guest alias (1..=64 ASCII identifier bytes)")]
    Alias(String),
    #[error("db_execute request id is not a valid correlation id")]
    Id,
    #[error("filter operand at member {0:?} is not a supported literal, $fn, or $query")]
    Operand(&'static str),
    #[error("$query path {0:?} is not of the form [i].seg(.seg)*")]
    Path(String),
    #[error("limit {0:?} does not match the guest default")]
    Limit(&'static str),
    #[error("filter op {0:?} must be eq, and, or value_compare")]
    Op(String),
}

/// The ten `BatchLimits::default()` values the guest always sends.
const DEFAULT_LIMITS: [(&str, i64); 10] = [
    ("max_queries", 50),
    ("max_dependency_depth", 10),
    ("max_execution_time_secs", 30),
    ("max_result_size", 10_485_760),
    ("max_nesting_depth", 4),
    ("max_iterations", 1000),
    ("max_total_queries", 10_000),
    ("max_total_work", 1_000_000),
    ("max_page_size", 100_000),
    ("max_offset", 1_000_000),
];

/// Strictly decode the guest's named request bytes.
pub(crate) fn decode_named_request(bytes: &[u8]) -> Result<NamedRequest, NamedDecodeError> {
    let root = QueryValue::from_bytes(bytes)
        .map_err(|_| NamedDecodeError::Member("request", "is not valid msgpack"))?;
    let map = match &root {
        QueryValue::Map(map) => map,
        _ => return Err(NamedDecodeError::NotAMap),
    };
    require_keys(
        map,
        &["id", "transactional", "queries", "return_all", "limits"],
    )?;

    let id = decode_id(map.get("id").ok_or(NamedDecodeError::Missing("id"))?)?;
    let transactional = match map.get("transactional") {
        Some(QueryValue::Bool(b)) => *b,
        _ => return Err(NamedDecodeError::Member("transactional", "must be a bool")),
    };
    match map.get("return_all") {
        Some(QueryValue::Bool(_)) => {}
        _ => return Err(NamedDecodeError::Member("return_all", "must be a bool")),
    }
    match map.get("limits") {
        Some(QueryValue::Map(limits)) => check_limits(limits)?,
        _ => return Err(NamedDecodeError::Member("limits", "must be a map")),
    }
    let queries = match map.get("queries") {
        Some(QueryValue::Map(queries)) => queries,
        _ => return Err(NamedDecodeError::Member("queries", "must be a map")),
    };

    let mut entries = Vec::with_capacity(queries.len());
    for (alias, entry) in queries {
        check_alias(alias)?;
        entries.push(decode_entry(alias, entry)?);
    }
    Ok(NamedRequest {
        id,
        transactional,
        entries,
    })
}

fn decode_id(value: &QueryValue) -> Result<u64, NamedDecodeError> {
    match value {
        QueryValue::Null => Ok(0),
        QueryValue::Int(n) if *n >= 0 => u64::try_from(*n).map_err(|_| NamedDecodeError::Id),
        QueryValue::Str(s) => {
            let digits: String = s.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
            let digits: String = digits.chars().rev().collect();
            if digits.is_empty() {
                return Ok(0);
            }
            digits.parse::<u64>().map_err(|_| NamedDecodeError::Id)
        }
        _ => Err(NamedDecodeError::Id),
    }
}

fn check_limits(
    limits: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<(), NamedDecodeError> {
    if limits.len() != DEFAULT_LIMITS.len() {
        return Err(NamedDecodeError::Member(
            "limits",
            "must carry exactly the ten default limit members",
        ));
    }
    for (key, default) in &DEFAULT_LIMITS {
        match limits.get(*key) {
            Some(QueryValue::Int(v)) if *v == *default => {}
            Some(QueryValue::Int(_)) => return Err(NamedDecodeError::Limit(key)),
            _ => return Err(NamedDecodeError::Limit(key)),
        }
    }
    Ok(())
}

fn check_alias(alias: &str) -> Result<(), NamedDecodeError> {
    let bytes = alias.as_bytes();
    let valid_len = (1..=64).contains(&bytes.len());
    let valid_bytes = alias
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if valid_len && valid_bytes {
        Ok(())
    } else {
        Err(NamedDecodeError::Alias(alias.to_owned()))
    }
}

fn require_keys(
    map: &shamir_types::types::common::TMap<String, QueryValue>,
    keys: &[&'static str],
) -> Result<(), NamedDecodeError> {
    for (key, _) in map {
        if !keys.contains(&key.as_str()) {
            return Err(NamedDecodeError::UnknownKey(key.clone()));
        }
    }
    Ok(())
}

fn decode_entry(alias: &str, entry: &QueryValue) -> Result<NamedEntry, NamedDecodeError> {
    let map = match entry {
        QueryValue::Map(map) => map,
        _ => {
            return Err(NamedDecodeError::Member(
                "queries",
                "entries must be msgpack maps",
            ))
        }
    };
    let kind = map
        .keys()
        .find(|k| {
            matches!(
                k.as_str(),
                "from" | "insert_into" | "update" | "delete_from"
            )
        })
        .ok_or(NamedDecodeError::Member(
            "queries",
            "entries must carry from, insert_into, update, or delete_from",
        ))?;
    match kind.as_str() {
        "from" => decode_read(alias, map),
        "insert_into" => decode_insert(alias, map),
        "update" => decode_update(alias, map),
        _ => decode_delete(alias, map),
    }
}

fn decode_read(
    alias: &str,
    map: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<NamedEntry, NamedDecodeError> {
    require_keys(
        map,
        &[
            "from",
            "select",
            "where",
            "return_result",
            "when",
            "abort_on_skip",
        ],
    )?;
    let table = take_str(map, "from")?;
    match map.get("select") {
        Some(QueryValue::Map(select)) => {
            require_keys(select, &["items", "distinct"])?;
            let all = matches!(select.get("items"),
                Some(QueryValue::List(items))
                if items.len() == 1 && matches!(&items[0], QueryValue::Map(item)
                    if matches!(item.get("type"), Some(QueryValue::Str(t)) if t == "all") && item.len() == 1));
            if !all {
                return Err(NamedDecodeError::Member(
                    "select",
                    "must be the star projection {items:[{type:\"all\"}]}",
                ));
            }
            if !matches!(select.get("distinct"), Some(QueryValue::Bool(false))) {
                return Err(NamedDecodeError::Member("distinct", "must be false"));
            }
        }
        _ => return Err(NamedDecodeError::Member("select", "must be a map")),
    }
    check_return_result(map)?;
    let filter = optional_filter(map)?;
    let when = decode_when(map)?;
    let abort_on_skip = decode_abort_on_skip(map)?;
    if when.is_some() && filter.is_none() {
        return Err(NamedDecodeError::Member(
            "when",
            "requires a where member on the same entry",
        ));
    }
    Ok(NamedEntry::Read {
        alias: alias.to_owned(),
        table,
        filter,
        when,
        abort_on_skip,
    })
}

fn decode_insert(
    alias: &str,
    map: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<NamedEntry, NamedDecodeError> {
    require_keys(
        map,
        &[
            "insert_into",
            "values",
            "return_result",
            "when",
            "abort_on_skip",
        ],
    )?;
    let table = take_str(map, "insert_into")?;
    let values = match map.get("values") {
        Some(QueryValue::List(values)) => values,
        _ => return Err(NamedDecodeError::Member("values", "must be a list")),
    };
    if values.is_empty() {
        return Err(NamedDecodeError::Member(
            "values",
            "must carry at least one document",
        ));
    }
    let values = values
        .iter()
        .map(decode_doc_value)
        .collect::<Result<Vec<_>, _>>()?;
    check_return_result(map)?;
    let when = decode_when(map)?;
    let abort_on_skip = decode_abort_on_skip(map)?;
    Ok(NamedEntry::Insert {
        alias: alias.to_owned(),
        table,
        values,
        when,
        abort_on_skip,
    })
}

fn decode_update(
    alias: &str,
    map: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<NamedEntry, NamedDecodeError> {
    require_keys(map, &["update", "where", "set", "return_result"])?;
    let table = take_str(map, "update")?;
    let filter = match map.get("where") {
        Some(filter) => decode_filter(filter)?,
        None => return Err(NamedDecodeError::Missing("where")),
    };
    let set = match map.get("set") {
        Some(set) => decode_doc_value(set)?,
        None => return Err(NamedDecodeError::Missing("set")),
    };
    check_return_result(map)?;
    Ok(NamedEntry::Update {
        alias: alias.to_owned(),
        table,
        filter,
        set,
    })
}

fn decode_delete(
    alias: &str,
    map: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<NamedEntry, NamedDecodeError> {
    require_keys(map, &["delete_from", "where", "return_result"])?;
    let table = take_str(map, "delete_from")?;
    let filter = match map.get("where") {
        Some(filter) => decode_filter(filter)?,
        None => return Err(NamedDecodeError::Missing("where")),
    };
    check_return_result(map)?;
    Ok(NamedEntry::Delete {
        alias: alias.to_owned(),
        table,
        filter,
    })
}

fn check_return_result(
    map: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<(), NamedDecodeError> {
    match map.get("return_result") {
        Some(QueryValue::Bool(true)) => Ok(()),
        _ => Err(NamedDecodeError::Member("return_result", "must be true")),
    }
}

fn optional_filter(
    map: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<Option<NamedFilter>, NamedDecodeError> {
    match map.get("where") {
        Some(filter) => Ok(Some(decode_filter(filter)?)),
        None => Ok(None),
    }
}

fn decode_when(
    map: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<Option<NamedFilter>, NamedDecodeError> {
    match map.get("when") {
        Some(filter) => Ok(Some(decode_filter(filter)?)),
        None => Ok(None),
    }
}

fn decode_abort_on_skip(
    map: &shamir_types::types::common::TMap<String, QueryValue>,
) -> Result<bool, NamedDecodeError> {
    match map.get("abort_on_skip") {
        None | Some(QueryValue::Bool(false)) => Ok(false),
        Some(QueryValue::Bool(true)) => Ok(true),
        _ => Err(NamedDecodeError::Member("abort_on_skip", "must be a bool")),
    }
}

fn take_str(
    map: &shamir_types::types::common::TMap<String, QueryValue>,
    key: &'static str,
) -> Result<String, NamedDecodeError> {
    match map.get(key) {
        Some(QueryValue::Str(s)) => Ok(s.clone()),
        _ => Err(NamedDecodeError::Member(key, "must be a string")),
    }
}

fn decode_filter(value: &QueryValue) -> Result<NamedFilter, NamedDecodeError> {
    let map = match value {
        QueryValue::Map(map) => map,
        _ => return Err(NamedDecodeError::Member("where", "filters must be maps")),
    };
    let op = match map.get("op") {
        Some(QueryValue::Str(op)) => op.as_str(),
        _ => return Err(NamedDecodeError::Member("op", "must be a string")),
    };
    match op {
        "eq" => {
            require_keys(map, &["op", "field", "value"])?;
            let field = match map.get("field") {
                Some(QueryValue::List(segments)) => segments
                    .iter()
                    .map(|segment| match segment {
                        QueryValue::Str(s) => Ok(s.clone()),
                        _ => Err(NamedDecodeError::Member(
                            "field",
                            "path segments must be strings",
                        )),
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                _ => {
                    return Err(NamedDecodeError::Member(
                        "field",
                        "must be a list of strings",
                    ))
                }
            };
            let value =
                decode_operand(map.get("value").ok_or(NamedDecodeError::Missing("value"))?)?;
            Ok(NamedFilter::Eq { field, value })
        }
        "and" => {
            require_keys(map, &["op", "filters"])?;
            let filters = match map.get("filters") {
                Some(QueryValue::List(filters)) => filters,
                _ => return Err(NamedDecodeError::Member("filters", "must be a list")),
            };
            let filters = filters
                .iter()
                .map(decode_filter)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(NamedFilter::And(filters))
        }
        "value_compare" => {
            require_keys(map, &["op", "left", "cmp", "right"])?;
            let left = decode_operand(map.get("left").ok_or(NamedDecodeError::Missing("left"))?)?;
            let cmp = match map.get("cmp") {
                Some(QueryValue::Str(cmp)) => match cmp.as_str() {
                    "eq" => NamedCmp::Eq,
                    "ne" => NamedCmp::Ne,
                    "gt" => NamedCmp::Gt,
                    "gte" => NamedCmp::Gte,
                    "lt" => NamedCmp::Lt,
                    "lte" => NamedCmp::Lte,
                    _ => {
                        return Err(NamedDecodeError::Member(
                            "cmp",
                            "must be eq|ne|gt|gte|lt|lte",
                        ))
                    }
                },
                _ => return Err(NamedDecodeError::Member("cmp", "must be a string")),
            };
            let right =
                decode_operand(map.get("right").ok_or(NamedDecodeError::Missing("right"))?)?;
            Ok(NamedFilter::ValueCompare {
                left: Box::new(left),
                cmp,
                right: Box::new(right),
            })
        }
        other => Err(NamedDecodeError::Op(other.to_owned())),
    }
}

fn is_marker(map: &shamir_types::types::common::TMap<String, QueryValue>, keys: &[&str]) -> bool {
    map.len() == keys.len() && keys.iter().all(|k| map.contains_key(*k))
}

fn decode_operand(value: &QueryValue) -> Result<NamedOperand, NamedDecodeError> {
    match value {
        QueryValue::Null
        | QueryValue::Bool(_)
        | QueryValue::Int(_)
        | QueryValue::F64(_)
        | QueryValue::Str(_)
        | QueryValue::Bin(_) => Ok(NamedOperand::Literal(value.clone())),
        QueryValue::Map(map) => {
            if is_marker(map, &["$fn"]) {
                let call = match map.get("$fn") {
                    Some(QueryValue::Map(call)) if is_marker(call, &["name", "args"]) => call,
                    _ => {
                        return Err(NamedDecodeError::Member(
                            "$fn",
                            "must be a call record {name, args}",
                        ))
                    }
                };
                let name = take_str(call, "name")?;
                let args = match call.get("args") {
                    Some(QueryValue::List(args)) => args
                        .iter()
                        .map(decode_operand)
                        .collect::<Result<Vec<_>, _>>()?,
                    _ => return Err(NamedDecodeError::Member("args", "must be a list")),
                };
                Ok(NamedOperand::Fn(name, args))
            } else if is_marker(map, &["$query", "path"]) {
                let alias = take_str(map, "$query")?;
                let alias = strip_query_alias(&alias)?;
                let steps = match map.get("path") {
                    Some(QueryValue::Str(path)) => decode_path(path)?,
                    _ => return Err(NamedDecodeError::Member("path", "must be a string")),
                };
                Ok(NamedOperand::QueryRef { alias, steps })
            } else {
                Err(NamedDecodeError::Operand("value"))
            }
        }
        _ => Err(NamedDecodeError::Operand("value")),
    }
}

/// The guest's `$query` alias carries a leading `@`; the slot map is keyed
/// by the bare alias.
fn strip_query_alias(alias: &str) -> Result<String, NamedDecodeError> {
    alias
        .strip_prefix('@')
        .map(str::to_owned)
        .ok_or(NamedDecodeError::Member(
            "$query",
            "alias must carry a leading @",
        ))
}

fn decode_path(path: &str) -> Result<Vec<NamedNavStep>, NamedDecodeError> {
    let mut steps = Vec::new();
    let mut rest = path;
    if let Some(after) = rest.strip_prefix('[') {
        let (index, after) = after
            .split_once(']')
            .ok_or_else(|| NamedDecodeError::Path(path.to_owned()))?;
        let index = index
            .parse::<u64>()
            .map_err(|_| NamedDecodeError::Path(path.to_owned()))?;
        steps.push(NamedNavStep::Index(index));
        rest = after;
    }
    for segment in rest.split('.').filter(|s| !s.is_empty()) {
        let valid = !segment.is_empty()
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !valid {
            return Err(NamedDecodeError::Path(path.to_owned()));
        }
        steps.push(NamedNavStep::Key(segment.to_owned()));
    }
    Ok(steps)
}

fn decode_doc_value(value: &QueryValue) -> Result<NamedDocValue, NamedDecodeError> {
    match value {
        QueryValue::Map(map) => {
            if is_marker(map, &["$fn"]) {
                let call = match map.get("$fn") {
                    Some(QueryValue::Map(call)) if is_marker(call, &["name", "args"]) => call,
                    _ => {
                        return Err(NamedDecodeError::Member(
                            "$fn",
                            "must be a call record {name, args}",
                        ))
                    }
                };
                let name = take_str(call, "name")?;
                let args = match call.get("args") {
                    Some(QueryValue::List(args)) => args
                        .iter()
                        .map(decode_doc_value)
                        .collect::<Result<Vec<_>, _>>()?,
                    _ => return Err(NamedDecodeError::Member("args", "must be a list")),
                };
                Ok(NamedDocValue::Fn(name, args))
            } else if is_marker(map, &["$query", "path"]) {
                let alias = take_str(map, "$query")?;
                let alias = strip_query_alias(&alias)?;
                let steps = match map.get("path") {
                    Some(QueryValue::Str(path)) => decode_path(path)?,
                    _ => return Err(NamedDecodeError::Member("path", "must be a string")),
                };
                Ok(NamedDocValue::QueryRef { alias, steps })
            } else {
                let pairs = map
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), decode_doc_value(value)?)))
                    .collect::<Result<Vec<_>, NamedDecodeError>>()?;
                Ok(NamedDocValue::Map(pairs))
            }
        }
        QueryValue::List(items) => {
            let items = items
                .iter()
                .map(decode_doc_value)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(NamedDocValue::List(items))
        }
        other => Ok(NamedDocValue::Plain(other.clone())),
    }
}
