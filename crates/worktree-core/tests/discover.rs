use std::fs;
use std::path::{Path, PathBuf};
use worktree_core::git::{discover, discover_with, DiscoverOptions};

struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Temp {
        let p = std::env::temp_dir().join(format!("wt-discover-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mk(root: &Path, dirs: &[&str]) {
    for d in dirs {
        fs::create_dir_all(root.join(d)).unwrap();
    }
}

#[cfg(unix)]
fn names(root: &Path, opts: &DiscoverOptions) -> Vec<String> {
    discover_with(root.to_str().unwrap(), opts).unwrap().into_iter().map(|p| p.repo.name).collect()
}

#[test]
fn default_ignores_markers_and_keeps_its_skip_list() {
    let t = Temp::new("default");
    mk(t.path(), &["a/.git", "b/.github", "dist/c/.git", "node_modules/d/.git"]);
    let found: Vec<String> = discover(t.path().to_str().unwrap()).unwrap().into_iter().map(|r| r.name).collect();
    assert_eq!(found, ["a", "c"]);
}

#[test]
fn extra_markers_and_skips_apply() {
    let t = Temp::new("extra");
    mk(t.path(), &["a/.git", "a/.github", "b/.github", "b/inner/.git", "dist/c/.git", "node_modules/d/.git"]);
    let opts = DiscoverOptions { markers: &[".github"], skip: &["dist"] };
    let found = discover_with(t.path().to_str().unwrap(), &opts).unwrap();
    let got: Vec<(&str, bool, usize)> = found.iter().map(|p| (p.repo.name.as_str(), p.git, p.markers.len())).collect();
    assert_eq!(got, [("a", true, 1), ("b", false, 1)]);
}

#[cfg(unix)]
#[test]
fn symlinked_git_and_markers_are_not_followed() {
    use std::os::unix::fs::symlink;
    let t = Temp::new("link");
    let other = Temp::new("other");
    mk(other.path(), &[".git", ".github"]);
    mk(t.path(), &["a", "b", "c/.github", "d/.github"]);
    symlink(other.path().join(".git"), t.path().join("a/.git")).unwrap();
    symlink(other.path().join(".github"), t.path().join("b/.github")).unwrap();
    symlink(other.path().join(".git"), t.path().join("c/.git")).unwrap();
    let opts = DiscoverOptions { markers: &[".github"], skip: &[] };
    assert_eq!(names(t.path(), &opts), ["d"]);
}
