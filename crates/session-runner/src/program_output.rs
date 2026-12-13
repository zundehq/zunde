//! What the command in the sandbox prints on its standard output: passed
//! on as it is, and looked through for reports.
//!
//! A report is a line that begins `{"claimed":`. It is what the program
//! says of itself, and it goes into the record as a claim
//! (`contracts/events/README.md`). The line is kept as text and is not
//! read into: nothing in it can be taken for anything but a report.
//!
//! The program is not trusted, and it may print without end. So no line is
//! held whole: of each line only its first bytes are kept, and of the
//! reports only as many as the record takes for one session. Every line is
//! counted, and so is every report, kept or not.

use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::Duration;

use platform_core::record::Source;
use platform_core::record::event::MOST_REPORT_BYTES;
use platform_core::time::Timestamp;

use crate::record::now;

/// How a report begins.
const A_REPORT_BEGINS: &[u8] = b"{\"claimed\":";

/// One report: when its line was read, and the line, cut to the most bytes
/// a report holds.
pub type Report = (Timestamp, String);

/// What was counted when the output had been read to its end.
pub struct ReadToItsEnd {
    /// How many lines the program printed.
    pub lines: u64,
    /// How many of them were reports, whether or not they were kept.
    pub reports: u64,
    /// Whether the reading stopped at an error and not at the output's
    /// end. There may then have been more.
    pub broke_off: bool,
}

/// The output of one command, being read by a thread of its own.
pub struct ProgramOutput {
    reports: mpsc::Receiver<Report>,
    ended: mpsc::Receiver<ReadToItsEnd>,
}

impl ProgramOutput {
    /// Starts reading. Everything read is written to this program's own
    /// standard output, byte for byte, as it comes.
    pub fn read(output: impl Read + Send + 'static) -> ProgramOutput {
        let (report, reports) = mpsc::channel();
        let (end, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = end.send(read_to_its_end(output, &mut std::io::stdout(), &report));
        });
        ProgramOutput { reports, ended }
    }

    /// The reports read since this was last asked.
    pub fn reports_so_far(&self) -> Vec<Report> {
        self.reports.try_iter().collect()
    }

    /// Waits for the output's end, for at most `wait`. `None` if it did not
    /// end in time: something still holds the output open.
    pub fn end(&self, wait: Duration) -> Option<ReadToItsEnd> {
        self.ended.recv_timeout(wait).ok()
    }
}

/// Reads `output` to its end, passes every byte on to `pass_on`, and sends
/// each report it finds, up to the most the record takes.
fn read_to_its_end(
    mut output: impl Read,
    pass_on: &mut impl Write,
    report: &mpsc::Sender<Report>,
) -> ReadToItsEnd {
    let most_kept = Source::SandboxProgram
        .most_for_one_session()
        .unwrap_or(u64::MAX);
    let mut counted = ReadToItsEnd {
        lines: 0,
        reports: 0,
        broke_off: false,
    };
    // The first bytes of the line being read, and whether it has any.
    let mut line: Vec<u8> = Vec::with_capacity(MOST_REPORT_BYTES);
    let mut line_has_begun = false;
    let end_of_line = |line: &mut Vec<u8>, counted: &mut ReadToItsEnd| {
        counted.lines = counted.lines.saturating_add(1);
        if line.starts_with(A_REPORT_BEGINS) {
            counted.reports = counted.reports.saturating_add(1);
            if counted.reports <= most_kept {
                let _ = report.send((now(), cut(&String::from_utf8_lossy(line))));
            }
        }
        line.clear();
    };
    let mut buffer = [0u8; 8192];
    let mut broke_off = false;
    loop {
        let read = match output.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => {
                broke_off = true;
                break;
            }
        };
        let Some(bytes) = buffer.get(..read) else {
            break;
        };
        // Whoever reads this program's output may be gone. The command's
        // output is still read to its end, so that the command is never
        // left waiting for a reader.
        let _ = pass_on.write_all(bytes).and_then(|()| pass_on.flush());
        for byte in bytes {
            if *byte == b'\n' {
                end_of_line(&mut line, &mut counted);
                line_has_begun = false;
            } else {
                line_has_begun = true;
                if line.len() < MOST_REPORT_BYTES {
                    line.push(*byte);
                }
            }
        }
    }
    // A last line with no line feed after it is a line too.
    if line_has_begun {
        end_of_line(&mut line, &mut counted);
    }
    counted.broke_off = broke_off;
    counted
}

/// The text, cut to the most bytes a report holds, at the end of a
/// character.
fn cut(text: &str) -> String {
    let mut end = text.len().min(MOST_REPORT_BYTES);
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the bytes as a command's output. Returns what was passed on,
    /// the reports that were kept, and what was counted.
    fn read(output: &[u8]) -> (Vec<u8>, Vec<String>, ReadToItsEnd) {
        let (report, reports) = mpsc::channel();
        let mut passed_on = Vec::new();
        let counted = read_to_its_end(output, &mut passed_on, &report);
        drop(report);
        (
            passed_on,
            reports.iter().map(|(_, text)| text).collect(),
            counted,
        )
    }

    #[test]
    fn every_byte_is_passed_on_and_only_reports_are_kept() {
        let output = b"hello\n{\"claimed\":\"started\"}\n {\"claimed\":\"indented\"}\n\
                       {\"other\":1}\n\xff\xfe not text\n{\"claimed\":\"ended\"}";
        let (passed_on, reports, counted) = read(output);
        assert_eq!(passed_on, output);
        assert_eq!(
            reports,
            ["{\"claimed\":\"started\"}", "{\"claimed\":\"ended\"}"]
        );
        assert_eq!((counted.lines, counted.reports), (6, 2));

        let (passed_on, reports, counted) = read(b"");
        assert!(passed_on.is_empty() && reports.is_empty());
        assert_eq!((counted.lines, counted.reports), (0, 0));
    }

    /// An output that gives some bytes and then fails.
    struct BreaksOff(&'static [u8]);

    impl Read for BreaksOff {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                return Err(std::io::Error::other("the pipe broke"));
            }
            let read = self.0.read(buffer)?;
            Ok(read)
        }
    }

    #[test]
    fn an_output_whose_reading_broke_off_is_not_said_to_have_ended() {
        let (report, _reports) = mpsc::channel();
        let counted = read_to_its_end(BreaksOff(b"one\ntwo"), &mut Vec::new(), &report);
        assert_eq!((counted.lines, counted.broke_off), (2, true));

        let (_, _, counted) = read(b"one\ntwo");
        assert_eq!((counted.lines, counted.broke_off), (2, false));
    }

    #[test]
    fn a_report_is_kept_as_text_and_cut_to_its_limit() {
        // A line far longer than a report may be, and one whose bytes are
        // not text.
        let mut output = b"{\"claimed\":\"".to_vec();
        output.extend(std::iter::repeat_n(b'x', 100_000));
        output.extend(b"\n{\"claimed\":\"\xff\xff\"}\n");
        let (passed_on, reports, counted) = read(&output);
        assert_eq!(passed_on, output);
        assert_eq!((counted.lines, counted.reports), (2, 2));
        assert_eq!(reports.first().map(String::len), Some(MOST_REPORT_BYTES));
        assert_eq!(
            reports.get(1).map(String::as_str),
            Some("{\"claimed\":\"\u{fffd}\u{fffd}\"}")
        );

        // Cut at the end of a character, never inside one.
        let mut output = b"{\"claimed\":".to_vec();
        output.extend("é".repeat(MOST_REPORT_BYTES).as_bytes());
        let (_, reports, _) = read(&output);
        let kept = reports.first().map(String::len).unwrap_or_default();
        assert!(kept == MOST_REPORT_BYTES || kept == MOST_REPORT_BYTES - 1);
    }

    #[test]
    fn only_as_many_reports_are_kept_as_the_record_takes_and_all_are_counted() {
        let most = Source::SandboxProgram
            .most_for_one_session()
            .unwrap_or_default();
        let printed = most + 500;
        let output = "{\"claimed\":\"again\"}\n".repeat(usize::try_from(printed).unwrap_or(0));
        let (passed_on, reports, counted) = read(output.as_bytes());
        assert_eq!(passed_on.len(), output.len());
        assert_eq!(u64::try_from(reports.len()).ok(), Some(most));
        assert_eq!((counted.lines, counted.reports), (printed, printed));
    }
}
