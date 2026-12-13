//! Starting the gateway: every check that must pass before its doors
//! open. If any fails, the gateway does not start.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use platform_core::json::Json;
use platform_core::own_tools::OwnTool;
use platform_core::policy::Policies;
use platform_core::record::GatewayEvent;
use platform_core::tool_contract::{ToolContract, ToolName};
use platform_store_sqlite::Store;

use crate::agent_door;
use crate::approval_queue::ApprovalQueue;
use crate::clock;
use crate::gateway::{Gateway, SharedStore};
use crate::http;
use crate::in_flight::InFlight;
use crate::ledger_check;
use crate::lock_file::{self, NotLocked};
use crate::model_door::{self, ModelDoor, ModelProvider, Reach};
use crate::operator_door;
use crate::private_path::only_this_account_can_change;
use crate::record::{self, Pending};
use crate::vault::Vault;

/// How often the count of rejected requests is written to the record.
const REJECTIONS_WRITTEN_EVERY: Duration = Duration::from_secs(1);

/// What the operator gives the `serve` command.
pub struct Settings {
    pub store: PathBuf,
    pub contracts: PathBuf,
    pub policy: PathBuf,
    pub vault: PathBuf,
    /// The agent door's address.
    pub listen: String,
    /// The model door, if the gateway is to have one.
    pub model_door: Option<ModelDoorSettings>,
    /// The operator door's path.
    pub operator_door: PathBuf,
    pub outside_wait: Duration,
    pub store_wait: Duration,
    /// How long one call waits for the operator before it ends as held.
    pub approval_wait: Duration,
    /// How long a request for approval can be answered and used.
    pub approval_lifetime: Duration,
}

/// What the operator gives for a model door: where it listens, and the
/// file that says where it sends model calls on.
pub struct ModelDoorSettings {
    pub listen: String,
    pub provider: PathBuf,
}

/// Starts the gateway and serves until the process is stopped.
///
/// Every path in the settings is first asked one question: could anyone
/// but this account change what is there, or put something else in its
/// place (`private_path.rs`)? The store, the contracts, the policy file,
/// the vault and the model provider's file are asked it here, and the
/// operator door asks it of its own path. A path that fails is refused.
pub fn serve(settings: &Settings) -> Result<(), String> {
    #[cfg(feature = "crash-points")]
    crate::crash_point::check_request()?;
    // The clock that requests for approval are timed by starts here.
    clock::since_start();

    let address = a_loopback_address("--listen", &settings.listen)?;
    let model_door_address = settings
        .model_door
        .as_ref()
        .map(|door| a_loopback_address("--model-door", &door.listen))
        .transpose()?;

    // One gateway for one store. The lock is taken beside the store's real
    // location, so that the same store reached by another path is the same
    // lock. It is held until this function returns, and the operating
    // system releases it when the process ends, however it ends.
    let store_path =
        platform_store_sqlite::real_location(&settings.store).map_err(|error| error.what)?;
    only_this_account_can_change(&store_path)?;
    let only_gateway_for_this_store = match lock_file::take(&with_suffix(&store_path, ".lock")) {
        Ok(lock) => lock,
        Err(NotLocked::HeldByAnother) => {
            return Err(format!(
                "another gateway is already serving the store {}",
                store_path.display()
            ));
        }
        Err(NotLocked::Unusable(why)) => return Err(why),
    };

    let store_is_new = !store_path.exists();
    let mut store = Store::open(&store_path, settings.store_wait).map_err(|error| error.what)?;
    if store_is_new {
        eprintln!(
            "gateway: there was no store at {}; a new, empty one was made",
            store_path.display()
        );
    }
    let checked = ledger_check::check(&mut store)?;
    // The record is checked whole as well: its chain, and that it reports
    // every entry of the ledger and no other. A gateway does not add to a
    // record that was changed.
    let record = record::check(&mut store, None)?;
    let tools = load_contracts(&settings.contracts)?;
    ledger_check::scopes_are_unchanged(&checked, &tools)?;
    let policies = load_policies(&settings.policy, &tools)?;
    only_this_account_can_change(&settings.vault)?;
    let vault = Vault::open(&settings.vault)?;
    // One of the gateway's own tools asks no outside system, and needs no
    // credential.
    for tool in tools.values() {
        if let Some(credential) = tool.credential()
            && vault.credential(credential).is_none()
        {
            return Err(format!(
                "the tool {} needs the credential {}, which is not in the vault",
                tool.name.as_str(),
                credential.as_str()
            ));
        }
    }
    // Where model calls are sent on, and under which key. A model door
    // whose key is not in the vault could send nothing on.
    let model_provider = settings
        .model_door
        .as_ref()
        .map(|door| load_model_provider(&door.provider))
        .transpose()?;
    if let Some((provider, _)) = &model_provider
        && vault.credential(&provider.credential).is_none()
    {
        return Err(format!(
            "the model provider needs the credential {}, which is not in the vault",
            provider.credential.as_str()
        ));
    }
    // The model's key is sent to the model's provider and to nobody else.
    // A tool whose contract named the same credential would have it sent
    // to that tool's outside system.
    if let Some((provider, _)) = &model_provider
        && let Some(tool) = tools
            .values()
            .find(|tool| tool.credential() == Some(&provider.credential))
    {
        return Err(format!(
            "the tool {} names the credential {}, which is the model provider's: the model's key is sent to the model's provider alone",
            tool.name.as_str(),
            provider.credential.as_str()
        ));
    }
    // A policy that grants model calls is refused by a gateway that has no
    // door for them: the operator wrote a grant that nothing would honour.
    if model_provider.is_none()
        && let Some(policy) = policies.one_that_grants_a_model()
    {
        return Err(format!(
            "the policy {} grants model calls, and this gateway was given no model door: \
             start it with --model-door and --model-provider",
            policy.as_str()
        ));
    }

    // The operator door is opened first. Without it nobody could answer a
    // request for approval or end a session.
    let door = operator_door::open(&settings.operator_door)?;
    let listener = TcpListener::bind(address)
        .map_err(|error| format!("the agent door cannot listen on {address}: {error}"))?;
    let listening_on = listener
        .local_addr()
        .map_err(|error| format!("the agent door's address cannot be read: {error}"))?;
    let mut model_listener = None;
    let mut model_door = None;
    if let Some((address, (provider, reach))) = model_door_address.zip(model_provider) {
        let listener = TcpListener::bind(address)
            .map_err(|error| format!("the model door cannot listen on {address}: {error}"))?;
        let address = listener
            .local_addr()
            .map_err(|error| format!("the model door's address cannot be read: {error}"))?;
        model_listener = Some(listener);
        model_door = Some(ModelDoor {
            address,
            provider,
            reach,
        });
    }

    let gateway = Arc::new(Gateway {
        store: SharedStore::new(store),
        tools,
        policies,
        approvals: ApprovalQueue::new(settings.approval_wait, settings.approval_lifetime),
        vault,
        pending: Pending::default(),
        in_flight: InFlight::default(),
        outside_wait: settings.outside_wait,
        store_wait: settings.store_wait,
        agent_door: listening_on,
        model_door,
    });
    eprintln!(
        "gateway: the ledger holds {} entries and its chain is intact; the record holds {} events and \
         its chain is intact; offering {} tool(s)",
        checked.entries,
        record.head.map_or(0, |head| head.sequence),
        gateway.tools.len()
    );
    // The first thing a gateway writes is that it started. If even that
    // cannot be written, the store cannot be relied on, and no door opens.
    let started = GatewayEvent::Started {
        ledger_entries: checked.entries,
    };
    if !record::write(&gateway, started) {
        return Err("the record cannot be written to; the gateway did not start".to_owned());
    }
    let for_the_counts = Arc::clone(&gateway);
    std::thread::Builder::new()
        .spawn(move || {
            loop {
                std::thread::sleep(REJECTIONS_WRITTEN_EVERY);
                record::write_rejections(&for_the_counts);
            }
        })
        .map_err(|error| format!("the thread that writes counts could not be started: {error}"))?;
    let for_the_operator = Arc::clone(&gateway);
    std::thread::Builder::new()
        .spawn(move || operator_door::accept_connections(for_the_operator, door))
        .map_err(|error| format!("the operator door's thread could not be started: {error}"))?;
    if let Some(listener) = model_listener {
        let for_model_calls = Arc::clone(&gateway);
        std::thread::Builder::new()
            .spawn(move || {
                http::accept_connections(
                    for_model_calls,
                    listener,
                    model_door::MOST_CONNECTIONS,
                    model_door::handle_connection,
                );
            })
            .map_err(|error| format!("the model door's thread could not be started: {error}"))?;
    }
    // The one line on standard output. A program that starts the gateway
    // reads the agent door's address from it. Where the model door is, the
    // operator door says.
    println!("listening on {listening_on}");
    std::io::stdout()
        .flush()
        .map_err(|error| format!("standard output cannot be written: {error}"))?;

    http::accept_connections(
        gateway,
        listener,
        agent_door::MOST_CONNECTIONS,
        agent_door::handle_connection,
    );
    drop(only_gateway_for_this_store);
    Ok(())
}

/// Reads the address a door is to listen on. A door that a sandbox can
/// reach listens on this machine's own loopback address and on no other:
/// a sandbox reaches it through the sandbox runtime, and nothing beyond
/// this machine should reach it at all.
fn a_loopback_address(option: &str, given: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = given.parse().map_err(|_| {
        format!("{option} must be an address and a port, such as 127.0.0.1:8700; got {given}")
    })?;
    if !address.ip().is_loopback() {
        return Err(format!(
            "{option} must be a loopback address, such as 127.0.0.1:8700; {} would let other machines in",
            address.ip()
        ));
    }
    Ok(address)
}

/// Reads the file that says where model calls are sent on
/// (`contracts/model-provider.md`), and makes ready what it takes to reach
/// that place. The file names the address a credential is sent to, so it
/// must be one that only this account can change.
fn load_model_provider(file: &Path) -> Result<(ModelProvider, Reach), String> {
    only_this_account_can_change(file)?;
    let place = file.display();
    let bytes = fs::read(file)
        .map_err(|error| format!("the model provider file {place} cannot be read: {error}"))?;
    let declared = Json::parse(&bytes).map_err(|error| {
        format!(
            "the model provider file {place} is not strict JSON: {}",
            error.reason
        )
    })?;
    let provider = ModelProvider::from_json(&declared)
        .map_err(|why| format!("the model provider file {place} is not accepted: {why}"))?;
    let reach = Reach::of(&provider)?;
    Ok((provider, reach))
}

/// Reads every `*.json` file in the folder as a tool contract. One that is
/// not accepted stops the gateway from starting: a tool is offered exactly
/// as declared, or the operator is told why not.
///
/// A contract says where a credential is sent, so the folder and each
/// contract must be ones that only this account can change.
///
/// The gateway's own tools are added to what the folder declares
/// (`core/src/own_tools.rs`). No file can declare one of them, or take
/// its name: a contract of such a name is not accepted.
///
/// `check-gate` reads the contracts this way too: which answers are
/// untrusted content is the contracts' word, and the gateway's own tools
/// are among them, with answers that are not.
pub fn load_contracts(folder: &Path) -> Result<BTreeMap<ToolName, ToolContract>, String> {
    only_this_account_can_change(folder)?;
    let listing = fs::read_dir(folder).map_err(|error| {
        format!(
            "the contracts folder {} cannot be read: {error}",
            folder.display()
        )
    })?;
    let mut tools = BTreeMap::new();
    for file in listing {
        let path = file
            .map_err(|error| {
                format!(
                    "the contracts folder {} cannot be read: {error}",
                    folder.display()
                )
            })?
            .path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            eprintln!(
                "gateway: {} is not read as a tool contract: its name does not end in .json",
                path.display()
            );
            continue;
        }
        only_this_account_can_change(&path)?;
        let place = path.display();
        let bytes = fs::read(&path)
            .map_err(|error| format!("the contract {place} cannot be read: {error}"))?;
        let declared = Json::parse(&bytes).map_err(|error| {
            format!("the contract {place} is not strict JSON: {}", error.reason)
        })?;
        let contract = ToolContract::from_json(&declared)
            .map_err(|error| format!("the contract {place} is not accepted: {}", error.reason))?;
        let name = contract.name.clone();
        if tools.insert(name.clone(), contract).is_some() {
            return Err(format!("two contracts declare the tool {}", name.as_str()));
        }
    }
    if tools.is_empty() {
        return Err(format!(
            "the contracts folder {} holds no tool contract",
            folder.display()
        ));
    }
    for own in OwnTool::ALL {
        let contract = ToolContract::of_own_tool(own).map_err(|error| {
            format!(
                "the gateway's own tool {} has no contract: {}",
                own.name(),
                error.reason
            )
        })?;
        if tools.insert(contract.name.clone(), contract).is_some() {
            return Err(format!(
                "a contract declares {}, which is one of the gateway's own tools",
                own.name()
            ));
        }
    }
    Ok(tools)
}

/// Reads the policy file and checks it against the tools on offer. A file
/// that is not accepted stops the gateway from starting.
fn load_policies(
    file: &Path,
    tools: &BTreeMap<ToolName, ToolContract>,
) -> Result<Policies, String> {
    let policies = read_policies(file)?;
    policies.check_against(tools).map_err(|error| {
        format!(
            "the policy file {} is not accepted: {}",
            file.display(),
            error.reason
        )
    })?;
    Ok(policies)
}

/// Reads the policy file, without checking it against the tools it is
/// written for. `check-gate` reads it this way: it judges what is in the
/// store by the file, and a rule for a tool that is no longer offered is
/// nothing it needs to refuse.
///
/// The file says what every session may do, so it must be one that only
/// this account can change.
pub fn read_policies(file: &Path) -> Result<Policies, String> {
    only_this_account_can_change(file)?;
    let place = file.display();
    let bytes = fs::read(file)
        .map_err(|error| format!("the policy file {place} cannot be read: {error}"))?;
    let declared = Json::parse(&bytes).map_err(|error| {
        format!(
            "the policy file {place} is not strict JSON: {}",
            error.reason
        )
    })?;
    Policies::from_json(&declared)
        .map_err(|error| format!("the policy file {place} is not accepted: {}", error.reason))
}

/// The path with text added to the end of its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}
