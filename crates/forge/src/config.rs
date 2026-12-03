use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct AdoConfig {
    pub organization: String,
    pub project: String,
    pub area_root: String,
    #[serde(default = "default_lookback")]
    pub lookback_days: u32,
    /// The work item types listed as yours. The defaults match the Scrum process.
    #[serde(default = "default_work_item_types")]
    pub work_item_types: Vec<String>,
    /// The states in which a work item is no longer yours to do.
    #[serde(default = "default_done_states")]
    pub done_states: Vec<String>,
    /// The SSH host that repositories are cloned from.
    #[serde(default = "default_ssh_host")]
    pub ssh_host: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitLabConfig {
    pub host: String,
    pub group: String,
}

/// GitHub lists the open PRs of `owners`, narrowed to `repos` when any are named, and with
/// `involved`, the open PRs anywhere that you wrote, were asked to review, or reviewed.
#[derive(Debug, Clone, Deserialize)]
pub struct GitHubConfig {
    #[serde(default = "default_github_host")]
    pub host: String,
    #[serde(default)]
    pub owners: Vec<String>,
    /// Repositories as `owner/name`.
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default)]
    pub involved: bool,
}

impl GitHubConfig {
    /// Fails when the section would list nothing, or names a repository without its owner.
    pub fn check(&self, file: &Path) -> Result<()> {
        if self.owners.is_empty() && self.repos.is_empty() && !self.involved {
            return Err(anyhow!(
                "[github] in {} lists nothing. Name owners or repos, or set involved = true.",
                file.display()
            ));
        }
        if let Some(repo) = self.repos.iter().find(|r| r.split('/').count() != 2) {
            return Err(anyhow!(
                "[github] repos in {} should be owner/name, not {repo}",
                file.display()
            ));
        }
        Ok(())
    }
}

/// One Forgejo instance, such as Codeberg. It lists the open PRs of `owners`. The access token is
/// read from the environment variable `token_env` or printed by `token_command`. Without either,
/// requests go without a token, which reads public repositories only.
#[derive(Debug, Clone, Deserialize)]
pub struct ForgejoConfig {
    /// The instance's name on the board and in item keys.
    pub name: String,
    /// The host, with a path when the instance is served under one: `forge.example.org/git`.
    pub host: String,
    #[serde(default)]
    pub owners: Vec<String>,
    #[serde(default)]
    pub token_env: Option<String>,
    #[serde(default)]
    pub token_command: Option<String>,
}

/// Fails when two instances share a name, or one has a name that cannot go in a key, no host, no
/// owners when `need_owners` is set, or two sources for its token.
pub fn check_forgejo(instances: &[ForgejoConfig], need_owners: bool, file: &Path) -> Result<()> {
    for (n, cfg) in instances.iter().enumerate() {
        let name = &cfg.name;
        let fail = |why: &str| Err(anyhow!("[[forgejo]] {name:?} in {} {why}", file.display()));
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return fail("needs a name of letters, digits, '-', '_' or '.'");
        }
        if instances[..n]
            .iter()
            .any(|other| other.name.eq_ignore_ascii_case(name))
        {
            return fail("shares its name with another instance");
        }
        if cfg.host.is_empty() {
            return fail("has no host");
        }
        if need_owners && cfg.owners.is_empty() {
            return fail("lists no owners");
        }
        if cfg.token_env.is_some() && cfg.token_command.is_some() {
            return fail("sets both token_env and token_command. Keep one.");
        }
    }
    Ok(())
}

fn default_lookback() -> u32 {
    365
}

fn default_work_item_types() -> Vec<String> {
    vec!["Bug".into(), "Product Backlog Item".into()]
}

fn default_done_states() -> Vec<String> {
    vec!["Done".into(), "Removed".into(), "Closed".into()]
}

fn default_ssh_host() -> String {
    "ssh.dev.azure.com".into()
}

fn default_github_host() -> String {
    "github.com".into()
}

pub fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

/// An optional directory setting: `None` when it is unset or blank.
pub fn optional_path(path: &str) -> Option<PathBuf> {
    let path = path.trim();
    (!path.is_empty()).then(|| expand_home(path))
}

/// The `[name]` section, or an error that says where to add it.
pub fn require<'a, T>(section: &'a Option<T>, name: &str, file: &Path) -> Result<&'a T> {
    section
        .as_ref()
        .ok_or_else(|| anyhow!("no [{name}] section in {}", file.display()))
}

/// Fails when a config names no forge, so a fresh template stops with a clear message.
/// `sections` names the forge sections the config could hold.
pub fn require_a_forge(any: bool, sections: &str, file: &Path) -> Result<()> {
    if any {
        return Ok(());
    }
    Err(anyhow!(
        "{} has no {sections} section. Fill in at least one of them.",
        file.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ado_defaults_cover_the_scrum_process_and_azure_devops_services() {
        let ado: AdoConfig =
            serde_json::from_str(r#"{"organization": "o", "project": "p", "area_root": "r"}"#)
                .unwrap();
        assert_eq!(ado.work_item_types, ["Bug", "Product Backlog Item"]);
        assert_eq!(ado.done_states, ["Done", "Removed", "Closed"]);
        assert_eq!(ado.ssh_host, "ssh.dev.azure.com");
        assert_eq!(ado.lookback_days, 365);
    }

    #[test]
    fn a_missing_section_names_itself_and_the_file() {
        let none: Option<GitLabConfig> = None;
        let err = require(&none, "gitlab", Path::new("/c/config.toml")).unwrap_err();
        assert_eq!(err.to_string(), "no [gitlab] section in /c/config.toml");
    }

    #[test]
    fn a_config_needs_at_least_one_forge() {
        let file = Path::new("/c/config.toml");
        assert!(require_a_forge(true, "[ado]", file).is_ok());
        let err = require_a_forge(false, "[ado] or [gitlab]", file).unwrap_err();
        assert_eq!(
            err.to_string(),
            "/c/config.toml has no [ado] or [gitlab] section. Fill in at least one of them."
        );
    }

    fn forgejo(text: &str) -> Vec<ForgejoConfig> {
        #[derive(Deserialize)]
        struct File {
            forgejo: Vec<ForgejoConfig>,
        }
        toml::from_str::<File>(text).unwrap().forgejo
    }

    #[test]
    fn forgejo_instances_need_a_unique_name_a_host_and_owners() {
        let file = Path::new("/c/config.toml");
        let one = r#"
[[forgejo]]
name = "Codeberg"
host = "codeberg.org"
owners = ["org"]
token_env = "CODEBERG_TOKEN"
"#;
        assert!(check_forgejo(&forgejo(one), true, file).is_ok());
        let err = |text: String| {
            check_forgejo(&forgejo(&text), true, file)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            err(format!("{one}{one}")),
            "[[forgejo]] \"Codeberg\" in /c/config.toml shares its name with another instance"
        );
        assert_eq!(
            err(format!("{one}{}", one.replace("Codeberg", "codeberg"))),
            "[[forgejo]] \"codeberg\" in /c/config.toml shares its name with another instance"
        );
        assert!(
            err(one.replace("Codeberg", "Code berg"))
                .ends_with("needs a name of letters, digits, '-', '_' or '.'")
        );
        assert!(err(one.replace(r#""org""#, "")).ends_with("lists no owners"));
        assert!(err(one.replace("codeberg.org", "")).ends_with("has no host"));
        assert!(err(format!("{one}token_command = \"x\"\n")).ends_with("Keep one."));
    }

    fn github(text: &str) -> GitHubConfig {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_github_section_lists_owners_repos_or_your_own_prs() {
        let file = Path::new("/c/config.toml");
        let owners = github(r#"owners = ["org"]"#);
        assert_eq!(owners.host, "github.com");
        assert!(owners.check(file).is_ok());
        assert!(github(r#"repos = ["org/app"]"#).check(file).is_ok());
        assert!(github("involved = true").check(file).is_ok());

        let err = github("").check(file).unwrap_err().to_string();
        assert!(
            err.starts_with("[github] in /c/config.toml lists nothing"),
            "{err}"
        );
        let err = github(r#"repos = ["app"]"#)
            .check(file)
            .unwrap_err()
            .to_string();
        assert!(err.ends_with("should be owner/name, not app"), "{err}");
    }

    #[test]
    fn blank_paths_are_unset() {
        assert_eq!(optional_path(""), None);
        assert_eq!(optional_path("  "), None);
        assert_eq!(optional_path("/a/b"), Some(PathBuf::from("/a/b")));
    }
}
