use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

use forge::Forge;
pub use forge::config::{AdoConfig, ForgejoConfig, GitHubConfig, GitLabConfig, expand_home};
use forge::config::{check_forgejo, optional_path, require, require_a_forge};
use forge::model::{Feed, Source};

const DEFAULT_CONFIG: &str = r#"# Fill in any of [ado], [gitlab], [github] and [[forgejo]]. rvt shows PRs and MRs from the ones
# that are set.

# [ado]
# organization = "https://dev.azure.com/your-org"
# project = "YourProject"
# # PRs are listed when a linked work item is under this area path.
# area_root = 'YourProject\Your Team'
# # Work items changed within this many days are searched for PR links.
# lookback_days = 365
# # The SSH host that repositories are cloned from.
# ssh_host = "ssh.dev.azure.com"

# [gitlab]
# host = "gitlab.example.com"
# group = "your-group"

# [github]
# # Leave out for github.com. Set it for GitHub Enterprise, and sign in with gh auth login --hostname.
# host = "github.com"
# # Show the open PRs of these organizations or users.
# owners = ["your-org"]
# # Only these repositories, as owner/name.
# repos = ["your-org/service"]
# # Also show open PRs anywhere that you wrote, were asked to review, or reviewed.
# involved = true

# # One [[forgejo]] section for each Forgejo instance, such as Codeberg.
# [[forgejo]]
# # The instance's name on the board: letters, digits, '-', '_' or '.'.
# name = "Codeberg"
# host = "codeberg.org"
# # Show the open PRs of these organizations or users.
# owners = ["your-org"]
# # An access token with read access to repositories, issues and users, and write access to
# # issues to post. Name an environment variable that holds it, or a command that prints it
# # without asking for input. Without one, rvt reads public repositories only.
# token_env = "CODEBERG_TOKEN"
# # token_command = "security find-generic-password -s codeberg.org -w"

[board]
# Refresh the board this often, in minutes. 0 turns the timed refresh off.
refresh_minutes = 5

[review]
# Instructions Claude follows for every review. rvt adds the commits and output format.
prompt_file = "~/.config/rvt/review-prompt.md"
max_parallel = 2
# A claude model alias or full name.
model = "opus"
# The program that runs Claude.
claude_command = "claude"
# The Claude config directory reviews run under. Leave it empty to use your environment's.
claude_config_dir = ""

[diagnose]
# Sorts a failed CI run into a trivial failure or a test failure.
triage_model = "haiku"
# Explains a test failure and suggests a fix.
fix_model = "sonnet"

[updates]
# Ask GitHub once a day whether a newer rvt is out, and say so in the header.
check = true

# Place a repository's PRs in an area when no linked work item names one.
# Example: "billing-service" = 'YourProject\Your Team\Billing'
[repo_areas]
"#;

const DEFAULT_PROMPT: &str = include_str!("review-prompt.md");

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub ado: Option<AdoConfig>,
    #[serde(default)]
    pub gitlab: Option<GitLabConfig>,
    #[serde(default)]
    pub github: Option<GitHubConfig>,
    #[serde(default)]
    pub forgejo: Vec<ForgejoConfig>,
    #[serde(default)]
    pub board: BoardConfig,
    #[serde(default)]
    pub review: ReviewConfig,
    #[serde(default)]
    pub diagnose: DiagnoseConfig,
    #[serde(default)]
    pub repo_areas: HashMap<String, String>,
    #[serde(default)]
    pub updates: forge::update::UpdatesConfig,
    /// The file this config was read from, for error messages.
    #[serde(skip)]
    pub path: PathBuf,
}

impl Config {
    pub fn ado(&self) -> Result<&AdoConfig> {
        require(&self.ado, "ado", &self.path)
    }

    pub fn gitlab(&self) -> Result<&GitLabConfig> {
        require(&self.gitlab, "gitlab", &self.path)
    }

    pub fn github(&self) -> Result<&GitHubConfig> {
        require(&self.github, "github", &self.path)
    }

    pub fn forgejo(&self, feed: &Feed) -> Result<&ForgejoConfig> {
        let name = feed.instance.as_deref().unwrap_or_default();
        self.forgejo
            .iter()
            .find(|f| f.name == name)
            .with_context(|| format!("no [[forgejo]] named {name:?} in {}", self.path.display()))
    }

    /// The forge that `feed` items come from.
    pub fn forge(&self, feed: &Feed) -> Result<Forge<'_>> {
        Ok(match feed.source {
            Source::Ado => Forge::Ado {
                cfg: self.ado()?,
                repo_areas: &self.repo_areas,
            },
            Source::GitLab => Forge::GitLab(self.gitlab()?),
            Source::GitHub => Forge::GitHub(self.github()?),
            Source::Forgejo => Forge::Forgejo(self.forgejo(feed)?),
        })
    }

    /// The feeds this config names, in board order.
    pub fn feeds(&self) -> Vec<Feed> {
        let mut feeds = Vec::new();
        if self.ado.is_some() {
            feeds.push(Feed::single(Source::Ado));
        }
        if self.gitlab.is_some() {
            feeds.push(Feed::single(Source::GitLab));
        }
        if self.github.is_some() {
            feeds.push(Feed::single(Source::GitHub));
        }
        feeds.extend(self.forgejo.iter().map(|f| Feed {
            source: Source::Forgejo,
            instance: Some(f.name.clone()),
        }));
        feeds
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BoardConfig {
    pub refresh_minutes: u64,
}

impl Default for BoardConfig {
    fn default() -> Self {
        BoardConfig { refresh_minutes: 5 }
    }
}

impl BoardConfig {
    pub fn refresh_interval(&self) -> Option<Duration> {
        (self.refresh_minutes > 0).then(|| Duration::from_secs(self.refresh_minutes * 60))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ReviewConfig {
    pub prompt_file: String,
    pub max_parallel: usize,
    pub model: String,
    pub claude_command: String,
    pub claude_config_dir: String,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        ReviewConfig {
            prompt_file: "~/.config/rvt/review-prompt.md".into(),
            max_parallel: 2,
            model: "opus".into(),
            claude_command: "claude".into(),
            claude_config_dir: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DiagnoseConfig {
    pub triage_model: String,
    pub fix_model: String,
}

impl Default for DiagnoseConfig {
    fn default() -> Self {
        DiagnoseConfig {
            triage_model: "haiku".into(),
            fix_model: "sonnet".into(),
        }
    }
}

impl ReviewConfig {
    pub fn prompt_path(&self) -> PathBuf {
        expand_home(&self.prompt_file)
    }

    pub fn claude_config_path(&self) -> Option<PathBuf> {
        optional_path(&self.claude_config_dir)
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RVT_CONFIG_HOME") {
        return PathBuf::from(dir);
    }
    dirs::home_dir()
        .unwrap_or_default()
        .join(".config")
        .join("rvt")
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_default().join("rvt")
}

pub fn load() -> Result<Config> {
    let dir = config_dir();
    let path = dir.join("config.toml");
    if !path.exists() {
        fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
        fs::write(&path, DEFAULT_CONFIG)
            .with_context(|| format!("could not write {}", path.display()))?;
    }
    let prompt = dir.join("review-prompt.md");
    if !prompt.exists() {
        fs::write(&prompt, DEFAULT_PROMPT)
            .with_context(|| format!("could not write {}", prompt.display()))?;
    }
    let text =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let mut cfg = parse(&text).with_context(|| format!("invalid {}", path.display()))?;
    check(&cfg, &path)?;
    cfg.path = path;
    Ok(cfg)
}

/// Fails when the config names no forge, its [github] section lists nothing, or a [[forgejo]]
/// section is incomplete.
fn check(cfg: &Config, path: &Path) -> Result<()> {
    require_a_forge(
        cfg.ado.is_some()
            || cfg.gitlab.is_some()
            || cfg.github.is_some()
            || !cfg.forgejo.is_empty(),
        "[ado], [gitlab], [github] or [[forgejo]]",
        path,
    )?;
    if let Some(github) = &cfg.github {
        github.check(path)?;
    }
    check_forgejo(&cfg.forgejo, true, path)
}

pub fn parse(text: &str) -> Result<Config> {
    Ok(toml::from_str(text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADO: &str = r#"
[ado]
organization = "https://dev.azure.com/example-org"
project = "Project"
area_root = 'Project\Team'
"#;

    const GITLAB: &str = r#"
[gitlab]
host = "gitlab.example.com"
group = "group"
"#;

    const FORGEJO: &str = r#"
[[forgejo]]
name = "Codeberg"
host = "codeberg.org"
owners = ["org"]
"#;

    const GITHUB: &str = r#"
[github]
owners = ["org"]
"#;

    #[test]
    fn default_config_parses_without_a_forge() {
        let cfg = parse(DEFAULT_CONFIG).unwrap();
        assert!(cfg.ado.is_none());
        assert!(cfg.gitlab.is_none());
        assert!(cfg.repo_areas.is_empty());
        assert_eq!(cfg.review.max_parallel, 2);
        assert_eq!(cfg.review.claude_command, "claude");
        assert_eq!(cfg.review.claude_config_path(), None);
        assert_eq!(
            cfg.board.refresh_interval(),
            Some(Duration::from_secs(5 * 60))
        );
        assert_eq!(cfg.diagnose.triage_model, "haiku");
        assert_eq!(cfg.diagnose.fix_model, "sonnet");
        assert_eq!(
            cfg.review.prompt_path(),
            expand_home("~/.config/rvt/review-prompt.md")
        );
    }

    #[test]
    fn the_template_names_no_organization() {
        let uncommented: String = DEFAULT_CONFIG
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect();
        assert!(!uncommented.contains("[ado]"), "{uncommented}");
        assert!(!uncommented.contains("[gitlab]"), "{uncommented}");
        assert!(!uncommented.contains("[github]"), "{uncommented}");
        assert!(!uncommented.contains("[[forgejo]]"), "{uncommented}");
    }

    #[test]
    fn each_forge_is_optional() {
        let cfg = parse(&format!("{ADO}{DEFAULT_CONFIG}")).unwrap();
        assert_eq!(cfg.ado().unwrap().area_root, r"Project\Team");
        assert!(cfg.gitlab().is_err());
        assert_eq!(cfg.feeds(), [Feed::single(Source::Ado)]);

        let cfg = parse(&format!("{GITLAB}{DEFAULT_CONFIG}")).unwrap();
        assert_eq!(cfg.gitlab().unwrap().group, "group");
        let err = cfg.ado().unwrap_err().to_string();
        assert!(err.starts_with("no [ado] section"), "{err}");
        assert_eq!(cfg.feeds(), [Feed::single(Source::GitLab)]);

        let cfg = parse(&format!("{ADO}{GITLAB}{DEFAULT_CONFIG}")).unwrap();
        assert_eq!(
            cfg.feeds(),
            [Feed::single(Source::Ado), Feed::single(Source::GitLab)]
        );

        let cfg = parse(&format!("{GITHUB}{DEFAULT_CONFIG}")).unwrap();
        assert_eq!(cfg.github().unwrap().host, "github.com");
        assert_eq!(cfg.feeds(), [Feed::single(Source::GitHub)]);

        let two = format!(
            "{FORGEJO}{}{DEFAULT_CONFIG}",
            FORGEJO.replace("Codeberg", "Work")
        );
        let cfg = parse(&two).unwrap();
        let feeds = cfg.feeds();
        let names: Vec<_> = feeds.iter().map(|f| f.instance.as_deref()).collect();
        assert_eq!(names, [Some("Codeberg"), Some("Work")]);
        assert_eq!(cfg.forgejo(&feeds[1]).unwrap().name, "Work");
        assert_eq!(cfg.forge(&feeds[0]).unwrap().source(), Source::Forgejo);
        let gone = Feed {
            source: Source::Forgejo,
            instance: Some("Gone".into()),
        };
        assert!(cfg.forge(&gone).is_err());
    }

    #[test]
    fn a_config_needs_a_forge_and_a_github_section_that_lists_something() {
        let path = Path::new("/c/config.toml");
        let err = check(&parse(DEFAULT_CONFIG).unwrap(), path).unwrap_err();
        assert_eq!(
            err.to_string(),
            "/c/config.toml has no [ado], [gitlab], [github] or [[forgejo]] section. Fill in at least \
             one of them."
        );
        assert!(check(&parse(&format!("{GITHUB}{DEFAULT_CONFIG}")).unwrap(), path).is_ok());
        let empty = parse(&format!("[github]\n{DEFAULT_CONFIG}")).unwrap();
        let err = check(&empty, path).unwrap_err().to_string();
        assert!(
            err.starts_with("[github] in /c/config.toml lists nothing"),
            "{err}"
        );
        assert!(check(&parse(&format!("{FORGEJO}{DEFAULT_CONFIG}")).unwrap(), path).is_ok());
        let twice = parse(&format!("{FORGEJO}{FORGEJO}{DEFAULT_CONFIG}")).unwrap();
        let err = check(&twice, path).unwrap_err().to_string();
        assert!(
            err.ends_with("shares its name with another instance"),
            "{err}"
        );
    }

    #[test]
    fn review_section_is_optional() {
        let without = DEFAULT_CONFIG.split("[review]").next().unwrap();
        let cfg = parse(&format!("{ADO}{without}")).unwrap();
        assert_eq!(cfg.review.max_parallel, 2);
        assert_eq!(cfg.review.model, "opus");
        assert_eq!(cfg.review.claude_command, "claude");
        assert_eq!(cfg.review.claude_config_path(), None);
    }

    #[test]
    fn a_configured_claude_dir_expands_home() {
        let cfg = parse(&DEFAULT_CONFIG.replace(
            r#"claude_config_dir = """#,
            r#"claude_config_dir = "~/.claude-work""#,
        ))
        .unwrap();
        assert_eq!(
            cfg.review.claude_config_path(),
            Some(expand_home("~/.claude-work"))
        );
    }

    #[test]
    fn board_section_is_optional() {
        let without = DEFAULT_CONFIG
            .replace("[board]\n", "")
            .replace("refresh_minutes = 5\n", "");
        assert!(!without.contains("refresh_minutes"));
        let cfg = parse(&without).unwrap();
        assert_eq!(cfg.board.refresh_minutes, 5);
    }

    #[test]
    fn zero_minutes_turns_the_timed_refresh_off() {
        let cfg =
            parse(&DEFAULT_CONFIG.replace("refresh_minutes = 5", "refresh_minutes = 0")).unwrap();
        assert_eq!(cfg.board.refresh_interval(), None);
        let cfg =
            parse(&DEFAULT_CONFIG.replace("refresh_minutes = 5", "refresh_minutes = 2")).unwrap();
        assert_eq!(cfg.board.refresh_interval(), Some(Duration::from_secs(120)));
    }
}
