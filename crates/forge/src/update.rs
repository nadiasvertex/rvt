//! Checks GitHub for a newer version of rvt and ctx. Both are released together from one
//! repository, as a `vX.Y.Z` tag, so they share one answer and one cache file.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

/// The version of this build.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// The GitHub repository that releases are tagged in, as `owner/name`.
const REPO: &str = "nadiasvertex/rvt";
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: u64 = 4 * 1024 * 1024;
const PAGE_SIZE: usize = 100;
/// More pages than any real history of releases has, so a bad answer cannot loop for ever.
const MAX_PAGES: usize = 20;

/// Whether to check for a newer version, from `[updates]` in either program's config.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct UpdatesConfig {
    pub check: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        UpdatesConfig { check: true }
    }
}

/// A released version. Tags that carry anything more than three numbers are not releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// Reads `1.2.3` or the tag `v1.2.3`.
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.trim();
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut number = || {
            let part = parts.next()?;
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| part.parse().ok()).flatten()
        };
        let version = Version {
            major: number()?,
            minor: number()?,
            patch: number()?,
        };
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The newest release among `tags`.
pub fn newest<S: AsRef<str>>(tags: &[S]) -> Option<Version> {
    tags.iter().filter_map(|t| Version::parse(t.as_ref())).max()
}

/// What the last check found, kept so that GitHub is asked at most once a day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Checked {
    at: DateTime<Utc>,
    /// The newest release seen so far. A failed check keeps the one before it.
    latest: Option<String>,
    /// Whether the last check failed. A failed check is tried again sooner.
    #[serde(default)]
    failed: bool,
}

impl Checked {
    fn is_due(&self, now: DateTime<Utc>) -> bool {
        let wait = match self.failed {
            true => TimeDelta::hours(1),
            false => TimeDelta::hours(24),
        };
        // A time in the future is a changed clock, not a fresh answer.
        now - self.at >= wait || self.at > now
    }
}

/// The file both programs keep the last answer in.
pub fn cache_path() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_default()
        .join("rvt")
        .join("update.json")
}

fn read(path: &Path) -> Option<Checked> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write(path: &Path, checked: &Checked) {
    // A cache that cannot be written only costs another check.
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_vec(checked) {
        let _ = fs::write(path, text);
    }
}

/// `latest` when it is a later release than `current`.
fn later(latest: Option<&str>, current: &str) -> Option<Version> {
    let latest = Version::parse(latest?)?;
    (latest > Version::parse(current)?).then_some(latest)
}

/// The newer release the last check found, without asking GitHub.
pub fn known_newer(path: &Path, current: &str) -> Option<Version> {
    later(read(path)?.latest.as_deref(), current)
}

/// Asks for the tags with `fetch` when the last answer in `path` is a day old, or an hour old
/// after a failure, and records what it hears. Returns the release newer than `current`, if any.
pub fn newer_with(
    path: &Path,
    current: &str,
    now: DateTime<Utc>,
    fetch: impl FnOnce() -> Result<Vec<String>>,
) -> Option<Version> {
    let before = read(path);
    if before.as_ref().is_none_or(|c| c.is_due(now)) {
        let known = before.and_then(|c| c.latest);
        let checked = match fetch() {
            Ok(tags) => Checked {
                at: now,
                latest: newest(&tags).map(|v| v.to_string()).or(known),
                failed: false,
            },
            Err(_) => Checked {
                at: now,
                latest: known,
                failed: true,
            },
        };
        write(path, &checked);
    }
    known_newer(path, current)
}

/// The release newer than this build, asking GitHub only when the last answer is old. Quiet when
/// GitHub cannot be reached: a program should not complain that it could not look for its
/// successor.
pub fn newer() -> Option<Version> {
    newer_with(&cache_path(), CURRENT, Utc::now(), tags)
}

/// The release newer than this build that the last check found, without asking GitHub.
pub fn known() -> Option<Version> {
    known_newer(&cache_path(), CURRENT)
}

/// Asks GitHub now, whatever the last answer's age, and says what it found.
pub fn check_now() -> Result<Option<Version>> {
    let tags = tags()?;
    let latest = newest(&tags).map(|v| v.to_string());
    let checked = Checked {
        at: Utc::now(),
        latest,
        failed: false,
    };
    write(&cache_path(), &checked);
    Ok(later(checked.latest.as_deref(), CURRENT))
}

/// What `--version` prints after the program's name and version: whether a newer release is out
/// and how to get it, or why that could not be found out.
pub fn report(program: &str, checked: &Result<Option<Version>>) -> String {
    match checked {
        Ok(Some(version)) => format!(
            "{program} {version} is available. To update, pull https://github.com/{REPO} and \
             run `just install`."
        ),
        Ok(None) => format!("{program} is up to date."),
        Err(e) => format!("Could not check for a newer version: {e:#}"),
    }
}

#[derive(Deserialize)]
struct Tag {
    name: String,
}

/// The names of every tag in the repository. The request carries nothing about the user.
fn tags() -> Result<Vec<String>> {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .tls_config(tls)
        .build()
        .into();
    let mut all = Vec::new();
    for page in 1..=MAX_PAGES {
        let url =
            format!("https://api.github.com/repos/{REPO}/tags?per_page={PAGE_SIZE}&page={page}");
        let mut response = agent
            .get(&url)
            .header("User-Agent", "rvt-update-check")
            .header("Accept", "application/vnd.github+json")
            .call()
            .context("could not reach GitHub")?;
        let status = response.status();
        if !status.is_success() {
            bail!("GitHub answered HTTP {}", status.as_u16());
        }
        let text = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_string()
            .context("could not read GitHub's answer")?;
        let batch: Vec<Tag> =
            serde_json::from_str(&text).context("unexpected JSON from GitHub's tag list")?;
        let done = batch.len() < PAGE_SIZE;
        all.extend(batch.into_iter().map(|t| t.name));
        if done {
            break;
        }
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use chrono::TimeZone;
    use std::cell::Cell;

    fn at(day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2027, 1, day, hour, 0, 0).unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rvt-update-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("deep").join("update.json")
    }

    fn names(tags: &[&str]) -> Result<Vec<String>> {
        Ok(tags.iter().map(|t| t.to_string()).collect())
    }

    #[test]
    fn versions_compare_by_number_and_only_plain_tags_are_releases() {
        assert_eq!(
            newest(&[
                "v0.9.0",
                "v0.22.1",
                "v0.10.3",
                "nightly",
                "v1.0.0-rc1",
                "v0.3"
            ]),
            Version::parse("0.22.1")
        );
        assert!(Version::parse("v0.10.0") > Version::parse("v0.9.9"));
        for not_a_release in [
            "",
            "v",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "v1.2.3-rc1",
            "1..3",
            "+1.2.3",
        ] {
            assert_eq!(Version::parse(not_a_release), None, "{not_a_release}");
        }
        assert_eq!(Version::parse(" v1.20.3\n").unwrap().to_string(), "1.20.3");
        assert_eq!(newest::<&str>(&[]), None);
    }

    #[test]
    fn a_newer_tag_is_reported_and_the_same_or_an_older_one_is_not() {
        let path = scratch("newer");
        let found = newer_with(&path, "0.22.1", at(1, 0), || names(&["v0.22.1", "v0.23.0"]));
        assert_eq!(found, Version::parse("0.23.0"));
        assert_eq!(known_newer(&path, "0.22.1"), Version::parse("0.23.0"));
        assert_eq!(known_newer(&path, "0.23.0"), None, "after the update");
        assert_eq!(
            known_newer(&path, "0.24.0"),
            None,
            "a build ahead of the tags"
        );
    }

    #[test]
    fn github_is_asked_once_a_day() {
        let path = scratch("daily");
        let asked = Cell::new(0);
        let fetch = |tags: &'static [&'static str]| {
            || {
                asked.set(asked.get() + 1);
                names(tags)
            }
        };
        assert_eq!(
            newer_with(&path, "0.22.1", at(1, 0), fetch(&["v0.22.1"])),
            None
        );
        assert_eq!(
            newer_with(&path, "0.22.1", at(1, 23), fetch(&["v0.23.0"])),
            None
        );
        assert_eq!(asked.get(), 1, "the answer is an hour short of a day old");
        assert_eq!(
            newer_with(&path, "0.22.1", at(2, 0), fetch(&["v0.23.0"])),
            Version::parse("0.23.0")
        );
        assert_eq!(asked.get(), 2);
        // A clock set back must not hold the check off until it catches up.
        newer_with(&path, "0.22.1", at(1, 0), fetch(&["v0.23.0"]));
        assert_eq!(asked.get(), 3);
    }

    #[test]
    fn a_failed_check_keeps_the_last_answer_and_is_tried_again_in_an_hour() {
        let path = scratch("failed");
        let asked = Cell::new(0);
        let down = || {
            asked.set(asked.get() + 1);
            Err(anyhow!("offline"))
        };
        assert_eq!(newer_with(&path, "0.22.1", at(1, 0), down), None);
        assert_eq!(newer_with(&path, "0.22.1", at(1, 0), down), None);
        assert_eq!(asked.get(), 1, "not again at once");
        newer_with(&path, "0.22.1", at(1, 1), || names(&["v0.23.0"]));
        assert_eq!(
            asked.get(),
            1,
            "the retry after an hour was the working one"
        );
        assert_eq!(
            newer_with(&path, "0.22.1", at(2, 2), down),
            Version::parse("0.23.0"),
            "a failure does not forget the release already seen"
        );
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn a_damaged_cache_is_checked_again() {
        let path = scratch("damaged");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "not json").unwrap();
        assert_eq!(known_newer(&path, "0.22.1"), None);
        assert_eq!(
            newer_with(&path, "0.22.1", at(1, 0), || names(&["v1.0.0"])),
            Version::parse("1.0.0")
        );
    }

    #[test]
    fn the_report_says_what_to_do_or_why_nothing_is_known() {
        let newer = report("rvt", &Ok(Version::parse("0.23.0")));
        assert!(newer.starts_with("rvt 0.23.0 is available."), "{newer}");
        assert!(newer.contains("just install"), "{newer}");
        assert_eq!(report("ctx", &Ok(None)), "ctx is up to date.");
        let failed = report("ctx", &Err(anyhow!("GitHub answered HTTP 403")));
        assert_eq!(
            failed,
            "Could not check for a newer version: GitHub answered HTTP 403"
        );
    }

    #[test]
    fn checking_is_on_unless_the_config_turns_it_off() {
        #[derive(Deserialize)]
        struct File {
            #[serde(default)]
            updates: UpdatesConfig,
        }
        assert!(toml::from_str::<File>("").unwrap().updates.check);
        assert!(toml::from_str::<File>("[updates]").unwrap().updates.check);
        let off = toml::from_str::<File>("[updates]\ncheck = false").unwrap();
        assert!(!off.updates.check);
    }

    /// Asks the real GitHub. Run it by hand: `cargo test -p nsx-forge -- --ignored github`.
    #[test]
    #[ignore]
    fn github_lists_this_repository_s_tags() {
        let tags = tags().unwrap();
        assert!(newest(&tags) >= Version::parse("0.22.1"), "{tags:?}");
    }
}
