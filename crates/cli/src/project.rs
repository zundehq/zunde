//! A project: the folder `agent` works on (`docs/decisions/0041`). It
//! holds an agent definition and its instructions, the tasks, and the tool
//! contracts and the policy to test them with.
//!
//! The contracts and the policy are read with the very code the gateway
//! reads them with, so that `agent check` says what the gateway would.
//! Everything else that is wrong is said together, so that one run of
//! `agent check` shows all of it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use platform_core::json::Json;
use platform_core::own_tools::OwnTool;
use platform_core::policy::Policies;
use platform_core::tool_contract::{Does, ToolContract};

use crate::definition::{self, Definition, Version};
use crate::plain_files;
use crate::tasks::{self, Fake, Step, Task};

/// The largest tool contract or policy file that is read.
const LARGEST_DECLARATION: u64 = 1024 * 1024;

/// The most tool contracts a project's `contracts/` may hold.
const MOST_CONTRACTS: usize = 256;

/// An agent version as it is written: a definition, its instructions, and
/// the version drawn from them. A project holds one, and so does the copy
/// of each version that was deployed.
#[derive(Debug, Clone)]
pub struct Agent {
    pub definition: Definition,
    pub instructions: String,
    pub version: Version,
    /// `agent.json` as it was read, which a deploy keeps as it is.
    pub definition_file: Vec<u8>,
}

impl Agent {
    /// Reads `agent.json` and the file of instructions it names from a
    /// folder.
    pub fn read(folder: &Path) -> Result<Agent, String> {
        let bytes =
            plain_files::read_kept(&folder.join("agent.json"), definition::LARGEST_DEFINITION)?;
        let declared = Json::parse(&bytes)
            .map_err(|not_json| format!("agent.json is not strict JSON: {}", not_json.reason))?;
        let definition = Definition::from_json(&declared)
            .map_err(|refused| format!("agent.json: {}", refused.reason))?;
        let instructions_bytes = plain_files::read_kept(
            &folder.join(&definition.instructions_file),
            definition::LARGEST_INSTRUCTIONS,
        )?;
        let instructions = definition::instructions_from(&instructions_bytes)
            .map_err(|refused| format!("{}: {}", definition.instructions_file, refused.reason))?;
        let version = definition::version_of(&declared, &definition, &instructions)
            .map_err(|refused| format!("agent.json: {}", refused.reason))?;
        Ok(Agent {
            definition,
            instructions,
            version,
            definition_file: bytes,
        })
    }
}

/// A project as read from its folder.
#[derive(Debug, Clone)]
pub struct Project {
    pub folder: PathBuf,
    /// The agent version the project's files write down now.
    pub agent: Agent,
    pub tasks: Vec<Task>,
    /// By the tool's name.
    pub contracts: BTreeMap<String, ToolContract>,
    /// Each contract's file as it was read, by the file's name: what a test
    /// run gives its gateway.
    pub contract_files: BTreeMap<String, Vec<u8>>,
    pub policies: Policies,
    /// The policy file as it was read.
    pub policy_file: Vec<u8>,
}

impl Project {
    /// Reads every file of the project in `folder`. All that cannot be read,
    /// or is not as its format says, is said at once.
    pub fn read(folder: &Path) -> Result<Project, Vec<String>> {
        plain_files::is_project_folder_kept(folder).map_err(|why| vec![why])?;
        let agent = Agent::read(folder);
        let tasks = tasks_in(folder);
        let contracts = contracts_in(&folder.join("contracts"));
        let policies = policies_in(folder);
        let problems: Vec<String> = [
            agent.as_ref().err(),
            tasks.as_ref().err(),
            contracts.as_ref().err(),
            policies.as_ref().err(),
        ]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
        let (
            Some(agent),
            Some(tasks),
            Some((contracts, contract_files)),
            Some((policies, policy_file)),
        ) = (agent.ok(), tasks.ok(), contracts.ok(), policies.ok())
        else {
            return Err(problems);
        };
        Ok(Project {
            folder: folder.to_owned(),
            agent,
            tasks,
            contracts,
            contract_files,
            policies,
            policy_file,
        })
    }

    /// A folder of what `agent` keeps, `.agent/PART`, made if it is not
    /// there, and refused if another account could change it.
    pub fn kept(&self, part: &str) -> Result<PathBuf, String> {
        let folder = plain_files::agent_folder(&self.folder)?.join(part);
        plain_files::private_folder(&folder)?;
        Ok(folder)
    }

    /// Whether the project's files fit each other: what `agent check` says
    /// beyond each file's own format. Empty if they do.
    pub fn problems(&self) -> Vec<String> {
        self.problems_with(&self.agent)
    }

    /// Whether an agent version fits the project's tasks, contracts and
    /// policy: the project's own, or one that was deployed, which is tested
    /// with the project's files of now.
    pub fn problems_with(&self, agent: &Agent) -> Vec<String> {
        let mut problems = self.addresses_shared();
        let definition = &agent.definition;

        match self.policies.named(&definition.policy) {
            None => problems.push(format!(
                "policy.json has no policy named `{}`, which agent.json names",
                definition.policy.as_str()
            )),
            Some(policy) => {
                match policy.model() {
                    None => problems.push(format!(
                        "the policy `{}` says nothing of a model, so every model call of its \
                         sessions is refused",
                        definition.policy.as_str()
                    )),
                    Some(model) => {
                        if !model.allows_model(&definition.model) {
                            problems.push(format!(
                                "the policy `{}` does not list the model `{}` under `model.models`",
                                definition.policy.as_str(),
                                definition.model
                            ));
                        }
                        if model.caps().most_tokens_a_reply < u64::from(definition.max_reply_tokens)
                        {
                            problems.push(format!(
                                "`max_reply_tokens` is {}, and the policy `{}` lets a reply hold \
                                 {}: the model door would refuse every call",
                                definition.max_reply_tokens,
                                definition.policy.as_str(),
                                model.caps().most_tokens_a_reply
                            ));
                        }
                    }
                }
                for tool in &definition.tools {
                    if !policy.has_a_rule_for(tool) {
                        problems.push(format!(
                            "the policy `{}` has no rule for `{}`, so its sessions are not \
                             offered it",
                            definition.policy.as_str(),
                            tool.as_str()
                        ));
                    }
                }
            }
        }
        for tool in &definition.tools {
            if !self.contracts.contains_key(tool.as_str()) {
                problems.push(format!(
                    "no contract in contracts/ declares `{}`, which agent.json names",
                    tool.as_str()
                ));
            }
        }
        for task in &self.tasks {
            problems.extend(
                self.problems_of(task, definition)
                    .into_iter()
                    .map(|problem| format!("task `{}`: {problem}", task.name)),
            );
        }
        problems
    }

    /// Two of the contracts' addresses at one port and path: a fake could
    /// not tell which tool a request there is for.
    fn addresses_shared(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut addresses: BTreeMap<(u16, &str), &str> = BTreeMap::new();
        for (tool, contract) in &self.contracts {
            let of_this: Vec<(u16, &str)> = match &contract.does {
                Does::Effect { connector, .. } => vec![
                    (connector.send.port, connector.send.path.as_str()),
                    (connector.verify.port, connector.verify.path.as_str()),
                ],
                Does::Read { connector } => {
                    vec![(connector.read.port, connector.read.path.as_str())]
                }
                Does::Own(..) => Vec::new(),
            };
            for (port, path) in of_this {
                if let Some(other) = addresses.insert((port, path), tool) {
                    problems.push(format!(
                        "`{other}` and `{tool}` are both reached at port {port}, path {path}: a \
                         fake could not tell which tool a request there is for"
                    ));
                }
            }
        }
        problems
    }

    fn problems_of(&self, task: &Task, definition: &Definition) -> Vec<String> {
        let mut problems = Vec::new();
        for (tool, fake) in &task.fakes {
            match (
                self.contracts.get(tool).map(|contract| &contract.does),
                fake,
            ) {
                (None, Fake::EverySend { .. } | Fake::Answers { .. }) => {
                    problems.push(format!("no contract declares `{tool}`, which has a fake"));
                }
                (Some(Does::Effect { .. }), Fake::EverySend { .. }) => {}
                (Some(Does::Read { .. }), Fake::Answers { answers, .. }) => {
                    for (when, _) in answers {
                        if let Some(problem) = self.arguments_problem(tool, when) {
                            problems.push(format!("an answer of the fake of `{tool}`: {problem}"));
                        }
                    }
                }
                (Some(Does::Effect { .. }), Fake::Answers { .. }) => problems.push(format!(
                    "`{tool}` has an effect, so its fake must say `every_send`"
                )),
                (Some(Does::Read { .. }), Fake::EverySend { .. }) => problems.push(format!(
                    "`{tool}` only reads, so its fake must give `answers`"
                )),
                (Some(Does::Own(..)), Fake::EverySend { .. } | Fake::Answers { .. }) => problems
                    .push(format!(
                        "`{tool}` is one of the gateway's own tools, which has no fake"
                    )),
            }
        }
        for (place, step) in task.script.iter().enumerate() {
            let Step::Call { tool, arguments } = step else {
                continue;
            };
            let step = place.saturating_add(1);
            if !definition.tools.iter().any(|named| named.as_str() == tool) {
                problems.push(format!(
                    "step {step} calls `{tool}`, which agent.json does not name"
                ));
            }
            if let Some(problem) = self.arguments_problem(tool, arguments) {
                problems.push(format!("step {step}: {problem}"));
            }
            if !task.fakes.contains_key(tool) {
                problems.push(format!(
                    "step {step} calls `{tool}`, which has no fake in the task"
                ));
            }
        }
        for effect in &task.expect {
            match self
                .contracts
                .get(&effect.tool)
                .map(|contract| &contract.does)
            {
                Some(Does::Effect { .. }) => {
                    if let Some(problem) = self.arguments_problem(&effect.tool, &effect.arguments) {
                        problems.push(format!("an effect it expects: {problem}"));
                    }
                }
                Some(Does::Read { .. } | Does::Own(..)) | None => problems.push(format!(
                    "it expects an effect of `{}`, which is not a tool with an effect",
                    effect.tool
                )),
            }
        }
        problems
    }

    /// Why arguments do not fit a tool's schema, if they do not.
    fn arguments_problem(&self, tool: &str, arguments: &Json) -> Option<String> {
        match self.contracts.get(tool) {
            None => Some(format!("no contract declares `{tool}`")),
            Some(contract) => contract
                .check_arguments(arguments)
                .err()
                .map(|_| format!("the arguments for `{tool}` do not fit its contract's schema")),
        }
    }
}

fn tasks_in(folder: &Path) -> Result<Vec<Task>, String> {
    let bytes = plain_files::read_kept(&folder.join("tasks.json"), tasks::LARGEST_TASKS)?;
    let declared = Json::parse(&bytes)
        .map_err(|not_json| format!("tasks.json is not strict JSON: {}", not_json.reason))?;
    tasks::from_json(&declared).map_err(|refused| format!("tasks.json: {}", refused.reason))
}

fn policies_in(folder: &Path) -> Result<(Policies, Vec<u8>), String> {
    let bytes = plain_files::read_kept(&folder.join("policy.json"), LARGEST_DECLARATION)?;
    let declared = Json::parse(&bytes)
        .map_err(|not_json| format!("policy.json is not strict JSON: {}", not_json.reason))?;
    let policies = Policies::from_json(&declared)
        .map_err(|refused| format!("policy.json: {}", refused.reason))?;
    Ok((policies, bytes))
}

/// The contracts by the tool's name, and each contract's file by its name.
type ContractsRead = (BTreeMap<String, ToolContract>, BTreeMap<String, Vec<u8>>);

/// Reads every `*.json` file in the folder as a tool contract, as the
/// gateway does.
fn contracts_in(folder: &Path) -> Result<ContractsRead, String> {
    plain_files::is_kept_to_this_account(folder)?;
    let cannot = |error: std::io::Error| format!("{} could not be read: {error}", folder.display());
    let mut contracts = BTreeMap::new();
    let mut contract_files = BTreeMap::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(folder).map_err(cannot)? {
        let path = entry.map_err(cannot)?.path();
        if path.extension().and_then(|extension| extension.to_str()) == Some("json") {
            files.push(path);
        }
    }
    if files.len() > MOST_CONTRACTS {
        return Err(format!(
            "{} holds more than {MOST_CONTRACTS} contracts",
            folder.display()
        ));
    }
    files.sort();
    for path in files {
        let place = path.display().to_string();
        let bytes = plain_files::read_kept(&path, LARGEST_DECLARATION)?;
        let declared = Json::parse(&bytes)
            .map_err(|not_json| format!("{place} is not strict JSON: {}", not_json.reason))?;
        let contract = ToolContract::from_json(&declared)
            .map_err(|refused| format!("{place}: {}", refused.reason))?;
        let name = contract.name.as_str().to_owned();
        if OwnTool::named(&name).is_some() {
            return Err(format!(
                "{place} declares `{name}`, which is one of the gateway's own tools"
            ));
        }
        if contracts.insert(name.clone(), contract).is_some() {
            return Err(format!("two contracts declare `{name}`"));
        }
        let file_name = path
            .file_name()
            .and_then(|file_name| file_name.to_str())
            .ok_or_else(|| format!("{place} has a name that is not text"))?;
        contract_files.insert(file_name.to_owned(), bytes);
    }
    if contracts.is_empty() {
        return Err(format!("{} holds no tool contract", folder.display()));
    }
    Ok((contracts, contract_files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_folder() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/agent-project")
    }

    #[test]
    fn the_example_project_is_read_and_fits_together() -> Result<(), String> {
        let project = Project::read(&example_folder()).map_err(|problems| problems.join("; "))?;
        assert_eq!(project.problems(), Vec::<String>::new());
        assert!(project.agent.version.name.starts_with("orders-"));
        assert_eq!(project.tasks.len(), 3);
        assert_eq!(project.contracts.len(), 2);
        Ok(())
    }

    /// A copy of the example project, changed by `change`.
    fn changed(name: &str, change: &[(&str, &str, &str)]) -> Result<PathBuf, String> {
        let folder =
            std::env::temp_dir().join(format!("agent-project-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        crate::new_project::write(&folder, "localhost/platform-session:0123456789ab")?;
        for (file, from, to) in change {
            let path = folder.join(file);
            let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
            assert_eq!(text.matches(from).count(), 1, "{from} in {file}");
            fs::write(&path, text.replacen(from, to, 1)).map_err(|error| error.to_string())?;
        }
        Ok(folder)
    }

    #[test]
    fn each_way_the_files_do_not_fit_is_said() -> Result<(), String> {
        let folder = changed(
            "unfit",
            &[
                (
                    "agent.json",
                    r#""tools": ["look_up_order", "pay_order"]"#,
                    r#""tools": ["look_up_order", "pay_order", "refund_order"]"#,
                ),
                (
                    "agent.json",
                    r#""model": "claude-opus-5-5""#,
                    r#""model": "claude-fable-5-2""#,
                ),
                (
                    "agent.json",
                    r#""max_reply_tokens": 4096"#,
                    r#""max_reply_tokens": 8192"#,
                ),
                (
                    "tasks.json",
                    r#"{"call": "look_up_order", "arguments": {"order_id": "A-2"}}"#,
                    r#"{"call": "look_up_order", "arguments": {"order": "A-2"}}"#,
                ),
                (
                    "tasks.json",
                    r#""tool": "pay_order""#,
                    r#""tool": "look_up_order""#,
                ),
            ],
        )?;
        let project = Project::read(&folder).map_err(|problems| problems.join("; "))?;
        let problems = project.problems();
        let said = problems.join("\n");
        assert_eq!(problems.len(), 6, "{said}");
        assert!(
            said.contains("does not list the model `claude-fable-5-2`"),
            "{said}"
        );
        assert!(said.contains("`max_reply_tokens` is 8192"), "{said}");
        assert!(said.contains("has no rule for `refund_order`"), "{said}");
        assert!(
            said.contains("no contract in contracts/ declares `refund_order`"),
            "{said}"
        );
        assert!(said.contains("task `leave_a_paid_order_alone`: step 1: the arguments for `look_up_order` do not fit"), "{said}");
        assert!(
            said.contains("task `pay_an_open_order`: it expects an effect of `look_up_order`"),
            "{said}"
        );
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }

    #[test]
    fn a_file_that_is_not_as_its_format_says_is_said_with_the_others() -> Result<(), String> {
        let folder = changed(
            "unread",
            &[
                (
                    "tasks.json",
                    r#""approvals": "no""#,
                    r#""approvals": "maybe""#,
                ),
                (
                    "policy.json",
                    r#""calls_in_all": 40"#,
                    r#""calls_in_all": "forty""#,
                ),
            ],
        )?;
        let problems = Project::read(&folder).err().unwrap_or_default();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|problem| problem.starts_with("tasks.json")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.starts_with("policy.json")),
            "{problems:?}"
        );
        fs::remove_dir_all(&folder).map_err(|error| error.to_string())
    }
}
