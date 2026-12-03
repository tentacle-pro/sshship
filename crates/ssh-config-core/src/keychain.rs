//! macOS native Keychain integration via `security-framework` (no plaintext passwords in argv).
//!
//! Service namespace: `sshship.ssh.password`
//! Account convention: `<user>@<hostname>:<port>`

use thiserror::Error;

pub const KEYCHAIN_SERVICE: &str = "sshship.ssh.password";

#[derive(Debug, Error)]
pub enum KeychainError {
    #[error("keychain operation failed: {0}")]
    Backend(String),
    #[error("keychain is currently only supported on macOS")]
    UnsupportedPlatform,
}

/// Canonical Keychain account identifier: `<user>@<hostname>:<port>`.
pub fn keychain_account(user: &str, hostname: &str, port: &str) -> String {
    let port = if port.trim().is_empty() { "22" } else { port.trim() };
    format!("{}@{}:{port}", user.trim(), hostname.trim())
}

/// Store or update a password in the macOS Keychain under `sshship.ssh.password`.
#[cfg(target_os = "macos")]
pub fn set_password(account: &str, password: &str) -> Result<(), KeychainError> {
    security_framework::passwords::set_generic_password(
        KEYCHAIN_SERVICE,
        account,
        password.as_bytes(),
    )
    .map_err(|e| KeychainError::Backend(e.to_string()))
}

#[cfg(not(target_os = "macos"))]
pub fn set_password(_account: &str, _password: &str) -> Result<(), KeychainError> {
    Err(KeychainError::UnsupportedPlatform)
}

/// Check whether a password entry exists in the macOS Keychain for `account`
/// **without** reading secret password data (`kSecReturnData`), so browsing hosts
/// with `j/k` never triggers a macOS Keychain authorization prompt.
#[cfg(target_os = "macos")]
pub fn has_password(account: &str) -> Result<bool, KeychainError> {
    use security_framework::item::{ItemClass, ItemSearchOptions};

    let mut search = ItemSearchOptions::new();
    search
        .class(ItemClass::generic_password())
        .service(KEYCHAIN_SERVICE)
        .account(account)
        .load_attributes(true);

    match search.search() {
        Ok(results) => Ok(!results.is_empty()),
        Err(e) if e.code() == -25300 => Ok(false), // errSecItemNotFound
        Err(e) => Err(KeychainError::Backend(e.to_string())),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn has_password(_account: &str) -> Result<bool, KeychainError> {
    Ok(false)
}

/// Look up a password in the macOS Keychain. Returns `Ok(None)` if no entry exists.
#[cfg(target_os = "macos")]
pub fn get_password(account: &str) -> Result<Option<String>, KeychainError> {
    match security_framework::passwords::get_generic_password(KEYCHAIN_SERVICE, account) {
        Ok(bytes) => {
            let pw = String::from_utf8(bytes)
                .map_err(|e| KeychainError::Backend(format!("invalid utf-8 password: {e}")))?;
            Ok(Some(pw))
        }
        Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
        Err(e) => Err(KeychainError::Backend(e.to_string())),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn get_password(_account: &str) -> Result<Option<String>, KeychainError> {
    Ok(None)
}

/// Remove a stored password from the macOS Keychain (idempotent if missing).
#[cfg(target_os = "macos")]
pub fn delete_password(account: &str) -> Result<(), KeychainError> {
    match security_framework::passwords::delete_generic_password(KEYCHAIN_SERVICE, account) {
        Ok(()) => Ok(()),
        Err(e) if e.code() == -25300 => Ok(()),
        Err(e) => Err(KeychainError::Backend(e.to_string())),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn delete_password(_account: &str) -> Result<(), KeychainError> {
    Err(KeychainError::UnsupportedPlatform)
}
