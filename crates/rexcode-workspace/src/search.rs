use serde::Serialize;

use crate::{EntryKind, Error, RelativePath, Result, Workspace};

const MAX_MATCHES: usize = 1_000;
const MAX_LINE_CHARS: usize = 200;
const MAX_SEARCH_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default)]
pub struct SearchOptions {
    pub ignore_case: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Match {
    pub path: String,
    /// One-based line number, or `None` for a match on the path itself.
    pub line: Option<usize>,
    /// The matching line, shortened if it is long.
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct SearchResults {
    pub matches: Vec<Match>,
    /// Set when a limit stopped the search early.
    pub truncated: bool,
    /// Files and directories that could not be searched.
    pub skipped: usize,
}

impl Workspace {
    /// Finds a literal string in file paths and text file contents.
    pub fn search(&self, query: &str, options: SearchOptions) -> Result<SearchResults> {
        if query.is_empty() || query.contains('\n') {
            return Err(Error::InvalidPath(query.into()));
        }
        let fold = |text: &str| {
            if options.ignore_case {
                text.to_lowercase()
            } else {
                text.to_owned()
            }
        };
        let query = fold(query);
        let mut walk = self.walk(&RelativePath::default())?;
        walk.entries
            .sort_by_cached_key(|entry| entry.path.to_string());
        let mut results = SearchResults {
            matches: Vec::new(),
            truncated: walk.truncated,
            skipped: walk.skipped,
        };
        let mut scanned = 0;
        for entry in walk.entries {
            if entry.kind != EntryKind::File {
                continue;
            }
            let path = entry.path.to_string();
            if fold(&path).contains(&query) {
                results.matches.push(Match {
                    path: path.clone(),
                    line: None,
                    text: String::new(),
                });
            }
            if scanned >= MAX_SEARCH_BYTES {
                results.truncated = true;
                break;
            }
            let Ok(bytes) = self.bytes(&entry.path) else {
                results.skipped += 1;
                continue;
            };
            scanned += bytes.len();
            let Ok(text) = String::from_utf8(bytes) else {
                results.skipped += 1;
                continue;
            };
            for (index, line) in text.lines().enumerate() {
                if results.matches.len() > MAX_MATCHES {
                    break;
                }
                if fold(line).contains(&query) {
                    results.matches.push(Match {
                        path: path.clone(),
                        line: Some(index + 1),
                        text: line.chars().take(MAX_LINE_CHARS).collect(),
                    });
                }
            }
            if results.matches.len() > MAX_MATCHES {
                break;
            }
        }
        if results.matches.len() > MAX_MATCHES {
            results.matches.truncate(MAX_MATCHES);
            results.truncated = true;
        }
        Ok(results)
    }
}
