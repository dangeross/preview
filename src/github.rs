use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::config::Config;

/// Lightweight search result from `gh search prs`
#[derive(Debug, Deserialize)]
struct SearchResult {
    number: u64,
    repository: SearchRepository,
    #[serde(rename = "createdAt")]
    created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct SearchRepository {
    #[serde(rename = "nameWithOwner")]
    name_with_owner: String,
}

/// Full PR details from `gh pr view`
#[derive(Debug, Clone, Deserialize)]
pub struct Repository {
    #[serde(rename = "nameWithOwner")]
    pub name_with_owner: String,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(rename = "headRefName")]
    pub head_ref_name: String,
    #[serde(rename = "baseRefName")]
    pub base_ref_name: String,
    pub url: String,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    #[serde(rename = "changedFiles", default)]
    pub changed_files: u64,
    #[serde(rename = "headRefOid")]
    pub head_ref_oid: String,
    #[serde(rename = "isDraft", default)]
    pub is_draft: bool,
    #[serde(rename = "createdAt")]
    pub created_at: DateTime<Utc>,
    pub repository: Repository,
}

impl PullRequest {
    pub fn repo_full_name(&self) -> &str {
        &self.repository.name_with_owner
    }

    pub fn short_sha(&self) -> &str {
        &self.head_ref_oid[..8.min(self.head_ref_oid.len())]
    }
}

/// Discover PRs via `gh search prs` (lightweight), then fetch full details via `gh pr view`.
pub fn discover_prs(config: &Config) -> Result<Vec<PullRequest>> {
    // Step 1: Search for PRs (limited fields available)
    let output = std::process::Command::new("gh")
        .args([
            "search",
            "prs",
            &format!("--review-requested={}", config.github_user),
            "--state=open",
            "--draft=false",
            "--json",
            "number,repository,createdAt",
            "--limit",
            "100",
        ])
        .output()
        .context("Failed to run `gh search prs`. Is the `gh` CLI installed and authenticated?")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("`gh search prs` failed: {}", stderr.trim());
    }

    let search_results: Vec<SearchResult> = serde_json::from_slice(&output.stdout)
        .context("Failed to parse `gh search prs` JSON output")?;

    let cutoff = Utc::now() - chrono::Duration::days(config.max_pr_age_days as i64);

    // Step 2: Filter and fetch full details for each PR
    let mut prs = Vec::new();
    for sr in search_results {
        let repo = &sr.repository.name_with_owner;

        if config.is_repo_excluded(repo) {
            eprintln!("  Excluded: {repo}#{}", sr.number);
            continue;
        }
        if sr.created_at < cutoff {
            eprintln!("  Too old: {repo}#{} (created {})", sr.number, sr.created_at.format("%Y-%m-%d"));
            continue;
        }

        match fetch_pr_details(repo, sr.number) {
            Ok(pr) => prs.push(pr),
            Err(e) => eprintln!("  Warning: failed to fetch details for {repo}#{}: {e}", sr.number),
        }
    }

    Ok(prs)
}

/// Fetch full PR details via `gh pr view`
pub fn fetch_pr_details(repo: &str, number: u64) -> Result<PullRequest> {
    let output = std::process::Command::new("gh")
        .args([
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            repo,
            "--json",
            "number,title,body,headRefName,baseRefName,url,additions,deletions,changedFiles,headRefOid,isDraft,createdAt",
        ])
        .output()
        .context("Failed to run `gh pr view`")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("`gh pr view` failed for {repo}#{number}: {}", stderr.trim());
    }

    // gh pr view returns a single object without repository field — inject it
    let mut value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    value["repository"] = serde_json::json!({ "nameWithOwner": repo });

    let pr: PullRequest = serde_json::from_value(value)?;
    Ok(pr)
}

pub fn get_pr_diff(repo: &str, number: u64) -> Result<String> {
    let output = std::process::Command::new("gh")
        .args([
            "pr",
            "diff",
            &number.to_string(),
            "--repo",
            repo,
            "--color",
            "never",
        ])
        .output()
        .context("Failed to run `gh pr diff`")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("`gh pr diff` failed for {repo}#{number}: {}", stderr.trim());
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn get_pr_files(repo: &str, number: u64) -> Result<Vec<String>> {
    let output = std::process::Command::new("gh")
        .args([
            "pr",
            "diff",
            &number.to_string(),
            "--repo",
            repo,
            "--name-only",
        ])
        .output()
        .context("Failed to run `gh pr diff --name-only`")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "`gh pr diff --name-only` failed for {repo}#{number}: {}",
            stderr.trim()
        );
    }

    let files: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();

    Ok(files)
}
