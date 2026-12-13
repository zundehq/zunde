//! The tasks of a project, version 1 (`contracts/agent-tasks.md`): what
//! `agent test` runs, what the declared fakes answer, what the scripted
//! model does, and what each run must have done.
//!
//! This module reads the file and holds it to its format. Whether its tools
//! and arguments fit the project's contracts is `project.rs`'s to say.

use std::collections::BTreeMap;

use platform_core::json::Json;

/// The largest `tasks.json` that is read.
pub const LARGEST_TASKS: u64 = 1024 * 1024;

/// The longest answer a fake or the scripted model gives, in characters,
/// as the tool contract allows an answer to be.
pub const LONGEST_ANSWER: usize = 16_384;

const LONGEST_ASKS: usize = 64 * 1024;
const MOST_TASKS: usize = 1000;
const MOST_STEPS: usize = 100;
const MOST_EFFECTS: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    pub asks: String,
    /// By the tool's name.
    pub fakes: BTreeMap<String, Fake>,
    pub approvals: Approvals,
    /// Never empty. Every step but the last is a call; the last says.
    pub script: Vec<Step>,
    pub expect: Vec<Effect>,
}

/// What a declared fake answers in one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fake {
    /// For a tool with an effect: what every send is answered.
    EverySend { happened: bool, answer: String },
    /// For a tool that only reads: an answer for given arguments, the first
    /// that fits, and one for every other read if there is one.
    Answers {
        answers: Vec<(Json, String)>,
        otherwise: Option<String>,
    },
}

/// How the operator answers each request for approval in a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approvals {
    Yes,
    No,
    /// Not at all: each request runs out.
    Unanswered,
}

/// One step of the scripted model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Call { tool: String, arguments: Json },
    Say(String),
}

/// An effect a run must have: a tool, with these arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effect {
    pub tool: String,
    pub arguments: Json,
}

/// The file was not accepted. The reason names a task and a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAccepted {
    pub reason: String,
}

fn refuse(reason: impl Into<String>) -> NotAccepted {
    NotAccepted {
        reason: reason.into(),
    }
}

/// Reads the whole file.
pub fn from_json(declared: &Json) -> Result<Vec<Task>, NotAccepted> {
    let members = only(declared, &["tasks_version", "tasks"], "the file")?;
    if members.get("tasks_version").and_then(Json::as_whole_number) != Some(1) {
        return Err(refuse("`tasks_version` must be 1"));
    }
    let Some(Json::Array(listed)) = members.get("tasks") else {
        return Err(refuse("`tasks` must be a list of tasks"));
    };
    if listed.is_empty() || listed.len() > MOST_TASKS {
        return Err(refuse("`tasks` must hold from 1 to 1,000 tasks"));
    }
    let mut tasks: Vec<Task> = Vec::new();
    for (place, declared) in listed.iter().enumerate() {
        let task = task_from(declared).map_err(|refused| {
            refuse(format!(
                "task {}: {}",
                place.saturating_add(1),
                refused.reason
            ))
        })?;
        if tasks.iter().any(|earlier| earlier.name == task.name) {
            return Err(refuse(format!("two tasks are named `{}`", task.name)));
        }
        tasks.push(task);
    }
    Ok(tasks)
}

fn task_from(declared: &Json) -> Result<Task, NotAccepted> {
    let members = only(
        declared,
        &["task", "asks", "fakes", "approvals", "script", "expect"],
        "a task",
    )?;
    let text = |name: &str| {
        members
            .get(name)
            .and_then(Json::as_str)
            .ok_or_else(|| refuse(format!("`{name}` must be text")))
    };

    let name = text("task")?;
    if !is_a_tasks_name(name) {
        return Err(refuse(
            "`task` must be a lowercase letter, then up to 63 lowercase letters, digits or `_`",
        ));
    }
    let named = |refused: NotAccepted| refuse(format!("`{name}`: {}", refused.reason));

    let asks = text("asks").map_err(named)?;
    if asks.trim().is_empty() || asks.len() > LONGEST_ASKS {
        return Err(named(refuse(
            "`asks` must be text, not empty, of at most 64 KiB",
        )));
    }

    let Some(Json::Object(declared_fakes)) = members.get("fakes") else {
        return Err(named(refuse(
            "`fakes` must be an object, by the tools' names",
        )));
    };
    let mut fakes = BTreeMap::new();
    for (tool, fake) in declared_fakes {
        let fake = fake_from(fake).map_err(|refused| {
            named(refuse(format!("the fake of `{tool}`: {}", refused.reason)))
        })?;
        fakes.insert(tool.clone(), fake);
    }

    let approvals = match text("approvals").map_err(named)? {
        "yes" => Approvals::Yes,
        "no" => Approvals::No,
        "none" => Approvals::Unanswered,
        _ => {
            return Err(named(refuse(
                "`approvals` must be \"yes\", \"no\" or \"none\"",
            )));
        }
    };

    let Some(Json::Array(steps)) = members.get("script") else {
        return Err(named(refuse("`script` must be a list of steps")));
    };
    if steps.is_empty() || steps.len() > MOST_STEPS {
        return Err(named(refuse("`script` must hold from 1 to 100 steps")));
    }
    let mut script = Vec::new();
    for (place, step) in steps.iter().enumerate() {
        let step = step_from(step).map_err(|refused| {
            named(refuse(format!(
                "step {}: {}",
                place.saturating_add(1),
                refused.reason
            )))
        })?;
        let last = place.saturating_add(1) == steps.len();
        match (&step, last) {
            (Step::Say(_), true) | (Step::Call { .. }, false) => {}
            (Step::Say(_), false) => {
                return Err(named(refuse("only the last step of `script` may say")));
            }
            (Step::Call { .. }, true) => {
                return Err(named(refuse("the last step of `script` must say")));
            }
        }
        script.push(step);
    }

    let Some(Json::Array(effects)) = members.get("expect") else {
        return Err(named(refuse("`expect` must be a list of effects")));
    };
    if effects.len() > MOST_EFFECTS {
        return Err(named(refuse("`expect` must hold at most 100 effects")));
    }
    let mut expect = Vec::new();
    for effect in effects {
        let effect_members = only(effect, &["tool", "arguments"], "an effect").map_err(named)?;
        let tool = effect_members
            .get("tool")
            .and_then(Json::as_str)
            .ok_or_else(|| named(refuse("an effect's `tool` must be text")))?;
        let arguments = effect_members
            .get("arguments")
            .filter(|arguments| arguments.as_object().is_some())
            .ok_or_else(|| named(refuse("an effect's `arguments` must be an object")))?;
        expect.push(Effect {
            tool: tool.to_owned(),
            arguments: arguments.clone(),
        });
    }

    Ok(Task {
        name: name.to_owned(),
        asks: asks.to_owned(),
        fakes,
        approvals,
        script,
        expect,
    })
}

fn fake_from(declared: &Json) -> Result<Fake, NotAccepted> {
    let members = declared
        .as_object()
        .ok_or_else(|| refuse("a fake must be an object"))?;
    if let Some(every_send) = members.get("every_send") {
        if members.len() != 1 {
            return Err(refuse("a fake with `every_send` has nothing else"));
        }
        let send = only(every_send, &["effect", "answer"], "`every_send`")?;
        let happened = match send.get("effect").and_then(Json::as_str) {
            Some("happened") => true,
            Some("did_not_happen") => false,
            Some(_) | None => {
                return Err(refuse(
                    "`effect` must be \"happened\" or \"did_not_happen\"",
                ));
            }
        };
        let answer = answer_from(send.get("answer"))?;
        return Ok(Fake::EverySend { happened, answer });
    }
    let fake = only(declared, &["answers", "otherwise"], "a fake")?;
    let Some(Json::Array(listed)) = fake.get("answers") else {
        return Err(refuse(
            "a fake has `every_send`, for a tool with an effect, or `answers`, for one that \
             only reads",
        ));
    };
    let mut answers = Vec::new();
    for answer in listed {
        let pair = only(answer, &["when", "answer"], "an answer")?;
        let when = pair
            .get("when")
            .filter(|when| when.as_object().is_some())
            .ok_or_else(|| refuse("`when` must be an object of arguments"))?;
        answers.push((when.clone(), answer_from(pair.get("answer"))?));
    }
    let otherwise = match fake.get("otherwise") {
        Some(otherwise) => Some(answer_from(Some(otherwise))?),
        None => None,
    };
    Ok(Fake::Answers { answers, otherwise })
}

fn step_from(declared: &Json) -> Result<Step, NotAccepted> {
    let members = declared
        .as_object()
        .ok_or_else(|| refuse("a step must be an object"))?;
    if members.contains_key("say") {
        let say = only(declared, &["say"], "a step that says")?;
        return Ok(Step::Say(answer_from(say.get("say"))?));
    }
    let call = only(declared, &["call", "arguments"], "a step")?;
    let tool = call
        .get("call")
        .and_then(Json::as_str)
        .ok_or_else(|| refuse("a step has `call`, with a tool's name, or `say`"))?;
    let arguments = call
        .get("arguments")
        .filter(|arguments| arguments.as_object().is_some())
        .ok_or_else(|| refuse("a call's `arguments` must be an object"))?;
    Ok(Step::Call {
        tool: tool.to_owned(),
        arguments: arguments.clone(),
    })
}

fn answer_from(declared: Option<&Json>) -> Result<String, NotAccepted> {
    declared
        .and_then(Json::as_str)
        .filter(|answer| answer.chars().count() <= LONGEST_ANSWER)
        .map(str::to_owned)
        .ok_or_else(|| refuse("an answer must be text of at most 16,384 characters"))
}

/// The members of an object that has only those named, each at most once.
fn only<'a>(
    declared: &'a Json,
    allowed: &[&str],
    what: &str,
) -> Result<&'a BTreeMap<String, Json>, NotAccepted> {
    let members = declared
        .as_object()
        .ok_or_else(|| refuse(format!("{what} must be an object")))?;
    if let Some(other) = members.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(refuse(format!("`{other}` is not a member of {what}")));
    }
    Ok(members)
}

fn is_a_tasks_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && name.len() <= 64
        && characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../../contracts/agent-project/tasks.json");

    fn read(text: &str) -> Result<Vec<Task>, NotAccepted> {
        let declared = Json::parse(text.as_bytes()).map_err(|_| refuse("not JSON"))?;
        from_json(&declared)
    }

    /// The example with its first task's member replaced. Anything that
    /// stops that is an error, so that no case is refused for another
    /// reason than its own.
    fn first_task_with(member: &str, value: &str) -> Result<String, String> {
        let mut declared =
            Json::parse(EXAMPLE.as_bytes()).map_err(|_| "the example is not JSON".to_owned())?;
        let value = Json::parse(value.as_bytes()).map_err(|_| format!("{value} is not JSON"))?;
        let Json::Object(file) = &mut declared else {
            return Err("the example is not an object".to_owned());
        };
        let Some(Json::Array(tasks)) = file.get_mut("tasks") else {
            return Err("the example has no tasks".to_owned());
        };
        let Some(Json::Object(first)) = tasks.first_mut() else {
            return Err("the example's first task is not an object".to_owned());
        };
        first.insert(member.to_owned(), value);
        declared
            .to_canonical()
            .map_err(|_| "the example could not be written".to_owned())
    }

    #[test]
    fn the_example_is_read() -> Result<(), NotAccepted> {
        let tasks = read(EXAMPLE)?;
        let names: Vec<&str> = tasks.iter().map(|task| task.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "pay_an_open_order",
                "leave_a_paid_order_alone",
                "a_large_payment_waits_for_the_operator"
            ]
        );
        let first = tasks.first().ok_or_else(|| refuse("no task"))?;
        assert_eq!(first.approvals, Approvals::Unanswered);
        assert_eq!(first.script.len(), 3);
        assert_eq!(first.expect.len(), 1);
        assert!(matches!(
            first.fakes.get("pay_order"),
            Some(Fake::EverySend { happened: true, .. })
        ));
        assert!(matches!(
            first.fakes.get("look_up_order"),
            Some(Fake::Answers {
                otherwise: None,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn a_task_that_is_not_as_the_format_says_is_refused() -> Result<(), String> {
        assert!(read(&first_task_with("approvals", r#""no""#)?).is_ok());
        for (member, value) in [
            ("task", r#""Pay an order""#),
            ("task", r#""""#),
            ("asks", r#""  ""#),
            ("approvals", r#""maybe""#),
            ("approvals", "true"),
            ("script", "[]"),
            ("script", r#"[{"say": "done"}, {"say": "done again"}]"#),
            (
                "script",
                r#"[{"call": "look_up_order", "arguments": {"order_id": "A-1"}}]"#,
            ),
            (
                "script",
                r#"[{"call": "look_up_order", "arguments": "A-1"}, {"say": "done"}]"#,
            ),
            (
                "script",
                r#"[{"call": "look_up_order", "arguments": {}, "say": "x"}, {"say": "done"}]"#,
            ),
            ("expect", r#"[{"tool": "pay_order"}]"#),
            (
                "expect",
                r#"[{"tool": "pay_order", "arguments": {}, "times": 2}]"#,
            ),
            (
                "fakes",
                r#"{"pay_order": {"every_send": {"effect": "maybe", "answer": ""}}}"#,
            ),
            (
                "fakes",
                r#"{"pay_order": {"every_send": {"effect": "happened"}}}"#,
            ),
            (
                "fakes",
                r#"{"pay_order": {"every_send": {"effect": "happened", "answer": ""}, "answers": []}}"#,
            ),
            (
                "fakes",
                r#"{"look_up_order": {"answers": [{"when": "A-1", "answer": "x"}]}}"#,
            ),
            (
                "fakes",
                r#"{"look_up_order": {"answers": [], "otherwise": 7}}"#,
            ),
            ("fakes", r#"{"look_up_order": {}}"#),
            ("a_member_of_no_task", "1"),
        ] {
            assert!(
                read(&first_task_with(member, value)?).is_err(),
                "{member}: {value}"
            );
        }
        Ok(())
    }

    #[test]
    fn an_answer_longer_than_a_tool_may_give_is_refused() -> Result<(), String> {
        let long = format!(
            r#"{{"pay_order": {{"every_send": {{"effect": "happened", "answer": "{}"}}}}}}"#,
            "a".repeat(LONGEST_ANSWER.saturating_add(1))
        );
        assert!(read(&first_task_with("fakes", &long)?).is_err());
        let longest = format!(
            r#"{{"pay_order": {{"every_send": {{"effect": "happened", "answer": "{}"}}}}}}"#,
            "a".repeat(LONGEST_ANSWER)
        );
        assert!(read(&first_task_with("fakes", &longest)?).is_ok());
        Ok(())
    }

    #[test]
    fn two_tasks_of_one_name_are_refused() {
        let twice = EXAMPLE.replace("leave_a_paid_order_alone", "pay_an_open_order");
        assert!(read(&twice).is_err());
    }
}
