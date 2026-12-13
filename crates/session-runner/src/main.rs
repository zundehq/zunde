//! The session runner: starts one sealed session and takes it down again.
//!
//! ```text
//! session-runner run --operator-door SOCKET --tenant NAME --policy NAME --lifetime-seconds N
//!                    --image IMAGE [--sandbox-log FILE]
//!                    -- COMMAND [ARGUMENT ...]
//! ```
//!
//! `run` has the gateway make a session, seals a sandbox around it, runs
//! COMMAND in the sandbox with this program's own input and output, and
//! removes everything again. It ends with COMMAND's exit code, or with 125
//! and a reason if the session did not run to its end or could not be
//! taken down completely. The steps are in `sealed_session.rs`. The
//! gateway must have a model door: both exits of the sandbox lead to the
//! gateway, and a sandbox has no other way to a model.
//!
//! COMMAND is not trusted, and what it prints goes to this program's own
//! outputs as it is. So a line on the terminal that begins `session-runner:`
//! may be COMMAND's, and so may the exit code 125. What is true of a
//! session is what the gateway's ledger and the sandbox runtime say.
//!
//! There is a second command that the operator does not use: `stand-by`,
//! which `run` starts itself. See `stand_by.rs`.

mod operator_door;
mod program_output;
mod record;
mod sandbox_log;
mod sandbox_policy;
mod sandbox_runtime;
mod sealed_session;
mod stand_by;
mod take_down;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

use platform_core::record::event::MOST_NAME_BYTES;

const USAGE: &str = "\
usage:
  session-runner run --operator-door SOCKET --tenant NAME --policy NAME --lifetime-seconds N
                     --image IMAGE [--sandbox-log FILE]
                     -- COMMAND [ARGUMENT ...]";

/// The exit code that says: the reason is this program's, not the command's.
const NOT_THE_COMMANDS: u8 = 125;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(code) => ExitCode::from(code),
        Err(problem) => {
            eprintln!("session-runner: {problem}");
            ExitCode::from(NOT_THE_COMMANDS)
        }
    }
}

fn run(arguments: &[String]) -> Result<u8, String> {
    let Some((command, rest)) = arguments.split_first() else {
        return Err(USAGE.to_owned());
    };
    match command.as_str() {
        "run" => {
            // Everything after the first `--` is the command for the sandbox.
            let mut halves = rest.splitn(2, |argument| argument == "--");
            let ours = halves.next().unwrap_or_default();
            let in_the_sandbox = halves.next().unwrap_or_default();
            if in_the_sandbox.is_empty() {
                return Err(format!(
                    "there is no command to run in the sandbox\n{USAGE}"
                ));
            }
            let options = options(
                ours,
                &[
                    "operator-door",
                    "tenant",
                    "policy",
                    "lifetime-seconds",
                    "image",
                ],
                &["sandbox-log"],
            )?;
            let image = text(&options, "image")?;
            if !is_an_images_name(image) {
                return Err("--image must be an image's name".to_owned());
            }
            // The record names the image in the first event the runner
            // hands in. A longer name would have the gateway refuse that
            // event, and with it everything the runner says of the session.
            if image.len() > MOST_NAME_BYTES {
                return Err(format!(
                    "--image must be a name of at most {MOST_NAME_BYTES} bytes"
                ));
            }
            sealed_session::run(&sealed_session::Asked {
                operator_door: Path::new(text(&options, "operator-door")?),
                tenant: text(&options, "tenant")?,
                policy: text(&options, "policy")?,
                lifetime_seconds: text(&options, "lifetime-seconds")?
                    .parse()
                    .map_err(|_| "--lifetime-seconds must be a whole number")?,
                image,
                sandbox_log: options.get("sandbox-log").map(Path::new),
                command: in_the_sandbox,
            })
        }
        "stand-by" => {
            let options = options(rest, &["operator-door", "session", "seconds"], &[])?;
            let seconds = text(&options, "seconds")?
                .parse()
                .map_err(|_| "--seconds must be a whole number")?;
            let parts = take_down::Parts::of(
                Path::new(text(&options, "operator-door")?),
                text(&options, "session")?,
            )
            .ok_or("--session must be a session's name: 32 hexadecimal characters")?;
            stand_by::stand_by(&parts, seconds);
            Ok(0)
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// Reads `--name value` pairs. Every required name must be given, and no
/// name may be given that is neither required nor optional.
fn options(
    arguments: &[String],
    required: &[&str],
    optional: &[&str],
) -> Result<BTreeMap<String, String>, String> {
    let mut options = BTreeMap::new();
    let mut rest = arguments;
    while let [name, value, after @ ..] = rest {
        let known = name
            .strip_prefix("--")
            .filter(|name| required.contains(name) || optional.contains(name));
        let Some(name) = known else {
            return Err(format!("{name} is not an option of this command\n{USAGE}"));
        };
        if options.insert(name.to_owned(), value.clone()).is_some() {
            return Err(format!("--{name} was given twice"));
        }
        rest = after;
    }
    if let [dangling] = rest {
        return Err(format!("{dangling} has no value\n{USAGE}"));
    }
    match required.iter().find(|name| !options.contains_key(**name)) {
        Some(missing) => Err(format!("--{missing} is needed\n{USAGE}")),
        None => Ok(options),
    }
}

/// Whether a value is an image's name that can be handed to the sandbox
/// runtime as it is, as an argument: it begins with a letter or a digit
/// and goes on with letters, digits and the marks an image's name is
/// written with. A name that begins with `-` or holds a space or a line
/// break has no place there.
fn is_an_images_name(value: &str) -> bool {
    value
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && value
            .chars()
            .all(|one| one.is_ascii_alphanumeric() || "._-:/@".contains(one))
}

fn text<'a>(options: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, String> {
    options
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("--{name} is needed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn a_run_without_a_command_for_the_sandbox_is_refused() -> Result<(), String> {
        for words in [
            vec!["run"],
            vec!["run", "--tenant", "acme"],
            vec!["run", "--tenant", "acme", "--"],
        ] {
            let Err(said) = run(&arguments(&words)) else {
                return Err(format!("{words:?} was not refused"));
            };
            assert!(said.contains("no command to run in the sandbox"), "{said}");
        }
        Ok(())
    }

    #[test]
    fn an_option_that_is_missing_unknown_or_given_twice_is_refused() -> Result<(), String> {
        let refused = |words: &[&str]| match run(&arguments(words)) {
            Err(said) => Ok(said),
            Ok(_) => Err(format!("{words:?} was not refused")),
        };
        assert!(
            refused(&["run", "--tenant", "acme", "--", "true"])?
                .contains("--operator-door is needed")
        );
        assert!(
            refused(&["run", "--vault", "x", "--", "true"])?.contains("--vault is not an option")
        );
        assert!(
            refused(&["run", "--tenant", "a", "--tenant", "b", "--", "true"])?
                .contains("--tenant was given twice")
        );
        assert!(refused(&["run", "--tenant", "--", "true"])?.contains("--tenant has no value"));
        assert!(refused(&["sandbox"])?.starts_with("usage:"));
        assert!(refused(&[])?.starts_with("usage:"));
        // The stand-by takes nothing down for a name that is not a session's.
        assert!(
            refused(&[
                "stand-by",
                "--operator-door",
                "/x",
                "--session",
                "../etc",
                "--seconds",
                "1"
            ])?
            .contains("32 hexadecimal characters")
        );
        Ok(())
    }

    #[test]
    fn an_image_that_is_not_a_plain_name_is_refused() -> Result<(), String> {
        let with = |image: &str| {
            run(&arguments(&[
                "run",
                "--operator-door",
                "/nowhere/operator.sock",
                "--tenant",
                "acme",
                "--policy",
                "payer",
                "--lifetime-seconds",
                "60",
                "--image",
                image,
                "--",
                "true",
            ]))
        };
        for image in [
            "",
            "-x",
            "--from=other",
            "image name",
            "image\nname",
            "image;rm",
        ] {
            let Err(said) = with(image) else {
                return Err(format!("the image {image:?} was not refused"));
            };
            assert_eq!(said, "--image must be an image's name", "{image:?}");
        }
        // An image's name longer than the record takes.
        let long = "i".repeat(MOST_NAME_BYTES.saturating_add(1));
        assert_eq!(
            with(&long).err().as_deref(),
            Some("--image must be a name of at most 256 bytes")
        );
        assert!(is_an_images_name("localhost/platform-session:0123456789ab"));
        assert!(is_an_images_name("docker.io/library/node@sha256:be979e55"));
        Ok(())
    }

    #[test]
    fn what_follows_the_first_double_dash_goes_to_the_sandbox_untouched() -> Result<(), String> {
        // Options of the command in the sandbox are not read as this
        // program's: this is refused for the missing options before `--`,
        // not for `--tenant` after it.
        let Err(said) = run(&arguments(&["run", "--", "node", "--tenant", "--", "x"])) else {
            return Err("it was not refused".to_owned());
        };
        assert!(said.contains("--operator-door is needed"), "{said}");
        Ok(())
    }
}
