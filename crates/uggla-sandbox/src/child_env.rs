//! What a program Uggla starts may not inherit from it: its own settings and keys.

use std::ffi::OsString;

/// Whether a variable is for Uggla itself: its settings, among them the guest's start token and
/// the server's keys, and anything named like a credential.
#[must_use]
pub fn is_private(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.starts_with("UGGLA_")
        || name == "DATABASE_URL"
        || [
            "_KEY",
            "_TOKEN",
            "_SECRET",
            "_PASSWORD",
            "_PASSPHRASE",
            "_CREDENTIALS",
        ]
        .iter()
        .any(|end| name.ends_with(end))
}

/// The variables of this process that a child must not get. Take them off the command before
/// adding what it should have.
#[must_use]
pub fn private_names() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| is_private(&name.to_string_lossy()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::is_private;

    #[test]
    fn settings_and_credentials_are_private_and_the_rest_is_not() {
        for name in [
            "UGGLA_START_TOKEN_HEX",
            "UGGLA_DB_PASSPHRASE",
            "uggla_api_token",
            "ANTHROPIC_API_KEY",
            "AWS_SECRET_ACCESS_KEY",
            "GITHUB_TOKEN",
            "DATABASE_URL",
        ] {
            assert!(is_private(name), "{name}");
        }
        for name in [
            "PATH",
            "HOME",
            "DISPLAY",
            "HTTP_PROXY",
            "LANG",
            "XDG_RUNTIME_DIR",
        ] {
            assert!(!is_private(name), "{name}");
        }
    }
}
