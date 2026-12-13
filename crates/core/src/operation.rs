//! Which operation a tool call asks for (step 3; invariants 2 and 8).
//!
//! Two tool calls that ask for the same thing are the same operation, and an
//! operation has at most one effect. "The same thing" is decided here, by the
//! gateway, from what was asked. A caller never supplies the key, so it
//! cannot make two requests look different, or alike.
//!
//! How widely "the same" is judged is the tool's [`Scope`]: within one
//! session, or across the sessions of one tenant.

use sha2::{Digest, Sha256};

use crate::framing;
use crate::hex;
use crate::session::{Session, SessionId, Tenant};
use crate::tool_contract::ToolName;

/// How widely "the same thing" is judged for a tool. A tool contract
/// declares it (`docs/decisions/0015`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Two calls are the same operation only if one session made both.
    Session,
    /// Two calls are the same operation if sessions of one tenant made
    /// them. A job that is started again in a new session then finds what
    /// the first session did.
    Tenant,
}

impl Scope {
    /// The word used in a tool contract, in the store and in hashes.
    pub fn name(self) -> &'static str {
        match self {
            Scope::Session => "session",
            Scope::Tenant => "tenant",
        }
    }

    pub fn from_name(name: &str) -> Option<Scope> {
        match name {
            "session" => Some(Scope::Session),
            "tenant" => Some(Scope::Tenant),
            _ => None,
        }
    }
}

/// What identifies an operation: a hash of the tenant, the tool's name and
/// the arguments in canonical form, and of the session too unless the
/// tool's scope is the tenant.
///
/// The tenant is always part of the key, so nothing is ever shared between
/// tenants. The session is part of it for a tool whose scope is one
/// session, so such a tool never answers one session from another's
/// operation (invariant 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct OperationKey([u8; 32]);

impl OperationKey {
    /// `canonical_arguments` must be the arguments in canonical form, as
    /// written by [`crate::json::Json::to_canonical`].
    ///
    /// `tenant` and `session` say who is calling. The session is left out of
    /// the key when the scope is the tenant.
    ///
    /// The two scopes are hashed under two labels, so a key of one scope can
    /// never equal a key of the other.
    pub fn of(
        scope: Scope,
        tenant: &Tenant,
        session: &SessionId,
        tool: &ToolName,
        canonical_arguments: &str,
    ) -> OperationKey {
        let tenant = tenant.as_str().as_bytes();
        let tool = tool.as_str().as_bytes();
        let arguments = canonical_arguments.as_bytes();
        let bytes = match scope {
            Scope::Session => framing::join(&[
                b"operation-key-v1",
                tenant,
                session.as_str().as_bytes(),
                tool,
                arguments,
            ]),
            Scope::Tenant => {
                framing::join(&[b"operation-key-v1-tenant-scope", tenant, tool, arguments])
            }
        };
        OperationKey(Sha256::digest(bytes).into())
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> OperationKey {
        OperationKey(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Reads a key from the 64 lowercase hexadecimal characters it is shown as.
    pub fn from_hex(text: &str) -> Option<OperationKey> {
        hex::decode_32(text).map(OperationKey)
    }

    pub fn to_hex(&self) -> String {
        hex::encode(&self.0)
    }
}

/// One tool call as the rules see it: who asks, for which tool, with which
/// arguments in canonical form.
///
/// Policy, a request for approval and the intent are each given the call
/// itself and work its key out from it. So what policy judged, what the
/// operator was shown and what the ledger records are the same bytes, and
/// none of them takes a key on a caller's word.
pub struct ToolCall<'a> {
    /// The tool's scope, from its contract.
    pub scope: Scope,
    pub session: &'a Session,
    pub tool: &'a ToolName,
    /// The arguments in canonical form.
    pub canonical_arguments: &'a str,
}

impl ToolCall<'_> {
    /// The key of the operation this call asks for.
    pub fn operation(&self) -> OperationKey {
        OperationKey::of(
            self.scope,
            &self.session.tenant,
            &self.session.id,
            self.tool,
            self.canonical_arguments,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Who is calling: a tenant and one of its sessions.
    struct Caller {
        tenant: Tenant,
        id: SessionId,
    }

    fn session(tenant: &str, id_character: &str) -> Result<Caller, &'static str> {
        Ok(Caller {
            id: SessionId::new(&id_character.repeat(32)).ok_or("bad session id")?,
            tenant: Tenant::new(tenant).ok_or("bad tenant")?,
        })
    }

    fn key_in(
        scope: Scope,
        session: &Caller,
        tool: &str,
        arguments: &str,
    ) -> Result<OperationKey, Box<dyn std::error::Error>> {
        let tool = ToolName::new(tool).ok_or("bad tool name")?;
        let arguments = Json::parse(arguments.as_bytes()).map_err(|error| error.reason)?;
        let canonical = arguments.to_canonical().map_err(|_| "no canonical form")?;
        Ok(OperationKey::of(
            scope,
            &session.tenant,
            &session.id,
            &tool,
            &canonical,
        ))
    }

    fn key(
        session: &Caller,
        tool: &str,
        arguments: &str,
    ) -> Result<OperationKey, Box<dyn std::error::Error>> {
        key_in(Scope::Session, session, tool, arguments)
    }

    #[test]
    fn with_the_tenant_as_scope_the_session_makes_no_difference_and_the_tenant_does() -> TestResult
    {
        const PAYMENT: &str = r#"{"order_id":"A-1","amount_minor":2500}"#;
        let first = session("tenant-a", "1")?;
        let second = session("tenant-a", "2")?;
        let elsewhere = session("tenant-b", "1")?;
        let shared = key_in(Scope::Tenant, &first, "pay_order", PAYMENT)?;
        assert_eq!(
            shared,
            key_in(Scope::Tenant, &second, "pay_order", PAYMENT)?
        );
        assert_ne!(
            shared,
            key_in(Scope::Tenant, &elsewhere, "pay_order", PAYMENT)?
        );
        // Anything else that differs is still a different operation.
        assert_ne!(
            shared,
            key_in(Scope::Tenant, &second, "refund_order", PAYMENT)?
        );
        assert_ne!(
            shared,
            key_in(
                Scope::Tenant,
                &second,
                "pay_order",
                r#"{"order_id":"A-2","amount_minor":2500}"#
            )?
        );
        // And a key of one scope is never a key of the other.
        assert_ne!(
            shared,
            key_in(Scope::Session, &first, "pay_order", PAYMENT)?
        );
        Ok(())
    }

    #[test]
    fn a_tenant_cannot_be_made_to_look_like_a_tenant_and_a_session() -> TestResult {
        // With the session left out, the pieces are still kept apart by
        // their lengths: no tenant name can stand in for a tenant and a tool.
        let caller = session("tenant-a", "1")?;
        let one = OperationKey::of(
            Scope::Tenant,
            &caller.tenant,
            &caller.id,
            &ToolName::new("pay").ok_or("bad name")?,
            "_order{}",
        );
        let other = OperationKey::of(
            Scope::Tenant,
            &caller.tenant,
            &caller.id,
            &ToolName::new("pay_order").ok_or("bad name")?,
            "{}",
        );
        assert_ne!(one, other);
        Ok(())
    }

    #[test]
    fn the_same_request_laid_out_differently_is_the_same_operation() -> TestResult {
        let caller = session("tenant-a", "1")?;
        let first = key(
            &caller,
            "pay_order",
            r#"{"order_id":"A-1","amount_minor":2500}"#,
        )?;
        let second = key(
            &caller,
            "pay_order",
            "{ \"amount_minor\": 2500,\n \"order_id\": \"A\\u002d1\" }",
        )?;
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    fn anything_that_differs_is_a_different_operation() -> TestResult {
        let caller = session("tenant-a", "1")?;
        let base = key(
            &caller,
            "pay_order",
            r#"{"order_id":"A-1","amount_minor":2500}"#,
        )?;
        assert_ne!(
            base,
            key(
                &caller,
                "pay_order",
                r#"{"order_id":"A-2","amount_minor":2500}"#
            )?
        );
        assert_ne!(
            base,
            key(
                &caller,
                "pay_order",
                r#"{"order_id":"A-1","amount_minor":2501}"#
            )?
        );
        assert_ne!(
            base,
            key(
                &caller,
                "refund_order",
                r#"{"order_id":"A-1","amount_minor":2500}"#
            )?
        );
        assert_ne!(
            base,
            key(
                &session("tenant-a", "2")?,
                "pay_order",
                r#"{"order_id":"A-1","amount_minor":2500}"#
            )?
        );
        assert_ne!(
            base,
            key(
                &session("tenant-b", "1")?,
                "pay_order",
                r#"{"order_id":"A-1","amount_minor":2500}"#
            )?
        );
        Ok(())
    }

    #[test]
    fn text_cannot_be_moved_between_the_tool_name_and_the_arguments() -> TestResult {
        let caller = session("tenant-a", "1")?;
        let one = OperationKey::of(
            Scope::Session,
            &caller.tenant,
            &caller.id,
            &ToolName::new("pay").ok_or("bad name")?,
            "_order{}",
        );
        let other = OperationKey::of(
            Scope::Session,
            &caller.tenant,
            &caller.id,
            &ToolName::new("pay_order").ok_or("bad name")?,
            "{}",
        );
        assert_ne!(one, other);
        Ok(())
    }
}
