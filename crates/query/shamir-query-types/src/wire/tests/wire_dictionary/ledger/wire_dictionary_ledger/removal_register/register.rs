//! Lane A1 (task #2031, plan §4 item 1): the machine-checkable removal
//! register of the legacy named NETWORK surface.
//!
//! Report §4 item 1 asks for identities — not a total, not a grep baseline —
//! and for four counters that must each be exactly zero before release:
//!
//! 1. live named emitters,
//! 2. live named acceptors,
//! 3. selectors and public knobs,
//! 4. positive legacy-network fixture obligations.
//!
//! The data file `named_surface.txt` holds one row per identity with the
//! report's tuple `(boundary, root/slot, direction, producer/acceptor,
//! positive fixture, consumer)` plus a PROBE (`path` + `token`) that ties the
//! row to the tree and a `state` (`live` / `retired`). The four counters are
//! recorded in the file's `[counters]` section, and the mechanical count of
//! [`super::surface_scan`] is recorded in `[tokens]`.
//!
//! The ratchet, in the terms the plan uses ("set inclusion; a removed
//! identity cannot buy a new one"):
//!
//! * a `live` row whose probe token is GONE from its file is STALE — the
//!   wave that removed the mechanism must retire the row in the same change;
//! * a `retired` row whose probe token is BACK is a resurrection — refused;
//! * the recorded counters must EQUAL the counts derived from the live rows,
//!   so retiring a row and admitting a new one cannot cancel out;
//! * the mechanical baseline may only SHRINK: a new `(crate, token)` pair or
//!   a higher hit count fails, a lower one is a hint to lower the baseline;
//! * a register that reports all four counters at zero while the mechanical
//!   scan still finds named-writer hits is VACUOUS and refused.
//!
//! Retired rows are kept forever (they are the tombstone of an identity that
//! must not be reused by a different producer/consumer/fixture tuple).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::surface_scan::{self, SurfaceTokens};

/// Section marker of the recorded counter block.
const COUNTERS_SECTION: &str = "[counters]";
/// Section marker of the identity rows.
const IDENTITIES_SECTION: &str = "[identities]";
/// Section marker of the mechanical named-surface baseline.
const TOKENS_SECTION: &str = "[tokens]";

/// Which of the four zero counters an identity feeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::wire::tests::wire_dictionary) enum Class {
    Emitter,
    Acceptor,
    Selector,
    Fixture,
}

impl Class {
    /// The four counters, in report order.
    pub(in crate::wire::tests::wire_dictionary) const ALL: [Class; 4] = [
        Class::Emitter,
        Class::Acceptor,
        Class::Selector,
        Class::Fixture,
    ];

    /// Stable data-file spelling.
    pub(in crate::wire::tests::wire_dictionary) const fn tag(self) -> &'static str {
        match self {
            Class::Emitter => "emitter",
            Class::Acceptor => "acceptor",
            Class::Selector => "selector",
            Class::Fixture => "fixture",
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|class| class.tag() == text)
            .ok_or_else(|| {
                format!(
                    "unknown register class `{text}`; expected emitter|acceptor|selector|fixture"
                )
            })
    }
}

/// Whether an identity still exists in the product or is a tombstone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) enum State {
    Live,
    Retired,
}

impl State {
    /// Stable data-file spelling.
    pub(in crate::wire::tests::wire_dictionary) const fn tag(self) -> &'static str {
        match self {
            State::Live => "live",
            State::Retired => "retired",
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "live" => Ok(State::Live),
            "retired" => Ok(State::Retired),
            other => Err(format!(
                "unknown register state `{other}`; expected live|retired"
            )),
        }
    }
}

/// One legacy named-network identity of the removal register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct Identity {
    pub(in crate::wire::tests::wire_dictionary) class: Class,
    pub(in crate::wire::tests::wire_dictionary) boundary: String,
    pub(in crate::wire::tests::wire_dictionary) root_slot: String,
    pub(in crate::wire::tests::wire_dictionary) direction: String,
    pub(in crate::wire::tests::wire_dictionary) producer: String,
    pub(in crate::wire::tests::wire_dictionary) acceptor: String,
    pub(in crate::wire::tests::wire_dictionary) fixture: String,
    pub(in crate::wire::tests::wire_dictionary) consumer: String,
    pub(in crate::wire::tests::wire_dictionary) path: String,
    pub(in crate::wire::tests::wire_dictionary) token: String,
    pub(in crate::wire::tests::wire_dictionary) state: State,
}

impl Identity {
    /// The identity tuple of report §4 item 1 without the probe columns,
    /// rendered so two rows cannot claim the same identity.
    fn identity_key(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.class.tag(),
            self.boundary,
            self.root_slot,
            self.direction,
            self.producer,
            self.acceptor,
            self.fixture,
            self.consumer
        )
    }
}

/// The parsed register: rows, recorded counters and the mechanical baseline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct Register {
    rows: Vec<Identity>,
    counters: BTreeMap<Class, usize>,
    tokens: SurfaceTokens,
}

/// What a successful [`check`] reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct Summary {
    pub(in crate::wire::tests::wire_dictionary) counts: BTreeMap<Class, usize>,
    pub(in crate::wire::tests::wire_dictionary) retired: usize,
    pub(in crate::wire::tests::wire_dictionary) surface_hits: usize,
    pub(in crate::wire::tests::wire_dictionary) hints: Vec<String>,
}

impl Register {
    /// The identity rows, in data-file order.
    pub(in crate::wire::tests::wire_dictionary) fn rows(&self) -> &[Identity] {
        &self.rows
    }

    /// The mechanical baseline recorded in `[tokens]`.
    pub(in crate::wire::tests::wire_dictionary) fn tokens(&self) -> &SurfaceTokens {
        &self.tokens
    }

    /// The counters recorded in `[counters]`.
    pub(in crate::wire::tests::wire_dictionary) fn recorded_counters(
        &self,
    ) -> &BTreeMap<Class, usize> {
        &self.counters
    }

    /// The four counters derived from the LIVE rows.
    pub(in crate::wire::tests::wire_dictionary) fn counts(&self) -> BTreeMap<Class, usize> {
        let mut counts = BTreeMap::<Class, usize>::new();
        for class in Class::ALL {
            counts.insert(class, 0);
        }
        for row in &self.rows {
            if row.state == State::Live {
                *counts.entry(row.class).or_insert(0) += 1;
            }
        }
        counts
    }

    /// The distinct probe files the register pins.
    pub(in crate::wire::tests::wire_dictionary) fn probe_paths(&self) -> BTreeSet<String> {
        self.rows.iter().map(|row| row.path.clone()).collect()
    }

    /// Identities that are gone from the product and must never return.
    pub(in crate::wire::tests::wire_dictionary) fn retired(&self) -> Vec<&Identity> {
        self.rows
            .iter()
            .filter(|row| row.state == State::Retired)
            .collect()
    }

    /// Rule 1: the recorded counters must equal the counts the rows derive.
    ///
    /// Equality (not "at most") is deliberate: it forces every wave to lower
    /// the recorded number in the same change that retires a row, so a
    /// removal can never silently pay for an addition.
    pub(in crate::wire::tests::wire_dictionary) fn validate_counters(&self) -> Result<(), String> {
        let derived = self.counts();
        let mut mismatches = Vec::new();
        for class in Class::ALL {
            let live = derived.get(&class).copied().unwrap_or(0);
            let recorded = self.counters.get(&class).copied().unwrap_or(0);
            if live != recorded {
                mismatches.push(format!(
                    "{}: {} live row(s), {} recorded",
                    class.tag(),
                    live,
                    recorded
                ));
            }
        }
        if mismatches.is_empty() {
            return Ok(());
        }
        Err(format!(
            "register counters drifted (a retired identity cannot buy a new one): {}",
            mismatches.join("; ")
        ))
    }

    /// Rule 2: every probe resolves, and no retired probe comes back.
    pub(in crate::wire::tests::wire_dictionary) fn validate_probes(
        &self,
        sources: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let mut failures = Vec::new();
        for row in &self.rows {
            let Some(text) = sources.get(&row.path) else {
                failures.push(format!(
                    "{} `{}` pins unreadable probe file `{}`",
                    row.class.tag(),
                    row.boundary,
                    row.path
                ));
                continue;
            };
            let present = text.contains(&row.token);
            match (row.state, present) {
                (State::Live, false) => failures.push(format!(
                    "{} {} `{}` lost its evidence `{}` in `{}`; retire the row in the wave that removes it",
                    row.state.tag(),
                    row.class.tag(),
                    row.boundary,
                    row.token,
                    row.path
                )),
                (State::Retired, true) => failures.push(format!(
                    "{} {} `{}` reappeared as `{}` in `{}`; a removed identity cannot come back",
                    row.state.tag(),
                    row.class.tag(),
                    row.boundary,
                    row.token,
                    row.path
                )),
                _ => {}
            }
            // A remembered fixture path is only a fixture while the symbol it
            // names is still in that very file: this is what makes a
            // constant-count fixture-path swap fail instead of pass.
            if row.class == Class::Fixture && row.fixture != "-" && !text.contains(&row.fixture) {
                failures.push(format!(
                    "fixture `{}` is not spelled in its own file `{}`; a swapped fixture path is a different identity",
                    row.fixture, row.path
                ));
            }
        }
        if failures.is_empty() {
            return Ok(());
        }
        Err(failures.join("\n"))
    }

    /// Rule 3: the mechanical named-surface baseline may only shrink.
    ///
    /// Growth and new pairs fail; shrink and zeroing are returned as hints so
    /// the wave that removes the last hit lowers the baseline.
    pub(in crate::wire::tests::wire_dictionary) fn validate_tokens(
        &self,
        observed: &SurfaceTokens,
    ) -> Result<Vec<String>, String> {
        let mut failures = Vec::new();
        let mut hints = Vec::new();
        for ((crate_name, token), found) in observed {
            match self.tokens.get(&(crate_name.clone(), token.clone())) {
                None => failures.push(format!(
                    "`{crate_name}` x `{token}`: {found} hit(s) outside the recorded baseline; \
                     the named surface may not grow"
                )),
                Some(recorded) if found > recorded => failures.push(format!(
                    "`{crate_name}` x `{token}`: {found} hit(s) above the recorded {recorded}; \
                     the named surface may not grow"
                )),
                Some(recorded) if found < recorded => hints.push(format!(
                    "`{crate_name}` x `{token}`: {found} hit(s) below the recorded {recorded}; \
                     lower the baseline"
                )),
                Some(_) => {}
            }
        }
        for (crate_name, token) in self.tokens.keys() {
            if !observed.contains_key(&(crate_name.clone(), token.clone())) {
                hints.push(format!(
                    "`{crate_name}` x `{token}`: reached zero; drop the baseline row"
                ));
            }
        }
        if failures.is_empty() {
            return Ok(hints);
        }
        Err(failures.join("\n"))
    }

    /// Rule 4: a four-zero register beside a non-zero mechanical count is a
    /// vacuous zero, not a finished migration.
    pub(in crate::wire::tests::wire_dictionary) fn validate_zero(
        &self,
        surface_hits: usize,
    ) -> Result<(), String> {
        let live = self.counts().values().sum::<usize>();
        if live == 0 && surface_hits > 0 {
            return Err(format!(
                "the register reports all four counters at zero while the mechanical scan still \
                 finds {surface_hits} named-writer hit(s); the zero is vacuous"
            ));
        }
        Ok(())
    }
}

/// Parse the register data file.
pub(in crate::wire::tests::wire_dictionary) fn parse_register(
    text: &str,
) -> Result<Register, String> {
    let mut register = Register::default();
    let mut section = "";
    let mut previous_row = String::new();
    let mut previous_token_row = (String::new(), String::new());
    for (line_index, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        let line_number = line_index + 1;
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match trimmed {
            COUNTERS_SECTION | IDENTITIES_SECTION | TOKENS_SECTION => {
                section = trimmed;
                previous_row.clear();
                previous_token_row = (String::new(), String::new());
                continue;
            }
            _ => {}
        }
        match section {
            COUNTERS_SECTION => {
                let columns = line.split('\t').collect::<Vec<_>>();
                if columns.len() != 2 {
                    return Err(format!(
                        "register line {line_number}: a counter row is class<TAB>count"
                    ));
                }
                let class = Class::parse(columns[0])?;
                let value = columns[1]
                    .parse::<usize>()
                    .map_err(|error| format!("register line {line_number}: bad counter {error}"))?;
                if register.counters.insert(class, value).is_some() {
                    return Err(format!(
                        "register line {line_number}: duplicate {} counter",
                        class.tag()
                    ));
                }
            }
            IDENTITIES_SECTION => {
                let row = parse_identity(line, line_number)?;
                if !previous_row.is_empty() && previous_row.as_str() >= line {
                    return Err(format!(
                        "register line {line_number}: identity rows must be sorted and unique; `{line}` follows `{previous_row}`"
                    ));
                }
                previous_row = line.to_string();
                register.rows.push(row);
            }
            TOKENS_SECTION => {
                let columns = line.split('\t').collect::<Vec<_>>();
                if columns.len() != 3 {
                    return Err(format!(
                        "register line {line_number}: a token row is crate<TAB>token<TAB>hits"
                    ));
                }
                let (crate_name, token) = (columns[0], columns[1]);
                if !surface_scan::NAMED_TOKENS.contains(&token) {
                    return Err(format!(
                        "register line {line_number}: `{token}` is not one of the counted named-surface tokens"
                    ));
                }
                let found = columns[2].parse::<usize>().map_err(|error| {
                    format!("register line {line_number}: bad token count {error}")
                })?;
                if found == 0 {
                    return Err(format!(
                        "register line {line_number}: a zero-hit baseline row belongs to no surface"
                    ));
                }
                let key = (crate_name.to_string(), token.to_string());
                if !previous_token_row.0.is_empty() && previous_token_row >= key {
                    return Err(format!(
                        "register line {line_number}: baseline rows must be sorted and unique; \
                         `{crate_name}\t{token}` follows `{}\t{}`",
                        previous_token_row.0, previous_token_row.1
                    ));
                }
                previous_token_row = key.clone();
                register.tokens.insert(key, found);
            }
            _ => {
                return Err(format!(
                    "register line {line_number}: content outside a [counters]/[identities]/[tokens] section"
                ))
            }
        }
    }
    if register.counters.len() != Class::ALL.len() {
        return Err(format!(
            "[counters] must record all four counters ({} recorded)",
            register.counters.len()
        ));
    }
    if register.rows.is_empty() {
        return Err(
            "[identities] is empty; the register must list every legacy identity".to_string(),
        );
    }
    if register.tokens.is_empty() {
        return Err(
            "[tokens] is empty; the baseline must show the surface it ratchets".to_string(),
        );
    }
    let mut keys = BTreeSet::new();
    for row in &register.rows {
        if !keys.insert(row.identity_key()) {
            return Err(format!(
                "duplicate identity `{}` / `{}` / `{}`",
                row.class.tag(),
                row.boundary,
                row.path
            ));
        }
    }
    Ok(register)
}

fn parse_identity(line: &str, line_number: usize) -> Result<Identity, String> {
    let columns = line.split('\t').collect::<Vec<_>>();
    if columns.len() != 11 {
        return Err(format!(
            "register line {line_number}: an identity row has 11 columns \
             (class, boundary, root_slot, direction, producer, acceptor, fixture, consumer, path, token, state), got {}",
            columns.len()
        ));
    }
    for column in &columns {
        if column.is_empty() || column.trim() != *column {
            return Err(format!(
                "register line {line_number}: an identity column is empty or padded"
            ));
        }
    }
    let path = columns[8];
    if path.starts_with('/') || path.starts_with("./") || path.contains(':') || path.contains('\\')
    {
        return Err(format!(
            "register line {line_number}: probe path `{path}` must be repository-relative with forward slashes"
        ));
    }
    Ok(Identity {
        class: Class::parse(columns[0])?,
        boundary: columns[1].to_string(),
        root_slot: columns[2].to_string(),
        direction: columns[3].to_string(),
        producer: columns[4].to_string(),
        acceptor: columns[5].to_string(),
        fixture: columns[6].to_string(),
        consumer: columns[7].to_string(),
        path: path.to_string(),
        token: columns[9].to_string(),
        state: State::parse(columns[10])?,
    })
}

/// Parse the register, resolve every probe and apply all four ratchet rules.
pub(in crate::wire::tests::wire_dictionary) fn check(
    root: &Path,
    text: &str,
) -> Result<Summary, String> {
    let register = parse_register(text)?;
    register.validate_counters()?;
    let sources = surface_scan::read_sources(root, &register.probe_paths())?;
    register.validate_probes(&sources)?;
    let observed = surface_scan::scan_workspace(root)?;
    let hints = register.validate_tokens(&observed)?;
    let surface_hits = surface_scan::total(&observed);
    register.validate_zero(surface_hits)?;
    Ok(Summary {
        counts: register.counts(),
        retired: register.retired().len(),
        surface_hits,
        hints,
    })
}
