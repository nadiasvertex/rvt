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
