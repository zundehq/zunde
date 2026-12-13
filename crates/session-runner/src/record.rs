//! The session runner's part in the record.
//!
//! The gateway is the record's only writer. The runner hands it, at its
//! operator door, the events of three sources for one session
//! (`contracts/events/README.md`):
//!
//! - its own: what it did with the sandbox, and how the command ended;
//! - the sandbox runtime's: what the runtime's log of the sandbox says;
//! - the program's: the reports the command in the sandbox printed.
//!
//! The runner says which source an event is from, and it says "the
//! program's" of everything the program printed and of nothing else. That
//! is the whole of what keeps a claim a claim: the gateway believes the
//! runner, which runs outside the sandbox, and gives each source its
//! standing.
//!
//! **Nothing here decides anything about a session.** An event that the
//! gateway does not take is said on this program's error output and is
//! then missing from the record, where the count each source keeps shows
//! the gap: every event carries its number, and the event that closes a
//! source says how many there were. The one thing here that can hold a
//! session up is the wait for the gateway's answer to a command
//! (`operator_door.rs`).

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use platform_core::json::Json;
use platform_core::record::event::HowRead;
use platform_core::record::{HandedIn, Source};
use platform_core::time::Timestamp;

use crate::operator_door::{self, NotDone};
use crate::program_output::ProgramOutput;
use crate::sandbox_log;
use crate::sandbox_runtime::{Believed, LogRead};

/// The most bytes of events sent in one command. The operator door reads
/// a command of at most 65,536 bytes; the rest is room for the command's
/// own words.
const MOST_BYTES_AT_ONCE: usize = 60_000;
/// How the gateway's answer begins when its operator door has as many
/// connections as it takes (`contracts/operator-door.md`). Nothing was
/// done, and the command is sent again.
const THE_DOOR_IS_BUSY: &str = "the operator door is busy";
/// How many times a command is sent again because the door was busy, and
/// how long the runner waits before each.
const TRIES_AT_A_BUSY_DOOR: u32 = 5;
const WAIT_AT_A_BUSY_DOOR: Duration = Duration::from_millis(200);
/// How long the runner waits, once the sandbox is down, for the end of
/// what the command printed.
const OUTPUT_ENDS_WITHIN: Duration = Duration::from_secs(5);

/// The time on this machine's clock, in milliseconds since 1970.
pub fn now() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    Timestamp::from_millis(i64::try_from(millis).unwrap_or(i64::MAX))
}

/// One source's events for the session: how far its count has got, and
/// whether the gateway still takes them.
struct Counted {
    source: Source,
    /// The number of the last event made.
    made: u64,
    /// Set when the gateway refused events of this source, or did not
    /// answer. No more are sent: they are counted and nothing else.
    refused: bool,
}

impl Counted {
    fn of(source: Source) -> Counted {
        Counted {
            source,
            made: 0,
            refused: false,
        }
    }
}

/// Hands one session's events to the gateway.
pub struct Relay<'a> {
    door: &'a Path,
    session: &'a str,
    own: Counted,
    runtime: Counted,
    program: Counted,
    /// What the command prints, kept until the sandbox is down.
    output: Option<ProgramOutput>,
    /// The sandbox runtime's log, kept until the sandbox is down.
    log: Option<LogRead>,
}

impl<'a> Relay<'a> {
    pub fn for_session(door: &'a Path, session: &'a str) -> Relay<'a> {
        Relay {
            door,
            session,
            own: Counted::of(Source::SessionRunner),
            runtime: Counted::of(Source::SandboxRuntime),
            program: Counted::of(Source::SandboxProgram),
            output: None,
            log: None,
        }
    }

    /// Hands nothing more to the gateway: it was found gone. Every event
    /// from here on is counted and not sent.
    pub fn the_gateway_is_gone(&mut self) {
        for counted in [&mut self.own, &mut self.runtime, &mut self.program] {
            counted.refused = true;
        }
    }

    /// Hands in one event of the runner's own, now.
    pub fn say(&mut self, what: HandedIn) {
        hand_in(self.door, self.session, &mut self.own, &[(now(), what)]);
    }

    /// Hands in what the program in the sandbox printed as reports. Each is
    /// recorded as a claim, and its text is not read.
    pub fn reports(&mut self, reports: Vec<(Timestamp, String)>) {
        let events: Vec<(Timestamp, HandedIn)> = reports
            .into_iter()
            .map(|(seen_at, text)| (seen_at, HandedIn::Report { text }))
            .collect();
        hand_in(self.door, self.session, &mut self.program, &events);
    }

    /// Keeps what the command prints until the sandbox is down.
    pub fn keep_the_output(&mut self, output: ProgramOutput) {
        self.output = Some(output);
    }

    /// Keeps the sandbox runtime's log of the sandbox until the sandbox is
    /// down.
    pub fn keep_the_log(&mut self, log: LogRead) {
        self.log = Some(log);
    }

    /// The last of a session, said when it has been taken down: the rest of
    /// the program's reports, what the sandbox runtime's log held, that
    /// both are closed, and whether anything of the session is left.
    ///
    /// All of it is handed in here and not sooner, so that a program that
    /// goes on printing, or a long log, never keeps a sandbox running that
    /// should be down.
    pub fn close(&mut self, nothing_left: bool, most_log_lines: u64) {
        if let Some(output) = self.output.take() {
            // With the sandbox down, nothing writes the output any more,
            // and it ends.
            let end = output.end(OUTPUT_ENDS_WITHIN);
            self.reports(output.reports_so_far());
            match end {
                Some(read) => self.say(HandedIn::SourceClosed {
                    of: Source::SandboxProgram,
                    lines: read.lines,
                    made: read.reports,
                    read: if read.broke_off {
                        HowRead::InPart
                    } else {
                        HowRead::Whole
                    },
                }),
                // An output that was not read to its end is not closed in
                // the record: nobody counted it, and the record says
                // nothing it does not know.
                None => eprintln!(
                    "session-runner: the command's output did not end in time, so the record does not say how much of it there was"
                ),
            }
        }
        if let Some(log) = self.log.take() {
            let (read, how) = match &log.believed {
                Believed::All => {
                    let read = sandbox_log::read(&log.text);
                    let how = if log.stood_still && read.lines < most_log_lines {
                        HowRead::Whole
                    } else {
                        // A log of as many records as are asked for may
                        // have had more, and one that was still growing
                        // had more to come.
                        HowRead::InPart
                    };
                    (read, how)
                }
                // The log grew while it was asked about. Events are made
                // of the lines that were shown to be records, and of no
                // line before them.
                Believed::TheseLines(lines) => {
                    let read = sandbox_log::read(lines);
                    eprintln!(
                        "session-runner: the sandbox runtime's log of this session grew while it was read. \
                         Events were made of its newest {} lines, which were shown to be the runtime's own, \
                         and of no line before them",
                        read.lines
                    );
                    (read, HowRead::InPart)
                }
                Believed::Nothing => {
                    // It could not be shown that any line of this log is
                    // the runtime's own. No event is made of it.
                    eprintln!(
                        "session-runner: the sandbox runtime's log of this session holds a record of more than one line, \
                         or changed while it was read in a way that shows nothing. A program in a sandbox can write lines \
                         into such a log, so no events were made of it"
                    );
                    let mut read = sandbox_log::read(&log.text);
                    read.events.clear();
                    (read, HowRead::NotBelieved)
                }
            };
            hand_in(self.door, self.session, &mut self.runtime, &read.events);
            self.say(HandedIn::SourceClosed {
                of: Source::SandboxRuntime,
                lines: read.lines,
                made: u64::try_from(read.events.len()).unwrap_or(u64::MAX),
                read: how,
            });
        }
        self.say(HandedIn::SessionTakenDown { nothing_left });
    }
}

/// Hands in events of one source, in commands of a size the operator door
/// takes. The source's count goes on for every event, taken or not.
fn hand_in(door: &Path, session: &str, counted: &mut Counted, events: &[(Timestamp, HandedIn)]) {
    let mut at_once: Vec<Json> = Vec::new();
    let mut bytes = 0usize;
    for (seen_at, what) in events {
        counted.made = counted.made.saturating_add(1);
        if counted.refused {
            continue;
        }
        let event = what.to_hand_in(counted.made, *seen_at);
        let size = event
            .to_canonical()
            .map_or(MOST_BYTES_AT_ONCE, |text| text.len().saturating_add(1));
        if !at_once.is_empty() && bytes.saturating_add(size) > MOST_BYTES_AT_ONCE {
            send(door, session, counted, std::mem::take(&mut at_once));
            bytes = 0;
        }
        if !counted.refused {
            bytes = bytes.saturating_add(size);
            at_once.push(event);
        }
    }
    if !at_once.is_empty() && !counted.refused {
        send(door, session, counted, at_once);
    }
}

/// Sends one command's worth of events. If the gateway does not take them,
/// says so once and sends no more of this source.
fn send(door: &Path, session: &str, counted: &mut Counted, events: Vec<Json>) {
    let how_many = events.len();
    let mut tries = 0u32;
    let not_done = loop {
        match operator_door::record_events(door, session, counted.source.name(), events.clone()) {
            Ok(()) => return,
            Err(NotDone::Refused(why))
                if why.starts_with(THE_DOOR_IS_BUSY) && tries < TRIES_AT_A_BUSY_DOOR =>
            {
                tries = tries.saturating_add(1);
                std::thread::sleep(WAIT_AT_A_BUSY_DOOR);
            }
            Err(not_done) => break not_done,
        }
    };
    counted.refused = true;
    eprintln!(
        "session-runner: the gateway did not take {how_many} event(s) of the source {} for the record, \
         and no more of that source are sent: {}",
        counted.source.name(),
        not_done.in_words()
    );
}
