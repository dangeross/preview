use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::config::Config;

pub fn ensure_clone(config: &Config, repo_full_name: &str) -> Result<PathBuf> {
    let bare_path = config.repos_dir.join(format!("{}.git", repo_full_name));

    if bare_path.exists() {
        // Fetch latest refs
        let output = Command::new("git")
            .args(["-C", &bare_path.to_string_lossy(), "fetch", "--all", "--quiet"])
            .output()
            .context("Failed to run `git fetch`")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("git fetch failed for {repo_full_name}: {}", stderr.trim());
        }
    } else {
        // Create parent dirs
        if let Some(parent) = bare_path.parent() {
            std::fs::create_dir_all(parent)
                .context("Failed to create repos directory")?;
        }

        let output = Command::new("gh")
            .args([
                "repo",
                "clone",
                repo_full_name,
                &bare_path.to_string_lossy(),
                "--",
                "--bare",
            ])
            .output()
            .context("Failed to run `gh repo clone`")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("gh repo clone failed for {repo_full_name}: {}", stderr.trim());
        }
    }

    Ok(bare_path)
}

pub struct TempWorktree {
    pub path: PathBuf,
    bare_repo: PathBuf,
}

impl TempWorktree {
    pub fn create(bare_repo: &Path, sha: &str) -> Result<Self> {
        let worktree_path = std::env::temp_dir().join(format!("pr-review-{}", sha));

        // Remove stale worktree if it exists from a previous crashed run
        if worktree_path.exists() {
            let _ = Command::new("git")
                .args([
                    "-C",
                    &bare_repo.to_string_lossy(),
                    "worktree",
                    "remove",
                    &worktree_path.to_string_lossy(),
                    "--force",
                ])
                .output();
        }

        let output = Command::new("git")
            .args([
                "-C",
                &bare_repo.to_string_lossy(),
                "worktree",
                "add",
                &worktree_path.to_string_lossy(),
                sha,
                "--detach",
            ])
            .output()
            .context("Failed to run `git worktree add`")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("git worktree add failed: {}", stderr.trim());
        }

        Ok(TempWorktree {
            path: worktree_path,
            bare_repo: bare_repo.to_path_buf(),
        })
    }
}

impl Drop for TempWorktree {
    fn drop(&mut self) {
        let _ = Command::new("git")
            .args([
                "-C",
                &self.bare_repo.to_string_lossy(),
                "worktree",
                "remove",
                &self.path.to_string_lossy(),
                "--force",
            ])
            .output();
    }
}
