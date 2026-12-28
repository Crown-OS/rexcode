//! Narrowing the listed directory by name.

use crate::files::FileRow;

/// The rows whose file name contains `query`, ignoring case, without those
/// starting with a dot if `hide_dotfiles`.
pub(super) fn matching(rows: &[FileRow], query: &str, hide_dotfiles: bool) -> Vec<FileRow> {
    let needle = query.to_lowercase();
    rows.iter()
        .filter(|row| {
            // Not `row.name`, which carries display suffixes.
            let name = row.path.rsplit('/').next().unwrap_or_default();
            !(hide_dotfiles && name.starts_with('.')) && contains_ignore_case(name, &needle)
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
    fn ignores_parents_and_display_suffixes() {
        let rows = [row("src/a", "a (link)"), row("src/lib", "lib/")];
        assert!(paths(&rows, "src").is_empty());
        assert!(paths(&rows, "link").is_empty());
        assert!(paths(&rows, "/").is_empty());
    }
}
