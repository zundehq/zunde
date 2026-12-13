//! The program `dashboard`: shows the numbers that `platform-stats`
//! counts from an export of the record and from evaluation files.
//!
//! It reads the files it is named and changes nothing. It opens no
//! store, asks no gateway and makes no operator action.

mod files;
mod page;
mod serve;

use files::{Asked, AskedEvaluation};
use platform_core::json::Json;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  dashboard numbers FILES        the numbers, as lines of JSON
  dashboard page FILES           the numbers, as one page of HTML
  dashboard serve PORT FILES     that page, served on this machine alone; PORT 0 takes any free port

FILES names what the numbers are counted from, each at most once and at least one of the first two:
  --export EXPORT                             an export of the record, as `gateway export-record` writes it
  --evaluation SET RUNS CURRENT CANDIDATE     the runs of two agent versions on SET's development tasks
  --journal JOURNAL                           with --evaluation: the journal of SET's guard set";

const DONE: u8 = 0;
const REFUSED: u8 = 1;

/// The version of the format `numbers` prints (`contracts/numbers.md`).
const NUMBERS_VERSION: i64 = 1;

fn main() -> ExitCode {
    let code = match arguments().and_then(|arguments| run(&arguments)) {
        Ok(()) => DONE,
        Err(reason) => {
            say(&reason);
            REFUSED
        }
    };
    ExitCode::from(code)
}

/// The words of the command line. One that is not UTF-8 is refused.
fn arguments() -> Result<Vec<String>, String> {
    std::env::args_os()
        .skip(1)
        .map(|word| word.into_string())
        .collect::<Result<Vec<String>, _>>()
        .map_err(|_| "an argument is not UTF-8".to_owned())
}

/// Says the reason on standard error. If that cannot be written to, the
/// exit code still says how the command ended.
fn say(reason: &str) {
    if writeln!(std::io::stderr(), "{}", told(reason)).is_err() {
        // Nobody is there to be told.
    }
}

/// What standard error is told when a command is refused. The usage is
/// the program's own text, and keeps its line breaks. Any other reason may
/// hold text read from a file, and is written in plain ASCII.
fn told(reason: &str) -> String {
    if reason == USAGE {
        format!("dashboard: {USAGE}")
    } else {
        format!("dashboard: {}", in_plain_ascii(reason))
    }
}

fn run(arguments: &[String]) -> Result<(), String> {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["numbers", files @ ..] => print(&numbers_as_lines(&asked(files)?)?),
        ["page", files @ ..] => {
            let families = files::numbers(&asked(files)?)?;
            print(&page::page(&families, page::Style::Within))
        }
        ["serve", port, files @ ..] => {
            let port: u16 = port
                .parse()
                .map_err(|_| "PORT is a number from 0 to 65535".to_owned())?;
            let asked = asked(files)?;
            // Read once before anything is served, so that a file that
            // is refused is refused here and now.
            files::numbers(&asked)?;
            serve::serve(port, asked, |address| {
                let line = Json::object([("serving", Json::string(address))])
                    .to_canonical()
                    .map_err(|_| "the page's address cannot be written as JSON".to_owned())?;
                print(&format!("{line}\n"))
            })
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// The files that the words after the command name.
fn asked(mut words: &[&str]) -> Result<Asked, String> {
    let mut asked = Asked::default();
    let twice = |flag: &str| format!("{flag} is given twice");
    loop {
        match words {
            [] => break,
            ["--export", export, rest @ ..] => {
                if asked.export.replace(PathBuf::from(export)).is_some() {
                    return Err(twice("--export"));
                }
                words = rest;
            }
            ["--evaluation", set, runs, current, candidate, rest @ ..] => {
                let evaluation = AskedEvaluation {
                    set: PathBuf::from(set),
                    runs: PathBuf::from(runs),
                    current: (*current).to_owned(),
                    candidate: (*candidate).to_owned(),
                };
                if asked.evaluation.replace(evaluation).is_some() {
                    return Err(twice("--evaluation"));
                }
                words = rest;
            }
            ["--journal", journal, rest @ ..] => {
                if asked.journal.replace(PathBuf::from(journal)).is_some() {
                    return Err(twice("--journal"));
                }
                words = rest;
            }
            _ => return Err(USAGE.to_owned()),
        }
    }
    if asked.export.is_none() && asked.evaluation.is_none() {
        return Err(USAGE.to_owned());
    }
    Ok(asked)
}

/// The numbers as `contracts/numbers.md` writes them: one line that says
/// what follows, and one line for each family.
fn numbers_as_lines(asked: &Asked) -> Result<String, String> {
    let families = files::numbers(asked)?;
    let first = Json::object([
        ("numbers_version", Json::Integer(NUMBERS_VERSION)),
        (
            "intervals_hold_at_least_per_cent",
            Json::Integer(i64::from(platform_stats::number::HOLDS_AT_LEAST_PER_CENT)),
        ),
        (
            "families",
            Json::Integer(i64::try_from(families.len()).unwrap_or(i64::MAX)),
        ),
    ]);
    let mut lines = String::new();
    for line in
        std::iter::once(first).chain(families.iter().map(platform_stats::number::Family::to_json))
    {
        let text = line
            .to_canonical()
            .map_err(|_| "a number cannot be written as JSON".to_owned())?;
        lines.push_str(&in_plain_ascii(&text));
        lines.push('\n');
    }
    Ok(lines)
}

/// Writes to standard output, all of it or an error.
fn print(text: &str) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|error| format!("standard output cannot be written: {error}"))
}

/// The same text, with every character outside printable ASCII written
/// as a `\u` escape, so that nothing read from a file reaches a terminal
/// as anything the terminal could act on.
fn in_plain_ascii(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for character in text.chars() {
        if character == ' ' || character.is_ascii_graphic() {
            plain.push(character);
        } else {
            let mut units = [0_u16; 2];
            for unit in character.encode_utf16(&mut units) {
                plain.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_are_named_by_flags_in_any_order() {
        let named = asked(&[
            "--journal",
            "j",
            "--evaluation",
            "s",
            "r",
            "v1",
            "v2",
            "--export",
            "e",
        ]);
        assert_eq!(
            named,
            Ok(Asked {
                export: Some(PathBuf::from("e")),
                evaluation: Some(AskedEvaluation {
                    set: PathBuf::from("s"),
                    runs: PathBuf::from("r"),
                    current: "v1".to_owned(),
                    candidate: "v2".to_owned(),
                }),
                journal: Some(PathBuf::from("j")),
            })
        );
        assert_eq!(
            asked(&["--export", "e"]).map(|asked| asked.export),
            Ok(Some(PathBuf::from("e")))
        );
    }

    #[test]
    fn a_command_line_that_names_nothing_to_count_from_is_refused() {
        for words in [
            &[][..],
            &["--journal", "j"],
            &["--export"],
            &["--export", "e", "--export", "f"],
            &["--evaluation", "s", "r", "v1"],
            &["e"],
            &["--export", "e", "more"],
            &["--other", "e"],
        ] {
            assert!(asked(words).is_err(), "{words:?}");
        }
    }

    #[test]
    fn nothing_but_printable_ascii_reaches_the_terminal() {
        let printed = in_plain_ascii("a \u{9b}31m \u{202e} \u{1f600} \u{e9} \u{7f}\n");
        assert!(
            printed
                .bytes()
                .all(|byte| byte == b' ' || byte.is_ascii_graphic())
        );
        assert_eq!(
            printed,
            r"a \u009b31m \u202e \ud83d\ude00 \u00e9 \u007f\u000a"
        );
    }

    #[test]
    fn the_usage_keeps_its_line_breaks_and_any_other_reason_does_not() {
        let usage = told(USAGE);
        assert!(usage.starts_with("dashboard: usage:\n  dashboard numbers FILES"));
        assert!(usage.lines().count() > 5 && !usage.contains(r"\u"));
        assert_eq!(
            told("line 3 of e: \u{1b}[31m\nmore"),
            r"dashboard: line 3 of e: \u001b[31m\u000amore"
        );
    }
}
