use std::path::PathBuf;

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Config {
    pub github_user: String,
    pub exclude_repos: Vec<String>,
    pub max_pr_age_days: u64,
    pub max_budget_per_review: f64,
    pub max_turns: u32,
    pub model: String,
    pub poll_interval: u64,
    pub reviews_dir: PathBuf,
    pub repos_dir: PathBuf,
    pub claude_md_path: PathBuf,
    pub quick: bool,
}

impl Config {
    pub fn load(base_dir: &PathBuf) -> Result<Self> {
        // Load .env from project directory (ignore if missing)
        let env_path = base_dir.join(".env");
        if env_path.exists() {
            dotenvy::from_path(&env_path).ok();
        }

        let github_user = match std::env::var("GITHUB_USER") {
            Ok(user) if !user.is_empty() => user,
            _ => resolve_github_user()?,
        };

        let exclude_repos: Vec<String> = std::env::var("EXCLUDE_REPOS")
            .unwrap_or_default()
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();

        let max_pr_age_days = std::env::var("MAX_PR_AGE_DAYS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30);

        let max_budget_per_review: f64 = std::env::var("MAX_BUDGET_PER_REVIEW")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2.00);

        let max_turns: u32 = std::env::var("MAX_TURNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(12);

        let model = std::env::var("MODEL").unwrap_or_else(|_| "sonnet".into());

        let poll_interval = std::env::var("POLL_INTERVAL")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300);

        let reviews_dir = std::env::var("REVIEWS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| base_dir.join("reviews"));

        let repos_dir = std::env::var("REPOS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| base_dir.join("repos"));

        let claude_md_path = base_dir.join("CLAUDE.md");

        Ok(Config {
            github_user,
            exclude_repos,
            max_pr_age_days,
            max_budget_per_review,
            max_turns,
            model,
            poll_interval,
            reviews_dir,
            repos_dir,
            claude_md_path,
            quick: false,
        })
    }

    /// Apply quick mode: halve turns and budget.
    pub fn with_quick(mut self) -> Self {
        self.quick = true;
        self.max_turns /= 2;
        self.max_budget_per_review /= 2.0;
        self
    }

    pub fn is_repo_excluded(&self, repo_full_name: &str) -> bool {
        self.exclude_repos
            .iter()
            .any(|excluded| repo_full_name == excluded)
    }
}

/// Resolve the authenticated GitHub username via `gh api user`.
fn resolve_github_user() -> Result<String> {
    let output = std::process::Command::new("gh")
        .args(["api", "user", "--jq", ".login"])
        .output()
        .context("Failed to run `gh api user`. Is the `gh` CLI installed and authenticated?")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "Failed to detect GitHub user. Set GITHUB_USER in .env or authenticate `gh`: {}",
            stderr.trim()
        );
    }

    let user = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if user.is_empty() {
        anyhow::bail!("Failed to detect GitHub user (empty response). Set GITHUB_USER in .env.");
    }

    Ok(user)
}
