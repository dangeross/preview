use std::path::Path;
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result};

use crate::config::Config;
use crate::github::PullRequest;

const MAX_DIFF_CHARS: usize = 100_000;

#[derive(Debug)]
pub struct ReviewResult {
    pub review_text: String,
    pub stats: ReviewStats,
}

#[derive(Debug)]
pub struct ReviewStats {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub num_turns: u32,
    pub cost_usd: f64,
    pub duration_secs: f64,
    pub model: String,
    pub session_id: String,
}

impl ReviewStats {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    pub fn summary_line(&self) -> String {
        let mut line = format!(
            "{} input | {} output | {} turns | ${:.2} | {:.0}s | {}",
            self.input_tokens,
            self.output_tokens,
            self.num_turns,
            self.cost_usd,
            self.duration_secs,
            self.model,
        );
        if !self.session_id.is_empty() {
            line.push_str(&format!(" | session: {}", self.session_id));
        }
        line
    }
}

/// Build ReviewStats from claude's JSON output.
/// Tokens are in usage.{input_tokens, cache_creation_input_tokens, cache_read_input_tokens, output_tokens}.
/// Cost is in total_cost_usd. Turns and session_id are top-level.
fn extract_stats(value: &serde_json::Value, model: &str, duration_secs: f64) -> ReviewStats {
    let usage = value.get("usage");

    // Total input = direct + cache_creation + cache_read
    let input_direct = usage
        .and_then(|u| u.get("input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_creation = usage
        .and_then(|u| u.get("cache_creation_input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_read = usage
        .and_then(|u| u.get("cache_read_input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let input_tokens = input_direct + cache_creation + cache_read;

    let output_tokens = usage
        .and_then(|u| u.get("output_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let num_turns = value
        .get("num_turns")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;

    let cost_usd = value
        .get("total_cost_usd")
        .or_else(|| value.get("cost_usd"))
        .and_then(|v| v.as_f64())
        .unwrap_or_else(|| estimate_cost(model, input_tokens, output_tokens));

    let session_id = value
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    ReviewStats {
        input_tokens,
        output_tokens,
        num_turns,
        cost_usd,
        duration_secs,
        model: model.to_string(),
        session_id,
    }
}

pub fn build_prompt(pr: &PullRequest, diff: &str, file_list: &[String], quick: bool) -> String {
    let truncated_diff = if diff.len() > MAX_DIFF_CHARS {
        format!(
            "{}\n\n... [DIFF TRUNCATED — {} chars total. Use Read, Grep, and `git diff` to examine the complete changes.]\n",
            &diff[..MAX_DIFF_CHARS],
            diff.len()
        )
    } else {
        diff.to_string()
    };

    let files_str = file_list.join("\n");

    let mode_instruction = if quick {
        "## Review Mode: QUICK
Do a single-pass direct review. Read the diff below, do 1-2 targeted greps for context \
on the most critical changes, and produce your review. Do NOT spawn subagents — keep it fast and focused."
    } else {
        "## Review Mode: FULL (Multi-Agent)
Use the Task tool to spawn 3-4 focused review subagents in parallel, each examining a different aspect:
1. **Logic & correctness** — bugs, edge cases, off-by-ones, error handling gaps
2. **Security** — injection, auth issues, data exposure, unsafe operations
3. **Architecture & patterns** — consistency with codebase conventions, test coverage
4. **Performance** (if relevant) — N+1 queries, unnecessary allocations, blocking calls

Each subagent should: read the diff, use Grep/Read to explore surrounding context, and return \
findings with a confidence score (0-100). Only include issues with confidence >= 80 in the final review."
    };

    format!(
        r#"You are reviewing Pull Request #{number}: "{title}"
URL: {url}

## PR Description
{body}

## PR Stats
- Base: {base} <- Head: {head}
- Files changed: {changed_files}
- Additions: +{additions}, Deletions: -{deletions}

## Changed Files
{files}

{mode_instruction}

## Diff
```diff
{diff}
```

Produce a structured review in Markdown following your system prompt instructions."#,
        number = pr.number,
        title = pr.title,
        url = pr.url,
        body = if pr.body.is_empty() {
            "No description provided."
        } else {
            &pr.body
        },
        base = pr.base_ref_name,
        head = pr.head_ref_name,
        changed_files = pr.changed_files,
        additions = pr.additions,
        deletions = pr.deletions,
        files = files_str,
        mode_instruction = mode_instruction,
        diff = truncated_diff,
    )
}

pub fn run_review(config: &Config, worktree_path: &Path, prompt: &str) -> Result<ReviewResult> {
    let claude_md_contents = std::fs::read_to_string(&config.claude_md_path)
        .unwrap_or_default();

    let mut allowed_tools = vec![
        "Read".to_string(),
        "Glob".to_string(),
        "Grep".to_string(),
        "Bash(git log*)".to_string(),
        "Bash(git diff*)".to_string(),
        "Bash(git show*)".to_string(),
    ];

    // Only allow Task (subagents) in full mode
    if !config.quick {
        allowed_tools.push("Task".to_string());
    }

    let mut args = vec![
        "-p".to_string(),
        "--model".to_string(),
        config.model.clone(),
        "--max-turns".to_string(),
        config.max_turns.to_string(),
        "--output-format".to_string(),
        "json".to_string(),
    ];

    // Add budget flag
    args.push("--max-budget-usd".to_string());
    args.push(format!("{:.2}", config.max_budget_per_review));

    // Add allowed tools
    for tool in &allowed_tools {
        args.push("--allowedTools".to_string());
        args.push(tool.clone());
    }

    // Add system prompt from CLAUDE.md
    if !claude_md_contents.is_empty() {
        args.push("--append-system-prompt".to_string());
        args.push(claude_md_contents);
    }

    // The prompt itself
    args.push(prompt.to_string());

    let start = Instant::now();

    let output = Command::new("claude")
        .args(&args)
        .current_dir(worktree_path)
        .output()
        .context("Failed to run `claude`. Is Claude Code CLI installed?")?;

    let duration = start.elapsed().as_secs_f64();

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("claude -p failed: {}", stderr.trim());
    }

    let stdout = String::from_utf8_lossy(&output.stdout);

    // Parse as generic JSON Value to handle varying field layouts
    match serde_json::from_str::<serde_json::Value>(&stdout) {
        Ok(value) => {
            let result_text = value
                .get("result")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let stats = extract_stats(&value, &config.model, duration);

            Ok(ReviewResult {
                review_text: result_text,
                stats,
            })
        }
        Err(_) => {
            // Fallback: treat entire stdout as the review text
            Ok(ReviewResult {
                review_text: stdout.into_owned(),
                stats: ReviewStats {
                    input_tokens: 0,
                    output_tokens: 0,
                    num_turns: 0,
                    cost_usd: 0.0,
                    duration_secs: duration,
                    model: config.model.clone(),
                    session_id: String::new(),
                },
            })
        }
    }
}

pub fn save_review(
    config: &Config,
    repo_full_name: &str,
    pr_number: u64,
    short_sha: &str,
    result: &ReviewResult,
) -> Result<std::path::PathBuf> {
    let review_dir = config.reviews_dir.join(repo_full_name);
    std::fs::create_dir_all(&review_dir)
        .context("Failed to create review output directory")?;

    let filename = format!("PR-{}-{}.md", pr_number, short_sha);
    let filepath = review_dir.join(&filename);

    let stats_footer = format!(
        "\n\n---\n*Review Stats: {}*\n",
        result.stats.summary_line()
    );

    let content = format!("{}{}", result.review_text, stats_footer);
    std::fs::write(&filepath, &content)
        .context("Failed to write review file")?;

    Ok(filepath)
}

pub fn is_already_reviewed(
    config: &Config,
    repo_full_name: &str,
    pr_number: u64,
    short_sha: &str,
) -> bool {
    let filename = format!("PR-{}-{}.md", pr_number, short_sha);
    config.reviews_dir.join(repo_full_name).join(filename).exists()
}

/// Rough cost estimate based on public Claude pricing (per million tokens).
fn estimate_cost(model: &str, input_tokens: u64, output_tokens: u64) -> f64 {
    let (input_per_m, output_per_m) = match model {
        "opus" => (15.0, 75.0),
        "sonnet" => (3.0, 15.0),
        "haiku" => (0.25, 1.25),
        _ => (3.0, 15.0), // default to sonnet pricing
    };
    (input_tokens as f64 / 1_000_000.0 * input_per_m)
        + (output_tokens as f64 / 1_000_000.0 * output_per_m)
}
