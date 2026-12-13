//! The platform's decisions. Given a tool call and the current state, this
//! package says what must happen.
//!
//! It does no input or output of its own: no files, no sockets, no clock, no
//! random numbers. The time is handed in, and storage is reached only through
//! the interfaces in [`storage`]. That is what lets every rule here be read
//! and tested without running anything else.
//!
//! The modules follow the order one tool call is handled in
//! (`docs/invariants.md`):
//!
//! 1. who is calling: [`session`]
//! 2. what is asked: [`tool_contract`], [`schema`], [`json`]
//! 3. which operation it is: [`operation`]
//! 4. whether it is allowed: [`policy`]
//! 5. whether it was asked before, and what may be sent: [`ledger`]
//! 6. whether a person must agree: [`approval`]
//! 7. whether the session's caps have room for it: [`budget`]
//!
//! and what the call ends as: [`outcome`]. A call of a tool that only
//! reads skips step 5, and what it needs instead is in [`read`]. What happened is told in [`record`]:
//! every event, who says it, and the chain that shows a change.
//!
//! One guard cuts across the steps. [`content_gate`] flags a session that
//! is handed untrusted content, and says what such a session may still do
//! (steps 4 and 7).
//!
//! Three tools are the gateway's own ([`own_tools`]): it answers them
//! itself and asks no outside system. Two of them are the memory service,
//! and what may be remembered and recalled is in [`memory`].
//!
//! A session's calls of its model are not tool calls and take another
//! path, through the gateway's model door. What such a call may ask, how
//! much room it reserves and what it is counted as is in [`model_call`].

pub mod approval;
pub mod budget;
pub mod content_gate;
pub mod framing;
pub mod hex;
pub mod json;
pub mod ledger;
pub mod memory;
pub mod model_call;
pub mod operation;
pub mod outcome;
pub mod own_tools;
pub mod policy;
pub mod read;
pub mod record;
pub mod schema;
pub mod secret;
pub mod session;
pub mod storage;
pub mod time;
pub mod tool_contract;
