//! Checking a stored ledger from end to end: that no entry was changed
//! (the chain), and that every operation's entries are a history the rules
//! could have written.
//!
//! The gateway runs this before it opens its doors and will not serve from
//! a ledger that fails it. The `check-ledger` command runs it on request.

use std::collections::{BTreeMap, BTreeSet};

use platform_core::ledger::{self, Entry, EntryKind};
use platform_core::operation::Scope;
use platform_core::tool_contract::{Does, ToolContract, ToolName};
use platform_store_sqlite::Store;

/// What a ledger that passed the check holds.
pub struct Checked {
    /// How many entries there are.
    pub entries: u64,
    /// Every tool the ledger holds an operation of, with the scope its
    /// operations were recorded under.
    pub scopes_recorded: BTreeSet<(ToolName, Scope)>,
}

/// Checks the whole ledger, and says what is wrong with it if anything is.
pub fn check(store: &mut Store) -> Result<Checked, String> {
    let stored = store.whole_ledger().map_err(|error| error.what)?;
    let entries = ledger::check_chain(&stored).map_err(|broken| {
        format!(
            "the ledger was changed at entry {}: {}",
            broken.sequence, broken.why
        )
    })?;

    let mut by_operation: BTreeMap<[u8; 32], Vec<Entry>> = BTreeMap::new();
    let mut scopes_recorded = BTreeSet::new();
    for chained in stored {
        if let EntryKind::Intent { tool, scope, .. } = &chained.entry.kind {
            scopes_recorded.insert((tool.clone(), *scope));
        }
        by_operation
            .entry(*chained.entry.operation.as_bytes())
            .or_default()
            .push(chained.entry);
    }
    for entries in by_operation.values() {
        let Some(first) = entries.first() else {
            continue;
        };
        if let Err(error) = ledger::check_history(&first.operation, entries) {
            return Err(format!(
                "operation {} has entries the rules could not have written: {error:?}",
                first.operation.to_hex()
            ));
        }
    }
    Ok(Checked {
        entries,
        scopes_recorded,
    })
}

/// Refuses a tool whose contract declares another scope than the one its
/// operations in the ledger were recorded under, and a tool with operations
/// in the ledger that is now declared as one that only reads.
///
/// The scope decides the operation key. Were a tool's scope changed, the
/// operations it already has would be looked for under other keys and not
/// found, and something done once could be done again. A tool that needs
/// another scope is declared as a new tool, under another name. A call of
/// a tool that only reads is not looked for in the ledger at all.
pub fn scopes_are_unchanged(
    checked: &Checked,
    tools: &BTreeMap<ToolName, ToolContract>,
) -> Result<(), String> {
    for (tool, recorded) in &checked.scopes_recorded {
        let declared = match tools.get(tool).map(|contract| &contract.does) {
            // No longer offered. Its operations stay where they are.
            None => continue,
            Some(Does::Effect { scope, .. }) => *scope,
            Some(Does::Read { .. }) => {
                return Err(format!(
                    "the tool {} is declared as one that only reads, but the ledger holds operations of it. \
                     Its earlier operations would no longer be found: declare the tool that reads as a new \
                     tool, under another name",
                    tool.as_str()
                ));
            }
            // The gateway answers its own tools itself and writes nothing
            // of them into the ledger. Entries under such a name were
            // written for another tool, by a gateway that did not have it.
            Some(Does::Own(_)) => {
                return Err(format!(
                    "the tool {} is one of the gateway's own tools, but the ledger holds operations of a \
                     tool of that name. Its operations would no longer be found: this store was written \
                     for another set of tools",
                    tool.as_str()
                ));
            }
        };
        if declared != *recorded {
            return Err(format!(
                "the tool {0} is declared with the scope \"{1}\", but the ledger holds operations of it \
                 recorded with the scope \"{2}\". A tool's scope cannot be changed, because its earlier \
                 operations would no longer be found: declare it as a new tool, under another name",
                tool.as_str(),
                declared.name(),
                recorded.name()
            ));
        }
    }
    Ok(())
}
