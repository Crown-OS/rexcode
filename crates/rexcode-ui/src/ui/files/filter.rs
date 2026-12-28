//! Narrowing the listed directory by name.

use crate::files::FileRow;

/// The tree rows whose file name contains `query`, ignoring case, with the
/// folders leading to them. With `hide_dotfiles`, rows starting with a dot are
/// left out together with everything under them.
///
/// `rows` are in tree order. Only what they hold is searched.
pub(super) fn matching(rows: &[FileRow], query: &str, hide_dotfiles: bool) -> Vec<FileRow> {
    let needle = query.to_lowercase();
    let mut shown = Vec::new();
    // The folders above the current row, and whether each is in `shown`.
    let mut above: Vec<(&FileRow, bool)> = Vec::new();
    let mut hidden_below = None;
    for row in rows {
        if hidden_below.is_some_and(|depth| row.depth > depth) {
            continue;
        }
        hidden_below = None;
        // Not `row.name`, which carries display suffixes.
        let name = row.path.rsplit('/').next().unwrap_or_default();
        if hide_dotfiles && name.starts_with('.') {
            hidden_below = Some(row.depth);
            continue;
        }
        above.truncate(row.depth);
        let found = contains_ignore_case(name, &needle);
        if found {
            for (folder, added) in &mut above {
                if !std::mem::replace(added, true) {
                    shown.push((*folder).clone());
                }
            }
            shown.push(row.clone());
        }
        above.push((row, found));
    }
    shown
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
            ..FileRow::default()
        }
    }

    fn paths(rows: &[FileRow], query: &str) -> Vec<String> {
        matching(rows, query, false)
            .into_iter()
            .map(|r| r.path)
            .collect()
    }

    #[test]
    fn hides_dotfiles_only_when_asked() {
        let rows = [
            row(".env", ".env"),
            row(".config/app.toml", "app.toml"),
            row(".config/.git", ".git/"),
            row("a.env", "a.env"),
        ];
        let shown: Vec<_> = matching(&rows, "", true)
            .into_iter()
            .map(|r| r.path)
            .collect();
        // A file inside a dot directory that was entered is not itself hidden.
        assert_eq!(shown, [".config/app.toml", "a.env"]);
        assert_eq!(matching(&rows, "env", true).len(), 1);
        assert_eq!(matching(&rows, "env", false).len(), 2);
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
    fn keeps_the_folders_leading_to_a_match() {
        let at = |path: &str, depth| FileRow {
            depth,
            ..row(path, path)
        };
        let rows = [
            at("a", 0),
            at("a/b", 1),
            at("a/b/one", 2),
            at("a/b/two", 2),
            at(".c", 0),
            at(".c/one", 1),
            at("d", 0),
        ];
        assert_eq!(paths(&rows, "one"), ["a", "a/b", "a/b/one", ".c", ".c/one"]);
        assert_eq!(paths(&rows, "b"), ["a", "a/b"]);
        let hidden: Vec<_> = matching(&rows, "one", true)
            .into_iter()
            .map(|r| r.path)
            .collect();
        assert_eq!(hidden, ["a", "a/b", "a/b/one"]);
    }

    #[test]
    fn ignores_parents_and_display_suffixes() {
        let rows = [row("src/a", "a (link)"), row("src/lib", "lib/")];
        assert!(paths(&rows, "src").is_empty());
        assert!(paths(&rows, "link").is_empty());
        assert!(paths(&rows, "/").is_empty());
    }
}
