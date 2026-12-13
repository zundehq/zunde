//! What a sealed session's sandbox is allowed, as text (invariant 12).
//!
//! Four files in `sandbox/` are built into this program, so that the
//! operator cannot hand it others by mistake:
//!
//! - `policy.yaml`, the sandbox policy the runner attaches. It opens no
//!   address.
//! - `agent-door-profile.yaml`, from which the runner makes the gateway exit
//!   of one session: the way to the gateway's agent door.
//! - `model-door-profile.yaml`, from which it makes the session's model
//!   exit: the way to the gateway's model door.
//! - `effective-policy.yaml`, what the sandbox runtime must report for a
//!   sandbox made with those three: two exits, each enforcing, and both to
//!   the gateway. It was read and reviewed; `sandbox/README.md` says when.
//!
//! Nothing here does input or output. `sealed_session.rs` asks the sandbox
//! runtime what it will enforce and compares the answer with what this
//! file expects, before anything runs in the sandbox.

/// The sandbox policy of every sealed session.
pub const SANDBOX_POLICY: &str = include_str!("../../../sandbox/policy.yaml");

const AGENT_DOOR_PROFILE: &str = include_str!("../../../sandbox/agent-door-profile.yaml");
const MODEL_DOOR_PROFILE: &str = include_str!("../../../sandbox/model-door-profile.yaml");
const EFFECTIVE_POLICY: &str = include_str!("../../../sandbox/effective-policy.yaml");

/// The provider profile for one session's gateway exit: the gateway's agent
/// door at `port` on this machine, and nothing else.
pub fn agent_door_profile(profile: &str, port: u16) -> String {
    AGENT_DOOR_PROFILE
        .replace("{profile}", profile)
        .replace("{port}", &port.to_string())
}

/// The provider profile for one session's model exit: the gateway's model
/// door at `port` on this machine, and nothing else.
pub fn model_door_profile(profile: &str, port: u16) -> String {
    MODEL_DOOR_PROFILE
        .replace("{profile}", profile)
        .replace("{port}", &port.to_string())
}

/// The two exits of one session's sandbox: the provider that opens each,
/// and the port of the gateway's door it leads to.
pub struct Exits<'a> {
    pub model_exit: &'a str,
    pub model_door: u16,
    pub gateway_exit: &'a str,
    pub agent_door: u16,
}

/// The name the sandbox runtime gives the exit that a provider opens.
fn exit_name(provider: &str) -> String {
    format!("_provider_{}", provider.replace('-', "_"))
}

/// What the sandbox runtime must report for a sandbox with these two
/// exits. `None` if the reviewed text is not laid out as this function
/// expects.
pub fn expected_effective_policy(exits: &Exits) -> Option<String> {
    let (head, both) = EFFECTIVE_POLICY.split_once("  {model_exit}:\n")?;
    let (model_rules, gateway_rules) = both.split_once("  {gateway_exit}:\n")?;
    let model_name = exit_name(exits.model_exit);
    let gateway_name = exit_name(exits.gateway_exit);
    let model_rules = format!(
        "  {model_name}:\n{}",
        model_rules
            .replace("{model_exit}", &model_name)
            .replace("{model_port}", &exits.model_door.to_string())
    );
    let gateway_rules = format!(
        "  {gateway_name}:\n{}",
        gateway_rules
            .replace("{gateway_exit}", &gateway_name)
            .replace("{agent_port}", &exits.agent_door.to_string())
    );
    // The sandbox runtime lists the exits in the order of their names.
    let (first, second) = if model_name <= gateway_name {
        (model_rules, gateway_rules)
    } else {
        (gateway_rules, model_rules)
    };
    Some(format!("{head}{first}{second}"))
}

/// Where two policies first differ, in words, or `None` if they are the
/// same text. Space at the very end does not count.
pub fn first_difference(reported: &str, reviewed: &str) -> Option<String> {
    let mut reported_lines = reported.trim_end().lines();
    let mut reviewed_lines = reviewed.trim_end().lines();
    let mut line_number: usize = 0;
    loop {
        line_number = line_number.saturating_add(1);
        match (reported_lines.next(), reviewed_lines.next()) {
            (None, None) => return None,
            (Some(reported), Some(reviewed)) if reported == reviewed => {}
            (reported, reviewed) => {
                let shown = |line: Option<&str>| match line {
                    Some(line) => format!("`{}`", line.trim()),
                    None => "nothing more".to_owned(),
                };
                return Some(format!(
                    "at line {line_number} the sandbox runtime reports {} where the reviewed policy has {}",
                    shown(reported),
                    shown(reviewed)
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sandbox_policy_opens_no_address() {
        // The section that would open an address is named in a comment only.
        assert!(
            !SANDBOX_POLICY
                .lines()
                .any(|line| line.starts_with("network_policies"))
        );
        assert!(SANDBOX_POLICY.contains("compatibility: hard_requirement"));
    }

    #[test]
    fn the_profile_names_the_gateways_port_and_enforces() {
        let profile = agent_door_profile("platform-session-0123456789ab", 8700);
        assert!(profile.contains("\nid: platform-session-0123456789ab\n"));
        assert!(profile.contains("    port: 8700\n"));
        assert!(profile.contains("    enforcement: enforce\n"));
        assert!(profile.contains("  - host: host.openshell.internal\n"));
        // Nothing is left to fill in.
        assert!(!profile.contains("{profile}") && !profile.contains("{port}"));
    }

    /// The exits of a session as `take_down.rs` names them.
    const EXITS: Exits<'static> = Exits {
        model_exit: "pm-0123456789ab",
        model_door: 8701,
        gateway_exit: "ps-0123456789ab",
        agent_door: 8700,
    };

    #[test]
    fn the_model_exits_profile_names_the_model_doors_port_and_enforces() {
        let profile = model_door_profile("platform-model-0123456789ab", 8701);
        assert!(profile.contains("\nid: platform-model-0123456789ab\n"));
        assert!(profile.contains("    port: 8701\n"));
        assert!(profile.contains("    enforcement: enforce\n"));
        assert!(profile.contains("  - host: host.openshell.internal\n"));
        assert_eq!(profile.matches("  - host: ").count(), 1);
        assert!(!profile.contains("{profile}") && !profile.contains("{port}"));
    }

    #[test]
    fn the_expected_policy_has_two_exits_and_both_enforce_and_lead_to_this_machine()
    -> Result<(), String> {
        let expected = expected_effective_policy(&EXITS)
            .ok_or("the reviewed policy is not laid out as expected")?;
        assert!(!expected.contains('{'), "{expected}");
        assert_eq!(expected.matches("\n    endpoints:\n").count(), 2);
        assert_eq!(expected.matches("enforcement: enforce").count(), 2);
        assert_eq!(expected.matches("      - host: ").count(), 2);
        assert_eq!(
            expected
                .matches("      - host: host.openshell.internal\n")
                .count(),
            2
        );
        assert!(expected.contains("        port: 8701\n        protocol: rest\n"));
        assert!(expected.contains("        port: 8700\n        protocol: mcp\n"));
        // The model exit's name comes first here, as the runtime orders them.
        let model = expected
            .find("  _provider_pm_0123456789ab:\n")
            .ok_or("no model exit")?;
        let gateway = expected
            .find("  _provider_ps_0123456789ab:\n")
            .ok_or("no gateway exit")?;
        assert!(model < gateway);
        Ok(())
    }

    #[test]
    fn the_exits_are_listed_in_the_order_of_their_names() -> Result<(), String> {
        let named_otherwise = Exits {
            model_exit: "zeta-model",
            ..EXITS
        };
        let expected = expected_effective_policy(&named_otherwise)
            .ok_or("the reviewed policy is not laid out as expected")?;
        let model = expected
            .find("  _provider_zeta_model:\n")
            .ok_or("no model exit")?;
        let gateway = expected
            .find("  _provider_ps_0123456789ab:\n")
            .ok_or("no gateway exit")?;
        assert!(gateway < model);
        Ok(())
    }

    #[test]
    fn any_difference_is_found_and_said() -> Result<(), String> {
        let reviewed = expected_effective_policy(&EXITS)
            .ok_or("the reviewed policy is not laid out as expected")?;
        assert_eq!(first_difference(&reviewed, &reviewed), None);
        assert_eq!(
            first_difference(&format!("{reviewed}\n\n"), &reviewed),
            None
        );

        // A rule left on audit, an exit more, an exit less, a wider path.
        let on_audit = reviewed.replacen("enforcement: enforce", "enforcement: audit", 1);
        let said = first_difference(&on_audit, &reviewed).ok_or("audit was not noticed")?;
        assert!(said.contains("`enforcement: audit`"), "{said}");
        let one_more = format!("{reviewed}  another:\n    name: another\n");
        assert!(first_difference(&one_more, &reviewed).is_some());
        let one_less = reviewed.split("  _provider_ps_").next().unwrap_or_default();
        let said = first_difference(one_less, &reviewed).ok_or("a missing exit was not noticed")?;
        assert!(said.contains("nothing more"), "{said}");
        let wider = reviewed.replace("path: /v1/messages", "path: /**");
        assert!(first_difference(&wider, &reviewed).is_some());
        Ok(())
    }
}
