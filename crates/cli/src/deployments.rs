//! The journal of deployments, and the copy of each version deployed
//! (`docs/decisions/0041`, items 6 to 9).
//!
//! The journal is `.agent/deployments.jsonl`: one line for each deploy and
//! each roll back, written as `evaluate` writes its journal. **Every line
//! carries its own hash and the hash of the line before**: `hash` is the
//! SHA-256 of the line in canonical form without that member, and `after`
//! the `hash` of the line before, on every line but the first. A line that
//! was changed, dropped or moved no longer fits, and nothing is deployed or
//! rolled back from a journal that does not fit until a person has looked.
//!
//! **What that does not show.** Whoever can write to `.agent/` can write a
//! new journal from its first line, with every hash worked out again. It
//! shows a mistake, not someone on the same account.
//!
//! What is deployed is a stack: each deploy puts a version on top, and each
//! roll back takes the top one off. The current version is the top one.
//! The copy of each version deployed is kept in `.agent/versions/NAME/`, as
//! it was deployed, and is used only while it still has its whole hash.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use platform_core::hex;
use platform_core::json::Json;
use platform_evaluation::files::Name;
use platform_evaluation::journal::Head;
use sha2::{Digest, Sha256};

use crate::definition;
use crate::plain_files;
use crate::project::Agent;
use crate::utc_time;

/// The journal's file, in `.agent/`.
const JOURNAL: &str = "deployments.jsonl";

/// The largest journal that is read, and its longest line. A line `agent`
/// writes is under 1,500 bytes.
const LARGEST_JOURNAL: u64 = 16 * 1024 * 1024;
const LONGEST_LINE: usize = 16 * 1024;

/// The most characters of a reason to deploy without the gate.
pub const LONGEST_REASON: usize = 500;

/// A version as it was deployed: its name and its whole hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployed {
    pub name: String,
    pub sha256: [u8; 32],
}

impl Deployed {
    pub fn of(agent: &Agent) -> Deployed {
        Deployed {
            name: agent.version.name.clone(),
            sha256: agent.version.sha256,
        }
    }
}

/// Why a line's change was allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allowed {
    /// The first deploy: nothing was current for a candidate to be
    /// compared with.
    First,
    /// The release gate's `promote`, from a use of a guard set.
    Gate {
        set: String,
        /// The SHA-256 of the guard set's journal as it was read, and its
        /// head, `LINES:HASH`.
        journal_sha256: [u8; 32],
        journal_head: String,
        use_number: u32,
    },
    /// The developer's override, and their reason.
    WithoutTheGate(String),
    /// A roll back, which never needs the gate.
    RollBack,
}

/// What a line says was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Deployed,
    RolledBack,
}

/// One line of the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub what: What,
    /// When, in UTC, as [`utc_time::UtcTime::as_text`] writes it.
    pub at: String,
    /// What was current before; `None` only for the first deploy.
    pub from: Option<Deployed>,
    pub to: Deployed,
    pub allowed: Allowed,
}

/// A journal that was read and found whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deployments {
    lines: Vec<Line>,
    /// The `hash` of the last line, if there is one.
    last_hash: Option<[u8; 32]>,
    /// What is deployed, the current version last.
    stack: Vec<Deployed>,
}

impl Deployments {
    /// Reads a journal and checks all of it: each line is written as this
    /// module writes it, carries its own hash and names the one before, and
    /// says what could have happened after the lines before it. An empty
    /// journal is one in which nothing was deployed.
    pub fn read(bytes: &[u8]) -> Result<Deployments, String> {
        let mut journal = Deployments::default();
        if bytes.is_empty() {
            return Ok(journal);
        }
        let Some(body) = bytes.strip_suffix(b"\n") else {
            return Err("the journal of deployments does not end with a line feed".to_owned());
        };
        for (place, written) in body.split(|byte| *byte == b'\n').enumerate() {
            let number = place.saturating_add(1);
            let broken = |why: &str| format!("line {number} of the journal of deployments {why}");
            if written.len() > LONGEST_LINE {
                return Err(broken("is too long to be one `agent` wrote"));
            }
            let parsed = Json::parse(written).map_err(|_| broken("is not JSON"))?;
            let Json::Object(mut members) = parsed.clone() else {
                return Err(broken("is not an object"));
            };
            if parsed.to_canonical().ok().as_deref().map(str::as_bytes) != Some(written) {
                return Err(broken("is not written as `agent` writes a line"));
            }
            let hash = members
                .remove("hash")
                .as_ref()
                .and_then(Json::as_str)
                .and_then(hex::decode_32)
                .ok_or_else(|| broken("has no hash"))?;
            if hash_of(&Json::Object(members.clone())) != Some(hash) {
                return Err(broken("does not fit its own hash: it was changed"));
            }
            let after = members.remove("after");
            // The first line has no `after` at all, of any value.
            match (journal.last_hash, after.as_ref()) {
                (None, None) => {}
                (Some(before), Some(after))
                    if after.as_str().and_then(hex::decode_32) == Some(before) => {}
                (None, Some(_)) | (Some(_), None | Some(_)) => {
                    return Err(broken(
                        "does not follow the line before it: a line was dropped, moved or added",
                    ));
                }
            }
            let line = line_from(&Json::Object(members)).map_err(|why| broken(&why))?;
            journal.follow(&line).map_err(|why| broken(&why))?;
            journal.lines.push(line);
            journal.last_hash = Some(hash);
        }
        Ok(journal)
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// The version deployed now.
    pub fn current(&self) -> Option<&Deployed> {
        self.stack.last()
    }

    /// The version a roll back would make current again.
    pub fn before_current(&self) -> Option<&Deployed> {
        self.stack.iter().rev().nth(1)
    }

    /// The bytes of a new line, if it could follow the journal as it is.
    pub fn next_line(&self, line: &Line) -> Result<Vec<u8>, String> {
        let mut checked = self.clone();
        checked.follow(line)?;
        let Json::Object(mut members) = line_as_json(line) else {
            return Err("a line could not be written".to_owned());
        };
        if let Some(before) = self.last_hash {
            members.insert("after".to_owned(), Json::string(&hex::encode(&before)));
        }
        let hash = hash_of(&Json::Object(members.clone())).ok_or("a line could not be written")?;
        members.insert("hash".to_owned(), Json::string(&hex::encode(&hash)));
        let mut bytes = Json::Object(members)
            .to_canonical()
            .map_err(|_| "a line could not be written".to_owned())?
            .into_bytes();
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Whether a line says what could happen next, and if so, has it
    /// happen to the stack.
    fn follow(&mut self, line: &Line) -> Result<(), String> {
        let current = self.stack.last();
        match (line.what, &line.allowed) {
            (What::Deployed, Allowed::First) => {
                if current.is_some() || line.from.is_some() {
                    return Err("says a first deploy, after a version was deployed".to_owned());
                }
            }
            (What::Deployed, Allowed::Gate { .. } | Allowed::WithoutTheGate(_)) => {
                if current.is_none() || line.from.as_ref() != current {
                    return Err("deploys over a version that was not the current one".to_owned());
                }
                if line.from.as_ref() == Some(&line.to) {
                    return Err("deploys the version that was current already".to_owned());
                }
            }
            (What::RolledBack, Allowed::RollBack) => {
                if current.is_none() || line.from.as_ref() != current {
                    return Err("rolls back a version that was not the current one".to_owned());
                }
                if self.before_current() != Some(&line.to) {
                    return Err("rolls back to a version that was not the one before".to_owned());
                }
            }
            (What::Deployed, Allowed::RollBack)
            | (
                What::RolledBack,
                Allowed::First | Allowed::Gate { .. } | Allowed::WithoutTheGate(_),
            ) => return Err("gives a reason that does not fit what it did".to_owned()),
        }
        match line.what {
            What::Deployed => self.stack.push(line.to.clone()),
            What::RolledBack => {
                self.stack.pop();
            }
        }
        Ok(())
    }
}

/// The SHA-256 of a value in canonical form.
fn hash_of(value: &Json) -> Option<[u8; 32]> {
    let text = value.to_canonical().ok()?;
    Some(Sha256::digest(text.as_bytes()).into())
}

fn deployed_as_json(deployed: &Deployed) -> Json {
    Json::object([
        ("version", Json::string(&deployed.name)),
        ("sha256", Json::string(&hex::encode(&deployed.sha256))),
    ])
}

fn line_as_json(line: &Line) -> Json {
    let allowed = match &line.allowed {
        Allowed::First => Json::string("first"),
        Allowed::RollBack => Json::string("roll_back"),
        Allowed::Gate {
            set,
            journal_sha256,
            journal_head,
            use_number,
        } => Json::object([(
            "gate",
            Json::object([
                ("set", Json::string(set)),
                ("journal_sha256", Json::string(&hex::encode(journal_sha256))),
                ("journal_head", Json::string(journal_head)),
                ("use", Json::Integer(i64::from(*use_number))),
            ]),
        )]),
        Allowed::WithoutTheGate(reason) => {
            Json::object([("without_the_gate", Json::string(reason))])
        }
    };
    Json::object([
        ("deployments_version", Json::Integer(1)),
        (
            "what",
            Json::string(match line.what {
                What::Deployed => "deployed",
                What::RolledBack => "rolled_back",
            }),
        ),
        ("at", Json::string(&line.at)),
        (
            "from",
            line.from.as_ref().map_or(Json::Null, deployed_as_json),
        ),
        ("to", deployed_as_json(&line.to)),
        ("allowed_by", allowed),
    ])
}

/// A line read back from its members, without `hash` and `after`.
fn line_from(value: &Json) -> Result<Line, String> {
    let members = value.as_object().ok_or("is not an object")?;
    let known = [
        "deployments_version",
        "what",
        "at",
        "from",
        "to",
        "allowed_by",
    ];
    if members.len() != known.len() || !known.iter().all(|name| members.contains_key(*name)) {
        return Err("does not have the members a line has".to_owned());
    }
    let text = |name: &str| members.get(name).and_then(Json::as_str);
    if members
        .get("deployments_version")
        .and_then(Json::as_whole_number)
        != Some(1)
    {
        return Err("is of a version of the journal this program does not know".to_owned());
    }
    let what = match text("what") {
        Some("deployed") => What::Deployed,
        Some("rolled_back") => What::RolledBack,
        Some(_) | None => return Err("says neither deployed nor rolled_back".to_owned()),
    };
    let at = text("at")
        .filter(|at| utc_time::is_written_as_text(at))
        .ok_or("does not say when, as a time in UTC")?
        .to_owned();
    let from = match members.get("from") {
        Some(Json::Null) => None,
        Some(deployed) => Some(deployed_from(deployed)?),
        None => return Err("does not say what was current before".to_owned()),
    };
    let to = deployed_from(
        members
            .get("to")
            .ok_or("does not say what became current")?,
    )?;
    let allowed = match members.get("allowed_by") {
        Some(Json::String(word)) if word == "first" => Allowed::First,
        Some(Json::String(word)) if word == "roll_back" => Allowed::RollBack,
        Some(Json::Object(reason)) if reason.len() == 1 => {
            match (reason.get("gate"), reason.get("without_the_gate")) {
                (Some(gate), None) => gate_from(gate)?,
                (None, Some(Json::String(why))) if is_a_reason(why) => {
                    Allowed::WithoutTheGate(why.clone())
                }
                (_, _) => return Err("does not say why it was allowed".to_owned()),
            }
        }
        Some(_) | None => return Err("does not say why it was allowed".to_owned()),
    };
    Ok(Line {
        what,
        at,
        from,
        to,
        allowed,
    })
}

fn deployed_from(value: &Json) -> Result<Deployed, String> {
    let members = value.as_object().ok_or("names a version wrongly")?;
    let name = members.get("version").and_then(Json::as_str);
    let sha256 = members
        .get("sha256")
        .and_then(Json::as_str)
        .and_then(hex::decode_32);
    match (members.len(), name, sha256) {
        (2, Some(name), Some(sha256)) if names_its_hash(name, &sha256) => Ok(Deployed {
            name: name.to_owned(),
            sha256,
        }),
        (_, _, _) => Err("names a version wrongly".to_owned()),
    }
}

/// Whether a version's name is an agent's name and the first twelve
/// digits of its hash.
fn names_its_hash(name: &str, sha256: &[u8; 32]) -> bool {
    let digits = hex::encode(sha256);
    name.rsplit_once('-').is_some_and(|(agent, twelve)| {
        definition::is_an_agents_name(agent) && Some(twelve) == digits.get(..12)
    })
}

fn gate_from(value: &Json) -> Result<Allowed, String> {
    let wrong = || "says wrongly which decision of the release gate allowed it".to_owned();
    let members = value.as_object().ok_or_else(wrong)?;
    let text = |name: &str| members.get(name).and_then(Json::as_str);
    match (
        members.len(),
        text("set"),
        text("journal_sha256").and_then(hex::decode_32),
        text("journal_head"),
        members
            .get("use")
            .and_then(Json::as_whole_number)
            .and_then(|number| u32::try_from(number).ok()),
    ) {
        (4, Some(set), Some(journal_sha256), Some(journal_head), Some(use_number))
            if Name::new(set).is_some()
                && Head::parse(journal_head).is_some()
                && use_number >= 1 =>
        {
            Ok(Allowed::Gate {
                set: set.to_owned(),
                journal_sha256,
                journal_head: journal_head.to_owned(),
                use_number,
            })
        }
        (_, _, _, _, _) => Err(wrong()),
    }
}

/// Whether text is a reason to deploy without the gate: a sentence of 1 to
/// 500 characters on one line, with a letter or a digit in it, and every
/// character seen as it is: no control character, no other line or
/// paragraph break, and none that is printed as nothing or turns the
/// direction of the text.
pub fn is_a_reason(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
        && text.chars().count() <= LONGEST_REASON
        && text
            .chars()
            .all(|character| character >= ' ' && !is_unseen(character))
}

/// Whether a character is not seen as it is: a control character, a line
/// or paragraph separator, or a format character that is printed as
/// nothing or turns the direction of the text.
fn is_unseen(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
        )
}

/// What a command opens the journal of deployments for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// To deploy: the journal is made if it is not there yet, and no other
    /// command of `agent` may use it meanwhile.
    Deploy,
    /// To roll back: no other command of `agent` may use it meanwhile.
    RollBack,
    /// To read: other commands may read it meanwhile, and nothing is made.
    Read,
}

/// The journal of deployments of a project, open, locked against the
/// commands that may not use it meanwhile until it is dropped, and read.
pub struct Opened {
    /// The open file; none if there is no journal and it was not opened to
    /// deploy.
    file: Option<File>,
    /// The journal's bytes as they are on disk.
    bytes: Vec<u8>,
    pub journal: Deployments,
}

impl Opened {
    /// Opens the journal in the project's `.agent/`. A project with no
    /// journal has nothing deployed; only a deploy makes one.
    pub fn open(project_folder: &Path, to: To) -> Result<Opened, String> {
        let nothing_yet = || Opened {
            file: None,
            bytes: Vec::new(),
            journal: Deployments::default(),
        };
        plain_files::is_project_folder_kept(project_folder)?;
        let folder = project_folder.join(".agent");
        if to == To::Deploy {
            plain_files::agent_folder(project_folder)?;
        } else if fs::symlink_metadata(&folder).is_err() {
            return Ok(nothing_yet());
        } else {
            plain_files::is_kept_to_this_account(&folder)?;
        }
        let path = folder.join(JOURNAL);
        if fs::symlink_metadata(&path).is_ok() {
            plain_files::is_kept_to_this_account(&path)?;
        } else if to != To::Deploy {
            return Ok(nothing_yet());
        }
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(to == To::Deploy)
            .mode(0o600)
            .open(&path)
            .map_err(|error| format!("{} could not be opened: {error}", path.display()))?;
        plain_files::is_kept_to_this_account(&path)?;
        let locked = match to {
            To::Deploy | To::RollBack => file.try_lock(),
            To::Read => file.try_lock_shared(),
        };
        match locked {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(
                    "another command of `agent` is using the journal of deployments; nothing \
                     was changed"
                        .to_owned(),
                );
            }
            Err(TryLockError::Error(error)) => {
                return Err(format!(
                    "the journal of deployments could not be locked: {error}"
                ));
            }
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(LARGEST_JOURNAL.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
        if u64::try_from(bytes.len()).map_or(true, |length| length > LARGEST_JOURNAL) {
            return Err(format!(
                "{} is larger than {LARGEST_JOURNAL} bytes",
                path.display()
            ));
        }
        let journal = Deployments::read(&bytes).map_err(|why| {
            format!("{why}. Nothing is deployed or rolled back until a person has looked")
        })?;
        Ok(Opened {
            file: Some(file),
            bytes,
            journal,
        })
    }

    /// Adds a line, if it can follow, and has it on disk before this
    /// returns.
    pub fn add(&mut self, line: &Line) -> Result<(), String> {
        let added = self.journal.next_line(line)?;
        let Some(file) = self.file.as_mut() else {
            return Err("the journal of deployments was not opened to be added to".to_owned());
        };
        file.write_all(&added)
            .and_then(|()| file.sync_all())
            .map_err(|error| format!("the journal of deployments could not be written: {error}"))?;
        // What is in memory follows what is on disk.
        self.bytes.extend_from_slice(&added);
        self.journal = Deployments::read(&self.bytes)?;
        Ok(())
    }
}

/// The folder a deployed version's copy is kept in.
fn copy_folder(project_folder: &Path, deployed: &Deployed) -> Result<PathBuf, String> {
    let versions = plain_files::agent_folder(project_folder)?.join("versions");
    plain_files::private_folder(&versions)?;
    Ok(versions.join(&deployed.name))
}

/// Keeps a copy of an agent version as it is deployed, or finds the copy
/// kept before still whole. A copy is written whole beside its place and
/// then given its name, so that no half of one is ever there under it. It
/// is called while the journal of deployments is held to deploy, so no
/// other command writes a copy meanwhile.
pub fn keep_copy(project_folder: &Path, agent: &Agent) -> Result<(), String> {
    let deployed = Deployed::of(agent);
    let folder = copy_folder(project_folder, &deployed)?;
    if fs::symlink_metadata(&folder).is_err() {
        let making = folder.with_file_name(format!(".{}-being-written", deployed.name));
        if fs::symlink_metadata(&making).is_ok() {
            // Left by a deploy that was stopped while it wrote.
            plain_files::is_kept_to_this_account(&making)?;
            fs::remove_dir_all(&making)
                .map_err(|error| format!("{} could not be removed: {error}", making.display()))?;
        }
        plain_files::private_folder(&making)?;
        plain_files::write_new(&making.join("agent.json"), &agent.definition_file)?;
        plain_files::write_new(
            &making.join(&agent.definition.instructions_file),
            agent.instructions.as_bytes(),
        )?;
        fs::rename(&making, &folder)
            .map_err(|error| format!("{} could not be made: {error}", folder.display()))?;
    }
    copy_of(project_folder, &deployed).map(|_| ())
}

/// The copy of a deployed version, if it still has its whole hash.
pub fn copy_of(project_folder: &Path, deployed: &Deployed) -> Result<Agent, String> {
    let folder = copy_folder(project_folder, deployed)?;
    plain_files::is_kept_to_this_account(&folder)?;
    plain_files::is_kept_to_this_account(&folder.join("agent.json"))?;
    let agent = Agent::read(&folder)?;
    plain_files::is_kept_to_this_account(&folder.join(&agent.definition.instructions_file))?;
    if Deployed::of(&agent) != *deployed {
        return Err(format!(
            "the copy of {} in {} no longer has the hash it was deployed with; it is not used",
            deployed.name,
            folder.display()
        ));
    }
    Ok(agent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(name: &str, byte: u8) -> Deployed {
        let sha256 = [byte; 32];
        Deployed {
            name: format!("{name}-{}", hex::encode(&sha256).get(..12).unwrap_or("")),
            sha256,
        }
    }

    fn line(what: What, from: Option<Deployed>, to: Deployed, allowed: Allowed) -> Line {
        Line {
            what,
            at: "2026-12-09T08:00:00Z".to_owned(),
            from,
            to,
            allowed,
        }
    }

    /// A journal of three deploys and a roll back, as bytes.
    fn three_deploys_and_a_roll_back() -> Result<(Vec<u8>, [Deployed; 3]), String> {
        let (a, b, c) = (
            version("orders", 1),
            version("orders", 2),
            version("orders", 3),
        );
        let mut journal = Deployments::default();
        let mut bytes = Vec::new();
        for next in [
            line(What::Deployed, None, a.clone(), Allowed::First),
            line(
                What::Deployed,
                Some(a.clone()),
                b.clone(),
                Allowed::Gate {
                    set: "orders_guard".to_owned(),
                    journal_sha256: [9; 32],
                    journal_head: format!("3:{}", "ab".repeat(32)),
                    use_number: 1,
                },
            ),
            line(
                What::Deployed,
                Some(b.clone()),
                c.clone(),
                Allowed::WithoutTheGate("a fix for an outage, tested by hand".to_owned()),
            ),
            line(
                What::RolledBack,
                Some(c.clone()),
                b.clone(),
                Allowed::RollBack,
            ),
        ] {
            let added = journal.next_line(&next)?;
            bytes.extend_from_slice(&added);
            journal = Deployments::read(&bytes)?;
        }
        Ok((bytes, [a, b, c]))
    }

    #[test]
    fn a_journal_is_read_back_as_it_was_written_and_says_what_is_current() -> Result<(), String> {
        let (bytes, [a, b, c]) = three_deploys_and_a_roll_back()?;
        let journal = Deployments::read(&bytes)?;
        assert_eq!(journal.lines().len(), 4);
        assert_eq!(journal.current(), Some(&b));
        assert_eq!(journal.before_current(), Some(&a));
        assert!(journal.lines().iter().any(|line| line.to == c));
        assert_eq!(Deployments::read(b"")?.current(), None);
        Ok(())
    }

    #[test]
    fn a_line_changed_dropped_or_moved_is_seen() -> Result<(), String> {
        let (bytes, _) = three_deploys_and_a_roll_back()?;
        let text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
        let lines: Vec<&str> = text.lines().collect();
        let joined = |chosen: &[&str]| format!("{}\n", chosen.join("\n"));

        let changed = text.replacen("tested by hand", "tested by no one", 1);
        assert!(Deployments::read(changed.as_bytes()).is_err());
        let dropped = joined(&[
            lines.first().copied().unwrap_or(""),
            lines.get(2).copied().unwrap_or(""),
        ]);
        assert!(Deployments::read(dropped.as_bytes()).is_err());
        let moved = joined(&[
            lines.get(1).copied().unwrap_or(""),
            lines.first().copied().unwrap_or(""),
        ]);
        assert!(Deployments::read(moved.as_bytes()).is_err());
        let respaced = text.replacen("\":\"", "\": \"", 1);
        assert!(Deployments::read(respaced.as_bytes()).is_err());
        assert!(
            Deployments::read(text.trim_end().as_bytes()).is_err(),
            "no line feed at the end"
        );
        Ok(())
    }

    #[test]
    fn a_first_line_that_names_a_line_before_it_is_refused() -> Result<(), String> {
        let (bytes, _) = three_deploys_and_a_roll_back()?;
        let text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
        let first = text.lines().next().ok_or("no first line")?;
        for after in [Json::Null, Json::Integer(5), Json::string(&"ab".repeat(32))] {
            let Ok(Json::Object(mut members)) = Json::parse(first.as_bytes()) else {
                return Err("the first line is no object".to_owned());
            };
            members.remove("hash");
            members.insert("after".to_owned(), after);
            let hash = hash_of(&Json::Object(members.clone())).ok_or("no hash")?;
            members.insert("hash".to_owned(), Json::string(&hex::encode(&hash)));
            let line = Json::Object(members)
                .to_canonical()
                .map_err(|_| "not written".to_owned())?;
            assert!(
                Deployments::read(format!("{line}\n").as_bytes()).is_err(),
                "{line}"
            );
        }
        Ok(())
    }

    #[test]
    fn only_what_could_happen_next_is_written() -> Result<(), String> {
        let (bytes, [a, b, c]) = three_deploys_and_a_roll_back()?;
        let journal = Deployments::read(&bytes)?;
        let override_reason = || Allowed::WithoutTheGate("by hand".to_owned());
        // Not over a version that is not current.
        assert!(
            journal
                .next_line(&line(
                    What::Deployed,
                    Some(c.clone()),
                    a.clone(),
                    override_reason()
                ))
                .is_err()
        );
        // Not the current one again.
        assert!(
            journal
                .next_line(&line(
                    What::Deployed,
                    Some(b.clone()),
                    b.clone(),
                    override_reason()
                ))
                .is_err()
        );
        // Not a second first.
        assert!(
            journal
                .next_line(&line(What::Deployed, None, c.clone(), Allowed::First))
                .is_err()
        );
        // A roll back to the one before, and no further.
        let back = journal.next_line(&line(
            What::RolledBack,
            Some(b.clone()),
            a.clone(),
            Allowed::RollBack,
        ))?;
        let rolled = Deployments::read(&[bytes.clone(), back].concat())?;
        assert_eq!(rolled.current(), Some(&a));
        assert_eq!(rolled.before_current(), None);
        assert!(
            rolled
                .next_line(&line(
                    What::RolledBack,
                    Some(a.clone()),
                    a,
                    Allowed::RollBack
                ))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn the_example_journal_is_read_as_its_page_says() -> Result<(), String> {
        let example = include_str!("../../../contracts/deployments/example-deployments.jsonl");
        let journal = Deployments::read(example.as_bytes())?;
        assert_eq!(journal.lines().len(), 4);
        assert_eq!(
            journal.current().map(|current| current.name.as_str()),
            Some("orders-23381d5015a3")
        );
        assert_eq!(
            journal.before_current().map(|before| before.name.as_str()),
            Some("orders-74c6c875e780")
        );
        assert!(matches!(
            journal.lines().get(1).map(|line| &line.allowed),
            Some(Allowed::Gate { use_number: 1, .. })
        ));
        Ok(())
    }

    #[test]
    fn a_reason_is_a_sentence_of_at_most_500_characters() {
        assert!(is_a_reason("a fix for an outage, tested by hand"));
        assert!(is_a_reason("修正、手で試した"));
        assert!(!is_a_reason(" "));
        assert!(!is_a_reason("two\nlines"));
        assert!(is_a_reason(&"é".repeat(500)));
        assert!(!is_a_reason(&"x".repeat(501)));
        for unseen in [
            "\u{200b}",
            "ok\u{9b}2J",
            "ok\u{7f}",
            "ok\u{85}more",
            "ok\u{2028}more",
            "ok\u{202e}kcab",
            "ok\u{2066}",
            "ok\u{feff}",
            "...",
        ] {
            assert!(!is_a_reason(unseen), "{unseen:?}");
        }
    }
}
