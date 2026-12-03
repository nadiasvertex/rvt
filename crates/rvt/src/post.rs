use anyhow::{Context, Result, bail};

use crate::config::Config;
use crate::model::{Finding, Item, NewComment, Review};

const STALE: &str = "the change has new commits since the review; press r to review it again";

/// The comment text. A comment that is not on a line names the place it is about.
pub fn comment_body(finding: &Finding, on_line: bool) -> String {
    let title = format!("**{}**", finding.title);
    match finding.location().filter(|_| !on_line) {
        Some(location) => format!("{title}\n\n`{location}`\n\n{}", finding.body),
        None => format!("{title}\n\n{}", finding.body),
    }
}

/// The comment for a finding. It names a line only when the finding is inline.
pub fn new_comment(finding: &Finding) -> NewComment {
    let line = match (finding.inline, &finding.file, finding.line) {
        (true, Some(file), Some(line)) => Some((file.clone(), line)),
        _ => None,
    };
    NewComment {
        line,
        on_line: comment_body(finding, true),
        off_line: comment_body(finding, false),
    }
}

pub type Outcome = Vec<(usize, Result<(), String>)>;

/// Posts the findings at `picks` and reports how each went, by its index in the review. Nothing
/// is posted when the change has moved past the reviewed commit.
pub fn post(
    cfg: &Config,
    item: &Item,
    review: &Review,
    picks: &[usize],
    progress: &dyn Fn(&str),
) -> Outcome {
    progress("checking");
    let prepared = cfg.forge(&item.feed()).and_then(|forge| {
        let target = forge.post_target(item)?;
        if target.head_sha() != review.head_sha {
            bail!(STALE);
        }
        Ok((forge, target))
    });
    let (forge, target) = match prepared {
        Ok(prepared) => prepared,
        Err(e) => {
            let error = format!("{e:#}");
            return picks.iter().map(|i| (*i, Err(error.clone()))).collect();
        }
    };
    picks
        .iter()
        .enumerate()
        .map(|(n, &index)| {
            progress(&format!("posting {} of {}", n + 1, picks.len()));
            let result = review
                .findings
                .get(index)
                .context("the finding is no longer in the review")
                .and_then(|f| forge.post(item, &target, &new_comment(f)));
            (index, result.map_err(|e| format!("{e:#}")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Severity;

    fn finding(file: Option<&str>, line: Option<u32>, inline: bool) -> Finding {
        Finding {
            severity: Severity::High,
            file: file.map(str::to_string),
            line,
            title: "Overflow".into(),
            body: "The length can wrap.".into(),
            inline,
            selected: true,
            posted: false,
        }
    }

    #[test]
    fn comment_body_names_the_place_only_off_the_line() {
        let f = finding(Some("src/parse.cpp"), Some(11), true);
        assert_eq!(
            comment_body(&f, true),
            "**Overflow**\n\nThe length can wrap."
        );
        assert_eq!(
            comment_body(&f, false),
            "**Overflow**\n\n`src/parse.cpp:11`\n\nThe length can wrap."
        );
        assert_eq!(
            comment_body(&finding(None, None, false), false),
            "**Overflow**\n\nThe length can wrap."
        );
    }

    #[test]
    fn only_inline_findings_name_a_line() {
        let inline = new_comment(&finding(Some("src/parse.cpp"), Some(11), true));
        assert_eq!(inline.line, Some(("src/parse.cpp".into(), 11)));
        assert_eq!(inline.on_line, "**Overflow**\n\nThe length can wrap.");
        assert!(inline.off_line.contains("`src/parse.cpp:11`"));

        for f in [
            finding(Some("src/parse.cpp"), Some(90), false),
            finding(Some("src/parse.cpp"), None, true),
            finding(None, None, true),
        ] {
            assert_eq!(new_comment(&f).line, None, "{f:?}");
        }
    }
}
