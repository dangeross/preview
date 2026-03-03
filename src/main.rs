mod config;
mod github;
mod repo;
mod reviewer;

use anyhow::{Context, Result};
use clap::Parser;

use crate::config::Config;
use crate::github::PullRequest;
use crate::reviewer::ReviewStats;

#[derive(Parser)]
#[command(name = "preview", about = "Automated PR reviewer using Claude Code")]
struct Cli {
    /// Run in polling loop mode
    #[arg(long)]
    loop_mode: bool,

    /// Override poll interval in seconds
    #[arg(long)]
    interval: Option<u64>,

    /// Review a single PR (e.g. owner/repo#123)
    #[arg(long)]
    pr: Option<String>,

    /// Discover PRs but don't review them
    #[arg(long)]
    dry_run: bool,

    /// Quick review — single-pass, half turns/budget, no subagents
    #[arg(long)]
    quick: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let base_dir = std::env::current_dir().context("Failed to get current directory")?;
    let mut config = Config::load(&base_dir)?;
    if cli.quick {
        config = config.with_quick();
    }

    if cli.loop_mode {
        eprintln!(
            "Starting in loop mode (interval: {}s, mode: {})",
            cli.interval.unwrap_or(config.poll_interval),
            if cli.quick { "quick" } else { "full" }
        );
        loop {
            if let Err(e) = run_once(&config, &cli) {
                eprintln!("Error during run: {e:#}");
            }
            let interval = cli.interval.unwrap_or(config.poll_interval);
            eprintln!("Sleeping {interval}s until next poll...");
            std::thread::sleep(std::time::Duration::from_secs(interval));
        }
    } else {
        run_once(&config, &cli)
    }
}

fn run_once(config: &Config, cli: &Cli) -> Result<()> {
    // Handle single PR mode
    if let Some(ref pr_ref) = cli.pr {
        return review_single_pr(config, pr_ref);
    }

    // Discover PRs
    eprintln!("Discovering PRs requesting review from {}...", config.github_user);
    let prs = github::discover_prs(config)?;
    eprintln!("Found {} PRs (after filtering)", prs.len());

    if prs.is_empty() {
        eprintln!("No PRs to review.");
        return Ok(());
    }

    // Dry run — just print what we found
    if cli.dry_run {
        for pr in &prs {
            eprintln!(
                "  {} #{}: {} (+{}/-{}, {} files)",
                pr.repo_full_name(),
                pr.number,
                pr.title,
                pr.additions,
                pr.deletions,
                pr.changed_files,
            );
        }
        return Ok(());
    }

    let mut reviewed = 0u32;
    let mut skipped = 0u32;
    let mut total_stats = AggregateStats::default();

    for pr in &prs {
        let short_sha = pr.short_sha();

        if reviewer::is_already_reviewed(config, pr.repo_full_name(), pr.number, short_sha) {
            eprintln!(
                "  Skipping {} #{} (already reviewed at {})",
                pr.repo_full_name(),
                pr.number,
                short_sha
            );
            skipped += 1;
            continue;
        }

        eprintln!(
            "  Reviewing {} #{}: {}...",
            pr.repo_full_name(),
            pr.number,
            pr.title
        );

        match review_pr(config, pr) {
            Ok(stats) => {
                eprintln!("    -> {}", stats.summary_line());
                total_stats.add(&stats);
                reviewed += 1;
            }
            Err(e) => {
                eprintln!("    ERROR: {e:#}");
            }
        }
    }

    // Run summary + bell
    eprint!("\x07");
    eprintln!("\n=== Run Summary ===");
    eprintln!(
        "PRs discovered: {}  |  Skipped: {}  |  Reviewed: {}",
        prs.len(),
        skipped,
        reviewed
    );
    if reviewed > 0 {
        eprintln!(
            "Total tokens: {}  |  Total cost: ${:.2}  |  Total time: {:.0}s",
            total_stats.total_tokens,
            total_stats.total_cost,
            total_stats.total_duration,
        );
    }

    Ok(())
}

fn review_pr(config: &Config, pr: &PullRequest) -> Result<ReviewStats> {
    let repo_name = pr.repo_full_name();
    let mode = if config.quick { "quick" } else { "full" };

    eprintln!("    [{mode}] Cloning/fetching {repo_name}...");
    let bare_path = repo::ensure_clone(config, repo_name)?;

    eprintln!("    [{mode}] Creating worktree at {}...", pr.short_sha());
    let worktree = repo::TempWorktree::create(&bare_path, &pr.head_ref_oid)?;

    eprintln!("    [{mode}] Fetching diff and file list...");
    let diff = github::get_pr_diff(repo_name, pr.number)?;
    let file_list = github::get_pr_files(repo_name, pr.number)?;
    eprintln!(
        "    [{mode}] Diff: {} chars, {} files changed",
        diff.len(),
        file_list.len()
    );

    let prompt = reviewer::build_prompt(pr, &diff, &file_list, config.quick);

    eprintln!(
        "    [{mode}] Invoking claude -p (model={}, max_turns={}, budget=${:.2})...",
        config.model, config.max_turns, config.max_budget_per_review
    );
    let result = reviewer::run_review(config, &worktree.path, &prompt)?;

    let filepath = reviewer::save_review(config, repo_name, pr.number, pr.short_sha(), &result)?;
    eprintln!("    [{mode}] Saved: {}", filepath.display());

    // Worktree cleanup happens automatically via Drop
    Ok(result.stats)
}

fn review_single_pr(config: &Config, pr_ref: &str) -> Result<()> {
    let (repo, number) = parse_pr_ref(pr_ref)?;

    eprintln!("Fetching PR {repo}#{number}...");
    let pr = github::fetch_pr_details(&repo, number)?;
    let short_sha = pr.short_sha();

    if pr.is_draft {
        eprintln!("Note: PR is a draft.");
    }

    if reviewer::is_already_reviewed(config, &repo, pr.number, short_sha) {
        eprintln!("Already reviewed at {short_sha}. Use a different SHA or delete the review file to re-run.");
        return Ok(());
    }

    match review_pr(config, &pr) {
        Ok(stats) => {
            eprint!("\x07");
            eprintln!("\n=== Review Complete ===");
            eprintln!("{}", stats.summary_line());
        }
        Err(e) => {
            eprintln!("Review failed: {e:#}");
        }
    }

    Ok(())
}

fn parse_pr_ref(pr_ref: &str) -> Result<(String, u64)> {
    // Support GitHub URLs: https://github.com/owner/repo/pull/123
    if pr_ref.contains("github.com/") {
        let path = pr_ref
            .trim_end_matches('/')
            .rsplit("github.com/")
            .next()
            .unwrap_or("");
        let segments: Vec<&str> = path.split('/').collect();
        if segments.len() >= 4 && segments[2] == "pull" {
            let repo = format!("{}/{}", segments[0], segments[1]);
            let number: u64 = segments[3]
                .parse()
                .context("Invalid PR number in URL")?;
            return Ok((repo, number));
        }
        anyhow::bail!(
            "Invalid GitHub PR URL: '{}'. Expected: https://github.com/owner/repo/pull/123",
            pr_ref
        );
    }

    // Support shorthand: owner/repo#123
    let parts: Vec<&str> = pr_ref.splitn(2, '#').collect();
    if parts.len() != 2 {
        anyhow::bail!(
            "Invalid PR reference: '{}'. Expected: owner/repo#123 or GitHub PR URL",
            pr_ref
        );
    }
    let repo = parts[0].to_string();
    let number: u64 = parts[1]
        .parse()
        .context("Invalid PR number in reference")?;
    Ok((repo, number))
}

#[derive(Default)]
struct AggregateStats {
    total_tokens: u64,
    total_cost: f64,
    total_duration: f64,
}

impl AggregateStats {
    fn add(&mut self, stats: &ReviewStats) {
        self.total_tokens += stats.total_tokens();
        self.total_cost += stats.cost_usd;
        self.total_duration += stats.duration_secs;
    }
}
