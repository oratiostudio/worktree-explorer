// Dev helper: `cargo run --example dump -- <root> <outdir>` writes repos.json and <repo>.json
use worktree_core::git;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (root, out) = (&a[1], &a[2]);
    std::fs::create_dir_all(out).unwrap();
    let repos = git::discover(root).unwrap();
    std::fs::write(format!("{out}/repos.json"), serde_json::to_string_pretty(&repos).unwrap()).unwrap();
    let mut all_paths: Vec<String> = Vec::new();
    for r in &repos {
        let t = std::time::Instant::now();
        match git::snapshot(&r.path) {
            Ok(s) => {
                all_paths.extend(s.worktrees.iter().map(|w| w.path.clone()));
                std::fs::write(format!("{out}/{}.json", r.name), serde_json::to_string_pretty(&s).unwrap()).unwrap();
                println!(
                    "{:<28} score {:>3}  wt {:>2}  br {:>3}  remote {:>3}  {:?}",
                    r.name, s.health.score, s.worktrees.len(), s.branches.len(), s.remote_branches.len(), t.elapsed()
                );
            }
            Err(e) => println!("{:<28} ERROR {e}", r.name),
        }
    }
    let procs = worktree_core::proc::active(&all_paths).unwrap_or_default();
    std::fs::write(format!("{out}/procs.json"), serde_json::to_string_pretty(&procs).unwrap()).unwrap();
    println!("{} live processes in worktrees", procs.len());
}
