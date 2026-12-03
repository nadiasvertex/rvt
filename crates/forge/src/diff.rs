//! Reading unified diff hunks.

use serde::Deserialize;

/// One file of a change's diff. `diff` holds the hunks without file headers. The field names are
/// GitLab's.
#[derive(Debug, Clone, Deserialize)]
pub struct FileDiff {
    pub old_path: String,
    pub new_path: String,
    pub diff: String,
}

/// How a new-side line appears in a diff hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Added,
    Context { old: u32 },
}

/// Finds new-side `line` in the hunks of one file's diff. Lines outside every hunk give `None`.
pub fn line_kind(diff: &str, line: u32) -> Option<LineKind> {
    let mut cursor: Option<(u32, u32)> = None;
    for text in diff.lines() {
        if let Some(hunk) = text.strip_prefix("@@ ") {
            cursor = hunk_start(hunk);
            continue;
        }
        let Some((old, new)) = cursor.as_mut() else {
            continue;
        };
        match text.chars().next() {
            Some('+') => {
                if *new == line {
                    return Some(LineKind::Added);
                }
                *new += 1;
            }
            Some('-') => *old += 1,
            Some('\\') => {}
            _ => {
                if *new == line {
                    return Some(LineKind::Context { old: *old });
                }
                *old += 1;
                *new += 1;
            }
        }
    }
    None
}

/// Splits the output of `git diff` into one entry per file. A new file takes its new path as
/// its old one, and a deleted file its old path as its new one, as GitLab reports them.
pub fn split_files(diff: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut in_hunks = false;
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("diff --git ") {
            let (old, new) = header_paths(header);
            files.push(FileDiff {
                old_path: old,
                new_path: new,
                diff: String::new(),
            });
            in_hunks = false;
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if line.starts_with("@@ ") {
            in_hunks = true;
        }
        if in_hunks {
            file.diff.push_str(line);
            file.diff.push('\n');
        } else if let Some(path) = line.strip_prefix("rename from ") {
            file.old_path = unquote(path);
        } else if let Some(path) = line.strip_prefix("rename to ") {
            file.new_path = unquote(path);
        } else if let Some(path) = line.strip_prefix("--- ") {
            if let Some(path) = side_path(path, "a/") {
                file.old_path = path;
            }
        } else if let Some(path) = line.strip_prefix("+++ ")
            && let Some(path) = side_path(path, "b/")
        {
            file.new_path = path;
        }
    }
    files
}

/// `a/x.rs b/y.rs` gives `x.rs` and `y.rs`. The header is ambiguous when a path holds ` b/`, so
/// the `---`, `+++` and rename lines that follow it take precedence.
fn header_paths(header: &str) -> (String, String) {
    let header = header.trim();
    match header.split_once(" b/") {
        Some((old, new)) => (unquote(old.strip_prefix("a/").unwrap_or(old)), unquote(new)),
        None => (unquote(header), unquote(header)),
    }
}

/// The path on a `---` or `+++` line, or `None` for `/dev/null`.
fn side_path(path: &str, prefix: &str) -> Option<String> {
    let path = unquote(path.trim_end());
    if path == "/dev/null" {
        return None;
    }
    Some(path.strip_prefix(prefix).unwrap_or(&path).to_string())
}

fn unquote(path: &str) -> String {
    path.trim_matches('"').to_string()
}

/// `-12,3 +14,5 @@ fn x()` starts at old line 12 and new line 14.
fn hunk_start(hunk: &str) -> Option<(u32, u32)> {
    let start = |sign: char| {
        hunk.split(' ')
            .find_map(|part| part.strip_prefix(sign))?
            .split(',')
            .next()?
            .parse::<u32>()
            .ok()
    };
    Some((start('-')?, start('+')?))
}

#[cfg(test)]
pub(crate) const HUNKS: &str = "\
@@ -10,4 +10,5 @@ int parse()
 a
-gone
+b
+c
 d
\\ No newline at end of file
@@ -40,2 +41,2 @@
 x
-y
+z
";

#[cfg(test)]
mod tests {
    use super::*;

    const GIT_DIFF: &str = "\
diff --git a/src/parse.rs b/src/parse.rs
index 1111111..2222222 100644
--- a/src/parse.rs
+++ b/src/parse.rs
@@ -1,3 +1,3 @@
 fn a() {}
--- a removed line that looks like a header
+++ an added line that looks like a header
diff --git a/old name.rs b/new name.rs
similarity index 90%
rename from old name.rs
rename to new name.rs
--- a/old name.rs
+++ b/new name.rs
@@ -5 +5 @@
-x
+y
diff --git a/added.rs b/added.rs
new file mode 100644
--- /dev/null
+++ b/added.rs
@@ -0,0 +1 @@
+new
diff --git a/gone.rs b/gone.rs
deleted file mode 100644
--- a/gone.rs
+++ /dev/null
@@ -1 +0,0 @@
-old
diff --git a/moved.rs b/elsewhere.rs
similarity index 100%
rename from moved.rs
rename to elsewhere.rs
";

    #[test]
    fn a_git_diff_splits_into_files_with_their_hunks() {
        let files = split_files(GIT_DIFF);
        let paths: Vec<_> = files
            .iter()
            .map(|f| (f.old_path.as_str(), f.new_path.as_str()))
            .collect();
        assert_eq!(
            paths,
            [
                ("src/parse.rs", "src/parse.rs"),
                ("old name.rs", "new name.rs"),
                ("added.rs", "added.rs"),
                ("gone.rs", "gone.rs"),
                ("moved.rs", "elsewhere.rs"),
            ]
        );
        assert_eq!(
            files[0].diff,
            "@@ -1,3 +1,3 @@\n fn a() {}\n--- a removed line that looks like a header\n\
             +++ an added line that looks like a header\n"
        );
        assert_eq!(line_kind(&files[0].diff, 2), Some(LineKind::Added));
        assert_eq!(line_kind(&files[1].diff, 5), Some(LineKind::Added));
        assert_eq!(files[4].diff, "");
    }

    #[test]
    fn line_kind_tells_added_from_context_lines() {
        assert_eq!(line_kind(HUNKS, 10), Some(LineKind::Context { old: 10 }));
        assert_eq!(line_kind(HUNKS, 11), Some(LineKind::Added));
        assert_eq!(line_kind(HUNKS, 12), Some(LineKind::Added));
        assert_eq!(line_kind(HUNKS, 13), Some(LineKind::Context { old: 12 }));
        assert_eq!(line_kind(HUNKS, 41), Some(LineKind::Context { old: 40 }));
        assert_eq!(line_kind(HUNKS, 42), Some(LineKind::Added));
        assert_eq!(line_kind(HUNKS, 14), None, "between hunks");
        assert_eq!(line_kind(HUNKS, 9), None, "before the first hunk");
    }
}
