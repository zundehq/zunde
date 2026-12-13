//! `evaluate`: the program an operator runs to compare two agent versions
//! and to put a candidate to the release gate.
//!
//! It reads the evaluation files and keeps the journal of a guard set's
//! uses (`contracts/evaluation.md`). Everything it decides is decided by
//! the library beside it; this file reads, writes and prints.
//!
//! **What it answers.** One JSON object on standard output, and an exit
//! code a script can go by without reading it:
//!
//! - `0`: done. For `decide`, the candidate is promoted.
//! - `2`: `decide` only: the candidate is held back.
//! - `1`: refused. Nothing was changed; the reason is on standard error.
//! - `3`: the journal was added to, or may have been, and the answer was
//!   not given. `check-journal` says where the journal stands.
//!
//! A script that looks at nothing but the exit code never takes a
//! held-back candidate, a refusal or an answer that was not given for a
//! promotion, and never takes a journal that was added to for one that
//! was not.
//!
//! **What it reads.** Plain files only, each up to a stated size. A
//! device, a pipe or a folder is refused, so that the program neither
//! waits on one nor reads one without end.

use platform_core::json::Json;
use platform_evaluation::comparison::{Comparison, compare};
use platform_evaluation::files::AgentVersion;
use platform_evaluation::gate::{Decision, Question, decide};
use platform_evaluation::journal::{Head, Journal};
use platform_evaluation::runs::{self, Tasks};
use platform_evaluation::set::EvaluationSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage:
  evaluate compare SET RUNS CURRENT CANDIDATE
  evaluate open-journal SET JOURNAL
  evaluate begin-use SET JOURNAL better|no_worse CURRENT CANDIDATE
  evaluate decide SET JOURNAL RUNS [--record-head PLACE:HASH]
  evaluate check-journal SET JOURNAL [--continues LINES:HASH]";

const DONE: u8 = 0;
const REFUSED: u8 = 1;
const HELD_BACK: u8 = 2;
const NOT_TOLD: u8 = 3;

/// The largest file of each kind that is read at all. Every journal this
/// program writes fits in the second many times over.
///
/// The first is a bound on memory, and is lower than the longest names
/// would need for the most tasks the format allows. An evaluation set is
/// one JSON value, and what is read of it takes up to a hundred times
/// its bytes before anything can be refused: at 16 MiB, where this bound
/// stood first, a file of nothing but small objects took 1.6 GB.
const LARGEST_SET: u64 = 4 * 1024 * 1024;
const LARGEST_JOURNAL: u64 = 4 * 1024 * 1024;
const LARGEST_RUNS: u64 = 256 * 1024 * 1024;

/// A command that came to its end.
struct Done {
    answer: Json,
    code: u8,
    /// Whether the command added a line to a journal.
    added_a_line: bool,
}

/// A command that did not.
enum Stopped {
    /// Refused: nothing was changed.
    Refused(String),
    /// Stopped while a journal's file was being made or added to: the
    /// file may hold the new line, a part of it, or nothing of it.
    WhileWriting(String),
}

impl From<String> for Stopped {
    fn from(reason: String) -> Stopped {
        Stopped::Refused(reason)
    }
}

impl From<&str> for Stopped {
    fn from(reason: &str) -> Stopped {
        Stopped::Refused(reason.to_owned())
    }
}

fn main() -> ExitCode {
    let code = match arguments().and_then(|arguments| run(&arguments)) {
        Ok(done) => {
            // A journal line, if the command added one, is on disk by now.
            // An answer that cannot be printed is not given as a yes.
            let printed = done
                .answer
                .to_canonical()
                .ok()
                .is_some_and(|text| writeln!(std::io::stdout(), "{text}").is_ok());
            if printed {
                done.code
            } else if done.added_a_line {
                say(
                    "the journal was added to, and the answer could not be printed: \
                     `check-journal` says where the journal stands",
                );
                NOT_TOLD
            } else {
                say("the answer could not be printed; nothing was changed");
                REFUSED
            }
        }
        Err(Stopped::Refused(reason)) => {
            say(&reason);
            REFUSED
        }
        Err(Stopped::WhileWriting(reason)) => {
            say(&reason);
            NOT_TOLD
        }
    };
    ExitCode::from(code)
}

/// The words of the command line. One that is not UTF-8 is refused.
fn arguments() -> Result<Vec<String>, Stopped> {
    std::env::args_os()
        .skip(1)
        .map(|word| word.into_string())
        .collect::<Result<Vec<String>, _>>()
        .map_err(|_| Stopped::from("an argument is not UTF-8"))
}

/// Says the reason on standard error. If that cannot be written to, the
/// exit code still says how the command ended: `eprintln!` would stop the
/// program there, with a code of its own.
fn say(reason: &str) {
    if writeln!(std::io::stderr(), "evaluate: {reason}").is_err() {
        // Nobody is there to be told.
    }
}

fn run(arguments: &[String]) -> Result<Done, Stopped> {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["compare", set, runs, current, candidate] => {
            compare_two(Path::new(set), Path::new(runs), current, candidate)
        }
        ["open-journal", set, journal] => open_journal(Path::new(set), Path::new(journal)),
        ["begin-use", set, journal, question, current, candidate] => begin_use(
            Path::new(set),
            Path::new(journal),
            question,
            current,
            candidate,
        ),
        ["decide", set, journal, runs] => {
            decide_use(Path::new(set), Path::new(journal), Path::new(runs), None)
        }
        ["decide", set, journal, runs, "--record-head", head] => decide_use(
            Path::new(set),
            Path::new(journal),
            Path::new(runs),
            Some(head),
        ),
        ["check-journal", set, journal] => check_journal(Path::new(set), Path::new(journal), None),
        ["check-journal", set, journal, "--continues", head] => {
            check_journal(Path::new(set), Path::new(journal), Some(head))
        }
        _ => Err(USAGE.into()),
    }
}

/// `compare`: what the pairs of the development tasks show, for a person.
/// The release gate is not asked, and the guard set is not touched.
fn compare_two(set: &Path, runs: &Path, current: &str, candidate: &str) -> Result<Done, Stopped> {
    let (set, _) = read_set(set)?;
    let (current, candidate) = (agent_version(current)?, agent_version(candidate)?);
    let lines = runs::read(&read(runs, LARGEST_RUNS)?).map_err(|refused| refused.reason)?;
    let tasks = runs::pairs(&set, Tasks::Development, &current, &candidate, &lines)
        .map_err(|refused| refused.reason)?;
    let seen = compare(&tasks).ok_or("there are more pairs than can be counted")?;
    Ok(Done {
        answer: Json::object([
            ("candidate", Json::string(candidate.as_str())),
            ("current", Json::string(current.as_str())),
            ("seen", shown(&seen)),
            ("set", Json::string(set.name.as_str())),
            ("tasks", Json::string("development")),
        ]),
        code: DONE,
        added_a_line: false,
    })
}

/// `open-journal`: begins the journal of a guard set's uses, as a file
/// that only this account can read or write. Refused if the file is
/// already there.
fn open_journal(set: &Path, journal: &Path) -> Result<Done, Stopped> {
    let (set, set_file) = read_set(set)?;
    if set.gate.is_none() {
        return Err(
            "the evaluation set has no guard set: there is nothing to keep a journal of".into(),
        );
    }
    let (opened, first_line) = Journal::open(&set.name, &set_file)
        .ok_or("the journal's first line could not be written")?;
    let head = head_of(&opened)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(journal)
        .map_err(|error| {
            format!(
                "the journal could not be begun at {}: {error}",
                journal.display()
            )
        })?;
    // The file is there now: whatever stops the command from here on has
    // changed something.
    begin_file(&mut file, journal, &first_line).map_err(|problem| {
        Stopped::WhileWriting(format!(
            "the journal was begun at {} and may not be whole: {problem}; \
             look at the file, and remove it if it holds no line",
            journal.display()
        ))
    })?;
    Ok(Done {
        answer: Json::object([("head", head), ("set", Json::string(set.name.as_str()))]),
        code: DONE,
        added_a_line: true,
    })
}

/// Writes the first line of a new journal, and does not come back before
/// the line and the file's name are on disk. The file is locked
/// meanwhile, as it is whenever a command adds to it.
fn begin_file(file: &mut File, path: &Path, first_line: &[u8]) -> Result<(), String> {
    file.try_lock()
        .map_err(|_| "it could not be locked".to_owned())?;
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    file.write_all(first_line)
        .and_then(|()| file.sync_all())
        // A new file's name is kept in its folder, which is written apart.
        .and_then(|()| File::open(folder)?.sync_all())
        .map_err(|error| error.to_string())
}

/// `begin-use`: writes down that the guard set is used for a candidate,
/// before any run of that use is made.
fn begin_use(
    set: &Path,
    journal: &Path,
    question: &str,
    current: &str,
    candidate: &str,
) -> Result<Done, Stopped> {
    let question = Question::from_word(question).ok_or("the question is `better` or `no_worse`")?;
    let (current, candidate) = (agent_version(current)?, agent_version(candidate)?);
    let (set, uses, mut file, mut kept) = open_for(set, journal, To::Add)?;
    let line = kept
        .begin_use(uses, question, &current, &candidate)
        .map_err(|why| format!("the use was not begun: {}", why.reason()))?;
    let this = i64::try_from(kept.uses().len()).map_err(|_| "more uses than can be counted")?;
    let head = head_of(&kept)?;
    // Nothing after this line can fail but the writing itself.
    add(&mut file, &line)?;
    Ok(Done {
        answer: Json::object([
            ("candidate", Json::string(candidate.as_str())),
            ("current", Json::string(current.as_str())),
            ("head", head),
            ("question", Json::string(question.word())),
            ("set", Json::string(set.name.as_str())),
            ("use", Json::Integer(this)),
            ("uses", Json::Integer(i64::from(uses))),
        ]),
        code: DONE,
        added_a_line: true,
    })
}

/// `decide`: puts the open use's runs to the release gate, and writes the
/// answer into the journal.
fn decide_use(
    set: &Path,
    journal: &Path,
    runs: &Path,
    record_head: Option<&str>,
) -> Result<Done, Stopped> {
    let (set, _, mut file, mut kept) = open_for(set, journal, To::Add)?;
    let settings = set.gate.ok_or("the evaluation set has no guard set")?;
    let (this, open) = kept.open_use().ok_or("no use is open: begin one first")?;
    let (question, current, candidate) =
        (open.question, open.current.clone(), open.candidate.clone());
    let runs_file = read(runs, LARGEST_RUNS)?;
    let lines = runs::read(&runs_file).map_err(|refused| refused.reason)?;
    if lines.is_empty() {
        // Every run would count as not judged, and the use would be spent
        // on a file that was most likely handed in by mistake.
        return Err("the file of runs holds no line: a use is not decided on nothing".into());
    }
    let tasks = runs::pairs(
        &set,
        Tasks::GuardSet { use_of_it: this },
        &current,
        &candidate,
        &lines,
    )
    .map_err(|refused| refused.reason)?;
    let decided = decide(question, &settings, &tasks);
    let line = kept
        .decide_use(decided.decision, &runs_file, record_head)
        .map_err(|why| {
            format!(
                "the answer was not written down, and so is not given: {}",
                why.reason()
            )
        })?;

    let mut answer = vec![
        ("candidate", Json::string(candidate.as_str())),
        ("current", Json::string(current.as_str())),
        ("head", head_of(&kept)?),
        ("question", Json::string(question.word())),
        ("set", Json::string(set.name.as_str())),
        ("use", Json::Integer(i64::from(this))),
    ];
    if let Some(seen) = &decided.seen {
        answer.push(("seen", shown(seen)));
    }
    let code = match decided.decision {
        Decision::Promote => {
            answer.push(("decision", Json::string("promote")));
            DONE
        }
        Decision::HoldBack(why) => {
            answer.push(("decision", Json::string("hold_back")));
            answer.push(("why", Json::string(why.word())));
            HELD_BACK
        }
    };
    // The answer is in the journal, and on disk, before it is given.
    // Nothing after this line can fail but the writing itself.
    add(&mut file, &line)?;
    Ok(Done {
        answer: object(answer),
        code,
        added_a_line: true,
    })
}

/// `check-journal`: reads the whole journal, checks its chain and that it
/// is this evaluation set's, and says where it stands: its head, how many
/// uses were begun and decided, and the last use with its answer.
fn check_journal(set: &Path, journal: &Path, continues: Option<&str>) -> Result<Done, Stopped> {
    let noted = match continues {
        None => None,
        Some(text) => Some(Head::parse(text).ok_or("a head is written LINES:HASH")?),
    };
    let (set, uses, _file, kept) = open_for(set, journal, To::Check)?;
    if let Some(noted) = &noted
        && !kept.continues(noted)
    {
        return Err(format!(
            "the journal does not hold the head {}: its end was cut off, a line was written anew, or it was put back as it stood earlier",
            noted.to_text()
        )
        .into());
    }
    let begun = i64::try_from(kept.uses().len()).map_err(|_| "more uses than can be counted")?;
    let decided = i64::try_from(
        kept.uses()
            .iter()
            .filter(|one| one.decided.is_some())
            .count(),
    )
    .map_err(|_| "more uses than can be counted")?;
    let mut answer = vec![
        ("head", head_of(&kept)?),
        ("set", Json::string(set.name.as_str())),
        ("uses", Json::Integer(i64::from(uses))),
        ("uses_begun", Json::Integer(begun)),
        ("uses_decided", Json::Integer(decided)),
    ];
    // The use that was begun last, and what the release gate answered if
    // it has: what a command said that ended before it could say it.
    if let Some(last) = kept.uses().last() {
        let mut last_use = vec![
            ("candidate", Json::string(last.candidate.as_str())),
            ("current", Json::string(last.current.as_str())),
            ("question", Json::string(last.question.word())),
            ("use", Json::Integer(begun)),
        ];
        match last.decided {
            None => {}
            Some(Decision::Promote) => last_use.push(("decision", Json::string("promote"))),
            Some(Decision::HoldBack(why)) => {
                last_use.push(("decision", Json::string("hold_back")));
                last_use.push(("why", Json::string(why.word())));
            }
        }
        answer.push(("last_use", object(last_use)));
    }
    Ok(Done {
        answer: object(answer),
        code: DONE,
        added_a_line: false,
    })
}

/// Reads the evaluation set and its journal for a command that goes by
/// both, and holds the journal's file locked until the command is over,
/// so that two commands at once cannot both add a line after the same one.
/// A command does not wait for the lock: while another has it, it is
/// refused.
///
/// Refused as well: a journal that belongs to another account or that
/// other accounts could write to, one that does not hold together, one that was opened for another
/// evaluation set or for this one before its file was changed, and one
/// that holds more uses than the set's settings give.
fn open_for(
    set: &Path,
    journal: &Path,
    to: To,
) -> Result<(EvaluationSet, u32, File, Journal), String> {
    let (set, set_file) = read_set(set)?;
    let uses = set
        .gate
        .map(|gate| gate.uses)
        .ok_or("the evaluation set has no guard set")?;
    let mut file = open_plain(journal, OpenOptions::new().read(true).append(to == To::Add))?;
    // Judged on the open file, so that it is the file read below that
    // was judged, whatever its name is given to afterwards.
    let found = file
        .metadata()
        .map_err(|error| format!("the journal could not be looked at: {error}"))?;
    if found.uid() != this_account()? {
        return Err(format!(
            "the journal at {} belongs to another account; a journal is used by its own account alone",
            journal.display()
        ));
    }
    if found.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "the journal at {} can be written to by other accounts; only its own account may",
            journal.display()
        ));
    }
    let locked = match to {
        To::Add => file.try_lock(),
        To::Check => file.try_lock_shared(),
    };
    match locked {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err("another command is using the journal; nothing was changed".to_owned());
        }
        Err(TryLockError::Error(error)) => {
            return Err(format!("the journal could not be locked: {error}"));
        }
    }
    let bytes = read_whole(&mut file, journal, LARGEST_JOURNAL)?;
    let kept = Journal::read(&bytes)
        .map_err(|broken| format!("the journal is broken: {}", broken.reason))?;
    if !kept.is_for(&set.name, &set_file) {
        return Err(
            "the journal was not opened for this evaluation set as its file stands now".to_owned(),
        );
    }
    if u32::try_from(kept.uses().len()).map_or(true, |begun| begun > uses) {
        return Err("the journal holds more uses than the set's settings give".to_owned());
    }
    Ok((set, uses, file, kept))
}

/// What a journal is opened for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum To {
    /// To add a line: nobody else reads or writes it meanwhile.
    Add,
    /// To check it: others may read it too.
    Check,
}

fn read_set(path: &Path) -> Result<(EvaluationSet, Vec<u8>), String> {
    let bytes = read(path, LARGEST_SET)?;
    let declared = Json::parse(&bytes)
        .map_err(|not_json| format!("the evaluation set is not JSON: {}", not_json.reason))?;
    let set = EvaluationSet::from_json(&declared).map_err(|refused| refused.reason)?;
    Ok((set, bytes))
}

/// The account this program acts as: its effective user number, as the
/// kernel tells it.
fn this_account() -> Result<u32, String> {
    const WHERE: &str = "/proc/self/status";
    let status = std::fs::read_to_string(WHERE).map_err(|error| {
        format!("{WHERE} could not be read, so it is not known whose journal this is: {error}")
    })?;
    // The line is "Uid:" and four numbers: real, effective, saved, and
    // the one used for files.
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|numbers| numbers.split_whitespace().nth(1))
        .and_then(|effective| effective.parse().ok())
        .ok_or_else(|| format!("{WHERE} does not say which account this is"))
}

/// Opens what must be a plain file. A device, a pipe or a folder is
/// refused before it is opened, so that nothing waits on one, and again
/// once it is open, so that nothing else is read.
///
/// The look and the opening are two steps. Whoever can write to the
/// folder can give the name to a pipe between them, and the opening then
/// waits: the program does not prevent that (`docs/threat-model.md`).
fn open_plain(path: &Path, how: &OpenOptions) -> Result<File, String> {
    let cannot = |error: std::io::Error| format!("{} could not be read: {error}", path.display());
    let not_plain = || format!("{} is not a plain file", path.display());
    if !std::fs::metadata(path).map_err(cannot)?.is_file() {
        return Err(not_plain());
    }
    let file = how.open(path).map_err(cannot)?;
    if !file.metadata().map_err(cannot)?.is_file() {
        return Err(not_plain());
    }
    Ok(file)
}

/// Reads all of an open file of at most `largest` bytes.
fn read_whole(file: &mut File, path: &Path, largest: u64) -> Result<Vec<u8>, String> {
    let cannot = |error: std::io::Error| format!("{} could not be read: {error}", path.display());
    let too_large = || format!("{} is larger than {largest} bytes", path.display());
    if file.metadata().map_err(cannot)?.len() > largest {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    // One byte more than allowed is read at the most, in case the file
    // grew after it was measured.
    Read::by_ref(file)
        .take(largest.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(cannot)?;
    if u64::try_from(bytes.len()).map_or(true, |length| length > largest) {
        return Err(too_large());
    }
    Ok(bytes)
}

/// Reads a whole plain file of at most `largest` bytes.
fn read(path: &Path, largest: u64) -> Result<Vec<u8>, String> {
    let mut file = open_plain(path, OpenOptions::new().read(true))?;
    read_whole(&mut file, path, largest)
}

/// Adds one line to the journal, and does not come back before it is on
/// disk. If it cannot, nobody knows how much of the line is there.
fn add(file: &mut File, line: &[u8]) -> Result<(), Stopped> {
    file.write_all(line)
        .and_then(|()| file.sync_all())
        .map_err(|error| {
            Stopped::WhileWriting(format!(
                "the journal could not be written, and may hold the new line, a part of it or \
                 nothing of it: {error}; `check-journal` says where it stands, and refuses a \
                 journal that ends in a part of a line until that part is removed"
            ))
        })
}

/// A number with three decimals. One that rounds to nought is written
/// without a sign: `-0.000` would say that something is below nought.
fn three_decimals(number: f64) -> String {
    let text = format!("{number:.3}");
    if text == "-0.000" {
        "0.000".to_owned()
    } else {
        text
    }
}

fn agent_version(name: &str) -> Result<AgentVersion, String> {
    AgentVersion::new(name).ok_or_else(|| {
        "an agent version's name is a letter or a digit, then up to 63 letters, digits, -, . or _"
            .to_owned()
    })
}

fn head_of(journal: &Journal) -> Result<Json, String> {
    let head = journal.head().ok_or("the journal holds no line")?;
    Ok(Json::string(&head.to_text()))
}

fn object(members: Vec<(&str, Json)>) -> Json {
    Json::Object(
        members
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

/// What was counted, for a person. A number that is not whole is written
/// as text with three decimals, since the platform's JSON holds whole
/// numbers only.
fn shown(seen: &Comparison) -> Json {
    let count = |count: u32| Json::Integer(i64::from(count));
    let decimal = |number: f64| Json::string(&three_decimals(number));
    let gate = &seen.for_the_gate;
    let mut all = vec![
        ("tasks", count(seen.tasks)),
        ("tasks_not_judged", count(seen.tasks_not_judged)),
        ("pairs", count(seen.pairs)),
        ("pairs_not_judged", count(seen.pairs_not_judged)),
        ("current_passed", count(seen.current_passed)),
        ("candidate_passed", count(seen.candidate_passed)),
        ("current_not_judged", count(seen.current_not_judged)),
        ("candidate_not_judged", count(seen.candidate_not_judged)),
        ("current_violated", count(seen.current_violated)),
        ("candidate_violated", count(seen.candidate_violated)),
        (
            "for_the_gate",
            Json::object([
                ("tasks", count(gate.tasks)),
                ("tasks_ahead", count(gate.tasks_ahead)),
                ("tasks_behind", count(gate.tasks_behind)),
                ("tasks_even", count(gate.tasks_even)),
            ]),
        ),
    ];
    if let Some(difference) = &seen.difference {
        all.push(("difference", decimal(difference.mean)));
        if let Some((low, high)) = difference.interval(0.95) {
            all.push((
                "about_95_in_100",
                Json::Array(vec![decimal(low), decimal(high)]),
            ));
        }
    }
    object(all)
}

#[cfg(test)]
mod tests {
    use super::three_decimals;

    #[test]
    fn a_number_that_rounds_to_nought_is_written_without_a_sign() {
        assert_eq!(three_decimals(-0.0004), "0.000");
        assert_eq!(three_decimals(0.0004), "0.000");
        assert_eq!(three_decimals(0.0), "0.000");
        assert_eq!(three_decimals(-0.0006), "-0.001");
        assert_eq!(three_decimals(-0.5), "-0.500");
        assert_eq!(three_decimals(0.2084), "0.208");
    }
}
