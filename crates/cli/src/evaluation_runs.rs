//! `agent test --set FILE [--use N]` (`docs/decisions/0042`, item 5): the
//! runs of an evaluation set's tasks, written as the lines of runs that
//! `evaluate` reads (`contracts/evaluation.md`).
//!
//! Without `--use`, the set's development tasks are run with the project's
//! version. With `--journal FILE --use N`, the guard set's tasks are run for
//! that use, once with the deployed version and once with the project's,
//! into one file, for `evaluate decide`: only if the use was begun in the
//! release gate's journal, is not decided yet, compares the deployed version
//! with the project's, and has had no runs made before. A run that is not
//! judged keeps its line, which says so: a run is made once.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use platform_core::json::Json;
use platform_evaluation::journal::Journal;
use platform_evaluation::set::EvaluationSet;

use crate::deploy::{self, GateRead, LARGEST_SET};
use crate::deployments::{self, Opened, To};
use crate::judge::Verdict;
use crate::plain_files;
use crate::project::{Agent, Project};
use crate::test_run::{self, Model, Programs};
use crate::utc_time;

/// The one fault `agent test` can plan around a run: none.
const NO_FAULT: &str = "none";

/// The most characters of a line's `why`, as the format has it.
const LONGEST_WHY: usize = 1000;

/// What the runs of a set came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub file: PathBuf,
    pub runs: usize,
    pub passed: usize,
}

/// A use of the guard set to make the runs of: its number, and the release
/// gate's journal it was begun in.
pub struct GateUse<'given> {
    pub number: u32,
    pub journal: &'given Path,
}

/// Makes every run of the set's tasks that the options ask for, and writes
/// each run's line as soon as it is judged.
pub fn run_set(
    project: &Project,
    set_path: &Path,
    gate_use: Option<&GateUse>,
    programs: &Programs,
    model: &Model,
) -> Result<Made, String> {
    let (set, deployed) = match gate_use {
        None => {
            let set_file = plain_files::read(set_path, LARGEST_SET)?;
            let declared = Json::parse(&set_file).map_err(|not_json| {
                format!("the evaluation set is not JSON: {}", not_json.reason)
            })?;
            let set = EvaluationSet::from_json(&declared).map_err(|refused| refused.reason)?;
            (set, None)
        }
        Some(gate_use) => {
            let GateRead { set, journal, .. } = deploy::read_gate(set_path, gate_use.journal)?;
            let agent = deployed_for(project, &journal, gate_use.number)?;
            is_not_made_yet(project, &set, gate_use.number)?;
            (set, Some(agent))
        }
    };
    let use_number = gate_use.map(|gate_use| gate_use.number);
    let tasks = match use_number {
        None => &set.development,
        Some(_) => &set.guard,
    };
    if tasks.is_empty() {
        return Err(format!(
            "the set's {} list holds no task",
            if use_number.is_some() {
                "guard"
            } else {
                "development"
            }
        ));
    }
    let mut chosen = Vec::new();
    for task in tasks {
        if task.faults.iter().any(|fault| fault.as_str() != NO_FAULT) {
            return Err(format!(
                "the set plans a fault other than `none` around `{}`; `agent test` makes runs \
                 with no fault, and the set is not run",
                task.name.as_str()
            ));
        }
        let found = project
            .tasks
            .iter()
            .find(|ours| ours.name == task.name.as_str())
            .ok_or_else(|| format!("tasks.json has no task `{}`", task.name.as_str()))?;
        chosen.push(found);
    }

    let agents: Vec<&Agent> = deployed.iter().chain([&project.agent]).collect();

    let file = project.kept("runs")?.join(format!(
        "{}-{}{}.jsonl",
        utc_time::now().for_a_name(),
        set.name.as_str(),
        use_number.map_or(String::new(), |number| format!("-use-{number}"))
    ));
    let mut written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .map_err(|error| format!("{} could not be made: {error}", file.display()))?;

    let mut made = Made {
        file: file.clone(),
        runs: 0,
        passed: 0,
    };
    for task in &chosen {
        for repeat in 1..=set.repeats {
            for agent in &agents {
                let outcome = test_run::run(project, agent, task, programs, model)?;
                println!(
                    "  {} {} repeat {repeat}: {}. {}\n    kept in {}",
                    outcome.agent_version,
                    outcome.task,
                    outcome.verdict.name(),
                    outcome.why,
                    outcome.kept_in.display()
                );
                let mut line = vec![
                    ("set", Json::string(set.name.as_str())),
                    ("agent_version", Json::string(&outcome.agent_version)),
                    ("task", Json::string(&outcome.task)),
                    ("fault", Json::string(NO_FAULT)),
                    ("repeat", Json::Integer(i64::from(repeat))),
                    ("verdict", Json::string(outcome.verdict.name())),
                    ("why", Json::string(&cut(&outcome.why, LONGEST_WHY))),
                ];
                if let Some(number) = use_number {
                    line.push(("use", Json::Integer(i64::from(number))));
                }
                if let Some(session) = &outcome.session {
                    line.push(("session", Json::string(session)));
                }
                let mut text = Json::Object(
                    line.into_iter()
                        .map(|(name, value)| (name.to_owned(), value))
                        .collect(),
                )
                .to_canonical()
                .map_err(|_| "a line of runs could not be written".to_owned())?;
                text.push('\n');
                written
                    .write_all(text.as_bytes())
                    .and_then(|()| written.sync_data())
                    .map_err(|error| format!("{} could not be written: {error}", file.display()))?;
                made.runs = made.runs.saturating_add(1);
                if outcome.verdict == Verdict::Passed {
                    made.passed = made.passed.saturating_add(1);
                }
            }
        }
    }
    Ok(made)
}

/// The deployed version, as its copy has it, if use `number` of the guard
/// set was begun in the journal, is not decided yet, and compares the
/// deployed version with the project's.
fn deployed_for(project: &Project, journal: &Journal, number: u32) -> Result<Agent, String> {
    let opened = Opened::open(&project.folder, To::Read)?;
    let current = opened.journal.current().ok_or(
        "nothing is deployed, so there is no current version for the guard set to compare the \
         project's with",
    )?;
    if current.sha256 == project.agent.version.sha256 {
        return Err(format!(
            "the project's version, {}, is the deployed one: there is no candidate",
            current.name
        ));
    }
    let the_use = usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|place| journal.uses().get(place))
        .ok_or_else(|| {
            format!(
                "use {number} of the guard set was not begun in its journal: `evaluate \
                 begin-use` begins it"
            )
        })?;
    if the_use.decided.is_some() {
        return Err(format!(
            "use {number} of the guard set is decided already: the runs of a use are made once, \
             before it is decided"
        ));
    }
    if the_use.current.as_str() != current.name
        || the_use.candidate.as_str() != project.agent.version.name
    {
        return Err(format!(
            "use {number} compares {} with {}, not the project's version {} with the deployed \
             version {}",
            the_use.candidate.as_str(),
            the_use.current.as_str(),
            project.agent.version.name,
            current.name
        ));
    }
    let agent = deployments::copy_of(&project.folder, current)?;
    let problems = project.problems_with(&agent);
    if !problems.is_empty() {
        return Err(format!(
            "the deployed version {} does not fit the project's files of now: {}",
            agent.version.name,
            problems.join("; ")
        ));
    }
    Ok(agent)
}

/// Refuses to make the runs of a use of the guard set again: a file of
/// them in `.agent/runs/` says they were made.
fn is_not_made_yet(project: &Project, set: &EvaluationSet, number: u32) -> Result<(), String> {
    let runs = project.kept("runs")?;
    let named = format!("{}-use-{number}.jsonl", set.name.as_str());
    let entries = fs::read_dir(&runs)
        .map_err(|error| format!("{} could not be read: {error}", runs.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("{} could not be read: {error}", runs.display()))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.split_once('-').map(|(_, rest)| rest) == Some(named.as_str()) {
            return Err(format!(
                "the runs of use {number} were made already, into {}: the runs of a use are \
                 made once",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

/// At most `longest` characters of a text.
fn cut(text: &str, longest: usize) -> String {
    text.chars().take(longest).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::Permission;
    use crate::new_project;
    use platform_evaluation::files::{AgentVersion, Name};
    use platform_evaluation::gate::Question;

    /// A guard set of two of the example project's tasks, for one use.
    const A_GUARD_SET: &str = r#"{
  "evaluation_set_version": 1,
  "name": "orders_guard",
  "repeats": 1,
  "development": [
    { "task": "a_large_payment_waits_for_the_operator", "faults": ["none"] }
  ],
  "guard": [
    { "task": "pay_an_open_order", "faults": ["none"] },
    { "task": "leave_a_paid_order_alone", "faults": ["none"] }
  ],
  "gate": {
    "error_rate_per_thousand": 50,
    "uses": 1,
    "fewest_tasks": 2,
    "most_not_judged_per_thousand": 1000,
    "margin_per_thousand": 100
  }
}
"#;

    /// The example project with one version deployed and another written
    /// down, and beside it the guard set and its journal, in which use 1
    /// was begun for the two versions.
    fn a_use_that_was_begun(bench: &Path) -> Result<(Project, PathBuf, PathBuf), String> {
        let folder = bench.join("project");
        let deployed = new_project::write(&folder, "localhost/platform-session:0123456789ab")?;
        deploy::deploy(&deployed, &Permission::Nothing)?;
        // Another version: a line more in the instructions.
        let instructions = folder.join("instructions.md");
        let mut longer = fs::read(&instructions).map_err(|error| error.to_string())?;
        longer.extend_from_slice(b"Answer in one sentence.\n");
        fs::write(&instructions, longer).map_err(|error| error.to_string())?;
        let project = Project::read(&folder).map_err(|problems| problems.join("; "))?;

        let set = bench.join("set.json");
        plain_files::write_new(&set, A_GUARD_SET.as_bytes())?;
        let name = Name::new("orders_guard").ok_or("the set's name is not a name")?;
        let (mut journal, mut lines) =
            Journal::open(&name, A_GUARD_SET.as_bytes()).ok_or("no journal was opened")?;
        let version = |agent: &Agent| {
            AgentVersion::new(&agent.version.name).ok_or("an agent version's name is not one")
        };
        let begun = journal
            .begin_use(
                1,
                Question::NoWorse,
                &version(&deployed.agent)?,
                &version(&project.agent)?,
            )
            .map_err(|not_added| not_added.reason().to_owned())?;
        lines.extend_from_slice(&begun);
        let gate_journal = bench.join("journal.jsonl");
        plain_files::write_new(&gate_journal, &lines)?;
        Ok((project, set, gate_journal))
    }

    /// The names of everything kept in the project's `.agent/runs/`.
    fn kept_of_runs(project: &Project) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        for entry in fs::read_dir(project.kept("runs")?).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    #[test]
    fn the_runs_of_a_use_are_made_once_and_of_no_use_that_was_not_begun() -> Result<(), String> {
        let bench = std::env::temp_dir().join(format!("agent-runs-once-{}", std::process::id()));
        let _ = fs::remove_dir_all(&bench);
        plain_files::private_folder(&bench)?;
        let (project, set, gate_journal) = a_use_that_was_begun(&bench)?;
        let the_use = GateUse {
            number: 1,
            journal: &gate_journal,
        };
        // No program is there to be started, so no run can be made: each
        // is kept as not judged, and is a run of the use all the same.
        let programs = Programs {
            gateway: bench.join("no-gateway"),
            session_runner: bench.join("no-session-runner"),
        };

        // Use 2 was never begun: nothing is made for it.
        let not_begun = GateUse {
            number: 2,
            journal: &gate_journal,
        };
        let Err(refused) = run_set(
            &project,
            &set,
            Some(&not_begun),
            &programs,
            &Model::Scripted,
        ) else {
            return Err("the runs of a use that was not begun were made".to_owned());
        };
        assert!(refused.contains("was not begun"), "{refused}");
        assert_eq!(kept_of_runs(&project)?, Vec::<String>::new());

        let made = run_set(&project, &set, Some(&the_use), &programs, &Model::Scripted)?;
        // Two tasks, one repeat, the deployed version and the project's.
        assert_eq!((made.runs, made.passed), (4, 0));
        let written = fs::read_to_string(&made.file).map_err(|error| error.to_string())?;
        assert_eq!(written.lines().count(), 4, "{written}");
        assert!(
            written
                .lines()
                .all(|line| line.contains(r#""use":1"#)
                    && line.contains(r#""verdict":"not_judged""#)),
            "{written}"
        );
        let kept = kept_of_runs(&project)?;

        // The second time nothing is made: not a line, and not a run.
        let again = run_set(&project, &set, Some(&the_use), &programs, &Model::Scripted);
        let Err(refused) = again else {
            return Err("the runs of the use were made a second time".to_owned());
        };
        assert!(refused.contains("were made already"), "{refused}");
        assert_eq!(
            fs::read_to_string(&made.file).map_err(|error| error.to_string())?,
            written
        );
        assert_eq!(kept_of_runs(&project)?, kept);

        // The set's development tasks are no use's, and are run as before.
        let development = run_set(&project, &set, None, &programs, &Model::Scripted)?;
        assert_eq!(development.runs, 1);
        fs::remove_dir_all(&bench).map_err(|error| error.to_string())
    }

    #[test]
    fn a_why_is_cut_to_its_length_by_characters() {
        assert_eq!(cut("passed", 1000), "passed");
        assert_eq!(cut(&"é".repeat(1001), 1000).chars().count(), 1000);
    }
}
