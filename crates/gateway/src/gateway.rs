//! Everything one running gateway holds, shared by the threads that answer
//! requests.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Duration;

use platform_core::policy::Policies;
use platform_core::secret::Secret;
use platform_core::session::{self, Session};
use platform_core::storage::{
    CallStorage, FlagStorage, LedgerStorage, MemoStorage, ModelCallStorage, ReadStorage,
    RecordStorage, SessionStorage,
};
use platform_core::tool_contract::{ToolContract, ToolName};
use platform_store_sqlite::Store;

use crate::approval_queue::ApprovalQueue;
use crate::clock;
use crate::in_flight::InFlight;
use crate::model_door::ModelDoor;
use crate::operator_door::AtTheOperatorDoor;
use crate::record::Pending;
use crate::vault::Vault;

/// The store as a running gateway holds it. It can be reached only through
/// [`Gateway::with_store`] and [`Gateway::with_store_as_operator`].
pub struct SharedStore(Mutex<Store>);

impl SharedStore {
    pub fn new(store: Store) -> SharedStore {
        SharedStore(Mutex::new(store))
    }
}

/// What handling a request at the agent door or the model door may do
/// with the store: read the ledger and add to it, count a call and a read,
/// add an event to the record, look a session up, flag one as handed
/// untrusted content, add a memo or look one up, and reserve room for a
/// model call and count it. Making a session, ending one, and taking in
/// the events another source hands in are not part of it (invariant 3).
pub trait StoreForACall:
    LedgerStorage
    + ReadStorage
    + RecordStorage
    + SessionStorage
    + FlagStorage
    + CallStorage
    + MemoStorage
    + ModelCallStorage
{
}

impl StoreForACall for Store {}

pub struct Gateway {
    /// The ledger, the record and the sessions. One thread uses it at a time.
    pub store: SharedStore,
    /// The tools this gateway offers, by name.
    pub tools: BTreeMap<ToolName, ToolContract>,
    /// What each session may do with them: the operator's policies, by name.
    pub policies: Policies,
    /// The requests for approval that are waiting for the operator.
    pub approvals: ApprovalQueue,
    pub vault: Vault,
    /// What the gateway still has to write to the record (`record.rs`).
    pub pending: Pending,
    pub in_flight: InFlight,
    /// How long one request to an outside system may take.
    pub outside_wait: Duration,
    /// How long one use of the store waits for another program's lock.
    pub store_wait: Duration,
    /// Where the agent door listens. The operator door says it to whoever
    /// asks, so that a sandbox is pointed at this gateway's own door and
    /// not at whatever else might be listening on some port.
    pub agent_door: SocketAddr,
    /// The model door, if this gateway was started with one. Without it no
    /// session of this gateway's can make a model call.
    pub model_door: Option<ModelDoor>,
}

/// Who sent a request to one of the two doors a sandbox can reach, as far
/// as the gateway could tell.
pub enum Caller {
    Session(Session),
    /// No session has this token, or the session has expired or was ended.
    NoValidToken,
    /// The clock or the store could not be read, so nothing is known.
    CouldNotCheck,
}

impl Gateway {
    /// Finds out who is calling, from the session token and from nothing
    /// else (step 1 of `docs/invariants.md`; invariant 1).
    pub fn identify_caller(&self, token: &Secret) -> Caller {
        let Some(now) = clock::now() else {
            return Caller::CouldNotCheck;
        };
        match self.with_store(|store| session::identify(store, token, now)) {
            Some(Some(session)) => Caller::Session(session),
            Some(None) => Caller::NoValidToken,
            None => Caller::CouldNotCheck,
        }
    }

    /// Does one piece of work with the store. `None` if the store cannot be
    /// used; the reason is written to the operator's log. Nothing waits on
    /// an outside system while holding the store.
    ///
    /// The threads of this gateway take turns at the store, and a turn has
    /// no time limit of its own. `store_wait` bounds one use, not the queue:
    /// while another program holds the store's file, each waiting thread
    /// waits up to `store_wait` when its turn comes. Every one of them then
    /// fails closed.
    pub fn with_store<T, E: std::fmt::Debug>(
        &self,
        work: impl FnOnce(&mut dyn StoreForACall) -> Result<T, E>,
    ) -> Option<T> {
        self.use_store(|store| work(store))
    }

    /// The same, with all the store can do: making a session and ending
    /// one as well. It asks for the proof that only the operator door can
    /// make, so nothing else in the gateway can call it.
    pub fn with_store_as_operator<T, E: std::fmt::Debug>(
        &self,
        _asked_for: &AtTheOperatorDoor,
        work: impl FnOnce(&mut Store) -> Result<T, E>,
    ) -> Option<T> {
        self.use_store(work)
    }

    fn use_store<T, E: std::fmt::Debug>(
        &self,
        work: impl FnOnce(&mut Store) -> Result<T, E>,
    ) -> Option<T> {
        let Ok(mut store) = self.store.0.lock() else {
            eprintln!("gateway: the store is unusable after an earlier fault in this process");
            return None;
        };
        match work(&mut store) {
            Ok(result) => Some(result),
            Err(error) => {
                eprintln!("gateway: storage: {error:?}");
                None
            }
        }
    }
}
