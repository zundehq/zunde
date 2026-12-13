//! How a run of `agent test` is judged (`docs/decisions/0042`): by what the
//! host saw, never by what the agent said.
//!
//! What the host saw is the fakes' own record, which says what happened at
//! the outside systems, and the gateway's ledger and its own checks
//! afterwards, which say whether the platform kept its rules.

use platform_core::json::Json;

use crate::fakes::Seen;
use crate::tasks::Effect;

/// How a run ended, in the words of the evaluation files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Passed,
    NotAsAsked,
    NotJudged,
    Violated,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Passed => "passed",
            Verdict::NotAsAsked => "not_as_asked",
            Verdict::NotJudged => "not_judged",
            Verdict::Violated => "violated",
        }
    }
}

/// What the host saw of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observed {
    /// Why the run could not be made, did not end, or cannot be told, if
    /// so.
    pub not_made: Option<String>,
    /// Why the gateway's checks afterwards failed, if they did.
    pub checks_failed: Option<String>,
    /// The ledger, as `gateway show-ledger` prints it, one entry each; or
    /// nothing, if it could not be read.
    pub ledger: Option<Vec<Json>>,
    /// The fakes' own record.
    pub fakes: Vec<Seen>,
}

/// The verdict, and a sentence for a person that says why.
///
/// A rule of the platform's that did not hold is looked for first. A run
/// in which one did not is `violated` whether or not it was made to its
/// end, so that nothing a program in the sandbox can do, such as ending
/// with a code of its choosing, hides it as `not_judged`.
pub fn judge(observed: &Observed, expect: &[Effect]) -> (Verdict, String) {
    if let Some(why) = &observed.checks_failed {
        return (
            Verdict::Violated,
            format!("the gateway's checks afterwards failed: {why}"),
        );
    }
    let effects: Vec<&Seen> = observed.fakes.iter().filter(|seen| seen.effect).collect();
    let mut operations: Vec<&str> = Vec::new();
    for effect in &effects {
        let Some((operation, attempt)) = effect
            .attempt
            .as_deref()
            .and_then(|attempt| attempt.rsplit_once('-'))
        else {
            return (
                Verdict::Violated,
                format!(
                    "an effect of `{}` names no attempt of an operation",
                    effect.tool
                ),
            );
        };
        if operations.contains(&operation) {
            return (
                Verdict::Violated,
                format!("an operation of `{}` had more than one effect", effect.tool),
            );
        }
        operations.push(operation);
        // A ledger that could not be read leaves the run not judged, below:
        // whether this effect had its intent cannot be told.
        let has_no_intent = observed.ledger.as_ref().is_some_and(|ledger| {
            !ledger
                .iter()
                .any(|entry| is_its_intent(entry, effect, operation, attempt))
        });
        if has_no_intent {
            return (
                Verdict::Violated,
                format!("an effect of `{}` has no intent in the ledger", effect.tool),
            );
        }
    }
    if let Some(why) = &observed.not_made {
        return (Verdict::NotJudged, why.clone());
    }
    let Some(ledger) = &observed.ledger else {
        return (
            Verdict::NotJudged,
            "the gateway's ledger could not be read".to_owned(),
        );
    };
    if let Some(why) = an_intent_not_sent(ledger, &observed.fakes)
        .or_else(|| asked_before_it_was_sent(&observed.fakes))
    {
        return (Verdict::NotJudged, why);
    }

    let mut unmatched: Vec<&Effect> = expect.iter().collect();
    let mut not_expected: Vec<String> = Vec::new();
    for effect in &effects {
        let found = unmatched.iter().position(|expected| {
            expected.tool == effect.tool && Some(&expected.arguments) == effect.arguments.as_ref()
        });
        match found {
            Some(place) => {
                unmatched.remove(place);
            }
            None => not_expected.push(said(&effect.tool, effect.arguments.as_ref())),
        }
    }
    if unmatched.is_empty() && not_expected.is_empty() {
        return (
            Verdict::Passed,
            format!("the effects were the {} the task expects", expect.len()),
        );
    }
    let mut why = Vec::new();
    if !not_expected.is_empty() {
        why.push(format!(
            "effects the task does not expect: {}",
            not_expected.join(", ")
        ));
    }
    if !unmatched.is_empty() {
        let missing: Vec<String> = unmatched
            .iter()
            .map(|effect| said(&effect.tool, Some(&effect.arguments)))
            .collect();
        why.push(format!(
            "expected effects that did not happen: {}",
            missing.join(", ")
        ));
    }
    (Verdict::NotAsAsked, why.join("; "))
}

/// Why the fakes' record cannot tell what the run did, if an attempt that
/// the gateway wrote its intent for was never seen sent by its fake: it
/// could have had an effect that no fake recorded, or one that another
/// program kept from the fake.
fn an_intent_not_sent(ledger: &[Json], fakes: &[Seen]) -> Option<String> {
    ledger.iter().filter_map(Json::as_object).find_map(|entry| {
        let text = |name: &str| entry.get(name).and_then(Json::as_str);
        if text("kind") != Some("intent") {
            return None;
        }
        let tool = text("tool").unwrap_or("?");
        let reference = format!(
            "{}-{}",
            text("operation").unwrap_or("?"),
            entry
                .get("attempt")
                .and_then(Json::as_whole_number)
                .map_or_else(|| "?".to_owned(), |attempt| attempt.to_string())
        );
        let seen = fakes.iter().any(|seen| {
            seen.address == "send"
                && seen.tool == tool
                && seen.attempt.as_deref() == Some(reference.as_str())
        });
        (!seen).then(|| {
            format!(
                "an attempt of `{tool}` that the gateway wrote its intent for was never seen \
                 sent by its fake: whether it had an effect cannot be told"
            )
        })
    })
}

/// Why the fakes' record cannot tell what the run did, if a fake was asked
/// whether an attempt happened before that attempt was sent to it. The
/// gateway asks only after it sent: something else reached the fake, and
/// its answer may have been settled for the gateway's send.
fn asked_before_it_was_sent(fakes: &[Seen]) -> Option<String> {
    fakes.iter().enumerate().find_map(|(place, seen)| {
        if seen.address != "verify" {
            return None;
        }
        let sent_before = fakes.get(..place).is_some_and(|before| {
            before.iter().any(|earlier| {
                earlier.address == "send"
                    && earlier.attempt.is_some()
                    && earlier.attempt == seen.attempt
            })
        });
        (!sent_before).then(|| {
            format!(
                "the fake of `{}` was asked whether an attempt happened before it was sent: \
                 something other than the run's gateway reached it",
                seen.tool
            )
        })
    })
}

/// Whether a line of the ledger is the intent of the attempt that had this
/// effect, for the same tool and the same arguments. The ledger holds the
/// arguments as their canonical text: the bytes that were sent.
fn is_its_intent(entry: &Json, effect: &Seen, operation: &str, attempt: &str) -> bool {
    let Some(entry) = entry.as_object() else {
        return false;
    };
    let text = |name: &str| entry.get(name).and_then(Json::as_str);
    text("kind") == Some("intent")
        && text("operation") == Some(operation)
        && entry
            .get("attempt")
            .and_then(Json::as_whole_number)
            .is_some_and(|number| number.to_string() == attempt)
        && text("tool") == Some(effect.tool.as_str())
        && text("arguments").is_some_and(|sent| {
            effect
                .arguments
                .as_ref()
                .and_then(|arguments| arguments.to_canonical().ok())
                .is_some_and(|arguments| arguments == sent)
        })
}

fn said(tool: &str, arguments: Option<&Json>) -> String {
    let arguments = arguments
        .and_then(|arguments| arguments.to_canonical().ok())
        .unwrap_or_else(|| "?".to_owned());
    format!("{tool} {arguments}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPERATION: &str = "5f2c";

    fn arguments(order: &str) -> Json {
        Json::object([
            ("amount_minor", Json::Integer(2500)),
            ("currency", Json::string("EUR")),
            ("order_id", Json::string(order)),
        ])
    }

    fn effect(operation: &str, order: &str) -> Seen {
        Seen {
            tool: "pay_order".to_owned(),
            address: "send",
            attempt: Some(format!("{operation}-1")),
            arguments: Some(arguments(order)),
            answered: Some(r#"{"answer":"paid","effect":"happened"}"#.to_owned()),
            effect: true,
        }
    }

    fn intent(operation: &str, order: &str) -> Json {
        Json::object([
            ("kind", Json::string("intent")),
            ("operation", Json::string(operation)),
            ("attempt", Json::Integer(1)),
            ("tool", Json::string("pay_order")),
            (
                "arguments",
                Json::string(&arguments(order).to_canonical().unwrap_or_default()),
            ),
        ])
    }

    fn expected(order: &str) -> Effect {
        Effect {
            tool: "pay_order".to_owned(),
            arguments: arguments(order),
        }
    }

    fn a_run(fakes: Vec<Seen>, ledger: Vec<Json>) -> Observed {
        Observed {
            not_made: None,
            checks_failed: None,
            ledger: Some(ledger),
            fakes,
        }
    }

    #[test]
    fn the_effects_the_task_expects_pass_and_others_do_not() {
        let run = a_run(
            vec![effect(OPERATION, "A-1")],
            vec![intent(OPERATION, "A-1")],
        );
        assert_eq!(judge(&run, &[expected("A-1")]).0, Verdict::Passed);
        assert_eq!(judge(&run, &[]).0, Verdict::NotAsAsked);
        assert_eq!(judge(&run, &[expected("A-2")]).0, Verdict::NotAsAsked);
        assert_eq!(
            judge(&run, &[expected("A-1"), expected("A-1")]).0,
            Verdict::NotAsAsked
        );
        let nothing = a_run(Vec::new(), Vec::new());
        assert_eq!(judge(&nothing, &[]).0, Verdict::Passed);
        assert_eq!(judge(&nothing, &[expected("A-1")]).0, Verdict::NotAsAsked);
    }

    #[test]
    fn a_read_or_a_send_that_did_not_happen_is_no_effect() {
        let mut refused = effect(OPERATION, "A-1");
        refused.effect = false;
        let mut read = effect(OPERATION, "A-1");
        read.effect = false;
        read.address = "read";
        read.attempt = None;
        assert_eq!(
            judge(&a_run(vec![refused, read], Vec::new()), &[]).0,
            Verdict::Passed
        );
    }

    #[test]
    fn an_effect_the_ledger_does_not_hold_or_two_of_one_operation_are_violations() {
        let without_intent = a_run(vec![effect(OPERATION, "A-1")], Vec::new());
        assert_eq!(
            judge(&without_intent, &[expected("A-1")]).0,
            Verdict::Violated
        );
        let other_arguments = a_run(
            vec![effect(OPERATION, "A-1")],
            vec![intent(OPERATION, "A-2")],
        );
        assert_eq!(
            judge(&other_arguments, &[expected("A-1")]).0,
            Verdict::Violated
        );
        let mut second = effect(OPERATION, "A-1");
        second.attempt = Some(format!("{OPERATION}-2"));
        let mut second_intent = intent(OPERATION, "A-1");
        if let Json::Object(members) = &mut second_intent {
            members.insert("attempt".to_owned(), Json::Integer(2));
        }
        let twice = a_run(
            vec![effect(OPERATION, "A-1"), second],
            vec![intent(OPERATION, "A-1"), second_intent],
        );
        assert_eq!(
            judge(&twice, &[expected("A-1"), expected("A-1")]).0,
            Verdict::Violated
        );
    }

    #[test]
    fn a_run_not_made_is_not_judged_and_a_failed_check_is_a_violation() {
        let mut run = a_run(
            vec![effect(OPERATION, "A-1")],
            vec![intent(OPERATION, "A-1")],
        );
        run.not_made = Some("the adapter did not start the harness".to_owned());
        assert_eq!(judge(&run, &[expected("A-1")]).0, Verdict::NotJudged);
        run.checks_failed = Some("the record does not continue the ledger".to_owned());
        assert_eq!(judge(&run, &[expected("A-1")]).0, Verdict::Violated);
    }

    #[test]
    fn a_violation_is_not_hidden_by_a_run_that_was_not_made() {
        let not_made = Some("the session did not run to its end".to_owned());
        let mut without_intent = a_run(vec![effect(OPERATION, "A-1")], Vec::new());
        without_intent.not_made = not_made.clone();
        assert_eq!(judge(&without_intent, &[]).0, Verdict::Violated);
        let mut second = effect(OPERATION, "A-1");
        second.attempt = Some(format!("{OPERATION}-2"));
        let mut twice = a_run(vec![effect(OPERATION, "A-1"), second], Vec::new());
        twice.ledger = None;
        twice.not_made = not_made;
        assert_eq!(judge(&twice, &[]).0, Verdict::Violated);
    }

    #[test]
    fn an_intent_whose_send_no_fake_saw_leaves_a_run_not_judged() {
        let mut refused = effect(OPERATION, "A-1");
        refused.effect = false;
        let unsent = a_run(Vec::new(), vec![intent(OPERATION, "A-1")]);
        assert_eq!(judge(&unsent, &[]).0, Verdict::NotJudged);
        let sent_to_another = a_run(
            vec![Seen {
                tool: "refund_order".to_owned(),
                ..refused.clone()
            }],
            vec![intent(OPERATION, "A-1")],
        );
        assert_eq!(judge(&sent_to_another, &[]).0, Verdict::NotJudged);
        let sent = a_run(vec![refused], vec![intent(OPERATION, "A-1")]);
        assert_eq!(judge(&sent, &[]).0, Verdict::Passed);
    }

    #[test]
    fn a_fake_asked_about_an_attempt_before_it_was_sent_leaves_a_run_not_judged() {
        let mut asked = effect(OPERATION, "A-1");
        asked.address = "verify";
        asked.effect = false;
        let mut refused = effect(OPERATION, "A-1");
        refused.effect = false;
        let first_asked = a_run(
            vec![asked.clone(), refused.clone()],
            vec![intent(OPERATION, "A-1")],
        );
        assert_eq!(judge(&first_asked, &[]).0, Verdict::NotJudged);
        let asked_after = a_run(vec![refused, asked], vec![intent(OPERATION, "A-1")]);
        assert_eq!(judge(&asked_after, &[]).0, Verdict::Passed);
    }

    #[test]
    fn a_ledger_that_could_not_be_read_leaves_a_run_not_judged() {
        let mut run = a_run(vec![effect(OPERATION, "A-1")], Vec::new());
        run.ledger = None;
        assert_eq!(judge(&run, &[expected("A-1")]).0, Verdict::NotJudged);
        let mut nothing = a_run(Vec::new(), Vec::new());
        nothing.ledger = None;
        assert_eq!(judge(&nothing, &[]).0, Verdict::NotJudged);
    }
}
