use std::collections::BTreeSet;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

const MAX_WRITERS: usize = 6;
const COMMIT_TYPES: [&str; 11] = [
    "build", "chore", "ci", "docs", "feat", "fix", "perf", "refactor", "revert", "style", "test",
];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub goal: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default = "default_writers")]
    pub max_writers: usize,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub checks: Vec<Vec<String>>,
    pub tasks: Vec<Task>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub files: Vec<String>,
    pub depends_on: Vec<String>,
    pub prompt: String,
    pub checks: Vec<Vec<String>>,
    #[serde(default)]
    pub commit: Option<String>,
}

fn default_writers() -> usize {
    MAX_WRITERS
}

fn default_timeout() -> u64 {
    3600
}

impl Task {
    pub fn owns(&self, path: &str) -> bool {
        self.files.iter().any(|owned| covers(owned, path))
    }

    pub fn subject(&self) -> String {
        self.commit
            .clone()
            .unwrap_or_else(|| format!("chore(team): apply task {}", self.id))
    }

    fn overlaps(&self, other: &Task) -> bool {
        self.files.iter().any(|a| {
            other.files.iter().any(|b| {
                covers(a, b) || covers(b, a) || a.trim_end_matches('/') == b.trim_end_matches('/')
            })
        })
    }
}

fn covers(owned: &str, path: &str) -> bool {
    if owned.ends_with('/') {
        path.starts_with(owned)
    } else {
        path == owned
    }
}

/// Execution order including the edges that serialize overlapping ownership.
#[derive(Debug)]
pub struct Schedule {
    /// Task indexes, each after everything it waits for.
    pub order: Vec<usize>,
    /// For each task index, every task it transitively waits for.
    pub ancestors: Vec<BTreeSet<usize>>,
}

impl Plan {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let plan: Self = serde_json::from_slice(bytes).context("invalid plan JSON")?;
        plan.validate()?;
        Ok(plan)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(!self.goal.trim().is_empty(), "goal is empty");
        ensure!(!self.tasks.is_empty(), "plan has no tasks");
        ensure!(
            (1..=MAX_WRITERS).contains(&self.max_writers),
            "max_writers must be 1 to {MAX_WRITERS}"
        );
        ensure!(self.timeout_seconds > 0, "timeout_seconds must be positive");
        validate_checks(&self.checks)?;
        let mut ids = BTreeSet::new();
        for task in &self.tasks {
            let id = &task.id;
            ensure!(valid_id(id), "invalid task id {id:?}");
            ensure!(ids.insert(id.as_str()), "duplicate task id {id}");
            ensure!(!task.prompt.trim().is_empty(), "task {id}: empty prompt");
            ensure!(!task.files.is_empty(), "task {id}: no owned files");
            for file in &task.files {
                ensure!(valid_path(file), "task {id}: invalid path {file:?}");
            }
            ensure!(!task.checks.is_empty(), "task {id}: no checks");
            validate_checks(&task.checks)?;
            if let Some(subject) = &task.commit {
                ensure!(
                    conventional(subject),
                    "task {id}: not a conventional commit subject"
                );
            }
        }
        self.schedule().map(|_| ())
    }

    pub fn schedule(&self) -> Result<Schedule> {
        let mut waits = Vec::with_capacity(self.tasks.len());
        for task in &self.tasks {
            let mut needed = BTreeSet::new();
            for name in &task.depends_on {
                let Some(index) = self.tasks.iter().position(|other| &other.id == name) else {
                    bail!("task {}: unknown dependency {name:?}", task.id);
                };
                needed.insert(index);
            }
            waits.push(needed);
        }

        let mut order = Vec::with_capacity(self.tasks.len());
        let mut placed = BTreeSet::new();
        while order.len() < self.tasks.len() {
            let next = (0..self.tasks.len())
                .find(|index| !placed.contains(index) && waits[*index].is_subset(&placed));
            let Some(next) = next else {
                bail!("task dependencies contain a cycle");
            };
            placed.insert(next);
            order.push(next);
        }

        // Edges that follow a topological order cannot introduce a cycle.
        for (position, &later) in order.iter().enumerate() {
            for &earlier in &order[..position] {
                if self.tasks[later].overlaps(&self.tasks[earlier]) {
                    waits[later].insert(earlier);
                }
            }
        }

        let mut ancestors = vec![BTreeSet::new(); self.tasks.len()];
        for &index in &order {
            let mut all = waits[index].clone();
            for &direct in &waits[index] {
                all.extend(ancestors[direct].iter().copied());
            }
            ancestors[index] = all;
        }
        Ok(Schedule { order, ancestors })
    }
}

fn validate_checks(checks: &[Vec<String>]) -> Result<()> {
    for argv in checks {
        ensure!(
            argv.first().is_some_and(|program| !program.is_empty()),
            "a check has no program"
        );
        ensure!(
            argv.iter().all(|argument| !argument.contains('\0')),
            "a check argument contains NUL"
        );
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn valid_path(path: &str) -> bool {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    !path
        .chars()
        .any(|c| c.is_control() || "*?[]{}(),\\".contains(c))
        && trimmed.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.eq_ignore_ascii_case(".git")
        })
}

fn conventional(subject: &str) -> bool {
    let Some((head, description)) = subject.split_once(": ") else {
        return false;
    };
    let head = head.strip_suffix('!').unwrap_or(head);
    let (kind, scope_valid) = match head.split_once('(') {
        Some((kind, rest)) => (
            kind,
            rest.strip_suffix(')')
                .is_some_and(|scope| !scope.is_empty() && !scope.contains(['(', ')'])),
        ),
        None => (head, true),
    };
    scope_valid
        && COMMIT_TYPES.contains(&kind)
        && !description.trim().is_empty()
        && !subject.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, files: &[&str], depends_on: &[&str]) -> Task {
        Task {
            id: id.into(),
            files: files.iter().map(|s| (*s).into()).collect(),
            depends_on: depends_on.iter().map(|s| (*s).into()).collect(),
            prompt: "work".into(),
            checks: vec![vec!["true".into()]],
            commit: None,
        }
    }

    fn plan(tasks: Vec<Task>) -> Plan {
        Plan {
            goal: "goal".into(),
            target: None,
            max_writers: 2,
            timeout_seconds: 60,
            checks: Vec::new(),
            tasks,
        }
    }

    #[test]
    fn overlapping_ownership_is_serialized() -> Result<()> {
        let schedule = plan(vec![
            task("a", &["src/"], &[]),
            task("b", &["src/lib.rs"], &[]),
            task("c", &["docs/c.md"], &[]),
        ])
        .schedule()?;
        assert!(schedule.ancestors[1].contains(&0));
        assert!(schedule.ancestors[2].is_empty());
        Ok(())
    }

    #[test]
    fn overlap_follows_declared_dependencies() -> Result<()> {
        let schedule = plan(vec![task("a", &["x"], &["b"]), task("b", &["x"], &[])]).schedule()?;
        assert_eq!(schedule.order, [1, 0]);
        assert!(schedule.ancestors[1].is_empty());
        Ok(())
    }

    #[test]
    fn unsafe_plans_are_rejected() {
        for path in ["/etc/passwd", "../x", "a/../b", ".git/config", "a/*.rs", ""] {
            assert!(
                plan(vec![task("a", &[path], &[])]).validate().is_err(),
                "{path}"
            );
        }
        let cycle = plan(vec![task("a", &["a"], &["b"]), task("b", &["b"], &["a"])]);
        assert!(cycle.validate().is_err());
        let mut unchecked = task("a", &["a"], &[]);
        unchecked.checks.clear();
        assert!(plan(vec![unchecked]).validate().is_err());
    }

    #[test]
    fn commit_subjects_are_conventional() {
        assert!(conventional("feat(teams)!: schedule tasks"));
        assert!(!conventional("update stuff"));
        assert!(!conventional("feat(): empty scope"));
    }
}
