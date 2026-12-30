mod ask;
mod bundled_cli;
mod agent;
mod claude;
mod editor;
mod mcp_setup;

use serde::Serialize;
use worktree_core::actions::{self, ActionResult, ResetPlan, ResetReport, ResetTarget};
use worktree_core::compare::{self, Comparison, Diff, FileList, Similar, Source};
use worktree_core::evidence::{self, BranchEvidence, WorktreeEvidence};
use worktree_core::git::{self, RepoRef, Snapshot};
use worktree_core::proc::{self, Proc};

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn repo_snapshot(path: String) -> Result<Snapshot, String> {
    blocking(move || git::snapshot(&path)).await?
}

#[tauri::command]
async fn discover_repos(root: String) -> Result<Vec<RepoRef>, String> {
    blocking(move || git::discover(&root)).await?
}

#[tauri::command]
async fn active_processes(paths: Vec<String>) -> Result<Vec<Proc>, String> {
    blocking(move || proc::active(&paths)).await?
}

#[tauri::command]
async fn compare_files(repo: String, subject: String, path: String, source: Source) -> Result<Comparison, String> {
    blocking(move || compare::file_versions(&repo, &subject, &path, source)).await?
}

#[tauri::command]
async fn compare_list_files(repo: String, worktree: String, source: Source, query: Option<String>) -> Result<FileList, String> {
    blocking(move || compare::list_files(&repo, &worktree, source, query.as_deref())).await?
}

/// Suggestions only: files whose content resembles `path`, for a worktree where `path` is missing.
#[tauri::command]
async fn compare_similar(repo: String, subject: String, path: String, in_worktree: String, source: Source) -> Result<Similar, String> {
    blocking(move || compare::similar_files(&repo, &subject, &path, &in_worktree, source)).await?
}

/// One-off comparison of two files the user chose to pair; nothing is remembered.
#[tauri::command]
async fn compare_pair(repo: String, subject: String, subject_path: String, other: String, other_path: String, source: Source) -> Result<Comparison, String> {
    blocking(move || compare::compare_pair(&repo, &subject, &subject_path, &other, &other_path, source)).await?
}

#[tauri::command]
async fn compare_diff(a: String, b: String, a_label: String, b_label: String, ignore_whitespace: bool) -> Result<Diff, String> {
    blocking(move || compare::unified_diff_opts(&a, &b, &a_label, &b_label, ignore_whitespace)).await
}

#[derive(Serialize)]
struct EditorStatus {
    open: bool,
    diff: bool,
}

/// Whether the configured (or default) editor commands can be found. Templates are the user's own setting.
#[tauri::command]
async fn editor_status(open_template: Option<String>, diff_template: Option<String>) -> Result<EditorStatus, String> {
    blocking(move || EditorStatus {
        open: editor::available(open_template.as_deref().unwrap_or(editor::DEFAULT_OPEN)),
        diff: editor::available(diff_template.as_deref().unwrap_or(editor::DEFAULT_DIFF)),
    })
    .await
}

/// Open one working-tree file in the editor. The file is resolved and checked by core first.
#[tauri::command]
async fn open_in_editor(repo: String, worktree: String, path: String, template: Option<String>) -> Result<(), String> {
    blocking(move || {
        let file = compare::working_file(&repo, &worktree, &path)?;
        let argv = editor::build(template.as_deref().unwrap_or(editor::DEFAULT_OPEN), &[("path", &file)])?;
        editor::launch(&argv)
    })
    .await?
}

/// Open the same path from two worktrees in the editor's diff view.
#[tauri::command]
async fn open_diff_in_editor(repo: String, worktree_a: String, worktree_b: String, path: String, template: Option<String>) -> Result<(), String> {
    blocking(move || {
        let a = compare::working_file(&repo, &worktree_a, &path)?;
        let b = compare::working_file(&repo, &worktree_b, &path)?;
        let argv = editor::build(template.as_deref().unwrap_or(editor::DEFAULT_DIFF), &[("a", &a), ("b", &b)])?;
        editor::launch(&argv)
    })
    .await?
}

#[tauri::command]
async fn remove_worktree(repo: String, path: String, ack_no_process_check: bool) -> Result<ActionResult, String> {
    blocking(move || actions::remove_worktree(&repo, &path, ack_no_process_check)).await
}

#[tauri::command]
async fn delete_branch(repo: String, name: String) -> Result<ActionResult, String> {
    blocking(move || actions::delete_branch(&repo, &name)).await
}

#[tauri::command]
async fn delete_gone_branch(repo: String, name: String, acknowledged: bool) -> Result<ActionResult, String> {
    blocking(move || actions::delete_gone_branch(&repo, &name, acknowledged)).await
}

/// Asks GitHub (through `gh`) whether the repository is archived. Only runs when the user asks.
#[tauri::command]
async fn check_archived(repo: String) -> Result<worktree_core::archive::RepoInfo, String> {
    blocking(move || worktree_core::archive::lookup(&repo)).await?
}

/// Backs every local branch up with `git bundle`, then cleans up an archived repository. See `actions::archived_backup_cleanup`.
#[tauri::command]
async fn archived_cleanup(repo: String, backup_dir: String, acknowledged: bool, ack_no_process_check: bool) -> Result<ActionResult, String> {
    blocking(move || actions::archived_backup_cleanup(&repo, &backup_dir, acknowledged, ack_no_process_check)).await
}

/// Opens the chosen agent in a terminal in the repository, started on the cleanup prompt. Only runs when the user clicks the button.
#[tauri::command]
async fn fix_with_claude(repo: String, items: Option<Vec<claude::ScanItem>>, scanned_at: Option<u64>, agent: Option<agent::Choice>) -> Result<claude::Launch, String> {
    blocking(move || claude::fix_with_claude(&repo, &items.unwrap_or_default(), scanned_at, &agent.unwrap_or_default())).await?
}

/// The chat box: a question about the screen shown, answered by the chosen agent with its tools off. Changes nothing. See `ask`.
#[tauri::command]
async fn ask_claude(question: String, screen: serde_json::Value, history: Vec<ask::Turn>, repos: Vec<String>, agent: Option<agent::Choice>) -> Result<ask::Answer, String> {
    blocking(move || ask::ask(&question, &screen, &history, &repos, &agent.unwrap_or_default())).await?
}

/// Read-only: what the default branch already holds of a worktree's work.
#[tauri::command]
async fn worktree_evidence(repo: String, path: String) -> Result<WorktreeEvidence, String> {
    blocking(move || evidence::worktree_evidence(&repo, &path)).await?
}

#[tauri::command]
async fn branch_evidence(repo: String, branch: String) -> Result<BranchEvidence, String> {
    blocking(move || evidence::branch_evidence(&repo, &branch)).await?
}

fn paths(v: Vec<String>) -> Vec<std::path::PathBuf> {
    v.into_iter().map(std::path::PathBuf::from).collect()
}

/// Which agents are installed. Nothing is started.
#[tauri::command]
async fn agents_found() -> Result<Vec<agent::Found>, String> {
    blocking(agent::found).await
}

/// Whether the worktree-explorer MCP server is registered with the agent. For Claude Code its config file is read; Codex and Grok are asked (`mcp list`).
#[tauri::command]
async fn mcp_status(root: String, repos: Vec<String>, agent: Option<agent::Kind>) -> Result<mcp_setup::Status, String> {
    blocking(move || mcp_setup::status(agent.unwrap_or_default(), &root, &paths(repos))).await
}

/// The command-line tool that ships inside the app: whether it is there, runs, and matches the app's version. Starts only that file, with `--version`.
#[tauri::command]
async fn mcp_cli_check() -> Result<bundled_cli::Check, String> {
    blocking(bundled_cli::check).await
}

/// The exact `mcp add` command Register would run, so the user sees it first. Runs nothing. An empty `cli` means the bundled tool.
#[tauri::command]
async fn mcp_preview(cli: String, root: String, allow_writes: bool, repos: Vec<String>, agent: Option<agent::Kind>) -> Result<String, String> {
    blocking(move || mcp_setup::preview(agent.unwrap_or_default(), &cli, &root, allow_writes, &paths(repos))).await?
}

/// Registers the MCP server with the chosen agent (`mcp add`, the user's own config). Only runs when the user clicks Register.
#[tauri::command]
async fn mcp_register(cli: String, root: String, allow_writes: bool, replace: bool, repos: Vec<String>, agent: Option<agent::Kind>) -> Result<String, String> {
    blocking(move || mcp_setup::register(agent.unwrap_or_default(), &cli, &root, allow_writes, replace, &paths(repos))).await?
}

/// Asks the remote what it holds and reports what a reset would remove. Removes nothing. Only runs when the user clicks Verify.
#[tauri::command]
async fn reset_plan(repo: String, ack_no_process_check: bool) -> Result<ResetPlan, String> {
    blocking(move || actions::reset_plan(&repo, ack_no_process_check)).await?
}

/// Removes what the user was shown, after proving each item again. See `actions::reset_to_main`.
#[tauri::command]
async fn reset_to_main(repo: String, worktrees: Vec<ResetTarget>, branches: Vec<ResetTarget>, backup_dir: String, ack_no_process_check: bool) -> Result<ResetReport, String> {
    blocking(move || actions::reset_to_main(&repo, &worktrees, &branches, &backup_dir, ack_no_process_check)).await?
}

#[tauri::command]
async fn prune_worktrees(repo: String) -> Result<ActionResult, String> {
    blocking(move || actions::prune_worktrees(&repo)).await
}

#[tauri::command]
async fn fetch_repo(repo: String) -> Result<ActionResult, String> {
    blocking(move || actions::fetch(&repo)).await
}

#[tauri::command]
async fn pull_worktree(repo: String, path: String, ack_no_process_check: bool) -> Result<ActionResult, String> {
    blocking(move || actions::pull_worktree(&repo, &path, ack_no_process_check)).await
}

#[tauri::command]
async fn process_check_available() -> Result<bool, String> {
    blocking(proc::available).await
}

#[tauri::command]
fn home_dir() -> String {
    std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default().replace('\\', "/")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            repo_snapshot,
            discover_repos,
            active_processes,
            compare_files,
            compare_list_files,
            compare_similar,
            compare_pair,
            compare_diff,
            editor_status,
            open_in_editor,
            open_diff_in_editor,
            remove_worktree,
            delete_branch,
            delete_gone_branch,
            check_archived,
            archived_cleanup,
            fix_with_claude,
            ask_claude,
            agents_found,
            worktree_evidence,
            branch_evidence,
            mcp_status,
            mcp_cli_check,
            mcp_preview,
            mcp_register,
            prune_worktrees,
            fetch_repo,
            pull_worktree,
            reset_plan,
            reset_to_main,
            process_check_available,
            home_dir
        ])
        .run(tauri::generate_context!())
        .expect("error while running Worktree Explorer");
}
