//! Reusable, local workflow recipes. A matching event produces a reviewable
//! proposal, never an approval or an execution. Issue descriptions are data,
//! deliberately kept outside prompts until the programmer reviews them.
use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{Plan, Task};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Specialist {
    pub id: String,
    pub name: String,
    pub guidance: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub context: String,
    /// Optional user-configured checkout; not inferred from tracker URLs.
    #[serde(default)]
    pub repository: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSource {
    Github,
    Linear,
}

impl IssueSource {
    pub fn name(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Linear => "linear",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    Manual,
    Schedule { interval_seconds: u64 },
    Issue { source: IssueSource },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowEvent {
    Manual {
        request_id: String,
    },
    Schedule {
        now_unix_seconds: u64,
    },
    Issue {
        source: IssueSource,
        external_id: String,
        title: String,
        url: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowStep {
    pub id: String,
    pub specialist_id: String,
    pub files: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub prompt: String,
    pub checks: Vec<Vec<String>>,
    #[serde(default)]
    pub commit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowTemplate {
    pub id: String,
    pub name: String,
    pub project_id: String,
    pub trigger: Trigger,
    pub steps: Vec<WorkflowStep>,
    pub max_writers: usize,
    pub timeout_seconds: u64,
    #[serde(default)]
    pub checks: Vec<Vec<String>>,
}

/// A proposal captures the event separately from the trusted plan. The user
/// can inspect or edit the plan and use the existing team plan/approve flow.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub dedup_key: String,
    pub project_id: String,
    pub workflow_id: String,
    #[serde(default)]
    pub repository: Option<String>,
    pub event: WorkflowEvent,
    pub plan: Plan,
}

fn check_id(id: &str) -> Result<()> {
    ensure!(
        (1..=48).contains(&id.len())
            && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'),
        "invalid workflow identifier {id:?}"
    );
    Ok(())
}

fn check_text(value: &str, label: &str, max: usize, multiline: bool, required: bool) -> Result<()> {
    ensure!(!required || !value.trim().is_empty(), "empty {label}");
    ensure!(value.len() <= max, "{label} exceeds {max} bytes");
    ensure!(
        !value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\t'))),
        "{label} contains control characters"
    );
    Ok(())
}

impl Specialist {
    pub fn validate(&self) -> Result<()> {
        check_id(&self.id)?;
        check_text(&self.name, "specialist name", 256, false, true)?;
        check_text(&self.guidance, "specialist guidance", 16384, true, true)
    }
}

impl Project {
    pub fn validate(&self) -> Result<()> {
        check_id(&self.id)?;
        check_text(&self.name, "project name", 256, false, true)?;
        check_text(&self.context, "project context", 16384, true, false)?;
        validate_repository(self.repository.as_deref())
    }
}

/// Validate a configured checkout path without performing filesystem access.
pub(crate) fn validate_repository(repository: Option<&str>) -> Result<()> {
    if let Some(repository) = repository {
        check_text(repository, "repository path", 4096, false, true)?;
        // Validate syntax only. Actual handoff must compare the caller's
        // canonicalized repo with the configured canonicalized path.
        let path = std::path::Path::new(repository);
        ensure!(path.is_absolute(), "repository path must be absolute");
        ensure!(
            path.file_name().is_some(),
            "repository path must not be root"
        );
        ensure!(
            !repository.split('/').any(|part| matches!(part, "." | "..")),
            "repository path must not contain traversal components"
        );
    }
    Ok(())
}

impl Proposal {
    /// Explicitly add programmer-reviewed issue/task context to a copy of
    /// the proposed plan. This is never called by event matching and does
    /// not approve the plan; the caller must deliberately supply the text.
    pub fn reviewed_plan(&self, context: &str) -> Result<Plan> {
        check_text(context, "reviewed context", 16384, true, true)?;
        let mut plan = self.plan.clone();
        for task in &mut plan.tasks {
            task.prompt
                .push_str("\n\nProgrammer-reviewed task context:\n");
            task.prompt.push_str(context);
        }
        plan.validate()?;
        Ok(plan)
    }
}

impl WorkflowTemplate {
    /// Validate the workflow and compile it into the existing team task graph.
    /// No external issue payload participates in the generated prompts.
    pub fn plan(&self, project: &Project, specialists: &[Specialist]) -> Result<Plan> {
        check_id(&self.id)?;
        check_text(&self.name, "workflow name", 256, false, true)?;
        project.validate()?;
        ensure!(
            self.project_id == project.id,
            "workflow belongs to another project"
        );
        ensure!(self.steps.len() <= 128, "too many workflow steps");
        if let Trigger::Schedule { interval_seconds } = self.trigger {
            ensure!(interval_seconds > 0, "schedule interval must be positive");
        }
        let mut by_id = BTreeMap::new();
        for specialist in specialists {
            specialist.validate()?;
            ensure!(
                by_id.insert(&specialist.id, specialist).is_none(),
                "duplicate specialist ID"
            );
        }
        let mut tasks = Vec::with_capacity(self.steps.len());
        for step in &self.steps {
            let specialist = by_id
                .get(&step.specialist_id)
                .ok_or_else(|| anyhow::anyhow!("unknown specialist {:?}", step.specialist_id))?;
            check_text(&step.prompt, "step prompt", 16384, true, true)?;
            tasks.push(Task {
                id: step.id.clone(),
                files: step.files.clone(),
                depends_on: step.depends_on.clone(),
                prompt: format!(
                    "Project: {}\nContext:\n{}\n\nSpecialist: {}\nGuidance:\n{}\n\nTask:\n{}",
                    project.name,
                    project.context,
                    specialist.name,
                    specialist.guidance,
                    step.prompt
                ),
                checks: step.checks.clone(),
                commit: step.commit.clone(),
            });
        }
        let plan = Plan {
            goal: format!("{} — {}", project.name, self.name),
            target: None,
            max_writers: self.max_writers,
            timeout_seconds: self.timeout_seconds,
            checks: self.checks.clone(),
            tasks,
        };
        plan.validate()?;
        Ok(plan)
    }

    /// Matching events produce stable, project-local dedup keys. Schedule
    /// events represent a Unix time bucket, not a catch-up or retry command.
    pub fn propose(
        &self,
        project: &Project,
        specialists: &[Specialist],
        event: WorkflowEvent,
    ) -> Result<Proposal> {
        let plan = self.plan(project, specialists)?;
        let suffix = match (&self.trigger, &event) {
            (Trigger::Manual, WorkflowEvent::Manual { request_id }) => {
                check_text(request_id, "request ID", 256, false, true)?;
                format!("manual:{}:{request_id}", request_id.len())
            }
            (
                Trigger::Schedule { interval_seconds },
                WorkflowEvent::Schedule { now_unix_seconds },
            ) => {
                format!(
                    "schedule:{}:{}",
                    interval_seconds,
                    now_unix_seconds / interval_seconds
                )
            }
            (
                Trigger::Issue { source },
                WorkflowEvent::Issue {
                    source: actual,
                    external_id,
                    title,
                    url,
                },
            ) if source == actual => {
                check_text(external_id, "issue ID", 512, false, true)?;
                check_text(title, "issue title", 4096, false, true)?;
                check_text(url, "issue URL", 4096, false, false)?;
                format!(
                    "issue:{}:{}:{external_id}",
                    source.name(),
                    external_id.len()
                )
            }
            _ => anyhow::bail!("event does not match workflow trigger"),
        };
        Ok(Proposal {
            dedup_key: format!("{}/{}/{suffix}", project.id, self.id),
            project_id: project.id.clone(),
            workflow_id: self.id.clone(),
            repository: project.repository.clone(),
            event,
            plan,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Project {
        Project {
            id: "project-a".into(),
            name: "Demo".into(),
            context: "Local conventions".into(),
            repository: None,
        }
    }
    fn specialists() -> Vec<Specialist> {
        vec![Specialist {
            id: "qa".into(),
            name: "QA".into(),
            guidance: "Verify behavior".into(),
        }]
    }
    fn workflow(trigger: Trigger) -> WorkflowTemplate {
        WorkflowTemplate {
            id: "verify".into(),
            name: "Verify".into(),
            project_id: "project-a".into(),
            trigger,
            steps: vec![WorkflowStep {
                id: "first".into(),
                specialist_id: "qa".into(),
                files: vec!["src/".into()],
                depends_on: vec![],
                prompt: "Inspect the approved fixture".into(),
                checks: vec![vec!["cargo".into(), "test".into()]],
                commit: None,
            }],
            max_writers: 1,
            timeout_seconds: 60,
            checks: vec![],
        }
    }
    #[test]
    fn schedule_keys_are_bucketed() -> Result<()> {
        let workflow = workflow(Trigger::Schedule {
            interval_seconds: 60,
        });
        let event = |now_unix_seconds| WorkflowEvent::Schedule { now_unix_seconds };
        let at = |t| workflow.propose(&project(), &specialists(), event(t));
        assert_eq!(at(60)?.dedup_key, at(119)?.dedup_key);
        assert_ne!(at(59)?.dedup_key, at(60)?.dedup_key);
        assert_ne!(at(119)?.dedup_key, at(120)?.dedup_key);
        assert!(
            workflow
                .propose(
                    &project(),
                    &specialists(),
                    WorkflowEvent::Manual {
                        request_id: "id".into()
                    }
                )
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn issue_title_remains_untrusted_metadata() -> Result<()> {
        let workflow = workflow(Trigger::Issue {
            source: IssueSource::Github,
        });
        let issue = |source| WorkflowEvent::Issue {
            source,
            external_id: "repo#1".into(),
            title: "UNTRUSTED-DO-NOT-EXECUTE".into(),
            url: "https://example.com/1".into(),
        };
        let proposal = workflow.propose(&project(), &specialists(), issue(IssueSource::Github))?;
        let json = serde_json::to_string(&proposal.plan)?;
        assert!(!json.contains("UNTRUSTED"));
        let reviewed = proposal.reviewed_plan("Fix the displayed counter")?;
        assert!(
            reviewed.tasks[0]
                .prompt
                .contains("Fix the displayed counter")
        );
        assert!(
            !proposal.plan.tasks[0]
                .prompt
                .contains("Fix the displayed counter")
        );
        assert!(proposal.reviewed_plan("").is_err());
        assert!(json.contains("Verify behavior"));
        assert!(
            workflow
                .propose(&project(), &specialists(), issue(IssueSource::Linear))
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn validates_config_and_team_graph() -> Result<()> {
        let mut workflow = workflow(Trigger::Manual);
        let event = WorkflowEvent::Manual {
            request_id: "manual-1".into(),
        };
        assert!(
            workflow
                .propose(&project(), &specialists(), event.clone())
                .is_ok()
        );
        let mut wrong = project();
        wrong.id = "wrong".into();
        assert!(workflow.plan(&wrong, &specialists()).is_err());
        assert!(workflow.plan(&project(), &[]).is_err());
        let mut duplicate = specialists();
        duplicate.extend(specialists());
        assert!(workflow.plan(&project(), &duplicate).is_err());
        workflow.steps[0].depends_on.push("first".into());
        assert!(workflow.plan(&project(), &specialists()).is_err());
        workflow.steps[0].depends_on.clear();
        workflow.steps[0].files = vec!["../other".into()];
        assert!(workflow.plan(&project(), &specialists()).is_err());
        workflow.steps[0].files = vec!["src/".into()];
        workflow.trigger = Trigger::Schedule {
            interval_seconds: 0,
        };
        assert!(workflow.plan(&project(), &specialists()).is_err());
        Ok(())
    }
    #[test]
    fn recipe_roles_and_dependencies_compile_into_team_graph() -> Result<()> {
        let mut workflow = workflow(Trigger::Manual);
        let mut reviewers = specialists();
        reviewers.push(Specialist {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            guidance: "Check the prepared change independently".into(),
        });
        workflow.steps.push(WorkflowStep {
            id: "review".into(),
            specialist_id: "reviewer".into(),
            files: vec!["tests/".into()],
            depends_on: vec!["first".into()],
            prompt: "Examine the proposed changes".into(),
            checks: vec![vec!["cargo".into(), "test".into()]],
            commit: None,
        });
        let plan = workflow.plan(&project(), &reviewers)?;
        assert_eq!(plan.schedule()?.order, [0, 1]);
        assert!(plan.tasks[1].prompt.contains("Reviewer"));
        assert!(!plan.tasks[0].prompt.contains("Reviewer"));
        Ok(())
    }
    #[test]
    fn duplicate_issue_event_is_independent_of_display_text() -> Result<()> {
        let workflow = workflow(Trigger::Issue {
            source: IssueSource::Linear,
        });
        let event = |title: &str| WorkflowEvent::Issue {
            source: IssueSource::Linear,
            external_id: "task-1".into(),
            title: title.into(),
            url: String::new(),
        };
        let first = workflow.propose(&project(), &specialists(), event("Original title"))?;
        let second = workflow.propose(&project(), &specialists(), event("Updated title"))?;
        assert_eq!(first.dedup_key, second.dedup_key);
        Ok(())
    }
    #[test]
    fn checkout_binding_and_global_checks_are_explicit() -> Result<()> {
        let mut project = project();
        for bad in ["/", "/a/..", "/a/./b", "relative/repo", "/a/\nb"] {
            project.repository = Some(bad.into());
            assert!(project.validate().is_err(), "{bad:?}");
        }
        project.repository = Some("/work/project".into());
        let mut workflow = workflow(Trigger::Manual);
        workflow.checks = vec![vec!["cargo".into(), "test".into()]];
        let proposal = workflow.propose(
            &project,
            &specialists(),
            WorkflowEvent::Manual {
                request_id: "one".into(),
            },
        )?;
        assert_eq!(proposal.repository, project.repository);
        assert_eq!(proposal.plan.checks, workflow.checks);
        workflow.checks = vec![vec![]];
        assert!(workflow.plan(&project, &specialists()).is_err());
        Ok(())
    }
    #[test]
    fn serializable_configuration_and_proposal() -> Result<()> {
        let configuration = workflow(Trigger::Manual);
        let encoded = serde_json::to_string(&configuration)?;
        let decoded: WorkflowTemplate = serde_json::from_str(&encoded)?;
        assert_eq!(configuration, decoded);
        let event = WorkflowEvent::Manual {
            request_id: "one".into(),
        };
        let proposal = decoded.propose(&project(), &specialists(), event)?;
        let restored: Proposal = serde_json::from_str(&serde_json::to_string(&proposal)?)?;
        restored.plan.validate()?;
        assert_eq!(proposal.dedup_key, restored.dedup_key);
        Ok(())
    }
}
