// Dev helper: `cargo run --example procs -- <path>...` lists processes whose cwd is inside the paths.
fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    for p in worktree_core::proc::active(&paths).unwrap_or_default() {
        println!("{:>7}  {:<7} {:<14} {:<16} {}", p.pid, p.kind, p.label, p.command, p.cwd);
    }
}
