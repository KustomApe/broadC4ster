//! Stream keys and API keys live in the login keychain, never in the config file.
//! The service name matches the earlier Swift build, so saved keys carry over.

use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

const SERVICE: &str = "com.broadc4ster.app";

pub fn get(account: &str) -> Option<String> {
    get_generic_password(SERVICE, account).ok().and_then(|b| String::from_utf8(b).ok())
}

pub fn set(account: &str, value: &str) {
    let _ = delete_generic_password(SERVICE, account);
    if !value.is_empty() {
        let _ = set_generic_password(SERVICE, account, value.as_bytes());
    }
}
