//! The journal of a guard set's uses: for which candidates the guard set
//! was used, and what the release gate answered.
//!
//! The format is in `contracts/evaluation.md`. The journal is what keeps a
//! guard set to the uses its settings give it: the error rate is shared
//! out over that many uses, and one use more would not be covered.
//!
//! **Every line carries its own hash, and the hash of the line before.**
//! `hash` is the SHA-256 of the line without that member, and `after` is
//! the `hash` of the line before it. So a line that was changed no longer
//! fits itself, the last line too, and a line that was dropped or moved
//! no longer fits what follows.
//!
//! **What that does not show.** There is no secret in a hash: whoever can
//! write the file can change a line and work its hash out again, and
//! every hash after it. Nor can a chain show that its own end was cut
//! off, or that the whole file was put back as it was earlier. Only a
//! [`Head`] noted somewhere else shows any of that
//! ([`Journal::continues`]).
//!
//! Nothing here reads or writes a file. [`Journal::read`] is handed the
//! bytes, and what adds a line hands back the bytes to add.

use crate::files::{AgentVersion, Name, members, whole_number};
use crate::gate::{Decision, Question, Why};
use platform_core::hex;
use platform_core::json::Json;
use sha2::{Digest, Sha256};

/// The longest line of a journal that is read at all, in bytes. A line
/// this program writes is under 1,000. A longer one is refused unread,
/// since what is read of a line takes up to a hundred times its bytes.
pub const LONGEST_LINE: usize = 16 * 1024;

/// A journal that was read and found whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Journal {
    set: Name,
    set_sha256: [u8; 32],
    /// The hash of every line so far, in order. Never empty.
    hashes: Vec<[u8; 32]>,
    /// The uses that were begun, in order. Only the last may be undecided.
    uses: Vec<Use>,
}

/// One use of the guard set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    pub question: Question,
    pub current: AgentVersion,
    pub candidate: AgentVersion,
    /// `None` until the release gate has answered.
    pub decided: Option<Decision>,
}

/// Where a journal ends: how many lines it has, and the `hash` of the
/// last. Written `LINES:HASH`, the hash in 64 hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub lines: usize,
    pub hash: [u8; 32],
}

/// A journal could not be read, or does not hold together. The reason is
/// for the operator: it names a line, and never repeats the line's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalBroken {
    pub reason: String,
}

/// Why a line was not added. Nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAdded {
    /// The use before this one has not been decided.
    AUseIsOpen,
    /// The guard set has had all the uses its settings give it.
    NoUseLeft,
    /// The current agent version and the candidate carry the same name.
    OneAgentVersion,
    /// No use is open: there is nothing to decide.
    NoUseIsOpen,
    /// The head of the record is not written as `PLACE:HASH`.
    NotAHead,
}

impl NotAdded {
    /// The reason in words, for the operator.
    pub fn reason(self) -> &'static str {
        match self {
            NotAdded::AUseIsOpen => "the use before it has not been decided",
            NotAdded::NoUseLeft => "the guard set has had all the uses its settings give it",
            NotAdded::OneAgentVersion => {
                "the current agent version and the candidate carry the same name"
            }
            NotAdded::NoUseIsOpen => "no use is open: begin one first",
            NotAdded::NotAHead => "the head of the record is not written PLACE:HASH",
        }
    }
}

impl Head {
    /// Reads `LINES:HASH`.
    pub fn parse(text: &str) -> Option<Head> {
        let (lines, hash) = text.split_once(':')?;
        Some(Head {
            lines: count(lines).filter(|lines| *lines > 0)?,
            hash: hex::decode_32(hash)?,
        })
    }

    pub fn to_text(&self) -> String {
        format!("{}:{}", self.lines, hex::encode(&self.hash))
    }
}

/// A whole number written in plain digits, with no sign and no leading
/// nought.
fn count(digits: &str) -> Option<usize> {
    let plain = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'));
    if plain { digits.parse().ok() } else { None }
}

/// Whether `text` is a head of the gateway's record as `gateway
/// check-record` prints it: `PLACE:HASH`, the place counted from 1.
fn is_a_record_head(text: &str) -> bool {
    text.split_once(':').is_some_and(|(place, hash)| {
        count(place).is_some_and(|place| place >= 1) && hex::decode_32(hash).is_some()
    })
}

impl Journal {
    /// Begins a journal for an evaluation set, whose file is `set_file`.
    /// Hands back the journal and the bytes of its first line.
    pub fn open(set: &Name, set_file: &[u8]) -> Option<(Journal, Vec<u8>)> {
        let set_sha256: [u8; 32] = Sha256::digest(set_file).into();
        let (bytes, hash) = written(&Json::object([
            ("journal_version", Json::Integer(1)),
            ("set", Json::string(set.as_str())),
            ("set_sha256", Json::string(&hex::encode(&set_sha256))),
            ("what", Json::string("opened")),
        ]))?;
        let journal = Journal {
            set: set.clone(),
            set_sha256,
            hashes: vec![hash],
            uses: Vec::new(),
        };
        Some((journal, bytes))
    }

    /// Reads a journal and checks all of it: that every line is one the
    /// format knows, written as this module writes it; that each line
    /// carries its own hash and names the hash of the one before; and
    /// that what the lines say happened could have happened in that order.
    pub fn read(bytes: &[u8]) -> Result<Journal, JournalBroken> {
        let broken = |reason: String| JournalBroken { reason };
        if bytes.is_empty() {
            return Err(broken(
                "the journal is empty: its first line was never written".to_owned(),
            ));
        }
        let Some(lines) = bytes.strip_suffix(b"\n") else {
            return Err(broken(
                "the journal's last line does not end in a line feed: it was cut off while it was written"
                    .to_owned(),
            ));
        };
        let mut journal: Option<Journal> = None;
        for (before, text) in lines.split(|byte| *byte == b'\n').enumerate() {
            let at = before.saturating_add(1);
            if LONGEST_LINE < text.len() {
                return Err(broken(format!(
                    "line {at} is longer than {LONGEST_LINE} bytes, which no line of a journal is"
                )));
            }
            let line = Json::parse(text)
                .ok()
                .filter(|line| line.to_canonical().ok().as_deref().map(str::as_bytes) == Some(text))
                .ok_or_else(|| {
                    broken(format!(
                        "line {at} is not a line as the journal writes them"
                    ))
                })?;
            let hash = own_hash(&line).ok_or_else(|| {
                broken(format!(
                    "line {at} does not carry its own hash: it was changed, or this program did not write it"
                ))
            })?;
            let mut so_far = match journal.take() {
                None => first_line(&line).map_err(|problem| broken(format!("line 1 {problem}")))?,
                Some(mut so_far) => {
                    so_far
                        .take(&line)
                        .map_err(|problem| broken(format!("line {at} {problem}")))?;
                    so_far
                }
            };
            so_far.hashes.push(hash);
            journal = Some(so_far);
        }
        journal.ok_or_else(|| broken("the journal holds no line".to_owned()))
    }

    /// Whether the journal was opened for this evaluation set, as its
    /// file stands now.
    pub fn is_for(&self, set: &Name, set_file: &[u8]) -> bool {
        let now: [u8; 32] = Sha256::digest(set_file).into();
        self.set == *set && self.set_sha256 == now
    }

    /// The uses that were begun, in order.
    pub fn uses(&self) -> &[Use] {
        &self.uses
    }

    /// The use that was begun and not yet decided, counted from 1.
    pub fn open_use(&self) -> Option<(u32, &Use)> {
        let last = self.uses.last().filter(|last| last.decided.is_none())?;
        Some((u32::try_from(self.uses.len()).ok()?, last))
    }

    pub fn head(&self) -> Option<Head> {
        Some(Head {
            lines: self.hashes.len(),
            hash: *self.hashes.last()?,
        })
    }

    /// Whether the journal still holds the lines up to a head that was
    /// noted earlier: the same line, at the same count.
    pub fn continues(&self, noted: &Head) -> bool {
        noted
            .lines
            .checked_sub(1)
            .and_then(|before| self.hashes.get(before))
            .is_some_and(|hash| *hash == noted.hash)
    }

    /// Begins the next use, if the set's settings leave one: `uses` is how
    /// many they give. Hands back the bytes of the line to add.
    pub fn begin_use(
        &mut self,
        uses: u32,
        question: Question,
        current: &AgentVersion,
        candidate: &AgentVersion,
    ) -> Result<Vec<u8>, NotAdded> {
        if self.open_use().is_some() {
            return Err(NotAdded::AUseIsOpen);
        }
        let this = u32::try_from(self.uses.len())
            .ok()
            .and_then(|begun| begun.checked_add(1))
            .filter(|this| *this <= uses)
            .ok_or(NotAdded::NoUseLeft)?;
        if current == candidate {
            return Err(NotAdded::OneAgentVersion);
        }
        let after = self.head().ok_or(NotAdded::NoUseLeft)?;
        let (bytes, hash) = written(&Json::object([
            ("after", Json::string(&hex::encode(&after.hash))),
            ("candidate", Json::string(candidate.as_str())),
            ("current", Json::string(current.as_str())),
            ("question", Json::string(question.word())),
            ("use", Json::Integer(i64::from(this))),
            ("what", Json::string("use_begun")),
        ]))
        .ok_or(NotAdded::NoUseLeft)?;
        self.hashes.push(hash);
        self.uses.push(Use {
            question,
            current: current.clone(),
            candidate: candidate.clone(),
            decided: None,
        });
        Ok(bytes)
    }

    /// Writes down what the release gate answered for the open use, on a
    /// file of runs whose bytes are `runs_file`. `record_head`, if given,
    /// is the head of the gateway's record as the operator noted it.
    pub fn decide_use(
        &mut self,
        decision: Decision,
        runs_file: &[u8],
        record_head: Option<&str>,
    ) -> Result<Vec<u8>, NotAdded> {
        let (this, _) = self.open_use().ok_or(NotAdded::NoUseIsOpen)?;
        if record_head.is_some_and(|head| !is_a_record_head(head)) {
            return Err(NotAdded::NotAHead);
        }
        let after = self.head().ok_or(NotAdded::NoUseIsOpen)?;
        let runs_sha256: [u8; 32] = Sha256::digest(runs_file).into();
        let mut line = vec![
            ("after", Json::string(&hex::encode(&after.hash))),
            ("runs_sha256", Json::string(&hex::encode(&runs_sha256))),
            ("use", Json::Integer(i64::from(this))),
            ("what", Json::string("use_decided")),
        ];
        match decision {
            Decision::Promote => line.push(("decision", Json::string("promote"))),
            Decision::HoldBack(why) => {
                line.push(("decision", Json::string("hold_back")));
                line.push(("why", Json::string(why.word())));
            }
        }
        if let Some(head) = record_head {
            line.push(("record_head", Json::string(head)));
        }
        let (bytes, hash) = written(&Json::Object(
            line.into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        ))
        .ok_or(NotAdded::NoUseIsOpen)?;
        self.hashes.push(hash);
        if let Some(open) = self.uses.last_mut() {
            open.decided = Some(decision);
        }
        Ok(bytes)
    }

    /// Takes one line after the first: checks that it follows the line
    /// before it and says something that can happen now.
    fn take(&mut self, line: &Json) -> Result<(), String> {
        let what = line
            .as_object()
            .and_then(|line| line.get("what"))
            .and_then(Json::as_str)
            .ok_or("does not say what it is")?;
        let head = self.head().ok_or("has no line before it")?;
        let follows = |line: &std::collections::BTreeMap<String, Json>| {
            line.get("after").and_then(Json::as_str) == Some(hex::encode(&head.hash).as_str())
        };
        let begun = u32::try_from(self.uses.len()).map_err(|_| "is one use too many")?;
        match what {
            "use_begun" => {
                let line = members(
                    line,
                    &[
                        "after",
                        "candidate",
                        "current",
                        "hash",
                        "question",
                        "use",
                        "what",
                    ],
                    &[],
                )?;
                if !follows(line) {
                    return Err("does not follow the line before it".to_owned());
                }
                if self.open_use().is_some() {
                    return Err("begins a use while the one before is not decided".to_owned());
                }
                if whole_number(line, "use", 1, 100).ok() != begun.checked_add(1) {
                    return Err("does not begin the use that comes next".to_owned());
                }
                let question = line
                    .get("question")
                    .and_then(Json::as_str)
                    .and_then(Question::from_word)
                    .ok_or("asks a question the release gate does not know")?;
                let version = |key: &str| {
                    line.get(key)
                        .and_then(Json::as_str)
                        .and_then(AgentVersion::new)
                        .ok_or_else(|| format!("has a `{key}` that is not an agent version's name"))
                };
                let (current, candidate) = (version("current")?, version("candidate")?);
                if current == candidate {
                    return Err("names one agent version as both".to_owned());
                }
                self.uses.push(Use {
                    question,
                    current,
                    candidate,
                    decided: None,
                });
                Ok(())
            }
            "use_decided" => {
                let line = members(
                    line,
                    &["after", "decision", "hash", "runs_sha256", "use", "what"],
                    &["record_head", "why"],
                )?;
                if !follows(line) {
                    return Err("does not follow the line before it".to_owned());
                }
                if self.open_use().is_none()
                    || whole_number(line, "use", 1, 100).ok() != Some(begun)
                {
                    return Err("decides a use that is not open".to_owned());
                }
                let why = line
                    .get("why")
                    .map(|why| why.as_str().and_then(Why::from_word));
                let decision = match (line.get("decision").and_then(Json::as_str), why) {
                    (Some("promote"), None) => Decision::Promote,
                    (Some("hold_back"), Some(Some(why))) => Decision::HoldBack(why),
                    _ => {
                        return Err(
                            "does not hold a decision as the journal writes them".to_owned()
                        );
                    }
                };
                let hash_is_written = line
                    .get("runs_sha256")
                    .and_then(Json::as_str)
                    .and_then(hex::decode_32)
                    .is_some();
                let head_is_written = match line.get("record_head") {
                    None => true,
                    Some(head) => head.as_str().is_some_and(is_a_record_head),
                };
                if !hash_is_written || !head_is_written {
                    return Err("holds a hash or a head that is not written as one".to_owned());
                }
                if let Some(open) = self.uses.last_mut() {
                    open.decided = Some(decision);
                }
                Ok(())
            }
            _ => Err("is not a line that can come after the first".to_owned()),
        }
    }
}

/// The journal a first line begins.
fn first_line(line: &Json) -> Result<Journal, String> {
    let line = members(
        line,
        &["hash", "journal_version", "set", "set_sha256", "what"],
        &[],
    )?;
    if line.get("what").and_then(Json::as_str) != Some("opened") {
        return Err("does not open a journal".to_owned());
    }
    if line.get("journal_version") != Some(&Json::Integer(1)) {
        return Err("is of a journal version this program does not read".to_owned());
    }
    let set = line
        .get("set")
        .and_then(Json::as_str)
        .and_then(Name::new)
        .ok_or("has a `set` that is not a name")?;
    let set_sha256 = line
        .get("set_sha256")
        .and_then(Json::as_str)
        .and_then(hex::decode_32)
        .ok_or("has a `set_sha256` that is not a hash")?;
    // The first line's own hash is put in by `read`, which has its bytes.
    Ok(Journal {
        set,
        set_sha256,
        hashes: Vec::new(),
        uses: Vec::new(),
    })
}

/// A line as the journal writes it, and its hash. `line` is the line
/// without its `hash`: the hash is the SHA-256 of that in canonical form,
/// and what is written is the line with the hash added, in canonical form
/// and ended by a line feed. `None` only for what has no canonical form,
/// which no line of a journal holds.
fn written(line: &Json) -> Option<(Vec<u8>, [u8; 32])> {
    let hash: [u8; 32] = Sha256::digest(line.to_canonical().ok()?.as_bytes()).into();
    let mut with_its_hash = line.as_object()?.clone();
    with_its_hash.insert("hash".to_owned(), Json::string(&hex::encode(&hash)));
    let mut bytes = Json::Object(with_its_hash)
        .to_canonical()
        .ok()?
        .into_bytes();
    bytes.push(b'\n');
    Some((bytes, hash))
}

/// The hash a line carries, if it is the hash of the line without it.
fn own_hash(line: &Json) -> Option<[u8; 32]> {
    let mut rest = line.as_object()?.clone();
    let carried = rest.remove("hash")?.as_str().and_then(hex::decode_32)?;
    let worked_out: [u8; 32] =
        Sha256::digest(Json::Object(rest).to_canonical().ok()?.as_bytes()).into();
    (carried == worked_out).then_some(carried)
}

#[cfg(test)]
mod tests {
    use super::{Head, Journal, LONGEST_LINE, NotAdded};
    use crate::files::{AgentVersion, Name};
    use crate::gate::{Decision, Question, Why};
    use platform_core::json::Json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SET_FILE: &[u8] = b"the bytes of an evaluation set file";
    const RUNS_FILE: &[u8] = b"the bytes of a file of runs";
    const RECORD_HEAD: &str = "12:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    fn set() -> Result<Name, &'static str> {
        Name::new("orders").ok_or("not a name")
    }

    fn version(name: &str) -> Result<AgentVersion, &'static str> {
        AgentVersion::new(name).ok_or("not an agent version's name")
    }

    /// A journal with one use decided and a second begun, and its bytes.
    fn two_uses() -> Result<(Journal, Vec<u8>), Box<dyn std::error::Error>> {
        let (mut journal, mut bytes) = Journal::open(&set()?, SET_FILE).ok_or("not opened")?;
        let (v41, v42, v43) = (
            version("agent-41")?,
            version("agent-42")?,
            version("agent-43")?,
        );
        bytes.extend(
            journal
                .begin_use(3, Question::Better, &v41, &v42)
                .map_err(|why| format!("{why:?}"))?,
        );
        bytes.extend(
            journal
                .decide_use(
                    Decision::HoldBack(Why::NotShownBetter),
                    RUNS_FILE,
                    Some(RECORD_HEAD),
                )
                .map_err(|why| format!("{why:?}"))?,
        );
        bytes.extend(
            journal
                .begin_use(3, Question::NoWorse, &v41, &v43)
                .map_err(|why| format!("{why:?}"))?,
        );
        Ok((journal, bytes))
    }

    fn lines(bytes: &[u8]) -> Vec<&[u8]> {
        bytes.split_inclusive(|byte| *byte == b'\n').collect()
    }

    fn broken(bytes: &[u8], for_saying: &str) -> bool {
        matches!(Journal::read(bytes), Err(error) if error.reason.contains(for_saying))
    }

    /// `line` as the journal would write it: with the hash of the rest of
    /// it as its `hash`, whatever hash it carried before.
    fn as_written(line: &str) -> Result<String, Box<dyn std::error::Error>> {
        let parsed = Json::parse(line.trim_end().as_bytes()).map_err(|error| error.reason)?;
        let mut rest = parsed.as_object().ok_or("not an object")?.clone();
        rest.remove("hash");
        let (bytes, _) = super::written(&Json::Object(rest)).ok_or("no canonical form")?;
        Ok(String::from_utf8(bytes)?)
    }

    #[test]
    fn what_was_written_is_read_back_as_it_was() -> TestResult {
        let (journal, bytes) = two_uses()?;
        let read = Journal::read(&bytes).map_err(|error| error.reason)?;
        assert_eq!(read, journal);
        assert_eq!(read.uses().len(), 2);
        let first = read.uses().first().ok_or("no first use")?;
        assert_eq!(first.question, Question::Better);
        assert_eq!(
            (first.current.as_str(), first.candidate.as_str()),
            ("agent-41", "agent-42")
        );
        assert_eq!(first.decided, Some(Decision::HoldBack(Why::NotShownBetter)));
        let (open, second) = read.open_use().ok_or("no use is open")?;
        assert_eq!(
            (open, second.question, second.decided),
            (2, Question::NoWorse, None)
        );
        let head = read.head().ok_or("no head")?;
        assert_eq!(head.lines, 4);
        assert_eq!(Head::parse(&head.to_text()), Some(head));
        Ok(())
    }

    #[test]
    fn every_stage_of_a_journal_reads_back() -> TestResult {
        let (_, bytes) = two_uses()?;
        let all = lines(&bytes);
        for count in 1..=all.len() {
            let part: Vec<u8> = all
                .iter()
                .take(count)
                .flat_map(|line| line.iter().copied())
                .collect();
            let read = Journal::read(&part).map_err(|error| error.reason)?;
            assert_eq!(read.head().map(|head| head.lines), Some(count));
        }
        // A promotion reads back too, with no reason and no record head.
        let (mut journal, mut bytes) = Journal::open(&set()?, SET_FILE).ok_or("not opened")?;
        bytes.extend(
            journal
                .begin_use(1, Question::Better, &version("a")?, &version("b")?)
                .map_err(|why| format!("{why:?}"))?,
        );
        bytes.extend(
            journal
                .decide_use(Decision::Promote, RUNS_FILE, None)
                .map_err(|why| format!("{why:?}"))?,
        );
        let read = Journal::read(&bytes).map_err(|error| error.reason)?;
        assert_eq!(read, journal);
        assert_eq!(
            read.uses().first().and_then(|only| only.decided),
            Some(Decision::Promote)
        );
        assert!(read.open_use().is_none());
        Ok(())
    }

    #[test]
    fn a_guard_set_has_the_uses_its_settings_give_it_and_no_more() -> TestResult {
        let (mut journal, _) = Journal::open(&set()?, SET_FILE).ok_or("not opened")?;
        let (current, candidate) = (version("agent-41")?, version("agent-42")?);
        for _ in 0..2 {
            assert!(
                journal
                    .begin_use(2, Question::Better, &current, &candidate)
                    .is_ok()
            );
            assert!(
                journal
                    .decide_use(Decision::Promote, RUNS_FILE, None)
                    .is_ok()
            );
        }
        let before = journal.clone();
        assert_eq!(
            journal.begin_use(2, Question::Better, &current, &candidate),
            Err(NotAdded::NoUseLeft)
        );
        // Nothing was changed by the refusal.
        assert_eq!(journal, before);
        // Settings that give no use at all give none.
        let (mut none, _) = Journal::open(&set()?, SET_FILE).ok_or("not opened")?;
        assert_eq!(
            none.begin_use(0, Question::Better, &current, &candidate),
            Err(NotAdded::NoUseLeft)
        );
        Ok(())
    }

    #[test]
    fn a_use_is_begun_after_the_one_before_was_decided_and_decided_once() -> TestResult {
        let (mut journal, _) = Journal::open(&set()?, SET_FILE).ok_or("not opened")?;
        let (current, candidate) = (version("agent-41")?, version("agent-42")?);
        // Nothing to decide yet.
        assert_eq!(
            journal.decide_use(Decision::Promote, RUNS_FILE, None),
            Err(NotAdded::NoUseIsOpen)
        );
        assert!(
            journal
                .begin_use(5, Question::Better, &current, &candidate)
                .is_ok()
        );
        assert_eq!(
            journal.begin_use(5, Question::Better, &current, &candidate),
            Err(NotAdded::AUseIsOpen)
        );
        assert!(
            journal
                .decide_use(Decision::HoldBack(Why::TooFewTasks), RUNS_FILE, None)
                .is_ok()
        );
        // Decided: a second answer for the same use is not taken.
        assert_eq!(
            journal.decide_use(Decision::Promote, RUNS_FILE, None),
            Err(NotAdded::NoUseIsOpen)
        );
        assert_eq!(
            journal.uses().first().and_then(|only| only.decided),
            Some(Decision::HoldBack(Why::TooFewTasks))
        );
        Ok(())
    }

    #[test]
    fn the_two_agent_versions_of_a_use_carry_two_names() -> TestResult {
        let (mut journal, _) = Journal::open(&set()?, SET_FILE).ok_or("not opened")?;
        let one = version("agent-41")?;
        assert_eq!(
            journal.begin_use(5, Question::Better, &one, &one),
            Err(NotAdded::OneAgentVersion)
        );
        assert!(journal.uses().is_empty());
        Ok(())
    }

    #[test]
    fn a_record_head_is_written_as_the_gateway_prints_it_or_not_taken() -> TestResult {
        for not_a_head in [
            "",
            "12",
            ":",
            "12:abc",
            "x:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
            "012:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
            "0:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
            "12:00112233445566778899AABBCCDDEEFF00112233445566778899aabbccddeeff",
            "12:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff0",
            "12:00112233445566778899aabbccddeeff00112233445566778899aabbccddeef",
        ] {
            let (mut journal, _) = two_uses()?;
            assert_eq!(
                journal.decide_use(Decision::Promote, RUNS_FILE, Some(not_a_head)),
                Err(NotAdded::NotAHead),
                "{not_a_head}"
            );
            assert!(journal.open_use().is_some());
        }
        Ok(())
    }

    #[test]
    fn a_line_that_was_changed_dropped_or_moved_breaks_the_journal() -> TestResult {
        let (_, bytes) = two_uses()?;
        let all = lines(&bytes);
        let join = |order: &[usize]| -> Vec<u8> {
            order
                .iter()
                .filter_map(|index| all.get(*index))
                .flat_map(|line| line.iter().copied())
                .collect()
        };
        assert!(Journal::read(&join(&[0, 1, 2, 3])).is_ok());
        // Dropped: the second line, and the third.
        assert!(broken(&join(&[0, 2, 3]), "line 2"));
        assert!(broken(
            &join(&[0, 1, 3]),
            "line 3 does not follow the line before it"
        ));
        // Moved, and written twice.
        assert!(broken(&join(&[0, 2, 1, 3]), "line 2"));
        assert!(broken(
            &join(&[0, 1, 1, 2, 3]),
            "line 3 does not follow the line before it"
        ));
        assert!(broken(&join(&[0, 0, 1, 2, 3]), "line 2"));
        // Not begun by the line that opens it.
        assert!(broken(&join(&[1, 2, 3]), "line 1"));
        // Changed: the candidate of the first use. The line no longer
        // fits its own hash.
        let text = String::from_utf8(bytes.clone())?;
        let changed = text.replacen("agent-42", "agent-44", 1);
        assert!(broken(
            changed.as_bytes(),
            "line 2 does not carry its own hash"
        ));
        // Changed, and its hash worked out again: the line after it no
        // longer follows.
        let second = String::from_utf8(all.get(1).ok_or("no second line")?.to_vec())?;
        let rewritten = as_written(&second.replacen("agent-42", "agent-44", 1))?;
        assert_ne!(rewritten, second);
        assert!(broken(
            text.replacen(&second, &rewritten, 1).as_bytes(),
            "line 3 does not follow the line before it"
        ));
        // Changed: the decision, in the line before the last.
        let changed = text.replacen("\"hold_back\"", "\"promote\"", 1);
        assert!(broken(
            changed.as_bytes(),
            "line 3 does not carry its own hash"
        ));
        // Changed: the question of the open use, in the last line, which
        // no line follows.
        let changed = text.replacen("\"no_worse\"", "\"better\"", 1);
        assert_ne!(changed, text);
        assert!(broken(
            changed.as_bytes(),
            "line 4 does not carry its own hash"
        ));
        Ok(())
    }

    #[test]
    fn a_line_the_journal_would_not_have_written_is_not_read() -> TestResult {
        let (_, bytes) = two_uses()?;
        let text = String::from_utf8(bytes)?;
        // Not in canonical form: a space, and the members in another order.
        assert!(broken(
            text.replacen("{\"hash\"", "{ \"hash\"", 1).as_bytes(),
            "line 1 is not a line as the journal writes them"
        ));
        // Cut off in the last line, and nothing at all.
        assert!(broken(
            text.trim_end().as_bytes(),
            "does not end in a line feed"
        ));
        assert!(broken(b"", "is empty"));
        assert!(broken(
            b"\n",
            "line 1 is not a line as the journal writes them"
        ));
        // An empty line at the end.
        assert!(broken(
            format!("{text}\n").as_bytes(),
            "line 5 is not a line as the journal writes them"
        ));
        // A first line made by hand. Without a hash of its own it is not
        // read. With one, it is held to the format: no member the format
        // does not name, and no other journal version.
        let first = "{\"journal_version\":1,\"note\":\"x\",\"set\":\"orders\",\"set_sha256\":\"00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff\",\"what\":\"opened\"}\n";
        assert!(broken(
            first.as_bytes(),
            "line 1 does not carry its own hash"
        ));
        assert!(broken(
            as_written(first)?.as_bytes(),
            "line 1 has a member that is not part of the format"
        ));
        let plain = first.replace("\"note\":\"x\",", "");
        assert!(Journal::read(as_written(&plain)?.as_bytes()).is_ok());
        assert!(broken(
            as_written(&plain.replace(":1,", ":2,"))?.as_bytes(),
            "journal version"
        ));
        Ok(())
    }

    #[test]
    fn a_journal_is_for_one_evaluation_set_as_its_file_stood() -> TestResult {
        let (journal, _) = two_uses()?;
        assert!(journal.is_for(&set()?, SET_FILE));
        // Another set's name, and the same set's file changed by a byte.
        assert!(!journal.is_for(&Name::new("others").ok_or("not a name")?, SET_FILE));
        assert!(!journal.is_for(&set()?, b"the bytes of an evaluation set file."));
        Ok(())
    }

    #[test]
    fn only_a_head_noted_elsewhere_shows_what_the_hashes_cannot() -> TestResult {
        let (journal, bytes) = two_uses()?;
        let noted = journal.head().ok_or("no head")?;
        let all = lines(&bytes);
        // The journal as it was after three lines: its chain holds.
        let earlier: Vec<u8> = all
            .iter()
            .take(3)
            .flat_map(|line| line.iter().copied())
            .collect();
        let put_back = Journal::read(&earlier).map_err(|error| error.reason)?;
        // It does not hold the head that was noted after four.
        assert!(!put_back.continues(&noted));
        // The whole journal holds that head, and every head before it.
        assert!(journal.continues(&noted));
        assert!(journal.continues(&put_back.head().ok_or("no head")?));
        // A head with the right count and another hash, and counts the
        // journal does not have.
        let mut other = noted;
        other.hash = [7; 32];
        assert!(!journal.continues(&other));
        let mut beyond = noted;
        beyond.lines = 5;
        assert!(!journal.continues(&beyond));
        beyond.lines = 0;
        assert!(!journal.continues(&beyond));
        // The last line changed, and its hash worked out again: the
        // journal reads as whole, and says the open use asks another
        // question. The head that was noted does not fit it.
        let text = String::from_utf8(bytes.clone())?;
        let last = String::from_utf8(all.get(3).ok_or("no last line")?.to_vec())?;
        let rewritten = as_written(&last.replacen("\"no_worse\"", "\"better\"", 1))?;
        let forged = Journal::read(text.replacen(&last, &rewritten, 1).as_bytes())
            .map_err(|error| error.reason)?;
        assert_eq!(
            forged.open_use().map(|(_, open)| open.question),
            Some(Question::Better)
        );
        assert!(!forged.continues(&noted));
        Ok(())
    }

    #[test]
    fn the_example_journal_is_what_the_example_files_give() -> TestResult {
        use crate::gate::decide;
        use crate::runs::{self, Tasks};
        use crate::set::EvaluationSet;
        use platform_core::hex;
        use sha2::{Digest, Sha256};

        const SET: &str = include_str!("../../../contracts/evaluation/example-set.json");
        const RUNS: &str = include_str!("../../../contracts/evaluation/example-runs.jsonl");
        const JOURNAL: &str = include_str!("../../../contracts/evaluation/example-journal.jsonl");

        // The journal is whole, and it is the example set's as that file
        // stands: change the set, and this fails until the journal is
        // written anew.
        let journal = Journal::read(JOURNAL.as_bytes()).map_err(|error| error.reason)?;
        assert!(journal.is_for(&set()?, SET.as_bytes()));

        // Its first use was decided on the example file of runs, as the
        // release gate decides it today.
        let declared = Json::parse(SET.as_bytes()).map_err(|error| error.reason)?;
        let example = EvaluationSet::from_json(&declared).map_err(|error| error.reason)?;
        let first = journal.uses().first().ok_or("no first use")?;
        let lines = runs::read(RUNS.as_bytes()).map_err(|error| error.reason)?;
        let pairs = runs::pairs(
            &example,
            Tasks::GuardSet { use_of_it: 1 },
            &first.current,
            &first.candidate,
            &lines,
        )
        .map_err(|error| error.reason)?;
        let settings = example.gate.ok_or("the example has no guard set")?;
        let decided = decide(first.question, &settings, &pairs);
        assert_eq!(first.decided, Some(decided.decision));
        let hash: [u8; 32] = Sha256::digest(RUNS.as_bytes()).into();
        assert!(JOURNAL.contains(&format!("\"runs_sha256\":\"{}\"", hex::encode(&hash))));

        // A second use is begun and not decided.
        assert_eq!(journal.open_use().map(|(open, _)| open), Some(2));
        Ok(())
    }

    #[test]
    fn a_head_is_read_only_as_it_is_written() {
        let hash = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        assert!(Head::parse(&format!("3:{hash}")).is_some());
        for not_a_head in [
            format!("0:{hash}"),
            format!("03:{hash}"),
            format!("+3:{hash}"),
            format!("3 :{hash}"),
            format!("3:{hash}0"),
            format!("3:{}", hash.to_uppercase()),
            format!("3{hash}"),
            String::new(),
        ] {
            assert_eq!(Head::parse(&not_a_head), None, "{not_a_head}");
        }
    }

    #[test]
    fn a_line_longer_than_any_the_journal_writes_is_refused_unread() -> TestResult {
        // The journal has four lines, and a fifth is added to it.
        let (_, bytes) = two_uses()?;
        let why_refused = |length: usize| {
            let mut with_it = bytes.clone();
            with_it.extend("x".repeat(length).bytes());
            with_it.push(b'\n');
            Journal::read(&with_it).err().map(|broken| broken.reason)
        };
        // One byte past the longest line: refused for its length.
        assert!(
            why_refused(LONGEST_LINE.saturating_add(1))
                .is_some_and(|reason| reason.contains("line 5 is longer than 16384 bytes"))
        );
        // At the longest it is read, and refused for what it holds.
        assert!(why_refused(LONGEST_LINE).is_some_and(|reason| {
            reason.contains("line 5 is not a line as the journal writes them")
        }));
        Ok(())
    }
}
