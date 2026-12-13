//! The program `agent`: the developer's commands (`docs/decisions/0041`).
//! **Start reading here.**
//!
//! It works on the project in the folder it is started in: an agent
//! definition with its instructions, the tasks, and the tool contracts and
//! the policy to test them with. It grants nothing and guards nothing:
//! every rule is the gateway's, which holds every session to its policy.

mod definition;
mod deploy;
mod deployments;
mod evaluation_runs;
mod fakes;
mod judge;
mod loopback_server;
mod new_project;
mod plain_files;
mod project;
mod run;
mod scripted_model;
mod tasks;
mod test_run;
mod utc_time;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use deploy::Permission;
use evaluation_runs::GateUse;
use judge::Verdict;
use project::Project;
use test_run::{Model, Programs};

const USAGE: &str = "usage:
  agent new FOLDER --image IMAGE   write a project that works as it is, into a new or an empty folder
  agent check                      say whether the project in this folder is as its formats say, and fits together
  agent test [--set FILE [--journal FILE --use N]] [--model-provider FILE --vault FILE]
                                   run each task once, or an evaluation set's tasks as its repeats say, and judge
                                   each run; with a model provider file, the real model, which costs money
  agent deploy [--set FILE --journal FILE | --without-the-gate REASON]
                                   make the project's version the current one
  agent roll-back                  make the version before the last deploy the current one again
  agent versions                   list the deploys and roll backs, and the current version
  agent run --operator-door SOCKET --tenant NAME [--sandbox-log FILE]
                                   one session of the current version, with the task on standard input";

/// The command did what it was asked.
const DONE: u8 = 0;
/// The command was refused, or found the project wrong. It said why.
const REFUSED: u8 = 1;

fn main() -> ExitCode {
    let mut arguments = Vec::new();
    for argument in std::env::args_os().skip(1) {
        match argument.into_string() {
            Ok(argument) => arguments.push(argument),
            Err(_) => {
                eprintln!("agent: a word of the command line is not text\n{USAGE}");
                return ExitCode::from(REFUSED);
            }
        }
    }
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let done = match words.as_slice() {
        ["new", folder, "--image", image] => new(Path::new(folder), image),
        ["check"] => check(),
        ["test", options @ ..] => test(options),
        ["deploy", options @ ..] => deploy(options),
        ["roll-back"] => deploy::roll_back(Path::new(".")).map(|said| {
            println!("{said}");
            DONE
        }),
        ["versions"] => deploy::versions(Path::new(".")).map(|said| {
            println!("{said}");
            DONE
        }),
        ["run", options @ ..] => run(options),
        _ => Err(USAGE.to_owned()),
    };
    match done {
        Ok(code) => ExitCode::from(code),
        Err(reason) => {
            eprintln!("agent: {reason}");
            ExitCode::from(REFUSED)
        }
    }
}

/// The options after a command, each a name and a value, each at most once,
/// and only the names `allowed`.
fn options<'words>(
    words: &[&'words str],
    allowed: &[&str],
) -> Result<BTreeMap<&'words str, &'words str>, String> {
    let mut found = BTreeMap::new();
    let mut rest = words;
    while let [name, value, after @ ..] = rest {
        if !allowed.contains(name) {
            return Err(format!("{name} is not an option here\n{USAGE}"));
        }
        if found.insert(*name, *value).is_some() {
            return Err(format!("{name} is given twice"));
        }
        rest = after;
    }
    match rest {
        [] => Ok(found),
        [alone, ..] => Err(format!(
            "{alone} has no value, or is not an option\n{USAGE}"
        )),
    }
}

fn new(folder: &Path, image: &str) -> Result<u8, String> {
    let project = new_project::write(folder, image)?;
    println!(
        "wrote the project of the agent `{}`, version {}, into {}",
        project.agent.definition.name,
        project.agent.version.name,
        folder.display()
    );
    println!("next: cd {} && agent check", folder.display());
    Ok(DONE)
}

fn check() -> Result<u8, String> {
    let project = checked()?;
    println!(
        "the project fits together: the agent `{}`, version {}, with {} task(s)",
        project.agent.definition.name,
        project.agent.version.name,
        project.tasks.len()
    );
    Ok(DONE)
}

fn checked() -> Result<Project, String> {
    let project = Project::read(Path::new(".")).map_err(|problems| said(&problems))?;
    let problems = project.problems();
    if !problems.is_empty() {
        return Err(said(&problems));
    }
    Ok(project)
}

fn test(words: &[&str]) -> Result<u8, String> {
    let given = options(
        words,
        &["--set", "--journal", "--use", "--model-provider", "--vault"],
    )?;
    let model = match (given.get("--model-provider"), given.get("--vault")) {
        (None, None) => Model::Scripted,
        (Some(provider), Some(vault)) => Model::Operators {
            provider: PathBuf::from(provider),
            vault: PathBuf::from(vault),
        },
        (Some(_), None) | (None, Some(_)) => {
            return Err(
                "--model-provider and --vault are given together, or not at all".to_owned(),
            );
        }
    };
    let gate_use = match (
        given.get("--set"),
        given.get("--journal"),
        given.get("--use"),
    ) {
        (_, None, None) => None,
        (Some(_), Some(journal), Some(number)) => Some(GateUse {
            number: number
                .parse::<u32>()
                .ok()
                .filter(|number| *number >= 1)
                .ok_or("--use takes a whole number from 1")?,
            journal: Path::new(journal),
        }),
        (_, _, _) => {
            return Err(
                "--journal and --use are given together, and only with --set: the runs of a \
                 use of the guard set, which its journal says was begun"
                    .to_owned(),
            );
        }
    };
    let project = checked()?;
    let programs = Programs::beside_this_one()?;
    let with = match model {
        Model::Scripted => "with the scripted model",
        Model::Operators { .. } => "with the operator's model provider",
    };
    match given.get("--set") {
        Some(set) => {
            println!(
                "testing the agent `{}`, version {}, on the evaluation set in {set}, {with}",
                project.agent.definition.name, project.agent.version.name
            );
            let made = evaluation_runs::run_set(
                &project,
                Path::new(set),
                gate_use.as_ref(),
                &programs,
                &model,
            )?;
            println!(
                "{} of {} run(s) passed; their lines are in {}",
                made.passed,
                made.runs,
                made.file.display()
            );
            Ok(DONE)
        }
        None => {
            println!(
                "testing the agent `{}`, version {}: {} task(s), {with}",
                project.agent.definition.name,
                project.agent.version.name,
                project.tasks.len()
            );
            let mut passed = 0usize;
            for task in &project.tasks {
                let outcome = test_run::run(&project, &project.agent, task, &programs, &model)?;
                println!(
                    "  {}: {}. {}\n    kept in {}",
                    outcome.task,
                    outcome.verdict.name(),
                    outcome.why,
                    outcome.kept_in.display()
                );
                if outcome.verdict == Verdict::Passed {
                    passed = passed.saturating_add(1);
                }
            }
            if passed == project.tasks.len() {
                println!("every task passed");
                Ok(DONE)
            } else {
                Err(format!(
                    "{passed} of {} task(s) passed",
                    project.tasks.len()
                ))
            }
        }
    }
}

fn deploy(words: &[&str]) -> Result<u8, String> {
    let given = options(words, &["--set", "--journal", "--without-the-gate"])?;
    let permission = match (
        given.get("--set"),
        given.get("--journal"),
        given.get("--without-the-gate"),
    ) {
        (None, None, None) => Permission::Nothing,
        (Some(set), Some(journal), None) => Permission::Gate {
            set: PathBuf::from(set),
            journal: PathBuf::from(journal),
        },
        (None, None, Some(reason)) => Permission::WithoutTheGate((*reason).to_owned()),
        (_, _, _) => {
            return Err(format!(
                "a deploy is allowed by --set and --journal together, or by \
                 --without-the-gate alone\n{USAGE}"
            ));
        }
    };
    let project = checked()?;
    println!("{}", deploy::deploy(&project, &permission)?);
    Ok(DONE)
}

fn run(words: &[&str]) -> Result<u8, String> {
    let given = options(words, &["--operator-door", "--tenant", "--sandbox-log"])?;
    let (Some(door), Some(tenant)) = (given.get("--operator-door"), given.get("--tenant")) else {
        return Err(format!("--operator-door and --tenant are needed\n{USAGE}"));
    };
    let at = run::Where {
        operator_door: PathBuf::from(door),
        tenant: (*tenant).to_owned(),
        sandbox_log: given.get("--sandbox-log").map(PathBuf::from),
    };
    let session_runner = test_run::program_beside_this_one("session-runner")?;
    let code = run::run(Path::new("."), &session_runner, &at)?;
    // The session runner's own exit code, as the developer would see it had
    // they started it themselves.
    Ok(u8::try_from(code).unwrap_or(REFUSED))
}

/// Problems, one on each line, counted.
fn said(problems: &[String]) -> String {
    let mut text = format!("{} problem(s) in the project:", problems.len());
    for problem in problems {
        text.push_str("\n  - ");
        text.push_str(problem);
    }
    text
}
