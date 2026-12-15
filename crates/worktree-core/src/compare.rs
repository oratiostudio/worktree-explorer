//! Read-only cross-worktree file comparison. See `docs/specs/cross-worktree-file-compare.md`.
//!
//! Nothing here writes to a repository or calls into `actions.rs`. Content is only read from
//! worktree roots git itself reports for the repo, behind the limits below, and only text is
//! ever returned to a front end.

use crate::git::{self, command, exec_raw, norm_path, run};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Component, Path};
use std::time::Duration;

/// Largest file whose text is returned, per side.
pub const MAX_PREVIEW_BYTES: u64 = 512 * 1024;
/// Total text returned by one `file_versions` call, across all worktrees.
pub const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
/// Worktrees examined by one call; the rest are counted in `skipped_worktrees`.
pub const MAX_WORKTREES: usize = 32;
/// Largest file we will hash to decide identical vs different.
const MAX_HASH_BYTES: u64 = 64 * 1024 * 1024;
/// Bytes inspected for a NUL when deciding whether a file is binary.
const SNIFF_BYTES: usize = 8 * 1024;
/// Cap on the file picker's result list.
pub const MAX_LIST_FILES: usize = 500;

const GIT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    /// Files as they are on disk, uncommitted edits included.
    WorkingTree,
    /// Files as committed at each worktree's `HEAD`.
    Committed,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum FileState {
    /// The worktree the comparison started from.
    Subject,
    /// Same bytes as the subject.
    Identical,
    /// Present, different bytes.
    Differs,
    /// No file at that path.
    Missing,
    /// Could not be read or compared; see `reason`.
    Unreadable,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Tracking {
    Tracked,
    /// On disk, not tracked (working tree only).
    Untracked,
    /// On disk, ignored by git (working tree only).
    Ignored,
    /// Not present.
    None,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Blocked {
    /// NUL byte or not valid UTF-8: content is never returned.
    Binary,
    /// Over `MAX_PREVIEW_BYTES`.
    TooLarge,
    /// The call's `MAX_TOTAL_BYTES` budget was spent.
    Budget,
    /// Ignored files are listed but not previewed.
    Ignored,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FileVersion {
    pub worktree: String,
    pub name: String,
    pub state: FileState,
    pub tracking: Tracking,
    pub size: Option<u64>,
    /// Git blob id of the bytes, used to compare without returning content.
    pub blob: Option<String>,
    /// Present only for previewable UTF-8 text.
    pub text: Option<String>,
    pub blocked: Option<Blocked>,
    pub reason: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub subject: String,
    pub path: String,
    pub source: Source,
    /// Subject first, then the other worktrees.
    pub versions: Vec<FileVersion>,
    /// Worktrees beyond `MAX_WORKTREES` that were not examined.
    pub skipped_worktrees: usize,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FileList {
    pub files: Vec<String>,
    /// More matches exist than `MAX_LIST_FILES`.
    pub truncated: bool,
}

// ------------------------------------------------------------ validation ----

/// Validate a front-end supplied relative path and return it normalised with `/` separators.
/// Rejects empty, absolute, drive-prefixed, `..`, NUL and anything under `.git`.
pub fn validate_rel_path(path: &str) -> Result<String, String> {
    if path.is_empty() {
        return Err("path is empty".into());
    }
    if path.contains('\0') {
        return Err("path contains a NUL byte".into());
    }
    let mut parts: Vec<String> = Vec::new();
    for c in Path::new(path).components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => return Err("path must not contain `..`".into()),
            Component::RootDir | Component::Prefix(_) => return Err("path must be relative".into()),
        }
    }
    if parts.is_empty() {
        return Err("path is empty".into());
    }
    if parts[0].eq_ignore_ascii_case(".git") {
        return Err("paths inside .git are not comparable".into());
    }
    Ok(parts.join("/"))
}

/// The worktree root git reports for `wt`, so callers cannot make us read an arbitrary directory.
fn known_worktree(repo: &str, wt: &str) -> Result<String, String> {
    let want = norm_path(Path::new(wt));
    git::worktree_paths(repo)?
        .into_iter()
        .find(|p| norm_path(Path::new(p)) == want)
        .ok_or_else(|| format!("not a worktree of this repository: {wt}"))
}

// -------------------------------------------------------------- reading ----

/// What one worktree holds at the path, before it is compared with the subject.
struct Raw {
    state: FileState, // Missing / Unreadable / Differs (meaning "present")
    tracking: Tracking,
    size: Option<u64>,
    blob: Option<String>,
    /// Full bytes when the file is previewable-sized.
    bytes: Option<Vec<u8>>,
    /// Set when only the first bytes were examined and a NUL showed it is binary.
    binary_sniffed: bool,
    reason: Option<String>,
}

impl Raw {
    fn new(state: FileState, tracking: Tracking, reason: Option<String>) -> Raw {
        Raw { state, tracking, size: None, blob: None, bytes: None, binary_sniffed: false, reason }
    }
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(SNIFF_BYTES)].contains(&0) || std::str::from_utf8(bytes).is_err()
}

fn read_working_tree(root: &str, rel: &str) -> Raw {
    let root_path = Path::new(root);
    if !root_path.is_dir() {
        return Raw::new(FileState::Unreadable, Tracking::None, Some("worktree folder is missing".into()));
    }
    let full = root_path.join(rel);
    // Every directory component must resolve inside the worktree: a symlinked directory pointing
    // elsewhere would otherwise let a path walk out of it.
    let canon_root = match std::fs::canonicalize(root_path) {
        Ok(p) => p,
        Err(e) => return Raw::new(FileState::Unreadable, Tracking::None, Some(e.to_string())),
    };
    let parent = full.parent().unwrap_or(root_path);
    match std::fs::canonicalize(parent) {
        Ok(p) if p.starts_with(&canon_root) => {}
        Ok(_) => return Raw::new(FileState::Unreadable, Tracking::None, Some("path escapes the worktree".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Raw::new(FileState::Missing, Tracking::None, None),
        Err(e) => return Raw::new(FileState::Unreadable, Tracking::None, Some(e.to_string())),
    }
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Raw::new(FileState::Missing, Tracking::None, None),
        Err(e) => return Raw::new(FileState::Unreadable, Tracking::None, Some(e.to_string())),
    };
    let tracking = working_tracking(root, rel);
    let mut raw = Raw::new(FileState::Differs, tracking, None);

    if meta.file_type().is_symlink() {
        // Shown as its target text; never followed.
        match std::fs::read_link(&full) {
            Ok(t) => {
                let b = t.to_string_lossy().into_owned().into_bytes();
                raw.size = Some(b.len() as u64);
                raw.blob = Some(blob_id(&b));
                raw.bytes = Some(b);
            }
            Err(e) => return Raw::new(FileState::Unreadable, tracking, Some(e.to_string())),
        }
        return raw;
    }
    if !meta.is_file() {
        return Raw::new(FileState::Unreadable, tracking, Some("not a regular file".into()));
    }
    let size = meta.len();
    raw.size = Some(size);
    // Ignored files are listed and hashed, never read into the preview.
    if tracking == Tracking::Ignored {
    } else if size <= MAX_PREVIEW_BYTES {
        match std::fs::read(&full) {
            Ok(b) => raw.bytes = Some(b),
            Err(e) => return Raw::new(FileState::Unreadable, tracking, Some(e.to_string())),
        }
    } else {
        let mut head = vec![0u8; SNIFF_BYTES.min(size as usize)];
        match std::fs::File::open(&full).and_then(|mut f| f.read_exact(&mut head)) {
            Ok(()) => raw.binary_sniffed = head.contains(&0),
            Err(e) => return Raw::new(FileState::Unreadable, tracking, Some(e.to_string())),
        }
    }
    if size <= MAX_HASH_BYTES {
        raw.blob = hash_file(root, &full);
    }
    raw
}

fn working_tracking(root: &str, rel: &str) -> Tracking {
    let lit = format!(":(literal){rel}");
    if run(root, &["ls-files", "-z", "--", &lit]).map(|o| !o.is_empty()).unwrap_or(false) {
        return Tracking::Tracked;
    }
    if run(root, &["check-ignore", "-q", "--no-index", "--", rel]).is_ok() {
        return Tracking::Ignored;
    }
    Tracking::Untracked
}

fn hash_file(root: &str, full: &Path) -> Option<String> {
    let mut c = command(root, true);
    c.args(["hash-object", "--no-filters", "--"]).arg(full);
    let o = exec_raw(c, GIT_TIMEOUT).ok()?;
    if !o.ok {
        return None;
    }
    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Git's blob object id (SHA-1 of `blob <len>\0<bytes>`), computed locally for symlink targets.
fn blob_id(bytes: &[u8]) -> String {
    let mut data = format!("blob {}\0", bytes.len()).into_bytes();
    data.extend_from_slice(bytes);
    sha1(&data)
}

fn sha1(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

fn read_committed(root: &str, rel: &str) -> Raw {
    if !Path::new(root).is_dir() {
        return Raw::new(FileState::Unreadable, Tracking::None, Some("worktree folder is missing".into()));
    }
    if run(root, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).is_err() {
        return Raw::new(FileState::Unreadable, Tracking::None, Some("no commit".into()));
    }
    let spec = format!("HEAD:{rel}");
    let blob = match run(root, &["rev-parse", "--verify", "-q", &spec]) {
        Ok(o) => o.trim().to_string(),
        Err(_) => return Raw::new(FileState::Missing, Tracking::None, None),
    };
    if run(root, &["cat-file", "-t", &blob]).map(|t| t.trim() != "blob").unwrap_or(true) {
        return Raw::new(FileState::Unreadable, Tracking::Tracked, Some("not a file".into()));
    }
    let size: u64 = match run(root, &["cat-file", "-s", &blob]).ok().and_then(|s| s.trim().parse().ok()) {
        Some(n) => n,
        None => return Raw::new(FileState::Unreadable, Tracking::Tracked, Some("could not read size".into())),
    };
    let mut raw = Raw::new(FileState::Differs, Tracking::Tracked, None);
    raw.size = Some(size);
    raw.blob = Some(blob.clone());
    if size <= MAX_PREVIEW_BYTES {
        let mut c = command(root, true);
        c.args(["cat-file", "blob", &blob]);
        match exec_raw(c, GIT_TIMEOUT) {
            Ok(o) if o.ok => raw.bytes = Some(o.stdout),
            Ok(o) => return Raw::new(FileState::Unreadable, Tracking::Tracked, Some(String::from_utf8_lossy(&o.stderr).trim().to_string())),
            Err(e) => return Raw::new(FileState::Unreadable, Tracking::Tracked, Some(e)),
        }
    }
    raw
}

fn read_one(root: &str, rel: &str, source: Source) -> Raw {
    match source {
        Source::WorkingTree => read_working_tree(root, rel),
        Source::Committed => read_committed(root, rel),
    }
}

// ------------------------------------------------------------- compare ----

/// Compare `rel_path` in `subject` against every other worktree of `repo`.
pub fn file_versions(repo: &str, subject: &str, rel_path: &str, source: Source) -> Result<Comparison, String> {
    let rel = validate_rel_path(rel_path)?;
    let subject_root = known_worktree(repo, subject)?;
    let mut roots: Vec<String> = vec![subject_root.clone()];
    let subj_norm = norm_path(Path::new(&subject_root));
    for p in git::worktree_paths(repo)? {
        if norm_path(Path::new(&p)) != subj_norm {
            roots.push(p);
        }
    }
    let skipped = roots.len().saturating_sub(MAX_WORKTREES);
    roots.truncate(MAX_WORKTREES);
    let entries: Vec<(String, String)> = roots.into_iter().map(|r| (r, rel.clone())).collect();
    let versions = compare_entries(&entries, source)?;
    Ok(Comparison { subject: subject_root, path: rel, source, versions, skipped_worktrees: skipped })
}

/// Compare one file in the subject with a file at a *different* path in another worktree. This is
/// how the user confirms a suggestion from `similar_files`: a one-off diff, never recorded.
pub fn compare_pair(repo: &str, subject: &str, subject_path: &str, other: &str, other_path: &str, source: Source) -> Result<Comparison, String> {
    let (sp, op) = (validate_rel_path(subject_path)?, validate_rel_path(other_path)?);
    let (sr, or) = (known_worktree(repo, subject)?, known_worktree(repo, other)?);
    let entries = vec![(sr.clone(), sp.clone()), (or, op)];
    let versions = compare_entries(&entries, source)?;
    Ok(Comparison { subject: sr, path: sp, source, versions, skipped_worktrees: 0 })
}

/// Read each `(worktree root, relative path)` and compare it with the first entry, which is the
/// subject. Applies the preview, binary and total-byte limits.
fn compare_entries(entries: &[(String, String)], source: Source) -> Result<Vec<FileVersion>, String> {
    let mut budget = MAX_TOTAL_BYTES;
    let mut subject_blob: Option<String> = None;
    let mut subject_size: Option<u64> = None;
    let mut versions = Vec::with_capacity(entries.len());

    for (i, (root, rel)) in entries.iter().enumerate() {
        let raw = read_one(root, rel, source);
        let is_subject = i == 0;
        if is_subject {
            match raw.state {
                FileState::Missing => return Err(format!("{rel} does not exist in the subject worktree")),
                FileState::Unreadable => {
                    return Err(format!("{rel} cannot be read in the subject worktree: {}", raw.reason.unwrap_or_default()))
                }
                _ => {}
            }
            subject_blob = raw.blob.clone();
            subject_size = raw.size;
        }

        let mut v = FileVersion {
            worktree: root.clone(),
            name: Path::new(root).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| root.clone()),
            state: raw.state,
            tracking: raw.tracking,
            size: raw.size,
            blob: raw.blob.clone(),
            text: None,
            blocked: None,
            reason: raw.reason.clone(),
        };

        if raw.state == FileState::Differs {
            // Relation to the subject.
            v.state = if is_subject {
                FileState::Subject
            } else {
                match (&raw.blob, &subject_blob) {
                    (Some(a), Some(b)) if a == b => FileState::Identical,
                    (Some(_), Some(_)) => FileState::Differs,
                    _ if raw.size.is_some() && subject_size.is_some() && raw.size != subject_size => FileState::Differs,
                    _ => {
                        v.reason = Some("too large to compare".into());
                        FileState::Unreadable
                    }
                }
            };

            // Whether the content may be returned.
            if raw.tracking == Tracking::Ignored {
                v.blocked = Some(Blocked::Ignored);
            } else if let Some(bytes) = &raw.bytes {
                if is_binary(bytes) {
                    v.blocked = Some(Blocked::Binary);
                } else if (bytes.len() as u64) > budget {
                    v.blocked = Some(Blocked::Budget);
                } else {
                    budget -= bytes.len() as u64;
                    // Valid UTF-8 was just checked.
                    v.text = String::from_utf8(bytes.clone()).ok();
                }
            } else if raw.binary_sniffed {
                v.blocked = Some(Blocked::Binary);
            } else if raw.size.map(|s| s > MAX_PREVIEW_BYTES).unwrap_or(false) {
                v.blocked = Some(Blocked::TooLarge);
            }
        }
        versions.push(v);
    }

    Ok(versions)
}

/// Files in one worktree, for a picker. `query` is a case-insensitive substring filter.
pub fn list_files(repo: &str, worktree: &str, source: Source, query: Option<&str>) -> Result<FileList, String> {
    let root = known_worktree(repo, worktree)?;
    let out = match source {
        Source::WorkingTree => run(&root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?,
        Source::Committed => run(&root, &["ls-tree", "-r", "-z", "--name-only", "HEAD"])?,
    };
    let q = query.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
    let mut files: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut seen = std::collections::HashSet::new();
    for f in out.split('\0').filter(|f| !f.is_empty()) {
        if let Some(q) = &q {
            if !f.to_lowercase().contains(q.as_str()) {
                continue;
            }
        }
        if !seen.insert(f) {
            continue;
        }
        if files.len() >= MAX_LIST_FILES {
            truncated = true;
            break;
        }
        files.push(f.to_string());
    }
    files.sort();
    Ok(FileList { files, truncated })
}

/// Absolute path of a regular file in a worktree's working tree, for handing to an editor.
/// Validates the relative path, requires `worktree` to be a worktree of `repo`, and refuses
/// anything that is not a regular file or that resolves (through symlinks) outside the worktree.
pub fn working_file(repo: &str, worktree: &str, rel_path: &str) -> Result<String, String> {
    let rel = validate_rel_path(rel_path)?;
    let root = known_worktree(repo, worktree)?;
    let canon_root = std::fs::canonicalize(&root).map_err(|_| "worktree folder is missing".to_string())?;
    let canon = std::fs::canonicalize(Path::new(&root).join(&rel)).map_err(|_| format!("{rel} does not exist in that worktree"))?;
    if !canon.starts_with(&canon_root) {
        return Err("path escapes the worktree".into());
    }
    if !canon.is_file() {
        return Err(format!("{rel} is not a regular file"));
    }
    Ok(norm_path(&canon))
}

// ------------------------------------------------------------- similar ----

/// Suggestions at or above this line-overlap percentage are offered.
pub const SIMILARITY_THRESHOLD: u8 = 60;
/// Suggestions returned per worktree.
pub const MAX_SIMILAR: usize = 5;
/// Files listed from a worktree when looking for suggestions.
pub const MAX_SIMILAR_CANDIDATES: usize = 2_000;
/// Candidate files actually read, after dropping those whose size cannot match.
const MAX_SIMILAR_READS: usize = 200;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SimilarFile {
    pub worktree: String,
    pub path: String,
    /// 0 to 100: share of non-blank lines the two files have in common.
    pub similarity: u8,
    /// Byte-for-byte equal. Still only a suggestion.
    pub exact: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Similar {
    pub matches: Vec<SimilarFile>,
    /// A cap cut the search short, so a better match may exist.
    pub capped: bool,
}

/// Share of non-blank lines two texts have in common (Dice coefficient on line multisets).
pub fn similarity(a: &str, b: &str) -> u8 {
    use std::collections::HashMap;
    if a == b {
        return 100;
    }
    let mut counts: HashMap<&str, i64> = HashMap::new();
    let (mut na, mut nb) = (0i64, 0i64);
    for l in a.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()) {
        *counts.entry(l).or_insert(0) += 1;
        na += 1;
    }
    let mut common = 0i64;
    for l in b.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()) {
        nb += 1;
        if let Some(c) = counts.get_mut(l) {
            if *c > 0 {
                *c -= 1;
                common += 1;
            }
        }
    }
    if na + nb == 0 {
        return 0;
    }
    ((2 * common * 100) / (na + nb)) as u8
}

struct Candidate {
    path: String,
    size: u64,
    /// Blob id, in committed mode.
    oid: Option<String>,
}

fn candidates(root: &str, source: Source) -> Result<(Vec<Candidate>, bool), String> {
    let mut out = Vec::new();
    let mut capped = false;
    match source {
        Source::WorkingTree => {
            let listing = run(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?;
            for f in listing.split('\0').filter(|f| !f.is_empty()) {
                if out.len() >= MAX_SIMILAR_CANDIDATES {
                    capped = true;
                    break;
                }
                if validate_rel_path(f).is_err() {
                    continue;
                }
                let Ok(m) = std::fs::symlink_metadata(Path::new(root).join(f)) else { continue };
                if m.is_file() {
                    out.push(Candidate { path: f.to_string(), size: m.len(), oid: None });
                }
            }
        }
        Source::Committed => {
            let listing = run(root, &["ls-tree", "-r", "-l", "-z", "HEAD"])?;
            for e in listing.split('\0').filter(|e| !e.is_empty()) {
                // "<mode> <type> <oid> <size>\t<path>", size right-aligned
                let Some((meta, path)) = e.split_once('\t') else { continue };
                let f: Vec<&str> = meta.split_whitespace().collect();
                if f.len() != 4 || f[0] == "120000" || f[1] != "blob" || validate_rel_path(path).is_err() {
                    continue;
                }
                let Ok(size) = f[3].parse::<u64>() else { continue };
                if out.len() >= MAX_SIMILAR_CANDIDATES {
                    capped = true;
                    break;
                }
                out.push(Candidate { path: path.to_string(), size, oid: Some(f[2].to_string()) });
            }
        }
    }
    Ok((out, capped))
}

fn candidate_text(root: &str, canon_root: &Path, c: &Candidate) -> Option<String> {
    let bytes = match &c.oid {
        Some(oid) => {
            let mut cmd = command(root, true);
            cmd.args(["cat-file", "blob", oid]);
            let o = exec_raw(cmd, GIT_TIMEOUT).ok()?;
            if !o.ok {
                return None;
            }
            o.stdout
        }
        None => {
            let full = Path::new(root).join(&c.path);
            // Same containment rule as reading a compared file.
            if !std::fs::canonicalize(full.parent()?).ok()?.starts_with(canon_root) {
                return None;
            }
            std::fs::read(&full).ok()?
        }
    };
    if bytes.len() as u64 > MAX_PREVIEW_BYTES || is_binary(&bytes) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Files in `in_worktree` whose content resembles `rel_path` in `subject`, for a path that is missing
/// there. These are **suggestions only**: nothing is matched, linked or remembered, and the user
/// must open a candidate themselves with `compare_pair`. Text files within the preview limit only.
pub fn similar_files(repo: &str, subject: &str, rel_path: &str, in_worktree: &str, source: Source) -> Result<Similar, String> {
    let rel = validate_rel_path(rel_path)?;
    let subject_root = known_worktree(repo, subject)?;
    let root = known_worktree(repo, in_worktree)?;
    if norm_path(Path::new(&subject_root)) == norm_path(Path::new(&root)) {
        return Err("choose a different worktree from the one being compared against".into());
    }
    if read_one(&root, &rel, source).state != FileState::Missing {
        return Err(format!("{rel} exists in that worktree; suggestions are only for missing files"));
    }
    let subj = read_one(&subject_root, &rel, source);
    let subj_text = match (subj.state, subj.bytes) {
        (FileState::Differs, Some(b)) if !is_binary(&b) => String::from_utf8(b).map_err(|_| "the file is not text".to_string())?,
        _ => return Err("only text files within the 512 KiB preview limit can be matched".into()),
    };

    let (cands, mut capped) = candidates(&root, source)?;
    let canon_root = std::fs::canonicalize(&root).map_err(|_| "worktree folder is missing".to_string())?;
    let sz = subj_text.len() as f64;
    // A file much smaller or larger than the subject cannot share 60% of its lines.
    let mut viable: Vec<&Candidate> = cands
        .iter()
        .filter(|c| c.size > 0 && c.size <= MAX_PREVIEW_BYTES && (c.size as f64) >= sz * 0.3 && (c.size as f64) <= sz * 3.5)
        .collect();
    viable.sort_by(|a, b| (a.size as i64 - sz as i64).abs().cmp(&(b.size as i64 - sz as i64).abs()).then(a.path.cmp(&b.path)));
    if viable.len() > MAX_SIMILAR_READS {
        capped = true;
        viable.truncate(MAX_SIMILAR_READS);
    }
    let mut matches: Vec<SimilarFile> = Vec::new();
    for c in viable {
        let Some(t) = candidate_text(&root, &canon_root, c) else { continue };
        let pct = similarity(&subj_text, &t);
        if pct >= SIMILARITY_THRESHOLD {
            matches.push(SimilarFile { worktree: root.clone(), path: c.path.clone(), similarity: pct, exact: t == subj_text });
        }
    }
    matches.sort_by(|a, b| b.similarity.cmp(&a.similarity).then(a.path.cmp(&b.path)));
    if matches.len() > MAX_SIMILAR {
        capped = true;
        matches.truncate(MAX_SIMILAR);
    }
    Ok(Similar { matches, capped })
}

// ----------------------------------------------------------------- diff ----

/// Longest diff returned, in output lines.
pub const MAX_DIFF_LINES: usize = 5_000;
/// Above this many cells the exact line-by-line match is skipped and the changed middle is shown
/// as one replaced block, so a big edit cannot stall a front end.
const MAX_LCS_CELLS: usize = 4_000_000;
const CONTEXT: usize = 3;

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    /// Unified diff text; empty when the two texts are equal.
    pub text: String,
    /// The output was cut at `MAX_DIFF_LINES`.
    pub truncated: bool,
    /// Added plus removed lines (before truncation).
    pub changed_lines: usize,
}

/// A unified diff of two texts. Pure: no I/O.
pub fn unified_diff(a: &str, b: &str, a_label: &str, b_label: &str) -> Diff {
    unified_diff_opts(a, b, a_label, b_label, false)
}

/// Like `unified_diff`; with `ignore_whitespace`, lines that differ only in whitespace (including
/// CRLF vs LF) count as equal. For display only: whether files are identical is decided on bytes.
pub fn unified_diff_opts(a: &str, b: &str, a_label: &str, b_label: &str, ignore_whitespace: bool) -> Diff {
    if a == b {
        return Diff { text: String::new(), truncated: false, changed_lines: 0 };
    }
    let av: Vec<&str> = a.split_terminator('\n').collect();
    let bv: Vec<&str> = b.split_terminator('\n').collect();
    let key = |l: &str| -> String {
        if ignore_whitespace {
            l.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            l.to_string()
        }
    };
    let ak: Vec<String> = av.iter().map(|l| key(l)).collect();
    let bk: Vec<String> = bv.iter().map(|l| key(l)).collect();
    let mut pre = 0;
    while pre < av.len() && pre < bv.len() && ak[pre] == bk[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < av.len() - pre && suf < bv.len() - pre && ak[av.len() - 1 - suf] == bk[bv.len() - 1 - suf] {
        suf += 1;
    }
    let (am, bm) = (&av[pre..av.len() - suf], &bv[pre..bv.len() - suf]);
    let (amk, bmk) = (&ak[pre..av.len() - suf], &bk[pre..bv.len() - suf]);

    // ops: (kind, line)
    let mut ops: Vec<(char, &str)> = av[..pre].iter().map(|l| (' ', *l)).collect();
    if am.len().saturating_mul(bm.len()) <= MAX_LCS_CELLS {
        let (n, m) = (am.len(), bm.len());
        let mut t = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                t[i * (m + 1) + j] =
                    if amk[i] == bmk[j] { t[(i + 1) * (m + 1) + j + 1] + 1 } else { t[(i + 1) * (m + 1) + j].max(t[i * (m + 1) + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && amk[i] == bmk[j] {
                ops.push((' ', am[i]));
                i += 1;
                j += 1;
            } else if j >= m || (i < n && t[(i + 1) * (m + 1) + j] >= t[i * (m + 1) + j + 1]) {
                ops.push(('-', am[i]));
                i += 1;
            } else {
                ops.push(('+', bm[j]));
                j += 1;
            }
        }
    } else {
        ops.extend(am.iter().map(|l| ('-', *l)));
        ops.extend(bm.iter().map(|l| ('+', *l)));
    }
    ops.extend(av[av.len() - suf..].iter().map(|l| (' ', *l)));

    let changed_lines = ops.iter().filter(|o| o.0 != ' ').count();
    let mut lines: Vec<String> = vec![format!("--- {a_label}"), format!("+++ {b_label}")];
    if changed_lines == 0 {
        lines.push("(no line differences; the files differ only in whitespace or the final newline)".into());
    }
    // 1-based line numbers (old, new) at the start of each op.
    let mut pos = Vec::with_capacity(ops.len());
    let (mut ol, mut nl) = (1usize, 1usize);
    for o in &ops {
        pos.push((ol, nl));
        if o.0 != '+' {
            ol += 1;
        }
        if o.0 != '-' {
            nl += 1;
        }
    }
    let changes: Vec<usize> = ops.iter().enumerate().filter(|(_, o)| o.0 != ' ').map(|(i, _)| i).collect();
    let mut k = 0;
    while k < changes.len() {
        let mut last = changes[k];
        let mut e = k + 1;
        while e < changes.len() && changes[e] - last <= 2 * CONTEXT {
            last = changes[e];
            e += 1;
        }
        let start = changes[k].saturating_sub(CONTEXT);
        let end = (last + CONTEXT + 1).min(ops.len());
        let old_n = ops[start..end].iter().filter(|o| o.0 != '+').count();
        let new_n = ops[start..end].iter().filter(|o| o.0 != '-').count();
        let (os, ns) = pos[start];
        lines.push(format!("@@ -{},{} +{},{} @@", if old_n == 0 { os.saturating_sub(1) } else { os }, old_n, if new_n == 0 { ns.saturating_sub(1) } else { ns }, new_n));
        for o in &ops[start..end] {
            lines.push(format!("{}{}", o.0, o.1));
        }
        k = e;
    }
    let truncated = lines.len() > MAX_DIFF_LINES;
    lines.truncate(MAX_DIFF_LINES);
    let mut text = lines.join("\n");
    text.push('\n');
    if truncated {
        text.push_str("... [diff truncated]\n");
    }
    Diff { text, truncated, changed_lines }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_known_vectors() {
        // `git hash-object` of "hello\n" is ce013625030ba8dba906f756967f9e9ca394464a.
        assert_eq!(blob_id(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
        assert_eq!(blob_id(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    }

    #[test]
    fn validates_paths() {
        assert_eq!(validate_rel_path("docs/./a.md").unwrap(), "docs/a.md");
        for bad in ["", "../x", "a/../../x", "/etc/passwd", ".git/config", ".GIT/config", "a\0b"] {
            assert!(validate_rel_path(bad).is_err(), "{bad:?} should be rejected");
        }
        // an option-looking name is just a relative name; git calls here always pass `--`
        assert_eq!(validate_rel_path("-rf").unwrap(), "-rf");
    }

    #[test]
    fn unified_diff_marks_changes_with_context() {
        let a = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        let b = "1\n2\n3\n4\nFIVE\n6\n7\n8\n9\n10\n";
        let d = unified_diff(a, b, "a/x", "b/x");
        assert_eq!(d.changed_lines, 2);
        assert!(d.text.contains("@@ -2,7 +2,7 @@"), "{}", d.text);
        assert!(d.text.contains("-5\n+FIVE\n"), "{}", d.text);
        assert!(!d.text.contains("\n 1\n"), "far lines are not context");
        assert_eq!(unified_diff("same\n", "same\n", "a", "b").text, "");
        let nl = unified_diff("x\n", "x", "a", "b");
        assert!(nl.text.contains("final newline"), "{}", nl.text);
        let ws = unified_diff_opts("a  b\r\nc\n", "a b\nc\n", "a", "b", true);
        assert_eq!(ws.changed_lines, 0, "{}", ws.text);
        assert!(unified_diff_opts("a  b\n", "a b\n", "a", "b", false).changed_lines > 0);
    }

    #[test]
    fn unified_diff_handles_pure_additions_and_removals() {
        let d = unified_diff("", "new\n", "a", "b");
        assert!(d.text.contains("@@ -0,0 +1,1 @@") && d.text.contains("+new"), "{}", d.text);
        let d = unified_diff("old\n", "", "a", "b");
        assert!(d.text.contains("@@ -1,1 +0,0 @@") && d.text.contains("-old"), "{}", d.text);
    }

    #[test]
    fn unified_diff_is_capped() {
        let a: String = (0..20_000).map(|i| format!("a{i}\n")).collect();
        let b: String = (0..20_000).map(|i| format!("b{i}\n")).collect();
        let d = unified_diff(&a, &b, "a", "b");
        assert!(d.truncated);
        assert!(d.text.lines().count() <= MAX_DIFF_LINES + 1);
    }

    #[test]
    fn similarity_counts_shared_lines() {
        assert_eq!(similarity("a\nb\nc\nd\n", "a\nb\nc\nd\n"), 100);
        assert_eq!(similarity("a\nb\nc\nd\n", "a\nb\nc\nX\n"), 75);
        assert_eq!(similarity("a\nb\n", "x\ny\n"), 0);
        assert_eq!(similarity("a\n\n\nb\n", "a\nb\n"), 100, "blank lines are ignored");
        assert_eq!(similarity("a\na\na\n", "a\n"), 50, "repeated lines are not double counted");
        assert_eq!(similarity("", "  \n"), 0);
    }

    #[test]
    fn detects_binary() {
        assert!(is_binary(b"a\0b"));
        assert!(is_binary(&[0xff, 0xfe, 0x41]));
        assert!(!is_binary("héllo\n".as_bytes()));
    }
}
