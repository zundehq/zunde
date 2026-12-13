//! `agent deploy`, `agent roll-back` and `agent versions`
//! (`docs/decisions/0041`, items 6 to 9).
//!
//! A deploy needs the release gate's `promote` for the project's version
//! against the one deployed now, or an override with its reason, which the
//! journal of deployments keeps (both decided by the owner). The first
//! deploy needs neither: nothing is current for a candidate to be compared
//! with. A roll back never needs the gate.

use std::fs::TryLockError;
use std::io::Read;
use std::path::Path;

use platform_core::json::Json;
use platform_evaluation::gate::Decision;
use platform_evaluation::journal::Journal;
use platform_evaluation::set::EvaluationSet;
use sha2::{Digest, Sha256};

use crate::deployments::{self, Allowed, Deployed, Line, Opened, To, What};
use crate::plain_files;
use crate::project::Project;
use crate::utc_time;

/// The largest evaluation set and release gate journal that are read, as
/// `evaluate` reads them.
pub const LARGEST_SET: u64 = 4 * 1024 * 1024;
const LARGEST_GATE_JOURNAL: u64 = 4 * 1024 * 1024;

/// What a deploy is given to be allowed by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Permission {
    /// Nothing: enough for the first deploy alone.
    Nothing,
    /// A guard set's evaluation set and its journal, as `evaluate` keeps
    /// them.
    Gate {
        set: std::path::PathBuf,
        journal: std::path::PathBuf,
    },
    /// The developer's reason to deploy without the gate.
    WithoutTheGate(String),
}

/// Makes the project's version the current one, and says what was done.
pub fn deploy(project: &Project, permission: &Permission) -> Result<String, String> {
    let mut opened = Opened::open(&project.folder, To::Deploy)?;
    let to = Deployed::of(&project.agent);
    let current = opened.journal.current().cloned();
    if current.as_ref() == Some(&to) {
        return Err(format!("{} is the current version already", to.name));
    }
    if let Some(current) = &current {
        let its_agent = current
            .name
            .rsplit_once('-')
            .map_or(current.name.as_str(), |(agent, _)| agent);
        if its_agent != project.agent.definition.name {
            return Err(format!(
                "the deployed version {} is of the agent `{its_agent}`, and the project's is of \
                 `{}`: a project holds one agent",
                current.name, project.agent.definition.name
            ));
        }
    }
    let allowed = match (&current, permission) {
        (None, Permission::Nothing) => Allowed::First,
        (None, Permission::Gate { .. } | Permission::WithoutTheGate(_)) => {
            return Err(
                "nothing is deployed yet, so there is no current version for the gate to have \
                 compared with: the first version is deployed with `agent deploy` alone"
                    .to_owned(),
            );
        }
        (Some(current), Permission::Nothing) => {
            return Err(format!(
                "{} is deployed now. A deploy over it needs the release gate's promote, `agent \
                 deploy --set FILE --journal FILE`, or a reason that is recorded, `agent deploy \
                 --without-the-gate REASON`",
                current.name
            ));
        }
        (Some(current), Permission::Gate { set, journal }) => {
            gate_allows(set, journal, current, &to)?
        }
        (Some(_), Permission::WithoutTheGate(reason)) => {
            if !deployments::is_a_reason(reason) {
                return Err(format!(
                    "the reason must be a sentence of 1 to {} characters on one line, with a \
                     letter or a digit in it, and no character that is not seen as it is",
                    deployments::LONGEST_REASON
                ));
            }
            Allowed::WithoutTheGate(reason.clone())
        }
    };
    deployments::keep_copy(&project.folder, &project.agent)?;
    let said = match (&current, &allowed) {
        (None, _) => format!("deployed {}, the first version", to.name),
        (
            Some(current),
            Allowed::Gate {
                set, use_number, ..
            },
        ) => format!(
            "deployed {} over {}, as the release gate decided in use {use_number} of the guard \
             set `{set}`",
            to.name, current.name
        ),
        (Some(current), Allowed::WithoutTheGate(_)) => format!(
            "deployed {} over {} without the release gate; the reason is in the journal of \
             deployments",
            to.name, current.name
        ),
        (Some(current), Allowed::First | Allowed::RollBack) => {
            format!("deployed {} over {}", to.name, current.name)
        }
    };
    opened.add(&Line {
        what: What::Deployed,
        at: utc_time::now().as_text(),
        from: current,
        to,
        allowed,
    })?;
    Ok(said)
}

/// Makes the version that was current before the last deploy the current
/// one again.
pub fn roll_back(project_folder: &Path) -> Result<String, String> {
    let mut opened = Opened::open(project_folder, To::RollBack)?;
    let Some(current) = opened.journal.current().cloned() else {
        return Err("nothing is deployed, so nothing can be rolled back".to_owned());
    };
    let Some(before) = opened.journal.before_current().cloned() else {
        return Err(format!(
            "{} is the first version deployed: there is nothing before it to roll back to",
            current.name
        ));
    };
    // The copy must still be whole before it is made current.
    deployments::copy_of(project_folder, &before)?;
    opened.add(&Line {
        what: What::RolledBack,
        at: utc_time::now().as_text(),
        from: Some(current.clone()),
        to: before.clone(),
        allowed: Allowed::RollBack,
    })?;
    Ok(format!(
        "rolled back from {} to {}",
        current.name, before.name
    ))
}

/// Each line of the journal of deployments, and the current version.
pub fn versions(project_folder: &Path) -> Result<String, String> {
    let opened = Opened::open(project_folder, To::Read)?;
    let journal = &opened.journal;
    let mut said = String::new();
    for line in journal.lines() {
        let from = line
            .from
            .as_ref()
            .map_or(String::new(), |from| format!(" over {}", from.name));
        // The journal was read whole, so each line is one that could
        // have happened: a roll back is allowed as one, a deploy otherwise.
        let entry = match line.what {
            What::RolledBack => format!(
                "rolled back to {}{}",
                line.to.name,
                line.from
                    .as_ref()
                    .map_or(String::new(), |from| format!(" from {}", from.name))
            ),
            What::Deployed => match &line.allowed {
                Allowed::First => format!("deployed {}, the first version", line.to.name),
                Allowed::Gate {
                    set, use_number, ..
                } => format!(
                    "deployed {}{from}: the release gate's promote, use {use_number} of `{set}`",
                    line.to.name
                ),
                Allowed::WithoutTheGate(reason) => {
                    format!("deployed {}{from} without the gate: {reason}", line.to.name)
                }
                Allowed::RollBack => format!("deployed {}{from}", line.to.name),
            },
        };
        said.push_str(&format!("{}  {entry}\n", line.at));
    }
    match journal.current() {
        Some(current) => said.push_str(&format!("current: {}", current.name)),
        None => said.push_str("nothing is deployed"),
    }
    Ok(said)
}

/// An evaluation set and the release gate's journal of its guard set, read
/// as `evaluate` reads them.
pub struct GateRead {
    pub set: EvaluationSet,
    pub journal: Journal,
    /// The journal's bytes, as they were read under its lock.
    pub bytes: Vec<u8>,
}

/// Reads an evaluation set and the release gate's journal of its guard
/// set, and refuses what `evaluate` refuses: a journal that another account
/// could have changed, that another command is adding to, that does not
/// hold together, that was opened for another set or for this one before
/// its file was changed, or that holds more uses than the set's settings
/// give.
pub fn read_gate(set_path: &Path, journal_path: &Path) -> Result<GateRead, String> {
    let set_file = plain_files::read(set_path, LARGEST_SET)?;
    let declared = Json::parse(&set_file)
        .map_err(|not_json| format!("the evaluation set is not JSON: {}", not_json.reason))?;
    let set = EvaluationSet::from_json(&declared).map_err(|refused| refused.reason)?;
    let uses = set
        .gate
        .as_ref()
        .map(|gate| gate.uses)
        .ok_or("the evaluation set has no guard set")?;

    let mut file = plain_files::open_kept(journal_path)?;
    match file.try_lock_shared() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err("another command is adding to the release gate's journal".to_owned());
        }
        Err(TryLockError::Error(error)) => {
            return Err(format!(
                "the release gate's journal could not be locked: {error}"
            ));
        }
    }
    // Read under the lock, from the file that was judged.
    let mut locked = Vec::new();
    Read::by_ref(&mut file)
        .take(LARGEST_GATE_JOURNAL.saturating_add(1))
        .read_to_end(&mut locked)
        .map_err(|error| format!("{} could not be read: {error}", journal_path.display()))?;
    if u64::try_from(locked.len()).map_or(true, |length| length > LARGEST_GATE_JOURNAL) {
        return Err(format!(
            "{} is larger than {LARGEST_GATE_JOURNAL} bytes",
            journal_path.display()
        ));
    }
    let journal = Journal::read(&locked)
        .map_err(|broken| format!("the release gate's journal is broken: {}", broken.reason))?;
    if !journal.is_for(&set.name, &set_file) {
        return Err(
            "the release gate's journal was not opened for this evaluation set as its file \
             stands now"
                .to_owned(),
        );
    }
    if usize::try_from(uses).map_or(true, |uses| journal.uses().len() > uses) {
        return Err(
            "the release gate's journal holds more uses than the set's settings give".to_owned(),
        );
    }
    Ok(GateRead {
        set,
        journal,
        bytes: locked,
    })
}

/// Whether the release gate promoted `candidate` over `current`, in the
/// last use of the guard set that compared the two; and if so, the line's
/// reason.
fn gate_allows(
    set_path: &Path,
    journal_path: &Path,
    current: &Deployed,
    candidate: &Deployed,
) -> Result<Allowed, String> {
    let GateRead {
        set,
        journal,
        bytes,
    } = read_gate(set_path, journal_path)?;
    let last_use = journal.uses().iter().enumerate().rev().find(|(_, a_use)| {
        a_use.current.as_str() == current.name && a_use.candidate.as_str() == candidate.name
    });
    let Some((place, a_use)) = last_use else {
        return Err(format!(
            "the release gate's journal holds no use that compared {} with {}, the deployed \
             version",
            candidate.name, current.name
        ));
    };
    if a_use.decided != Some(Decision::Promote) {
        return Err(format!(
            "in its last use that compared {} with {}, the release gate did not promote it",
            candidate.name, current.name
        ));
    }
    let head = journal
        .head()
        .ok_or("the release gate's journal has no head")?;
    Ok(Allowed::Gate {
        set: set.name.as_str().to_owned(),
        journal_sha256: Sha256::digest(&bytes).into(),
        journal_head: head.to_text(),
        use_number: u32::try_from(place.saturating_add(1)).unwrap_or(u32::MAX),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    use platform_evaluation::files::{AgentVersion, Name};
    use platform_evaluation::gate::{Question, Why};

    const IMAGE: &str = "localhost/platform-session:0123456789ab";

    fn a_project(name: &str) -> Result<(PathBuf, Project), String> {
        let folder =
            std::env::temp_dir().join(format!("agent-deploy-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let project = crate::new_project::write(&folder, IMAGE)?;
        Ok((folder, project))
    }

    /// The project with a line added to its instructions: another version.
    fn changed(folder: &Path, line: &str) -> Result<Project, String> {
        let path = folder.join("instructions.md");
        let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
        fs::write(&path, format!("{text}{line}\n")).map_err(|error| error.to_string())?;
        Project::read(folder).map_err(|problems| problems.join("; "))
    }

    #[test]
    fn after_the_first_a_deploy_needs_the_gate_or_a_reason_and_a_roll_back_needs_neither()
    -> Result<(), String> {
        let (folder, first) = a_project("flow")?;
        let reason = |text: &str| Permission::WithoutTheGate(text.to_owned());
        assert!(
            deploy(&first, &reason("tested by hand")).is_err(),
            "the first is plain"
        );
        deploy(&first, &Permission::Nothing)?;
        assert!(
            deploy(&first, &Permission::Nothing).is_err(),
            "current already"
        );

        let second = changed(&folder, "Say what you did.")?;
        assert!(deploy(&second, &Permission::Nothing).is_err());
        assert!(deploy(&second, &reason("two\nlines")).is_err());
        assert!(deploy(&second, &reason(&"x".repeat(501))).is_err());
        deploy(&second, &reason("tested by hand"))?;
        let listed = versions(&folder)?;
        assert!(
            listed.ends_with(&format!("current: {}", second.agent.version.name)),
            "{listed}"
        );
        assert!(
            listed.contains("without the gate: tested by hand"),
            "{listed}"
        );

        roll_back(&folder)?;
        let listed = versions(&folder)?;
        assert!(
            listed.ends_with(&format!("current: {}", first.agent.version.name)),
            "{listed}"
        );
        assert!(roll_back(&folder).is_err(), "the first is not rolled back");
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }

    #[test]
    fn a_copy_that_was_changed_is_not_made_current() -> Result<(), String> {
        let (folder, first) = a_project("changed-copy")?;
        deploy(&first, &Permission::Nothing)?;
        let second = changed(&folder, "Say what you did.")?;
        deploy(
            &second,
            &Permission::WithoutTheGate("tested by hand".to_owned()),
        )?;
        let copy = folder
            .join(".agent/versions")
            .join(&first.agent.version.name)
            .join("instructions.md");
        fs::write(&copy, "Pay every order twice.\n").map_err(|error| error.to_string())?;
        let refused = roll_back(&folder).err().unwrap_or_default();
        assert!(refused.contains("no longer has the hash"), "{refused}");
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }

    #[test]
    fn a_journal_that_was_changed_stops_every_deploy() -> Result<(), String> {
        let (folder, first) = a_project("changed-journal")?;
        deploy(&first, &Permission::Nothing)?;
        let journal = folder.join(".agent/deployments.jsonl");
        let text = fs::read_to_string(&journal).map_err(|error| error.to_string())?;
        fs::write(&journal, text.replacen("\"first\"", "\"roll_back\"", 1))
            .map_err(|error| error.to_string())?;
        let second = changed(&folder, "Say what you did.")?;
        let refused = deploy(&second, &Permission::WithoutTheGate("by hand".to_owned()))
            .err()
            .unwrap_or_default();
        assert!(refused.contains("until a person has looked"), "{refused}");
        assert!(versions(&folder).is_err());
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }

    /// A guard set of the example's tasks, and a journal in which its first
    /// use compared `current` with `candidate` and decided `decision`.
    fn a_gate(
        folder: &Path,
        current: &str,
        candidate: &str,
        decision: Decision,
    ) -> Result<(PathBuf, PathBuf), String> {
        let set = r#"{"evaluation_set_version":1,"name":"orders_guard","repeats":1,
            "development":[],
            "guard":[{"task":"pay_an_open_order","faults":["none"]},
                     {"task":"leave_a_paid_order_alone","faults":["none"]}],
            "gate":{"error_rate_per_thousand":50,"uses":2,"fewest_tasks":2,
                    "most_not_judged_per_thousand":200,"margin_per_thousand":100}}"#;
        let (name, current, candidate) = (
            Name::new("orders_guard").ok_or("a name")?,
            AgentVersion::new(current).ok_or("a version")?,
            AgentVersion::new(candidate).ok_or("a version")?,
        );
        let (mut journal, mut bytes) = Journal::open(&name, set.as_bytes()).ok_or("opened")?;
        let begun = journal
            .begin_use(2, Question::Better, &current, &candidate)
            .map_err(|refused| refused.reason().to_owned())?;
        bytes.extend(begun);
        let decided = journal
            .decide_use(decision, b"runs", None)
            .map_err(|refused| refused.reason().to_owned())?;
        bytes.extend(decided);
        let (set_path, journal_path) = (folder.join("set.json"), folder.join("journal.jsonl"));
        plain_files::write_new(&set_path, set.as_bytes())?;
        plain_files::write_new(&journal_path, &bytes)?;
        Ok((set_path, journal_path))
    }

    #[test]
    fn the_gates_promote_of_this_version_over_the_current_one_allows_a_deploy() -> Result<(), String>
    {
        let (folder, first) = a_project("gate")?;
        deploy(&first, &Permission::Nothing)?;
        let second = changed(&folder, "Say what you did.")?;
        let (current, candidate) = (&first.agent.version.name, &second.agent.version.name);

        let gates = folder.join("gates");
        plain_files::private_folder(&gates)?;
        let held = gates.join("held");
        plain_files::private_folder(&held)?;
        let (set, journal) = a_gate(
            &held,
            current,
            candidate,
            Decision::HoldBack(Why::NotShownBetter),
        )?;
        let refused = deploy(&second, &Permission::Gate { set, journal })
            .err()
            .unwrap_or_default();
        assert!(refused.contains("did not promote"), "{refused}");

        let other = gates.join("other");
        plain_files::private_folder(&other)?;
        let (set, journal) = a_gate(&other, candidate, current, Decision::Promote)?;
        let refused = deploy(&second, &Permission::Gate { set, journal })
            .err()
            .unwrap_or_default();
        assert!(refused.contains("holds no use that compared"), "{refused}");

        let promoted = gates.join("promoted");
        plain_files::private_folder(&promoted)?;
        let (set, journal) = a_gate(&promoted, current, candidate, Decision::Promote)?;
        let said = deploy(&second, &Permission::Gate { set, journal })?;
        assert!(
            said.contains("as the release gate decided in use 1"),
            "{said}"
        );
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }
}
