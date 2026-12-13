//! Reads the files a command names, and has the numbers counted.
//!
//! Every file is read whole or refused: a pipe or a device in the place
//! of a file is refused, so nothing is waited for, and so is a file
//! larger than its bound. An export is checked line by line as
//! `gateway rebuild` checks it, and one line that does not hold ends the
//! reading. Nothing is written, and no gateway and no store is asked.

use platform_core::json::Json;
use platform_core::record::rebuild::Rebuilding;
use platform_evaluation::files::AgentVersion;
use platform_evaluation::journal::Journal;
use platform_evaluation::runs::{self, Tasks};
use platform_evaluation::set::EvaluationSet;
use platform_stats::from_evaluation::{self, Evaluation};
use platform_stats::from_record::{self, Told};
use platform_stats::number::Family;
use std::fs::{File, Metadata, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The files a command was named.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Asked {
    /// An export of the record, as `gateway export-record` writes it.
    pub export: Option<PathBuf>,
    pub evaluation: Option<AskedEvaluation>,
    /// The journal of the guard set's uses.
    pub journal: Option<PathBuf>,
}

/// The evaluation runs of two agent versions on an evaluation set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedEvaluation {
    pub set: PathBuf,
    pub runs: PathBuf,
    pub current: String,
    pub candidate: String,
}

/// The largest file of each kind that is read at all. The first three
/// are `evaluate`'s own bounds. The fourth keeps what is held of an
/// export in memory within what `docs/decisions/0039` measured.
const LARGEST_SET: u64 = 4 * 1024 * 1024;
const LARGEST_JOURNAL: u64 = 4 * 1024 * 1024;
const LARGEST_RUNS: u64 = 256 * 1024 * 1024;
const LARGEST_EXPORT: u64 = 64 * 1024 * 1024;

/// The families of numbers, in the order they are shown: what was read
/// of the export, if one was named, and then the six, each of which says
/// so if the file it is counted from was not named.
pub fn numbers(asked: &Asked) -> Result<Vec<Family>, String> {
    let mut families = Vec::new();

    let told = asked.export.as_deref().map(told_of).transpose()?;
    let from_the_record = told.as_deref().map(Told::of);
    if let Some(told) = &from_the_record {
        families.push(from_record::the_export(told));
    }

    let set_file = asked
        .evaluation
        .as_ref()
        .map(|evaluation| read(&evaluation.set, LARGEST_SET))
        .transpose()?;
    let read_evaluation = asked
        .evaluation
        .as_ref()
        .zip(set_file.as_deref())
        .map(|(evaluation, set_file)| ReadEvaluation::of(evaluation, set_file))
        .transpose()?;
    let evaluation = read_evaluation.as_ref().map(ReadEvaluation::lent);
    let journal = match (&asked.journal, &read_evaluation, &set_file) {
        (Some(journal), Some(evaluation), Some(set_file)) => {
            Some(journal_of(journal, &evaluation.set, set_file)?)
        }
        (Some(_), _, _) => {
            return Err(
                "a journal is read beside its evaluation set: name the set with --evaluation"
                    .to_owned(),
            );
        }
        (None, _, _) => None,
    };

    families.push(match &evaluation {
        Some(evaluation) => from_evaluation::reliability(evaluation),
        None => not_named(
            "reliability",
            "No evaluation runs were named, so nothing is said of reliability.",
        ),
    });
    families.push(from_evaluation::experiments(
        evaluation.as_ref(),
        journal.as_ref(),
    ));
    let no_export = "No export of the record was named, so nothing is said here.";
    families.push(
        from_the_record
            .as_ref()
            .map_or_else(|| not_named("effects", no_export), from_record::effects),
    );
    families.push(
        from_the_record
            .as_ref()
            .map_or_else(|| not_named("security", no_export), from_record::security),
    );
    families.push(from_the_record.as_ref().map_or_else(
        || not_named("cost_and_time", no_export),
        from_record::cost_and_time,
    ));
    families.push(from_the_record.as_ref().map_or_else(
        || not_named("human_review", no_export),
        from_record::human_review,
    ));
    Ok(families)
}

/// A family whose file was not named: no number, and the reason.
fn not_named(name: &'static str, why: &str) -> Family {
    Family {
        name,
        numbers: Vec::new(),
        lacks: vec![why.to_owned()],
        not_shown: Vec::new(),
    }
}

/// What an export tells, each of its lines checked as it is read.
fn told_of(export: &Path) -> Result<Vec<Json>, String> {
    let bytes = read(export, LARGEST_EXPORT)?;
    let text =
        std::str::from_utf8(&bytes).map_err(|_| format!("{} is not UTF-8", export.display()))?;
    let mut rebuilding = Rebuilding::new();
    for (line, number) in text.lines().zip(1_u64..) {
        rebuilding
            .next(line)
            .map_err(|problem| format!("{}, line {number}: {problem}", export.display()))?;
    }
    Ok(rebuilding.told())
}

/// An evaluation set, the two agent versions, and every pair of runs the
/// set asks of each development task.
struct ReadEvaluation {
    set: EvaluationSet,
    current: AgentVersion,
    candidate: AgentVersion,
    tasks: Vec<Vec<platform_evaluation::comparison::Pair>>,
}

impl ReadEvaluation {
    fn of(asked: &AskedEvaluation, set_file: &[u8]) -> Result<ReadEvaluation, String> {
        let refused = |path: &Path, reason: String| format!("{}: {reason}", path.display());
        let declared =
            Json::parse(set_file).map_err(|_| refused(&asked.set, "is not JSON".to_owned()))?;
        let set =
            EvaluationSet::from_json(&declared).map_err(|not| refused(&asked.set, not.reason))?;
        let (current, candidate) = (
            agent_version(&asked.current)?,
            agent_version(&asked.candidate)?,
        );
        let lines = runs::read(&read(&asked.runs, LARGEST_RUNS)?)
            .map_err(|not| refused(&asked.runs, not.reason))?;
        let tasks = runs::pairs(&set, Tasks::Development, &current, &candidate, &lines)
            .map_err(|not| refused(&asked.runs, not.reason))?;
        Ok(ReadEvaluation {
            set,
            current,
            candidate,
            tasks,
        })
    }

    fn lent(&self) -> Evaluation<'_> {
        Evaluation {
            set: &self.set,
            current: &self.current,
            candidate: &self.candidate,
            tasks: &self.tasks,
        }
    }
}

fn agent_version(name: &str) -> Result<AgentVersion, String> {
    AgentVersion::new(name).ok_or_else(|| {
        "an agent version's name is a letter or a digit, then up to 63 letters, digits, -, . or _".to_owned()
    })
}

/// A journal that holds together and is this evaluation set's own. One
/// that other accounts can write to is refused, as `evaluate` refuses it:
/// what it says could be anyone's. It is judged on the open file, so that
/// it is the file read that was judged.
fn journal_of(path: &Path, set: &EvaluationSet, set_file: &[u8]) -> Result<Journal, String> {
    let (mut file, found) = opened(path, LARGEST_JOURNAL)?;
    if found.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "{} can be written to by other accounts, so what it says could be anyone's",
            path.display()
        ));
    }
    let journal = Journal::read(&whole(&mut file, path, LARGEST_JOURNAL)?)
        .map_err(|broken| format!("{}: {}", path.display(), broken.reason))?;
    if !journal.is_for(&set.name, set_file) {
        return Err(format!(
            "{} is not the journal of this evaluation set",
            path.display()
        ));
    }
    Ok(journal)
}

/// Reads a whole plain file of at most `largest` bytes.
fn read(path: &Path, largest: u64) -> Result<Vec<u8>, String> {
    let (mut file, _) = opened(path, largest)?;
    whole(&mut file, path, largest)
}

/// Linux's flag for an open that waits for nothing, `O_NONBLOCK`: 2048 on
/// x86-64 and on 64-bit ARM (`docs/facts.md`). A pipe put in the place of
/// a file between the first look and the open is then not waited on, and
/// is refused as soon as it is open. A plain file is read as ever.
const OPEN_WITHOUT_WAITING: i32 = 0o4000;

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
compile_error!("the dashboard knows Linux's O_NONBLOCK on x86-64 and 64-bit ARM alone");

/// Opens a plain file of at most `largest` bytes, and says what it is. A
/// device, a pipe or a folder is refused before it is opened, so that
/// nothing waits on one or is set going by its opening, and again once it
/// is open, so that nothing else is read. The open itself waits for
/// nothing.
fn opened(path: &Path, largest: u64) -> Result<(File, Metadata), String> {
    let cannot = |error: std::io::Error| format!("{} could not be read: {error}", path.display());
    let not_plain = || format!("{} is not a plain file", path.display());
    if !std::fs::metadata(path).map_err(cannot)?.is_file() {
        return Err(not_plain());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_WITHOUT_WAITING)
        .open(path)
        .map_err(cannot)?;
    let found = file.metadata().map_err(cannot)?;
    if !found.is_file() {
        return Err(not_plain());
    }
    if found.len() > largest {
        return Err(too_large(path, largest));
    }
    Ok((file, found))
}

/// Why a file is refused for its size.
fn too_large(path: &Path, largest: u64) -> String {
    format!("{} is larger than {largest} bytes", path.display())
}

/// The whole of an open file, if it is at most `largest` bytes.
fn whole(file: &mut File, path: &Path, largest: u64) -> Result<Vec<u8>, String> {
    let cannot = |error: std::io::Error| format!("{} could not be read: {error}", path.display());
    let mut bytes = Vec::new();
    // One byte more than allowed is read at the most, in case the file
    // grew after it was measured.
    Read::by_ref(file)
        .take(largest.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(cannot)?;
    if u64::try_from(bytes.len()).map_or(true, |length| length > largest) {
        return Err(too_large(path, largest));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::Duration;

    /// The flag is what this machine's Linux takes it for: a pipe with no
    /// writer is opened with it at once, and is no plain file.
    #[test]
    fn a_pipe_is_opened_without_waiting_and_is_no_plain_file() -> Result<(), String> {
        let folder = std::env::temp_dir().join(format!("dashboard-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let pipe = folder.join("pipe");
        let made = Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .map_err(|error| error.to_string())?;
        if !made.success() {
            return Err("mkfifo could not make a pipe".to_owned());
        }
        let (told, heard) = mpsc::channel();
        let opening = pipe.clone();
        std::thread::spawn(move || {
            let opened = OpenOptions::new()
                .read(true)
                .custom_flags(OPEN_WITHOUT_WAITING)
                .open(&opening)
                .and_then(|file| file.metadata())
                .map(|found| found.is_file());
            let _ = told.send(opened.map_err(|error| error.to_string()));
        });
        let opened = heard.recv_timeout(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&folder);
        match opened {
            Ok(Ok(false)) => Ok(()),
            Ok(Ok(true)) => Err("a pipe was taken for a plain file".to_owned()),
            Ok(Err(error)) => Err(format!("the pipe could not be opened: {error}")),
            Err(_) => Err("opening the pipe waited".to_owned()),
        }
    }

    /// `opened` refuses a pipe, and does not wait on it.
    #[test]
    fn a_pipe_in_the_place_of_a_file_is_refused() -> Result<(), String> {
        let folder = std::env::temp_dir().join(format!("dashboard-test-b-{}", std::process::id()));
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let pipe = folder.join("pipe");
        let made = Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .map_err(|error| error.to_string())?;
        let refused = made.success() && read(&pipe, 1024).is_err();
        let _ = std::fs::remove_dir_all(&folder);
        if refused {
            Ok(())
        } else {
            Err("a pipe was read".to_owned())
        }
    }
}
