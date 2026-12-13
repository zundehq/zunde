//! Whether a tool call is allowed (step 4; invariant 13).
//!
//! A policy is the operator's instructions for what a session may do. The
//! operator gives the gateway one file of named policies, and names one of
//! them for each session. The format is described in `contracts/policy.md`.
//!
//! **Nothing is allowed unless a policy allows it.** A tool the session's
//! policy does not list is forbidden, and so is every call of a session
//! whose policy the file does not hold.
//!
//! **The order is fixed** ([`decide`]): what is forbidden is removed first;
//! then what is left is checked against the limits that need a person's
//! approval; only what passes both is allowed as it stands.
//!
//! **A session that was handed untrusted content is judged more strictly**
//! (invariant 17, `content_gate.rs`). A rule says what its tool may still
//! do for such a session. A rule that says nothing asks for an approval of
//! every call that would otherwise be made as it stands.
//!
//! The answer "allowed" is a [`Consent`], and the ledger writes no intent
//! without one (`ledger::record_intent`). So no call can be sent that this
//! module, or an approval, did not agree to: the compiler refuses the code.
//!
//! **A rule can also cap what one session uses up of its tool** (its
//! `session_caps`). This module reads the caps and checks them against the
//! tools. What a session has used up is worked out where the intent is
//! written (`budget.rs`), not here: it depends on what was sent before, and
//! a verdict depends on the call alone.
//!
//! **And a policy says how many tool calls one session may make in all**
//! (`calls_in_all`), whatever becomes of them. Every policy must say it: no
//! number is a safe guess. The count is kept and checked by storage, before
//! anything else is done for a call (`storage::CallStorage`).
//!
//! **A policy may also say what a session may use of its model** (`model`):
//! which models, how many calls, how many tokens. A policy that does not
//! say grants no model call. The rules are in `model_call.rs`; this module
//! only reads the member.

use std::collections::{BTreeMap, BTreeSet};

use crate::approval::ApprovalId;
use crate::budget::{Caps, Total};
use crate::content_gate::{BecauseFlagged, WhenFlagged};
use crate::json::Json;
use crate::model_call::{ModelCaps, ModelRule};
use crate::operation::{OperationKey, ToolCall};
use crate::own_tools::OwnTool;
use crate::tool_contract::{Does, ToolContract, ToolName, is_plain_name};

/// How many tool calls a session may make whose policy the operator's file
/// does not hold. Each is denied, and each is written down, so they are
/// bounded like any other session's.
pub const CALLS_WITHOUT_A_POLICY: u64 = 100;

/// A policy's name: a lowercase letter, then up to 63 more lowercase
/// letters, digits or `_`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PolicyName(String);

impl PolicyName {
    pub fn new(name: &str) -> Option<PolicyName> {
        is_plain_name(name).then(|| PolicyName(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Every policy the operator gave the gateway, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policies {
    by_name: BTreeMap<PolicyName, Policy>,
}

/// What sessions under one policy may do: a rule for each tool they may
/// use. A tool with no rule is forbidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    tools: BTreeMap<ToolName, ToolRule>,
    /// How many tool calls one session may make in all.
    calls_in_all: u64,
    /// What a session may use of its model. `None` if the policy says
    /// nothing of a model: every model call of its sessions is refused.
    model: Option<ModelRule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ToolRule {
    /// Every call of the tool needs an approval, whatever its arguments.
    always_needs_approval: bool,
    limits: Vec<Limit>,
    /// What one session may use up of the tool. Empty if the rule sets no
    /// cap.
    session_caps: Caps,
    /// What a session may still do with the tool once it was handed
    /// untrusted content.
    when_flagged: WhenFlagged,
}

/// A limit on one whole-number argument, such as an amount.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Limit {
    argument: String,
    /// A call with a larger value needs an approval.
    needs_approval_above: Option<i64>,
    /// A call with a larger value is forbidden.
    forbidden_above: Option<i64>,
}

/// A policy file was refused. The reason is for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyNotAccepted {
    pub reason: String,
}

/// What policy says about one tool call.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Not allowed. The call ends as denied.
    Forbidden,
    /// Not allowed because the session was handed untrusted content, and
    /// the rule denies the tool to such a session. The call ends as
    /// denied, and counts as blocked.
    ForbiddenWhenFlagged,
    /// Allowed only if the operator approves this very call. `why` is shown
    /// to the operator with the request.
    NeedsApproval {
        why: String,
        /// Whether one reason, or the only one, is that the session was
        /// handed untrusted content. `why` says it then.
        because_flagged: BecauseFlagged,
    },
    /// Allowed as it stands.
    Allowed(Consent),
}

/// Leave to carry out one operation: policy allows it as it stands, or the
/// operator approved it and that approval has been used up for this.
///
/// Only [`decide`] and [`crate::approval::Request::use_up`] create one, and
/// `ledger::record_intent` takes it. It cannot be copied, and it is tied to
/// the operation it was given for.
#[derive(Debug, PartialEq, Eq)]
pub struct Consent {
    operation: OperationKey,
    approval: Option<ApprovalId>,
}

impl Consent {
    pub(crate) fn after_approval(operation: OperationKey, approval: ApprovalId) -> Consent {
        Consent {
            operation,
            approval: Some(approval),
        }
    }

    pub(crate) fn operation(&self) -> &OperationKey {
        &self.operation
    }

    /// The approval this consent came from, if it needed one. Taking it
    /// uses the consent up.
    pub(crate) fn into_approval(self) -> Option<ApprovalId> {
        self.approval
    }

    /// For this package's own tests of the ledger: a consent as policy
    /// would give it.
    #[cfg(test)]
    pub(crate) fn in_a_test(operation: OperationKey) -> Consent {
        Consent {
            operation,
            approval: None,
        }
    }
}

/// Decides one tool call (step 4). `policy` is the policy the session
/// names, or `None` if the operator's file holds no policy of that name.
/// The call's arguments must already have passed the tool's schema.
///
/// The values a limit is applied to are read from the call's canonical
/// form, the very bytes the intent records and the send carries, and the
/// consent is for the key of that same call.
///
/// The order is fixed:
///
/// 1. **Forbidden first.** No policy, no rule for the tool, or a value
///    above a limit's `forbidden_above`: forbidden. Then, for a session
///    that is flagged, a rule that denies its tool to such a session.
/// 2. **Then what needs a person.** A rule that always needs an approval,
///    or a value above a limit's `needs_approval_above`: needs approval.
///    And, for a session that is flagged, every call whose rule does not
///    say `allow` for such a session.
/// 3. **Otherwise allowed,** with a consent for this operation.
///
/// A limit that cannot be applied, because the argument is missing or is
/// not a whole number, forbids the call. The gateway does not start with
/// such a limit ([`Policies::check_against`]), so this is not expected.
///
/// Whether the session is flagged is read from the call's session, as it
/// was when the request arrived. What becomes of a call whose session is
/// flagged only afterwards is in `content_gate::flagged_since_judged`.
pub fn decide(policy: Option<&Policy>, call: &ToolCall) -> Verdict {
    let Some(rule) = policy.and_then(|policy| policy.tools.get(call.tool)) else {
        return Verdict::Forbidden;
    };
    let Ok(arguments) = Json::parse(call.canonical_arguments.as_bytes()) else {
        return Verdict::Forbidden;
    };
    let mut values = Vec::new();
    for limit in &rule.limits {
        let Some(Json::Integer(value)) = arguments
            .as_object()
            .and_then(|members| members.get(&limit.argument))
        else {
            return Verdict::Forbidden;
        };
        if limit.forbidden_above.is_some_and(|most| *value > most) {
            return Verdict::Forbidden;
        }
        values.push((limit, *value));
    }

    // What a flagged session may still do with this tool. `allow` leaves
    // the call to be judged as any other session's.
    let since_flagged = match (call.session.flagged, rule.when_flagged) {
        (false, _) | (true, WhenFlagged::Allow) => None,
        (true, WhenFlagged::Deny) => return Verdict::ForbiddenWhenFlagged,
        (true, WhenFlagged::Ask) => Some("the session was handed untrusted content"),
    };

    // Why the call needs a person whatever its session was handed, if it
    // does.
    let mut needs_a_person = rule
        .always_needs_approval
        .then(|| "the policy asks for an approval of every call of this tool".to_owned());
    for (limit, value) in values {
        if needs_a_person.is_none()
            && let Some(most) = limit.needs_approval_above.filter(|most| value > *most)
        {
            needs_a_person = Some(format!("{} is above {most}", limit.argument));
        }
    }
    match (needs_a_person, since_flagged) {
        (Some(why), None) => Verdict::NeedsApproval {
            why,
            because_flagged: BecauseFlagged::No,
        },
        (Some(why), Some(flagged)) => Verdict::NeedsApproval {
            why: format!("{why}; and {flagged}"),
            because_flagged: BecauseFlagged::Also,
        },
        (None, Some(flagged)) => Verdict::NeedsApproval {
            why: flagged.to_owned(),
            because_flagged: BecauseFlagged::Only,
        },
        (None, None) => Verdict::Allowed(Consent {
            operation: call.operation(),
            approval: None,
        }),
    }
}

impl Policy {
    /// Whether the policy has a rule for the tool. A session is shown only
    /// the tools its policy has a rule for.
    pub fn has_a_rule_for(&self, tool: &ToolName) -> bool {
        self.tools.contains_key(tool)
    }

    /// The caps this policy sets on one session's use of a tool. `None` if
    /// the policy has no rule for the tool: every call of it is forbidden,
    /// and a caller that gets `None` sends nothing.
    pub fn caps_on(&self, tool: &ToolName) -> Option<&Caps> {
        self.tools.get(tool).map(|rule| &rule.session_caps)
    }

    /// How many tool calls one session under this policy may make in all,
    /// whatever becomes of them.
    pub fn calls_in_all(&self) -> u64 {
        self.calls_in_all
    }

    /// What this policy grants a session of its model, if anything
    /// (`model_call.rs`).
    pub fn model(&self) -> Option<&ModelRule> {
        self.model.as_ref()
    }

    /// What this policy says of a tool for a session that was handed
    /// untrusted content. `None` if the policy has no rule for the tool:
    /// as with the caps, a caller that gets `None` sends nothing.
    pub fn when_flagged(&self, tool: &ToolName) -> Option<WhenFlagged> {
        self.tools.get(tool).map(|rule| rule.when_flagged)
    }
}

impl Policies {
    /// The policy of this name, if the operator's file holds one.
    pub fn named(&self, name: &PolicyName) -> Option<&Policy> {
        self.by_name.get(name)
    }

    /// A policy that grants model calls, if the file holds one. A gateway
    /// without a model door does not start with such a file: its sessions
    /// would be granted what they could never use.
    pub fn one_that_grants_a_model(&self) -> Option<&PolicyName> {
        self.by_name
            .iter()
            .find(|(_, policy)| policy.model.is_some())
            .map(|(name, _)| name)
    }

    /// Reads a policy file. It is read strictly: a field that is not part
    /// of the format, a missing one, or a rule that contradicts itself
    /// refuses the whole file.
    pub fn from_json(declared: &Json) -> Result<Policies, PolicyNotAccepted> {
        let refuse = |reason: String| PolicyNotAccepted { reason };
        let file = members(declared, &["policy_version", "policies"], &[])
            .map_err(|problem| refuse(format!("the policy file {problem}")))?;
        if file.get("policy_version") != Some(&Json::Integer(1)) {
            return Err(refuse("policy_version must be 1".to_owned()));
        }
        let declared_policies = file
            .get("policies")
            .and_then(Json::as_object)
            .ok_or_else(|| refuse("policies must be an object of named policies".to_owned()))?;
        if declared_policies.is_empty() {
            return Err(refuse("the policy file holds no policy".to_owned()));
        }

        let mut by_name = BTreeMap::new();
        for (name, declared_policy) in declared_policies {
            let policy_name = PolicyName::new(name).ok_or_else(|| {
                refuse(
                    "a policy's name must be a lowercase letter followed by lowercase letters, digits or _"
                        .to_owned(),
                )
            })?;
            let policy = Policy::from_json(declared_policy)
                .map_err(|problem| refuse(format!("the policy `{name}`: {problem}")))?;
            by_name.insert(policy_name, policy);
        }
        Ok(Policies { by_name })
    }

    /// Checks every policy against the tools the gateway offers. Refused: a
    /// rule for a tool that is not offered, which would be a rule nobody
    /// applies, and a limit on anything but a whole number that every call
    /// of the tool must carry.
    pub fn check_against(
        &self,
        tools: &BTreeMap<ToolName, ToolContract>,
    ) -> Result<(), PolicyNotAccepted> {
        for (policy_name, policy) in &self.by_name {
            for (tool_name, rule) in &policy.tools {
                let refuse = |problem: String| PolicyNotAccepted {
                    reason: format!(
                        "the policy `{}` has a rule for the tool `{}`, {problem}",
                        policy_name.as_str(),
                        tool_name.as_str()
                    ),
                };
                let Some(tool) = tools.get(tool_name) else {
                    return Err(refuse("which is not offered".to_owned()));
                };
                if let Some(limit) = rule
                    .limits
                    .iter()
                    .find(|limit| !tool.always_has_whole_number(&limit.argument))
                {
                    return Err(refuse(format!(
                        "with a limit on `{}`, which is not a required whole-number argument of that tool",
                        limit.argument
                    )));
                }
                // What a session's calls add up to is read from the
                // ledger, and a tool that only reads leaves nothing there.
                let totals = &rule.session_caps.totals;
                if !totals.is_empty() && matches!(tool.does, Does::Read { .. }) {
                    return Err(refuse(
                        "with a cap on a total, which a tool that only reads cannot have: only its calls can be capped"
                            .to_owned(),
                    ));
                }
                // Nor does one of the gateway's own tools.
                if !totals.is_empty() && matches!(tool.does, Does::Own(_)) {
                    return Err(refuse(
                        "with a cap on a total, which one of the gateway's own tools cannot have: only its calls can be capped"
                            .to_owned(),
                    ));
                }
                // A memo is handed to other sessions of its tenant. A
                // session that recalls one is flagged, but what it is told
                // still steers it. So no session that was handed untrusted
                // content writes one as it stands: the operator approves
                // the very text, or the call is denied.
                if matches!(tool.does, Does::Own(OwnTool::Remember))
                    && rule.when_flagged == WhenFlagged::Allow
                {
                    return Err(refuse(
                        "with `after_untrusted_content` set to `allow`, which `remember` cannot have: what a flagged session wants remembered needs the operator's approval, or is denied"
                            .to_owned(),
                    ));
                }
                if let Some(total) = totals
                    .iter()
                    .find(|total| !tool.always_has_whole_number_from_zero(&total.argument))
                {
                    return Err(refuse(format!(
                        "with a cap on the total of `{}`, which is not a required whole-number argument of that tool with a minimum of 0 or more",
                        total.argument
                    )));
                }
            }
        }
        Ok(())
    }
}

impl Policy {
    fn from_json(declared: &Json) -> Result<Policy, String> {
        let policy = members(declared, &["tools", "calls_in_all"], &["model"])?;
        let calls_in_all = policy
            .get("calls_in_all")
            .and_then(Json::as_whole_number)
            .and_then(|calls| u64::try_from(calls).ok())
            .filter(|calls| *calls >= 1)
            .ok_or("calls_in_all must be a whole number of 1 or more: how many tool calls one session may make in all")?;
        let declared_tools = policy
            .get("tools")
            .and_then(Json::as_object)
            .ok_or("tools must be an object of rules, one for each tool the policy allows")?;
        let mut tools = BTreeMap::new();
        for (name, declared_rule) in declared_tools {
            let tool = ToolName::new(name)
                .ok_or("a rule is given for something that is not a tool's name")?;
            let rule = ToolRule::from_json(declared_rule)
                .map_err(|problem| format!("the rule for `{name}` {problem}"))?;
            tools.insert(tool, rule);
        }
        let model = match policy.get("model") {
            Some(declared) => Some(
                model_rule(declared)
                    .map_err(|problem| format!("the rule for the model {problem}"))?,
            ),
            None => None,
        };
        Ok(Policy {
            tools,
            calls_in_all,
            model,
        })
    }
}

/// Reads a policy's `model` member: the models a session may call, and the
/// five caps. Every one must be said: there is no number the gateway could
/// safely assume for any of them.
fn model_rule(declared: &Json) -> Result<ModelRule, String> {
    let model = members(
        declared,
        &[
            "models",
            "calls",
            "most_tokens_a_reply",
            "tokens_out_in_all",
            "most_tokens_in_a_call",
            "tokens_in_in_all",
        ],
        &[],
    )?;
    let count = |name: &str| {
        model
            .get(name)
            .and_then(Json::as_whole_number)
            .and_then(|count| u64::try_from(count).ok())
            .ok_or_else(|| format!("must give `{name}` as a whole number that is not below 0"))
    };
    let Some(Json::Array(listed)) = model.get("models") else {
        return Err("must list the models a session may call, in `models`".to_owned());
    };
    let mut models = BTreeSet::new();
    for name in listed {
        let name = name.as_str().ok_or("must name each model with a string")?;
        if !models.insert(name.to_owned()) {
            return Err(format!("names the model `{name}` twice"));
        }
    }
    let caps = ModelCaps {
        calls: count("calls")?,
        most_tokens_a_reply: count("most_tokens_a_reply")?,
        tokens_out_in_all: count("tokens_out_in_all")?,
        most_tokens_in_a_call: count("most_tokens_in_a_call")?,
        tokens_in_in_all: count("tokens_in_in_all")?,
    };
    ModelRule::new(models, caps)
        .map_err(|problem| format!("is not one a call could be made under: {problem}"))
}

impl ToolRule {
    fn from_json(declared: &Json) -> Result<ToolRule, String> {
        let rule = members(
            declared,
            &["rule"],
            &["limits", "session_caps", "after_untrusted_content"],
        )?;
        let always_needs_approval = match rule.get("rule").and_then(Json::as_str) {
            Some("allowed") => false,
            Some("needs_approval") => true,
            Some(_) | None => {
                return Err("must say \"allowed\" or \"needs_approval\"; a tool that is forbidden is left out".to_owned());
            }
        };
        let mut limits: Vec<Limit> = Vec::new();
        match rule.get("limits") {
            None => {}
            Some(Json::Array(declared_limits)) if !declared_limits.is_empty() => {
                for declared_limit in declared_limits {
                    let limit = Limit::from_json(declared_limit, always_needs_approval)?;
                    if limits.iter().any(|other| other.argument == limit.argument) {
                        return Err(format!("has two limits on `{}`", limit.argument));
                    }
                    limits.push(limit);
                }
            }
            Some(_) => {
                return Err("has limits that are not a list of at least one limit".to_owned());
            }
        }
        let session_caps = match rule.get("session_caps") {
            None => Caps::default(),
            Some(declared_caps) => caps_from_json(declared_caps)?,
        };
        // Left out, it is `ask`: a flagged session gets nothing that its
        // rule does not grant it in so many words.
        let when_flagged = match rule.get("after_untrusted_content") {
            None => WhenFlagged::Ask,
            Some(declared) => declared.as_str().and_then(WhenFlagged::from_name).ok_or(
                "has an after_untrusted_content that is not \"ask\", \"allow\" or \"deny\"",
            )?,
        };
        Ok(ToolRule {
            always_needs_approval,
            limits,
            session_caps,
            when_flagged,
        })
    }
}

/// Reads a rule's `session_caps`. A rule that has them sets at least one
/// cap, and every cap can be reached: a cap of no calls at all is refused,
/// because a tool that is forbidden is left out of the policy.
fn caps_from_json(declared: &Json) -> Result<Caps, String> {
    let caps = members(declared, &[], &["calls", "totals"])
        .map_err(|problem| format!("has session_caps that {problem}"))?;
    let calls = match caps.get("calls") {
        None => None,
        Some(Json::Integer(calls)) if *calls >= 1 => Some(calls.unsigned_abs()),
        Some(_) => {
            return Err(
                "has session_caps whose calls is not a whole number of at least 1".to_owned(),
            );
        }
    };
    let mut totals: Vec<Total> = Vec::new();
    match caps.get("totals") {
        None => {}
        Some(Json::Array(declared_totals)) if !declared_totals.is_empty() => {
            for declared_total in declared_totals {
                let total = members(declared_total, &["argument", "at_most"], &[])
                    .map_err(|problem| format!("has a cap on a total that {problem}"))?;
                let argument = total
                    .get("argument")
                    .and_then(Json::as_str)
                    .filter(|argument| !argument.is_empty())
                    .ok_or("has a cap on a total that does not name its argument")?;
                let at_most = match total.get("at_most") {
                    Some(Json::Integer(at_most)) if *at_most >= 0 => *at_most,
                    Some(_) | None => {
                        return Err(format!(
                            "has a cap on the total of `{argument}` whose at_most is not a whole number of at least 0"
                        ));
                    }
                };
                if totals.iter().any(|other| other.argument == argument) {
                    return Err(format!("has two caps on the total of `{argument}`"));
                }
                totals.push(Total {
                    argument: argument.to_owned(),
                    at_most,
                });
            }
        }
        Some(_) => {
            return Err(
                "has session_caps whose totals are not a list of at least one cap".to_owned(),
            );
        }
    }
    let caps = Caps { calls, totals };
    if caps.sets_none() {
        return Err("has session_caps that set no cap".to_owned());
    }
    Ok(caps)
}

impl Limit {
    fn from_json(declared: &Json, always_needs_approval: bool) -> Result<Limit, String> {
        let limit = members(
            declared,
            &["argument"],
            &["needs_approval_above", "forbidden_above"],
        )
        .map_err(|problem| format!("has a limit that {problem}"))?;
        let argument = limit
            .get("argument")
            .and_then(Json::as_str)
            .filter(|argument| !argument.is_empty())
            .ok_or("has a limit that does not name its argument")?;
        let whole_number = |key: &str| match limit.get(key) {
            None => Ok(None),
            Some(Json::Integer(number)) => Ok(Some(*number)),
            Some(_) => Err(format!("has a limit whose {key} is not a whole number")),
        };
        let needs_approval_above = whole_number("needs_approval_above")?;
        let forbidden_above = whole_number("forbidden_above")?;
        match (needs_approval_above, forbidden_above) {
            (None, None) => {
                return Err(format!(
                    "has a limit on `{argument}` that sets neither needs_approval_above nor forbidden_above"
                ));
            }
            (Some(_), _) if always_needs_approval => {
                return Err(format!(
                    "always needs an approval, so needs_approval_above on `{argument}` says nothing"
                ));
            }
            (Some(approval), Some(forbidden)) if approval >= forbidden => {
                return Err(format!(
                    "has a limit on `{argument}` whose needs_approval_above is not below its forbidden_above, so it could never apply"
                ));
            }
            _ => {}
        }
        Ok(Limit {
            argument: argument.to_owned(),
            needs_approval_above,
            forbidden_above,
        })
    }
}

/// The members of an object that may have only the listed keys and must
/// have the required ones. The error says what is wrong, to follow words
/// such as "the policy file".
fn members<'a>(
    value: &'a Json,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a BTreeMap<String, Json>, String> {
    let members = value.as_object().ok_or("must be an object")?;
    if let Some(unknown) = members
        .keys()
        .find(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        return Err(format!(
            "has a field that is not part of the format: `{unknown}`"
        ));
    }
    if let Some(missing) = required.iter().find(|key| !members.contains_key(**key)) {
        return Err(format!("is missing the field `{missing}`"));
    }
    Ok(members)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::Scope;
    use crate::session::{Session, SessionId, Tenant};
    use crate::time::Timestamp;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const EXAMPLE: &str = include_str!("../../../contracts/policy/example-policy.json");

    fn policies(text: &str) -> Result<Policies, Box<dyn std::error::Error>> {
        let declared = Json::parse(text.as_bytes()).map_err(|error| error.reason)?;
        Policies::from_json(&declared).map_err(|error| error.reason.into())
    }

    /// The four example tool contracts, which the example policy is for.
    fn tools() -> Result<BTreeMap<ToolName, ToolContract>, Box<dyn std::error::Error>> {
        let examples = [
            include_str!("../../../contracts/tool-contract/example-look-up-order.json"),
            include_str!("../../../contracts/tool-contract/example-pay-order.json"),
            include_str!("../../../contracts/tool-contract/example-read-order-note.json"),
            include_str!("../../../contracts/tool-contract/example-refund-order.json"),
        ];
        let mut tools = BTreeMap::new();
        for text in examples {
            let declared = Json::parse(text.as_bytes()).map_err(|error| error.reason)?;
            let tool = ToolContract::from_json(&declared).map_err(|error| error.reason)?;
            tools.insert(tool.name.clone(), tool);
        }
        Ok(tools)
    }

    /// A session under the example's policy `policy`, flagged as having
    /// been handed untrusted content or not.
    fn session(policy: &str, flagged: bool) -> Result<Session, &'static str> {
        Ok(Session {
            id: SessionId::new(&"1".repeat(32)).ok_or("bad session id")?,
            tenant: Tenant::new("tenant-a").ok_or("bad tenant")?,
            policy: PolicyName::new(policy).ok_or("bad policy name")?,
            expires_at: Timestamp::from_millis(0),
            ended: false,
            flagged,
        })
    }

    /// What the example's policy `policy` says about `tool` with these
    /// arguments, given in canonical form, and the key of that call.
    fn decided(
        policy: &str,
        tool: &str,
        canonical_arguments: &str,
    ) -> Result<(Verdict, OperationKey), Box<dyn std::error::Error>> {
        decided_for(&session(policy, false)?, tool, canonical_arguments)
    }

    /// The same, for a session that is given.
    fn decided_for(
        session: &Session,
        tool: &str,
        canonical_arguments: &str,
    ) -> Result<(Verdict, OperationKey), Box<dyn std::error::Error>> {
        let policies = policies(EXAMPLE)?;
        let tool = ToolName::new(tool).ok_or("bad tool name")?;
        let call = ToolCall {
            scope: Scope::Session,
            session,
            tool: &tool,
            canonical_arguments,
        };
        Ok((
            decide(policies.named(&session.policy), &call),
            call.operation(),
        ))
    }

    /// What the example's policy `policy` says about `tool` with this amount.
    fn verdict(
        policy: &str,
        tool: &str,
        amount_minor: i64,
    ) -> Result<Verdict, Box<dyn std::error::Error>> {
        verdict_for(&session(policy, false)?, tool, amount_minor)
    }

    /// The same, for a session that was handed untrusted content.
    fn verdict_when_flagged(
        policy: &str,
        tool: &str,
        amount_minor: i64,
    ) -> Result<Verdict, Box<dyn std::error::Error>> {
        verdict_for(&session(policy, true)?, tool, amount_minor)
    }

    fn verdict_for(
        session: &Session,
        tool: &str,
        amount_minor: i64,
    ) -> Result<Verdict, Box<dyn std::error::Error>> {
        let arguments = Json::object([
            ("order_id", Json::string("A-1")),
            ("amount_minor", Json::Integer(amount_minor)),
            ("currency", Json::string("EUR")),
        ])
        .to_canonical()
        .map_err(|_| "the arguments have no canonical form")?;
        Ok(decided_for(session, tool, &arguments)?.0)
    }

    #[test]
    fn the_example_in_the_contracts_folder_is_accepted_and_fits_its_tools() -> TestResult {
        let policies = policies(EXAMPLE)?;
        policies
            .check_against(&tools()?)
            .map_err(|error| error.reason)?;
        let clerk = PolicyName::new("clerk").ok_or("bad policy name")?;
        let pay = ToolName::new("pay_order").ok_or("bad tool name")?;
        let close = ToolName::new("close_account").ok_or("bad tool name")?;
        let clerk = policies.named(&clerk).ok_or("the example has no clerk")?;
        assert!(clerk.has_a_rule_for(&pay));
        assert!(!clerk.has_a_rule_for(&close));
        assert_eq!(clerk.calls_in_all(), 2_000);
        // The clerk may call one model, within the caps the file gives.
        let model = clerk
            .model()
            .ok_or("the example's clerk has no model rule")?;
        assert!(model.allows_model("claude-opus-5-5"));
        assert!(!model.allows_model("claude-opus-5-5-fast"));
        assert_eq!(
            *model.caps(),
            ModelCaps {
                calls: 200,
                most_tokens_a_reply: 16_000,
                tokens_out_in_all: 400_000,
                most_tokens_in_a_call: 200_000,
                tokens_in_in_all: 6_000_000,
            }
        );
        // A policy that says nothing of a model grants no model call.
        let reader = PolicyName::new("reader").ok_or("bad policy name")?;
        assert!(
            policies
                .named(&reader)
                .ok_or("the example has no reader")?
                .model()
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn a_rule_for_the_model_is_read_strictly() -> TestResult {
        let with_model = |model: &str| {
            format!(
                r#"{{"policy_version": 1, "policies": {{"clerk": {{"calls_in_all": 9, "tools": {{}}, "model": {model}}}}}}}"#
            )
        };
        const WHOLE: &str = r#"{"models": ["model-a"], "calls": 3, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#;
        policies(&with_model(WHOLE))?;
        // Each member left out in turn.
        for member in [
            "models",
            "calls",
            "most_tokens_a_reply",
            "tokens_out_in_all",
            "most_tokens_in_a_call",
            "tokens_in_in_all",
        ] {
            let mut rule = Json::parse(WHOLE.as_bytes()).map_err(|error| error.reason)?;
            if let Json::Object(members) = &mut rule {
                members.remove(member);
            }
            let rule = rule.to_canonical().map_err(|_| "no canonical form")?;
            let refused = Policies::from_json(
                &Json::parse(with_model(&rule).as_bytes()).map_err(|error| error.reason)?,
            )
            .err()
            .ok_or(format!("a model rule without `{member}` was accepted"))?;
            assert!(refused.reason.contains(member), "{}", refused.reason);
        }
        for refused in [
            // Not an object, an unknown member.
            r#"true"#,
            r#"{"models": ["model-a"], "calls": 3, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000, "price": 1}"#,
            // A count that is no count.
            r#"{"models": ["model-a"], "calls": -1, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": ["model-a"], "calls": 1.5, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": ["model-a"], "calls": "3", "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": ["model-a"], "calls": null, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            // Models that are no list of names, each once.
            r#"{"models": "model-a", "calls": 3, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": [], "calls": 3, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": [7], "calls": 3, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": ["model-a", "model-a"], "calls": 3, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": ["model a"], "calls": 3, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            // Caps under which no call could be sent on.
            r#"{"models": ["model-a"], "calls": 0, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": ["model-a"], "calls": 3, "most_tokens_a_reply": 2501, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 10000, "tokens_in_in_all": 25000}"#,
            r#"{"models": ["model-a"], "calls": 3, "most_tokens_a_reply": 1000, "tokens_out_in_all": 2500, "most_tokens_in_a_call": 25001, "tokens_in_in_all": 25000}"#,
        ] {
            let declared =
                Json::parse(with_model(refused).as_bytes()).map_err(|error| error.reason)?;
            assert!(
                Policies::from_json(&declared).is_err(),
                "accepted: {refused}"
            );
        }
        Ok(())
    }

    /// The example's tools and the gateway's own three.
    fn tools_with_the_gateways_own()
    -> Result<BTreeMap<ToolName, ToolContract>, Box<dyn std::error::Error>> {
        let mut tools = tools()?;
        for own in OwnTool::ALL {
            let tool = ToolContract::of_own_tool(own).map_err(|error| error.reason)?;
            tools.insert(tool.name.clone(), tool);
        }
        Ok(tools)
    }

    #[test]
    fn a_rule_for_one_of_the_gateways_own_tools_is_checked_like_any_other() -> TestResult {
        let tools = tools_with_the_gateways_own()?;
        let with_rules = |rules: &str| {
            EXAMPLE.replace(
                r#""look_up_order": {"rule": "allowed"}"#,
                &format!(r#""look_up_order": {{"rule": "allowed"}}, {rules}"#),
            )
        };
        // Rules a policy may have for them.
        let fine = with_rules(
            r#""remember": {"rule": "allowed", "session_caps": {"calls": 20}, "limits": [{"argument": "fresh_for_seconds", "forbidden_above": 86400}]},
               "recall": {"rule": "allowed", "after_untrusted_content": "allow"},
               "session_status": {"rule": "allowed", "after_untrusted_content": "allow"}"#,
        );
        assert_ne!(fine, EXAMPLE);
        policies(&fine)?
            .check_against(&tools)
            .map_err(|error| error.reason)?;
        // Without the gateway's own tools on offer, such a rule is one for
        // a tool that is not offered.
        assert!(policies(&fine)?.check_against(&self::tools()?).is_err());

        for (rules, problem) in [
            // What a flagged session wants remembered is never let through
            // as it stands.
            (
                r#""remember": {"rule": "allowed", "after_untrusted_content": "allow"}"#,
                "which `remember` cannot have",
            ),
            (
                r#""remember": {"rule": "needs_approval", "after_untrusted_content": "allow"}"#,
                "which `remember` cannot have",
            ),
            // Nothing of an own tool's calls is in the ledger to add up.
            (
                r#""remember": {"rule": "allowed", "session_caps": {"totals": [{"argument": "fresh_for_seconds", "at_most": 5}]}}"#,
                "which one of the gateway's own tools cannot have",
            ),
            (
                r#""recall": {"rule": "allowed", "limits": [{"argument": "name", "forbidden_above": 5}]}"#,
                "not a required whole-number argument",
            ),
        ] {
            let refused = policies(&with_rules(rules))?.check_against(&tools);
            assert!(
                matches!(&refused, Err(error) if error.reason.contains(problem)),
                "{rules}: {refused:?}"
            );
        }
        // `ask`, which is what a rule says that says nothing, and `deny`
        // are what `remember` may have.
        for rules in [
            r#""remember": {"rule": "allowed"}"#,
            r#""remember": {"rule": "allowed", "after_untrusted_content": "ask"}"#,
            r#""remember": {"rule": "allowed", "after_untrusted_content": "deny"}"#,
        ] {
            policies(&with_rules(rules))?
                .check_against(&tools)
                .map_err(|error| error.reason)?;
        }
        Ok(())
    }

    #[test]
    fn what_is_forbidden_is_decided_before_what_needs_a_person() -> TestResult {
        // In the example a clerk may pay up to 100.00 alone, needs an
        // approval up to 5,000.00, and may not pay more than that.
        assert!(matches!(
            verdict("clerk", "pay_order", 10_000)?,
            Verdict::Allowed(_)
        ));
        assert_eq!(
            verdict("clerk", "pay_order", 10_001)?,
            Verdict::NeedsApproval {
                why: "amount_minor is above 10000".to_owned(),
                because_flagged: BecauseFlagged::No
            }
        );
        assert!(matches!(
            verdict("clerk", "pay_order", 500_000)?,
            Verdict::NeedsApproval { .. }
        ));
        assert_eq!(verdict("clerk", "pay_order", 500_001)?, Verdict::Forbidden);
        // A refund always needs an approval, and is forbidden above its limit:
        // forbidden wins over "needs approval".
        assert!(matches!(
            verdict("clerk", "refund_order", 1)?,
            Verdict::NeedsApproval { .. }
        ));
        assert_eq!(
            verdict("clerk", "refund_order", 20_001)?,
            Verdict::Forbidden
        );
        Ok(())
    }

    #[test]
    fn a_flagged_session_gets_only_what_its_rule_grants_it() -> TestResult {
        const HANDED: &str = "the session was handed untrusted content";
        // The example's clerk: a payment says `ask`, a refund `deny`, a
        // look at an order `allow`.
        //
        // `ask`: what would be made as it stands needs a person, and that
        // is the only reason.
        assert_eq!(
            verdict_when_flagged("clerk", "pay_order", 10_000)?,
            Verdict::NeedsApproval {
                why: HANDED.to_owned(),
                because_flagged: BecauseFlagged::Only
            }
        );
        // What needed a person anyway still does, and the request says both.
        assert_eq!(
            verdict_when_flagged("clerk", "pay_order", 10_001)?,
            Verdict::NeedsApproval {
                why: format!("amount_minor is above 10000; and {HANDED}"),
                because_flagged: BecauseFlagged::Also
            }
        );
        // What is forbidden to every session is forbidden, and not because
        // of the flag.
        assert_eq!(
            verdict_when_flagged("clerk", "pay_order", 500_001)?,
            Verdict::Forbidden
        );
        // `deny`: no call, and no approval could change that.
        assert_eq!(
            verdict_when_flagged("clerk", "refund_order", 1)?,
            Verdict::ForbiddenWhenFlagged
        );
        assert_eq!(
            verdict_when_flagged("clerk", "refund_order", 20_001)?,
            Verdict::Forbidden
        );
        // `allow`: judged as any session's call.
        assert!(matches!(
            verdict_when_flagged("clerk", "look_up_order", 1)?,
            Verdict::Allowed(_)
        ));
        // A rule that says nothing says `ask`.
        assert!(matches!(
            verdict("reader", "look_up_order", 1)?,
            Verdict::Allowed(_)
        ));
        assert_eq!(
            verdict_when_flagged("reader", "look_up_order", 1)?,
            Verdict::NeedsApproval {
                why: HANDED.to_owned(),
                because_flagged: BecauseFlagged::Only
            }
        );
        // And a tool the policy has no rule for stays forbidden.
        assert_eq!(
            verdict_when_flagged("reader", "pay_order", 1)?,
            Verdict::Forbidden
        );
        Ok(())
    }

    #[test]
    fn a_rule_says_what_a_flagged_session_may_still_do() -> TestResult {
        let example = policies(EXAMPLE)?;
        let named = |policy: &str| PolicyName::new(policy).and_then(|name| example.named(&name));
        let when_flagged = |policy: &str, tool: &str| {
            named(policy).and_then(|policy| policy.when_flagged(&ToolName::new(tool)?))
        };
        assert_eq!(
            when_flagged("clerk", "look_up_order"),
            Some(WhenFlagged::Allow)
        );
        assert_eq!(when_flagged("clerk", "pay_order"), Some(WhenFlagged::Ask));
        assert_eq!(
            when_flagged("clerk", "refund_order"),
            Some(WhenFlagged::Deny)
        );
        // Left out, it is `ask`. With no rule there is nothing to say.
        assert_eq!(
            when_flagged("reader", "look_up_order"),
            Some(WhenFlagged::Ask)
        );
        assert_eq!(when_flagged("reader", "pay_order"), None);

        const DENY: &str = r#""after_untrusted_content": "deny""#;
        for to in [
            r#""after_untrusted_content": "block""#,
            r#""after_untrusted_content": "Deny""#,
            r#""after_untrusted_content": true"#,
            r#""after_untrusted_content": null"#,
            r#""after_untrusted_content": ["deny"]"#,
            r#""when_flagged": "deny""#,
        ] {
            assert!(EXAMPLE.contains(DENY), "the example is missing: {DENY}");
            assert!(
                policies(&EXAMPLE.replace(DENY, to)).is_err(),
                "accepted with: {to}"
            );
        }
        Ok(())
    }

    #[test]
    fn nothing_is_allowed_unless_a_policy_allows_it() -> TestResult {
        // A tool the policy does not list, and a policy that lists none.
        assert_eq!(verdict("reader", "pay_order", 1)?, Verdict::Forbidden);
        assert_eq!(verdict("closed", "pay_order", 1)?, Verdict::Forbidden);
        // A policy the file does not hold.
        assert_eq!(verdict("nobody", "pay_order", 1)?, Verdict::Forbidden);
        Ok(())
    }

    #[test]
    fn a_consent_is_for_the_call_that_was_judged() -> TestResult {
        let arguments = r#"{"amount_minor":1,"currency":"EUR","order_id":"A-1"}"#;
        let (Verdict::Allowed(consent), operation) = decided("clerk", "pay_order", arguments)?
        else {
            return Err("expected the call to be allowed".into());
        };
        assert_eq!(consent.operation(), &operation);
        // Other arguments are another operation, so the consent is not for them.
        let other = r#"{"amount_minor":2,"currency":"EUR","order_id":"A-1"}"#;
        assert_ne!(decided("clerk", "pay_order", other)?.1, operation);
        assert_eq!(consent.into_approval(), None);
        Ok(())
    }

    #[test]
    fn a_limit_that_cannot_be_applied_forbids_the_call() -> TestResult {
        // The limit's argument is missing, is not a number, is not a whole
        // number; the arguments are not an object, or not JSON at all.
        for arguments in [
            r#"{"order_id":"A-1"}"#,
            r#"{"amount_minor":"1"}"#,
            r#"{"amount_minor":1.5}"#,
            "null",
            r#"{"amount_minor":1"#,
        ] {
            assert_eq!(
                decided("clerk", "pay_order", arguments)?.0,
                Verdict::Forbidden,
                "{arguments}"
            );
        }
        Ok(())
    }

    #[test]
    fn any_change_that_leaves_the_format_is_refused() {
        for (from, to) in [
            (r#""policy_version": 1"#, r#""policy_version": 2"#),
            (r#""policy_version": 1,"#, ""),
            (r#""clerk": {"#, r#""Clerk": {"#),
            (r#""rule": "needs_approval""#, r#""rule": "forbidden""#),
            (r#""rule": "needs_approval""#, r#""rule": "ask""#),
            (r#""rule": "needs_approval","#, ""),
            (
                r#""rule": "needs_approval","#,
                r#""rule": "needs_approval", "note": "x","#,
            ),
            (
                r#""forbidden_above": 500000"#,
                r#""forbidden_above": 10000"#,
            ),
            (
                r#""forbidden_above": 500000"#,
                r#""forbidden_above": "500000""#,
            ),
            (
                r#""forbidden_above": 500000"#,
                r#""forbidden_above": 500000, "per": "day""#,
            ),
            (
                r#""forbidden_above": 20000"#,
                r#""needs_approval_above": 20000"#,
            ),
            (
                r#"{"argument": "amount_minor", "forbidden_above": 20000}"#,
                r#"{"argument": "amount_minor"}"#,
            ),
            (
                r#"{"argument": "amount_minor", "forbidden_above": 20000}"#,
                r#"{"forbidden_above": 20000}"#,
            ),
            (
                r#"{"argument": "amount_minor", "forbidden_above": 20000}"#,
                r#"{"argument": "amount_minor", "forbidden_above": 20000}, {"argument": "amount_minor", "forbidden_above": 30000}"#,
            ),
            (r#""tools": {}"#, r#""tools": []"#),
            (
                r#""tools": {}"#,
                r#""tools": {"Pay Order": {"rule": "allowed"}}"#,
            ),
        ] {
            assert!(EXAMPLE.contains(from), "the example is missing: {from}");
            assert!(
                policies(&EXAMPLE.replace(from, to)).is_err(),
                "accepted with: {to}"
            );
        }
        for whole_file in [
            r#"{"policy_version": 1, "policies": {}}"#,
            r#"{"policy_version": 1, "policies": []}"#,
            r#"{"policy_version": 1, "policies": {"clerk": {"calls_in_all": 9, "tools": {}, "budget": 5}}}"#,
            r#"{"policy_version": 1, "policies": {"clerk": {"calls_in_all": 9, "tools": {"pay_order": {"rule": "allowed", "limits": []}}}}}"#,
            // How many calls a session may make in all must be said, and
            // said as a whole number of 1 or more.
            r#"{"policy_version": 1, "policies": {"clerk": {"tools": {}}}}"#,
            r#"{"policy_version": 1, "policies": {"clerk": {"calls_in_all": 0, "tools": {}}}}"#,
            r#"{"policy_version": 1, "policies": {"clerk": {"calls_in_all": -1, "tools": {}}}}"#,
            r#"{"policy_version": 1, "policies": {"clerk": {"calls_in_all": "many", "tools": {}}}}"#,
            r#"{"policy_version": 1, "policies": {"clerk": {"calls_in_all": 1.5, "tools": {}}}}"#,
            r#"{"policy_version": 1, "policies": {"clerk": {"calls_in_all": null, "tools": {}}}}"#,
            "[]",
        ] {
            assert!(policies(whole_file).is_err(), "accepted: {whole_file}");
        }
    }

    #[test]
    fn a_rule_can_cap_what_one_session_uses_up() -> TestResult {
        let policies = policies(EXAMPLE)?;
        let clerk = PolicyName::new("clerk").ok_or("bad policy name")?;
        let clerk = policies.named(&clerk).ok_or("the example has no clerk")?;
        let caps_on = |tool: &str| ToolName::new(tool).and_then(|tool| clerk.caps_on(&tool));

        assert_eq!(
            caps_on("pay_order"),
            Some(&Caps {
                calls: Some(20),
                totals: vec![Total {
                    argument: "amount_minor".to_owned(),
                    at_most: 1_000_000
                }]
            })
        );
        assert_eq!(
            caps_on("look_up_order").and_then(|caps| caps.calls),
            Some(200)
        );
        // A rule with no caps caps nothing. A tool with no rule has no caps
        // to give: there is nothing a caller could take for "no cap".
        assert!(caps_on("refund_order").is_some_and(Caps::sets_none));
        assert_eq!(caps_on("close_account"), None);
        Ok(())
    }

    #[test]
    fn caps_that_could_not_be_applied_as_written_are_refused() {
        const CAPS: &str = r#""session_caps": {"calls": 200}"#;
        for to in [
            r#""session_caps": {}"#,
            r#""session_caps": []"#,
            r#""session_caps": 200"#,
            // A tool that is forbidden is left out of the policy.
            r#""session_caps": {"calls": 0}"#,
            r#""session_caps": {"calls": -1}"#,
            r#""session_caps": {"calls": "200"}"#,
            r#""session_caps": {"calls": 1.5}"#,
            r#""session_caps": {"calls": 200, "per": "day"}"#,
            r#""session_caps": {"totals": []}"#,
            r#""session_caps": {"totals": {"argument": "amount_minor", "at_most": 5}}"#,
            r#""session_caps": {"totals": [{"argument": "amount_minor"}]}"#,
            r#""session_caps": {"totals": [{"at_most": 5}]}"#,
            r#""session_caps": {"totals": [{"argument": "", "at_most": 5}]}"#,
            r#""session_caps": {"totals": [{"argument": "amount_minor", "at_most": -1}]}"#,
            r#""session_caps": {"totals": [{"argument": "amount_minor", "at_most": "5"}]}"#,
            r#""session_caps": {"totals": [{"argument": "amount_minor", "at_most": 5, "per": "day"}]}"#,
            r#""session_caps": {"totals": [{"argument": "amount_minor", "at_most": 5}, {"argument": "amount_minor", "at_most": 6}]}"#,
        ] {
            assert!(EXAMPLE.contains(CAPS), "the example is missing: {CAPS}");
            assert!(
                policies(&EXAMPLE.replace(CAPS, to)).is_err(),
                "accepted with: {to}"
            );
        }
    }

    #[test]
    fn a_policy_that_does_not_fit_the_tools_is_refused() -> TestResult {
        let tools = tools()?;
        for (from, to, problem) in [
            (
                r#""refund_order": {"#,
                r#""close_account": {"#,
                "which is not offered",
            ),
            (
                r#""argument": "amount_minor", "forbidden_above": 20000"#,
                r#""argument": "order_id", "forbidden_above": 20000"#,
                "not a required whole-number argument",
            ),
            (
                r#""argument": "amount_minor", "forbidden_above": 20000"#,
                r#""argument": "amount", "forbidden_above": 20000"#,
                "not a required whole-number argument",
            ),
            // A total must rest on a whole number that every call gives.
            (
                r#"{"argument": "amount_minor", "at_most": 1000000}"#,
                r#"{"argument": "order_id", "at_most": 1000000}"#,
                "not a required whole-number argument of that tool with a minimum of 0 or more",
            ),
            (
                r#"{"argument": "amount_minor", "at_most": 1000000}"#,
                r#"{"argument": "amount", "at_most": 1000000}"#,
                "not a required whole-number argument of that tool with a minimum of 0 or more",
            ),
            // A tool that only reads leaves nothing in the ledger to add up.
            (
                r#""session_caps": {"calls": 200}"#,
                r#""session_caps": {"totals": [{"argument": "order_id", "at_most": 5}]}"#,
                "which a tool that only reads cannot have",
            ),
        ] {
            assert!(EXAMPLE.contains(from), "the example is missing: {from}");
            let refused = policies(&EXAMPLE.replace(from, to))?.check_against(&tools);
            assert!(
                matches!(&refused, Err(error) if error.reason.contains(problem)),
                "{to}: {refused:?}"
            );
        }
        Ok(())
    }
}
