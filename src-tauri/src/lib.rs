use worktree_core::actions::{self, ActionResult};
use worktree_core::compare::{self, Comparison, Diff, FileList, Source};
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

#[tauri::command]
async fn compare_diff(a: String, b: String, a_label: String, b_label: String, ignore_whitespace: bool) -> Result<Diff, String> {
    blocking(move || compare::unified_diff_opts(&a, &b, &a_label, &b_label, ignore_whitespace)).await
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

#[tauri::command]
async fn prune_worktrees(repo: String) -> Result<ActionResult, String> {
    blocking(move || actions::prune_worktrees(&repo)).await
}

#[tauri::command]
async fn fetch_repo(repo: String) -> Result<ActionResult, String> {
    blocking(move || actions::fetch(&repo)).await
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
            compare_diff,
            remove_worktree,
            delete_branch,
            delete_gone_branch,
            prune_worktrees,
            fetch_repo,
            process_check_available,
            home_dir
        ])
        .run(tauri::generate_context!())
        .expect("error while running Worktree Explorer");
}
