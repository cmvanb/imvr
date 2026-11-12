//! The imv config file: lookup paths, options, aliases, and binds.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Finds the config file the way imv does: the first readable path among
/// `$imv_config`, `$XDG_CONFIG_HOME/imv/config`, `$HOME/.config/imv/config`,
/// `$HOME/.imv_config`, `$HOME/.imv/config`, `/usr/local/etc/imv_config`,
/// and `/etc/imv_config`. `env` reads an environment variable and
/// `readable` reports whether a path can be opened for reading.
pub fn find_config_path(
    env: impl Fn(&str) -> Option<OsString>,
    readable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    const CANDIDATES: [(Option<&str>, &str); 7] = [
        (Some("imv_config"), ""),
        (Some("XDG_CONFIG_HOME"), "/imv/config"),
        (Some("HOME"), "/.config/imv/config"),
        (Some("HOME"), "/.imv_config"),
        (Some("HOME"), "/.imv/config"),
        (None, "/usr/local/etc/imv_config"),
        (None, "/etc/imv_config"),
    ];
    CANDIDATES.iter().find_map(|&(var, suffix)| {
        // Like shell expansion in imv, an unset variable expands to nothing.
        let mut path = var.and_then(&env).unwrap_or_default();
        path.push(suffix);
        let path = PathBuf::from(path);
        (!path.as_os_str().is_empty() && readable(&path)).then_some(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(vars: &[(&str, &str)], files: &[&str]) -> Option<PathBuf> {
        let vars: HashMap<&str, &str> = vars.iter().copied().collect();
        find_config_path(
            |name| vars.get(name).map(OsString::from),
            |path| files.iter().any(|f| Path::new(f) == path),
        )
    }

    #[test]
    fn config_path_prefers_imv_config_variable() {
        let found = lookup(
            &[("imv_config", "/custom"), ("HOME", "/home/u")],
            &["/custom", "/home/u/.config/imv/config"],
        );
        assert_eq!(found, Some(PathBuf::from("/custom")));
    }

    #[test]
    fn config_path_skips_unreadable_candidates_in_imv_order() {
        let found = lookup(
            &[("imv_config", "/missing"), ("HOME", "/home/u")],
            &[
                "/home/u/.imv/config",
                "/home/u/.imv_config",
                "/etc/imv_config",
            ],
        );
        assert_eq!(found, Some(PathBuf::from("/home/u/.imv_config")));
    }

    #[test]
    fn config_path_uses_xdg_config_home_before_home() {
        let found = lookup(
            &[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/u")],
            &["/xdg/imv/config", "/home/u/.config/imv/config"],
        );
        assert_eq!(found, Some(PathBuf::from("/xdg/imv/config")));
    }

    #[test]
    fn config_path_expands_unset_variable_to_nothing() {
        let found = lookup(&[], &["/imv/config"]);
        assert_eq!(found, Some(PathBuf::from("/imv/config")));
    }

    #[test]
    fn config_path_falls_back_to_system_config() {
        let found = lookup(&[], &["/usr/local/etc/imv_config", "/etc/imv_config"]);
        assert_eq!(found, Some(PathBuf::from("/usr/local/etc/imv_config")));
    }

    #[test]
    fn config_path_is_none_without_readable_candidate() {
        assert_eq!(lookup(&[("HOME", "/home/u")], &[]), None);
    }
}
