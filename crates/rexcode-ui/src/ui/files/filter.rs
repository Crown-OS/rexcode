//! Narrowing the listed directory by name.

use crate::files::FileRow;

/// The rows whose file name contains `query`, ignoring case.
pub(super) fn matching(rows: &[FileRow], query: &str) -> Vec<FileRow> {
    let needle = query.to_lowercase();
    rows.iter()
        .filter(|row| {
            // Not `row.name`, which carries display suffixes.
            let name = row.path.rsplit('/').next().unwrap_or_default();
            contains_ignore_case(name, &needle)
        })
        .cloned()
        .collect()
}

/// `needle` must already be lowercase.
fn contains_ignore_case(name: &str, needle: &str) -> bool {
    if needle.is_empty() {
        true
    } else if name.is_ascii() {
        // The common case, without allocating.
        name.as_bytes()
            .windows(needle.len())
            .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
    } else {
        name.to_lowercase().contains(needle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str, name: &str) -> FileRow {
        FileRow {
            path: path.into(),
            name: name.into(),
            directory: name.ends_with('/'),
            git: "",
        }
    }

    fn paths(rows: &[FileRow], query: &str) -> Vec<String> {
        matching(rows, query).into_iter().map(|r| r.path).collect()
    }

    #[test]
    fn matches_names_ignoring_case() {
        let rows = [
            row("src/Notes.md", "Notes.md"),
            row("src/Über.txt", "Über.txt"),
            row("src/lib", "lib/"),
        ];
        assert_eq!(paths(&rows, "").len(), 3);
        assert_eq!(paths(&rows, "nOtE"), ["src/Notes.md"]);
        assert_eq!(paths(&rows, "üBER"), ["src/Über.txt"]);
        assert!(paths(&rows, "much longer than any name").is_empty());
    }

    #[test]
    fn ignores_parents_and_display_suffixes() {
        let rows = [row("src/a", "a (link)"), row("src/lib", "lib/")];
        assert!(paths(&rows, "src").is_empty());
        assert!(paths(&rows, "link").is_empty());
        assert!(paths(&rows, "/").is_empty());
    }
}
