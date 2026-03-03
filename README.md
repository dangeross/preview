# preview

Automated PR reviewer powered by Claude Code. Discovers GitHub PRs requesting your review, clones the repos, and uses `claude -p` to produce thorough code reviews with multi-agent analysis.

## Prerequisites

- [GitHub CLI](https://cli.github.com/) (`gh`) — installed and authenticated
- [Claude Code](https://claude.ai/code) (`claude`) — installed and authenticated
- Rust toolchain — for building

## Quick Start

```bash
cp .env.example .env
# Edit .env with your preferences (GitHub user is auto-detected)

cargo run
# Or for a single PR:
cargo run -- --pr owner/repo#123
```

## Configuration

All settings are in `.env` (sourced at startup):

| Variable | Default | Description |
|---|---|---|
| `GITHUB_USER` | _(auto-detected)_ | Your GitHub username (resolved from `gh` if omitted) |
| `EXCLUDE_REPOS` | _(empty)_ | Space-separated repos to skip (e.g. `"owner/repo1 owner/repo2"`) |
| `MAX_PR_AGE_DAYS` | `30` | Ignore PRs created more than N days ago |
| `MAX_BUDGET_PER_REVIEW` | `2.00` | Max USD spend per review (subagents count against this) |
| `MAX_TURNS` | `12` | Max agentic turns per review (parent agent only) |
| `MODEL` | `sonnet` | Claude model — `sonnet` (fast/cheap) or `opus` (thorough) |
| `POLL_INTERVAL` | `300` | Seconds between polls in `--loop` mode |

## CLI Flags

| Flag | Description |
|---|---|
| `--dry-run` | Discover PRs but don't review them |
| `--quick` | Single-pass review — half turns/budget, no subagents |
| `--pr owner/repo#123` | Review a single specific PR |
| `--loop` | Run continuously, polling for new PRs |
| `--interval N` | Override poll interval (seconds) |

## How It Works

1. Uses `gh search prs` to find all open, non-draft PRs requesting your review
2. Filters out blacklisted repos (`EXCLUDE_REPOS`) and stale PRs (`MAX_PR_AGE_DAYS`)
3. For each new PR:
   - Clones the repo as a bare clone (or fetches if already cloned) into `repos/`
   - Creates an isolated git worktree at the PR's HEAD commit
   - Fetches the diff and file list via `gh pr diff`
   - Invokes `claude -p` in the worktree with read-only tools (Read, Glob, Grep, git)
   - In full mode, Claude spawns subagents for parallel review (logic, security, architecture, performance)
   - Saves the review markdown to `reviews/owner/repo/PR-{number}-{sha}.md`
   - Cleans up the worktree automatically
4. Skips PRs that have already been reviewed at the current HEAD SHA
5. New commits on a PR trigger a fresh review (different SHA = new review file)

## Review Output

Reviews are saved to `reviews/owner/repo/PR-{number}-{sha}.md` with a stats footer:

```
---
*Review Stats: 15,234 input | 3,456 output | 8 turns | $0.42 | 45s | sonnet*
```

After each batch, a run summary is printed:

```
=== Run Summary ===
PRs discovered: 5  |  Skipped: 3  |  Reviewed: 2
Total tokens: 38,690  |  Total cost: $0.84  |  Total time: 2m 15s
```

## Customizing Reviews

Edit `CLAUDE.md` to change the review style, focus areas, or output format. This file is loaded as Claude's system prompt for every review.

## Running on a Schedule

```bash
# Polling loop (stays running):
cargo run -- --loop --interval 900

# Or via cron (every 15 minutes):
*/15 * * * * cd /path/to/preview && cargo run >> preview.log 2>&1
```
