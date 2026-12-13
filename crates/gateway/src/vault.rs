//! Where the gateway keeps credentials for outside systems (invariant 10).
//!
//! In stage 1 the vault is a file on the host that the operator writes: a
//! JSON object from credential name to credential. The gateway refuses to
//! start if anyone but the file's owner can read it. Each value is held as a
//! [`Secret`] from the moment it is read, and nothing from the vault ever
//! enters a sandbox, an event or a log.
//!
//! Until the outside review in stage 10 the vault holds fake credentials
//! for outside systems only. The one real credential it is to hold before
//! then is the model's key, which the model door puts on a model call as it
//! sends the call on (`model_door/provider.rs`; `docs/decisions/0033`). To a
//! provider that has a name it goes over TLS only, once the provider has
//! shown a certificate for that name (`docs/decisions/0034`). In the tests
//! the key is a fake one.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use platform_core::json::Json;
use platform_core::secret::Secret;
use platform_core::tool_contract::CredentialName;

pub struct Vault {
    credentials: BTreeMap<CredentialName, Secret>,
}

impl Vault {
    /// Reads the vault file. The error is for the operator and never
    /// contains anything from inside the file.
    pub fn open(path: &Path) -> Result<Vault, String> {
        let place = path.display();
        let permissions = fs::metadata(path)
            .map_err(|error| format!("the vault file {place} cannot be read: {error}"))?
            .permissions()
            .mode();
        if permissions & 0o077 != 0 {
            return Err(format!(
                "the vault file {place} can be read by others on this machine; run: chmod 600 {place}"
            ));
        }
        let bytes = fs::read(path)
            .map_err(|error| format!("the vault file {place} cannot be read: {error}"))?;
        let Ok(Json::Object(members)) = Json::parse(&bytes) else {
            return Err(format!(
                "the vault file {place} is not a JSON object of names and credentials"
            ));
        };
        let mut credentials = BTreeMap::new();
        for (name, value) in members {
            let fits = CredentialName::new(&name).zip(match value {
                Json::String(credential)
                    if !credential.is_empty() && is_a_bearer_token(&credential) =>
                {
                    Some(Secret::new(credential))
                }
                Json::String(_)
                | Json::Null
                | Json::Bool(_)
                | Json::Integer(_)
                | Json::UnsupportedNumber
                | Json::Array(_)
                | Json::Object(_) => None,
            });
            let Some((name, credential)) = fits else {
                return Err(format!(
                    "the vault file {place} has an entry that is not a plain name with a credential made of letters, digits and - . _ ~ + / ="
                ));
            };
            credentials.insert(name, credential);
        }
        Ok(Vault { credentials })
    }

    pub fn credential(&self, name: &CredentialName) -> Option<&Secret> {
        self.credentials.get(name)
    }
}

/// A credential is sent as a bearer token in a header, so it is held to the
/// characters such a token may have: letters, digits and `- . _ ~ + / =`.
/// None of them can end the header or start another, and none is written
/// differently when text is quoted, which is what lets the connector find a
/// credential that an outside system repeats in its answer.
fn is_a_bearer_token(credential: &str) -> bool {
    credential
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/=".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn vault_file(name: &str, content: &str, mode: u32) -> Result<PathBuf, std::io::Error> {
        let path = std::env::temp_dir().join(format!(
            "platform-gateway-vault-test-{}-{name}",
            std::process::id()
        ));
        fs::write(&path, content)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
        Ok(path)
    }

    #[test]
    fn a_private_file_of_names_and_credentials_is_read() -> TestResult {
        let path = vault_file("good", r#"{"fake_payments":"fake_cred_abc123"}"#, 0o600)?;
        let vault = Vault::open(&path);
        fs::remove_file(&path)?;
        let vault = vault?;
        // That the value is the file's is seen where it is used: the
        // black-box tests check what the outside system receives.
        let name = CredentialName::new("fake_payments").ok_or("bad name")?;
        assert!(vault.credential(&name).is_some());
        let missing = CredentialName::new("missing").ok_or("bad name")?;
        assert!(vault.credential(&missing).is_none());
        Ok(())
    }

    #[test]
    fn a_file_others_can_read_is_refused() -> TestResult {
        for mode in [0o644, 0o640, 0o604, 0o660] {
            let path = vault_file("open", r#"{"fake_payments":"fake_cred_abc123"}"#, mode)?;
            let vault = Vault::open(&path);
            fs::remove_file(&path)?;
            assert!(vault.is_err(), "accepted mode {mode:o}");
        }
        Ok(())
    }

    #[test]
    fn a_malformed_file_is_refused_without_repeating_what_is_in_it() -> TestResult {
        for content in [
            r#"["fake_cred_abc123"]"#,
            r#"{"fake_payments":""}"#,
            r#"{"fake_payments":7}"#,
            r#"{"Fake Payments":"fake_cred_abc123"}"#,
            r#"{"fake_payments":"fake_cred_abc123\r\nX-Other: 1"}"#,
            r#"{"fake_payments":"fake_cred_abc 123"}"#,
            r#"{"fake_payments":"fake_cred_abc\"123"}"#,
            r#"{"fake_payments":"fake_cred_abc\\123"}"#,
            r#"{"fake_payments":"fake_cred_abc,123"}"#,
            r#"{"fake_payments":"fake_cred_abc123","fake_payments":"fake_cred_abc123"}"#,
            "fake_cred_abc123",
        ] {
            let path = vault_file("bad", content, 0o600)?;
            let vault = Vault::open(&path);
            fs::remove_file(&path)?;
            match vault {
                Ok(_) => return Err(format!("accepted: {content}").into()),
                Err(message) => assert!(
                    !message.contains("fake_cred"),
                    "the message repeats the file: {message}"
                ),
            }
        }
        Ok(())
    }
}
