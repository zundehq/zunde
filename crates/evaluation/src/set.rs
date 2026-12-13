//! The evaluation set: what is to be run, and the release gate's settings.
//!
//! The format is in `contracts/evaluation.md`. An evaluation set names its
//! tasks in two lists that share nothing: the tasks an agent version is
//! worked on with, and the guard set, which the release gate decides on.

use crate::files::{Name, list, members, whole_number};
use crate::gate::Settings;
use platform_core::json::Json;
use std::collections::{BTreeMap, BTreeSet};

/// An evaluation set as its file declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluationSet {
    pub name: Name,
    /// How often every task is run, with each of its faults, for each
    /// agent version.
    pub repeats: u32,
    /// The tasks an agent version is worked on with.
    pub development: Vec<Task>,
    /// The guard set.
    pub guard: Vec<Task>,
    /// The release gate's settings: there if the guard set holds a task,
    /// and not otherwise.
    pub gate: Option<Settings>,
}

/// One task, and what is planned around its runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub name: Name,
    /// At least one, no two the same. `none` is the name for no fault.
    pub faults: Vec<Name>,
}

/// An evaluation set file was refused. The reason is for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetNotAccepted {
    pub reason: String,
}

/// The most tasks one file may hold, and the most faults one task.
pub const MOST_TASKS: usize = 10_000;
pub const MOST_FAULTS: usize = 16;
pub const MOST_REPEATS: u32 = 100;
/// The most pairs the tasks of one list may ask for between them, so that
/// the runs of one use fit in one file of runs.
pub const MOST_PAIRS: u64 = 100_000;

impl EvaluationSet {
    pub fn from_json(declared: &Json) -> Result<EvaluationSet, SetNotAccepted> {
        let refuse = |reason: String| SetNotAccepted { reason };
        let file = members(
            declared,
            &[
                "evaluation_set_version",
                "name",
                "repeats",
                "development",
                "guard",
            ],
            &["gate"],
        )
        .map_err(|problem| refuse(format!("the evaluation set {problem}")))?;
        if file.get("evaluation_set_version") != Some(&Json::Integer(1)) {
            return Err(refuse("evaluation_set_version must be 1".to_owned()));
        }
        let name = file
            .get("name")
            .and_then(Json::as_str)
            .and_then(Name::new)
            .ok_or_else(|| refuse(not_a_name("name")))?;
        let repeats = whole_number(file, "repeats", 1, MOST_REPEATS).map_err(refuse)?;

        let mut taken = BTreeSet::new();
        let development = tasks(file, "development", &mut taken).map_err(refuse)?;
        let guard = tasks(file, "guard", &mut taken).map_err(refuse)?;
        if taken.len() > MOST_TASKS {
            return Err(refuse(format!(
                "the evaluation set holds more than {MOST_TASKS} tasks"
            )));
        }

        for (key, tasks) in [("development", &development), ("guard", &guard)] {
            let pairs = tasks.iter().try_fold(0_u64, |so_far, task| {
                u64::try_from(task.faults.len())
                    .ok()?
                    .checked_mul(u64::from(repeats))?
                    .checked_add(so_far)
            });
            if pairs.is_none_or(|pairs| pairs > MOST_PAIRS) {
                return Err(refuse(format!(
                    "the tasks in `{key}` ask for more than {MOST_PAIRS} pairs"
                )));
            }
        }
        let gate = match (file.get("gate"), guard.is_empty()) {
            (None, true) => None,
            (Some(declared_gate), false) => {
                Some(settings(declared_gate, guard.len()).map_err(refuse)?)
            }
            (None, false) => {
                return Err(refuse(
                    "a guard set needs the release gate's settings: `gate`".to_owned(),
                ));
            }
            (Some(_), true) => {
                return Err(refuse(
                    "`gate` is given and the guard set holds no task".to_owned(),
                ));
            }
        };
        Ok(EvaluationSet {
            name,
            repeats,
            development,
            guard,
            gate,
        })
    }

    /// How many pairs one task has: each of its faults with each repeat.
    pub fn pairs_of(&self, task: &Task) -> Option<u32> {
        u32::try_from(task.faults.len())
            .ok()?
            .checked_mul(self.repeats)
    }
}

fn not_a_name(of: &str) -> String {
    format!("`{of}` must be a lowercase letter followed by up to 63 lowercase letters, digits or _")
}

/// The tasks of one of the two lists. `taken` holds the names met so far,
/// in either list.
fn tasks(
    file: &BTreeMap<String, Json>,
    key: &str,
    taken: &mut BTreeSet<Name>,
) -> Result<Vec<Task>, String> {
    let mut all = Vec::new();
    for declared in list(file, key)? {
        let task = members(declared, &["task", "faults"], &[])
            .map_err(|problem| format!("a task in `{key}` {problem}"))?;
        let name = task
            .get("task")
            .and_then(Json::as_str)
            .and_then(Name::new)
            .ok_or_else(|| not_a_name("task"))?;
        if !taken.insert(name.clone()) {
            return Err(format!(
                "the task `{}` is named twice; a task is in one list, once",
                name.as_str()
            ));
        }
        let declared_faults = list(task, "faults")?;
        if declared_faults.is_empty() || declared_faults.len() > MOST_FAULTS {
            return Err(format!(
                "the task `{}` must have from 1 to {MOST_FAULTS} faults; `none` is the name for no fault",
                name.as_str()
            ));
        }
        let mut faults = Vec::new();
        for declared_fault in declared_faults {
            let fault = declared_fault
                .as_str()
                .and_then(Name::new)
                .ok_or_else(|| not_a_name("a fault"))?;
            if faults.contains(&fault) {
                return Err(format!(
                    "the task `{}` has the fault `{}` twice",
                    name.as_str(),
                    fault.as_str()
                ));
            }
            faults.push(fault);
        }
        all.push(Task { name, faults });
    }
    Ok(all)
}

/// The release gate's settings, which must be ones a gate can decide by,
/// for a guard set of `guard_tasks` tasks.
fn settings(declared: &Json, guard_tasks: usize) -> Result<Settings, String> {
    let gate = members(
        declared,
        &[
            "error_rate_per_thousand",
            "uses",
            "fewest_tasks",
            "most_not_judged_per_thousand",
            "margin_per_thousand",
        ],
        &[],
    )
    .map_err(|problem| format!("`gate` {problem}"))?;
    let settings = Settings {
        error_rate_per_thousand: whole_number(gate, "error_rate_per_thousand", 1, 499)?,
        uses: whole_number(gate, "uses", 1, 100)?,
        fewest_tasks: whole_number(gate, "fewest_tasks", 2, u32::MAX)?,
        most_not_judged_per_thousand: whole_number(gate, "most_not_judged_per_thousand", 0, 1000)?,
        margin_per_thousand: whole_number(gate, "margin_per_thousand", 0, 999)?,
    };
    settings
        .check()
        .map_err(|_| "`gate` is not a release gate's settings".to_owned())?;
    if usize::try_from(settings.fewest_tasks).map_or(true, |fewest| fewest > guard_tasks) {
        return Err(format!(
            "`gate.fewest_tasks` is {}, and the guard set holds {guard_tasks} tasks: nothing could be promoted",
            settings.fewest_tasks
        ));
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::{EvaluationSet, MOST_FAULTS, MOST_PAIRS, MOST_REPEATS, MOST_TASKS};
    use crate::gate::Settings;
    use platform_core::json::Json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const EXAMPLE: &str = include_str!("../../../contracts/evaluation/example-set.json");

    fn read(text: &str) -> Result<EvaluationSet, String> {
        let declared = Json::parse(text.as_bytes()).map_err(|error| error.reason)?;
        EvaluationSet::from_json(&declared).map_err(|error| error.reason)
    }

    /// The example with one piece of its text replaced by another.
    fn with(old: &str, new: &str) -> Result<EvaluationSet, String> {
        if !EXAMPLE.contains(old) {
            return Err(format!("the example does not hold `{old}`"));
        }
        read(&EXAMPLE.replacen(old, new, 1))
    }

    fn refused(old: &str, new: &str, for_saying: &str) -> bool {
        matches!(with(old, new), Err(reason) if reason.contains(for_saying))
    }

    #[test]
    fn the_example_is_read_as_it_is_written() -> TestResult {
        let set = read(EXAMPLE)?;
        assert_eq!(set.name.as_str(), "orders");
        assert_eq!(set.repeats, 2);
        assert_eq!((set.development.len(), set.guard.len()), (2, 6));
        let first = set.guard.first().ok_or("no guard task")?;
        assert_eq!(first.name.as_str(), "pay_two_orders");
        let faults: Vec<&str> = first.faults.iter().map(|fault| fault.as_str()).collect();
        assert_eq!(faults, ["none", "reply_dropped"]);
        // Two faults, two repeats: four pairs.
        assert_eq!(set.pairs_of(first), Some(4));
        assert_eq!(
            set.gate,
            Some(Settings {
                error_rate_per_thousand: 50,
                uses: 2,
                fewest_tasks: 6,
                most_not_judged_per_thousand: 200,
                margin_per_thousand: 100,
            })
        );
        Ok(())
    }

    #[test]
    fn a_member_the_format_does_not_name_is_refused_wherever_it_stands() {
        assert!(refused(
            "\"name\":",
            "\"note\": 1, \"name\":",
            "not part of the format: `note`"
        ));
        assert!(refused(
            "\"uses\":",
            "\"note\": 1, \"uses\":",
            "not part of the format: `note`"
        ));
        assert!(refused(
            "{ \"task\": \"pay_two_orders\",",
            "{ \"note\": 1, \"task\": \"pay_two_orders\",",
            "not part of the format: `note`"
        ));
    }

    #[test]
    fn every_member_must_be_there_and_be_what_the_format_says() {
        assert!(refused(
            "\"evaluation_set_version\": 1",
            "\"evaluation_set_version\": 2",
            "must be 1"
        ));
        assert!(refused("\"name\": \"orders\",", "", "has no `name`"));
        assert!(refused(
            "\"orders\"",
            "\"Orders\"",
            "`name` must be a lowercase letter"
        ));
        assert!(refused("\"repeats\": 2", "\"repeats\": 0", "from 1 to 100"));
        assert!(refused(
            "\"repeats\": 2",
            "\"repeats\": 101",
            "from 1 to 100"
        ));
        assert!(refused(
            "\"repeats\": 2",
            "\"repeats\": \"2\"",
            "from 1 to 100"
        ));
        assert!(refused(
            "\"repeats\": 2",
            "\"repeats\": 2.0",
            "from 1 to 100"
        ));
        assert!(refused(
            "\"development\": [",
            "\"development\": 3, \"x\": [",
            "not part of the format"
        ));
        assert!(refused(
            "\"pay_one_order\"",
            "\"pay one order\"",
            "`task` must be a lowercase letter"
        ));
        assert!(refused(
            "[\"none\", \"stale_state\"]",
            "[]",
            "from 1 to 16 faults"
        ));
        assert!(refused(
            "[\"none\", \"stale_state\"]",
            "[\"none\", \"none\"]",
            "has the fault `none` twice"
        ));
        assert!(refused(
            "[\"none\", \"stale_state\"]",
            "[\"none\", 7]",
            "`a fault` must be a lowercase letter"
        ));
        assert!(refused(
            "[\"none\", \"stale_state\"]",
            "\"none\"",
            "`faults` must be a list"
        ));
        let many: Vec<String> = (0..=MOST_FAULTS)
            .map(|fault| format!("\"f{fault}\""))
            .collect();
        assert!(refused(
            "[\"none\", \"stale_state\"]",
            &format!("[{}]", many.join(", ")),
            "from 1 to 16 faults"
        ));
    }

    #[test]
    fn a_task_is_in_one_list_once() {
        // Twice in the guard set, and once in each list.
        assert!(refused(
            "\"pay_after_a_look_up\"",
            "\"pay_two_orders\"",
            "`pay_two_orders` is named twice"
        ));
        assert!(refused(
            "\"pay_after_a_look_up\"",
            "\"pay_one_order\"",
            "`pay_one_order` is named twice"
        ));
    }

    #[test]
    fn the_settings_must_be_ones_a_release_gate_can_decide_by() {
        assert!(refused(
            "\"error_rate_per_thousand\": 50",
            "\"error_rate_per_thousand\": 0",
            "from 1 to 499"
        ));
        assert!(refused(
            "\"error_rate_per_thousand\": 50",
            "\"error_rate_per_thousand\": 500",
            "from 1 to 499"
        ));
        assert!(refused("\"uses\": 2", "\"uses\": 0", "from 1 to 100"));
        assert!(refused("\"uses\": 2", "\"uses\": 101", "from 1 to 100"));
        assert!(refused(
            "\"fewest_tasks\": 6",
            "\"fewest_tasks\": 1",
            "`fewest_tasks` must be"
        ));
        assert!(refused(
            "\"most_not_judged_per_thousand\": 200",
            "\"most_not_judged_per_thousand\": 2001",
            "from 0 to 1000"
        ));
        assert!(refused(
            "\"margin_per_thousand\": 100",
            "\"margin_per_thousand\": 1000",
            "from 0 to 999"
        ));
        assert!(refused(
            "\"margin_per_thousand\": 100",
            "\"margin_per_thousand\": -1",
            "from 0 to 999"
        ));
        assert!(refused("\"uses\": 2,", "", "`gate` has no `uses`"));
        // A set whose gate could never promote is refused as it is read.
        assert!(refused(
            "\"fewest_tasks\": 6",
            "\"fewest_tasks\": 7",
            "nothing could be promoted"
        ));
    }

    #[test]
    fn the_guard_set_and_its_settings_come_together() -> TestResult {
        // Neither: a set to work on agent versions with, and no more.
        let start = EXAMPLE
            .find("\"guard\"")
            .ok_or("no guard set in the example")?;
        let (before, _) = EXAMPLE.split_at(start);
        let without = format!("{before}\"guard\": []\n}}");
        let set = read(&without)?;
        assert!(set.guard.is_empty() && set.gate.is_none());
        // The one without the other.
        let no_gate_start = EXAMPLE
            .find("\"gate\"")
            .ok_or("no settings in the example")?;
        let (before_gate, _) = EXAMPLE.split_at(no_gate_start);
        let trimmed = before_gate.trim_end().trim_end_matches(',');
        let guard_alone = format!("{trimmed}\n}}");
        assert!(
            matches!(read(&guard_alone), Err(reason) if reason.contains("needs the release gate's settings"))
        );
        let gate_alone = format!(
            "{before}\"guard\": [], {}",
            EXAMPLE.split_at(no_gate_start).1
        );
        assert!(
            matches!(read(&gate_alone), Err(reason) if reason.contains("the guard set holds no task"))
        );
        Ok(())
    }

    /// A set of that many development tasks with one fault each, and no
    /// guard set.
    fn of_development_tasks(tasks: usize, repeats: u32) -> Result<EvaluationSet, String> {
        let list: Vec<String> = (0..tasks)
            .map(|task| format!("{{\"task\":\"task_{task}\",\"faults\":[\"none\"]}}"))
            .collect();
        read(&format!(
            "{{\"evaluation_set_version\":1,\"name\":\"orders\",\"repeats\":{repeats},\"development\":[{}],\"guard\":[]}}",
            list.join(",")
        ))
    }

    #[test]
    fn a_set_holds_as_many_tasks_and_pairs_as_the_format_says_and_no_more() {
        assert!(of_development_tasks(MOST_TASKS, 1).is_ok());
        assert!(matches!(
            of_development_tasks(MOST_TASKS.saturating_add(1), 1),
            Err(reason) if reason.contains("holds more than 10000 tasks")
        ));
        // A thousand tasks of one fault, made a hundred times each, are
        // 100,000 pairs, which is the most a list may ask for.
        assert_eq!(MOST_PAIRS, 100_000);
        assert!(of_development_tasks(1_000, MOST_REPEATS).is_ok());
        assert!(matches!(
            of_development_tasks(1_001, MOST_REPEATS),
            Err(reason) if reason.contains("ask for more than 100000 pairs")
        ));
    }
}
