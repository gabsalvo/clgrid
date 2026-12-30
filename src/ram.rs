//! Process-tree memory sampling and orphan detection. Read-only: never kills anything.
use std::collections::{HashMap, HashSet};
use std::path::Path;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const MB: u64 = 1024 * 1024;
const HELPERS: [&str; 11] =
    ["node", "npx", "python", "uv", "uvx", "bun", "deno", "chrome", "chromium", "headless_shell", "cmd"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub start_s: u64,
    pub mem_bytes: u64,
    /// A Claude Code CLI process (not the desktop app). Set by the Sampler from name and path.
    pub is_claude_cli: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Orphan {
    pub pid: u32,
    pub name: String,
    pub mem_mb: u64,
    pub start_s: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RamReport {
    pub per_root_mb: HashMap<u32, u64>,
    pub total_mb: u64,
    pub orphans: Vec<Orphan>,
}

/// Lowercase name without `.exe`.
fn base_name(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

fn is_helper(name: &str) -> bool {
    HELPERS.contains(&base_name(name).as_str())
}

/// A process whose path cannot be read is not counted: it could be the desktop app.
fn is_claude_cli(name: &str, exe: Option<&Path>) -> bool {
    let Some(exe) = exe else { return false };
    let exe = exe.to_string_lossy().to_ascii_lowercase();
    base_name(name) == "claude" && !exe.contains("windowsapps") && !exe.contains("anthropicclaude")
}

struct Tree<'a> {
    procs: &'a [ProcInfo],
    by_pid: HashMap<u32, usize>,
    children: HashMap<usize, Vec<usize>>,
}

impl<'a> Tree<'a> {
    fn new(procs: &'a [ProcInfo]) -> Self {
        let by_pid = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
        let mut tree = Tree { procs, by_pid, children: HashMap::new() };
        for (i, p) in procs.iter().enumerate() {
            if let Some(parent) = tree.parent(p) {
                tree.children.entry(parent).or_default().push(i);
            }
        }
        tree
    }

    /// None when the parent is gone, or its PID now belongs to a process younger than `p`.
    fn parent(&self, p: &ProcInfo) -> Option<usize> {
        let i = *self.by_pid.get(&p.parent?)?;
        (self.procs[i].start_s <= p.start_s).then_some(i)
    }

    /// `root` and its descendants, leaving out and then adding to `visited`.
    fn walk(&self, root: usize, visited: &mut HashSet<usize>) -> Vec<usize> {
        let mut found = Vec::new();
        let mut stack = vec![root];
        while let Some(i) = stack.pop() {
            if visited.insert(i) {
                found.push(i);
                stack.extend(self.children.get(&i).into_iter().flatten());
            }
        }
        found
    }

    fn bytes(&self, indexes: &[usize]) -> u64 {
        indexes.iter().map(|&i| self.procs[i].mem_bytes).sum()
    }
}

/// Pure: `roots` are session PIDs, `seen_children` are helper (pid, start_s) pairs once seen under a session.
/// Roots that are not running are left out of `per_root_mb`.
pub fn analyze(procs: &[ProcInfo], roots: &[u32], seen_children: &[(u32, u64)]) -> RamReport {
    let tree = Tree::new(procs);
    let per_root_mb = roots
        .iter()
        .filter_map(|pid| {
            let found = tree.walk(*tree.by_pid.get(pid)?, &mut HashSet::new());
            Some((*pid, tree.bytes(&found) / MB))
        })
        .collect();

    let mut counted = HashSet::new();
    let mut total = 0;
    for (i, p) in procs.iter().enumerate() {
        if p.is_claude_cli {
            total += tree.bytes(&tree.walk(i, &mut counted));
        }
    }

    let seen: HashSet<_> = seen_children.iter().copied().collect();
    let orphans = procs
        .iter()
        .filter(|p| {
            is_helper(&p.name)
                && seen.contains(&(p.pid, p.start_s))
                && !roots.contains(&p.pid)
                && tree.parent(p).is_none()
        })
        .map(|p| Orphan { pid: p.pid, name: p.name.clone(), mem_mb: p.mem_bytes / MB, start_s: p.start_s })
        .collect();
    RamReport { per_root_mb, total_mb: total / MB, orphans }
}

/// Forgets entries whose process is gone and adds the helpers now running under `roots`.
fn update_seen(seen: &mut HashSet<(u32, u64)>, procs: &[ProcInfo], roots: &[u32]) {
    let alive: HashSet<_> = procs.iter().map(|p| (p.pid, p.start_s)).collect();
    seen.retain(|entry| alive.contains(entry));
    let tree = Tree::new(procs);
    for root in roots.iter().filter_map(|pid| tree.by_pid.get(pid)) {
        for i in tree.walk(*root, &mut HashSet::new()) {
            if i != *root && is_helper(&procs[i].name) {
                seen.insert((procs[i].pid, procs[i].start_s));
            }
        }
    }
}

pub struct Sampler {
    system: System,
    seen: HashSet<(u32, u64)>,
}

impl Sampler {
    pub fn new() -> Self {
        Sampler { system: System::new(), seen: HashSet::new() }
    }

    pub fn sample(&mut self, roots: &[u32]) -> RamReport {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_memory().with_exe(UpdateKind::OnlyIfNotSet),
        );
        let procs: Vec<ProcInfo> = self
            .system
            .processes()
            .values()
            .map(|p| {
                let name = p.name().to_string_lossy().into_owned();
                ProcInfo {
                    pid: p.pid().as_u32(),
                    parent: p.parent().map(|pid| pid.as_u32()),
                    start_s: p.start_time(),
                    mem_bytes: p.memory(),
                    is_claude_cli: is_claude_cli(&name, p.exe()),
                    name,
                }
            })
            .collect();
        update_seen(&mut self.seen, &procs, roots);
        let seen: Vec<_> = self.seen.iter().copied().collect();
        let mut report = analyze(&procs, roots, &seen);
        // The process map has no fixed order; keep the list steady between samples.
        report.orphans.sort_by_key(|o| (o.start_s, o.pid));
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: u32, name: &str, start_s: u64, mb: u64) -> ProcInfo {
        ProcInfo {
            pid,
            parent: (parent != 0).then_some(parent),
            name: name.into(),
            start_s,
            mem_bytes: mb * MB,
            is_claude_cli: base_name(name) == "claude",
        }
    }

    fn orphan_pids(report: &RamReport) -> Vec<u32> {
        report.orphans.iter().map(|o| o.pid).collect()
    }

    #[test]
    fn sums_root_and_all_descendants() {
        let procs = [
            proc(10, 1, "claude.exe", 100, 300),
            proc(11, 10, "cmd.exe", 101, 5),
            proc(12, 11, "node.exe", 101, 80),
            proc(20, 1, "claude.exe", 100, 200),
            proc(30, 1, "node.exe", 100, 999),
        ];
        let report = analyze(&procs, &[10, 20, 77], &[]);
        assert_eq!(report.per_root_mb, HashMap::from([(10, 385), (20, 200)]));
        assert_eq!(report.total_mb, 585);
    }

    #[test]
    fn sums_bytes_before_rounding() {
        let mut procs = [proc(10, 0, "claude", 1, 0), proc(11, 10, "node", 1, 0)];
        procs.iter_mut().for_each(|p| p.mem_bytes = MB / 2);
        let report = analyze(&procs, &[10], &[]);
        assert_eq!((report.per_root_mb[&10], report.total_mb), (1, 1));
    }

    #[test]
    fn reused_parent_pid_is_not_a_parent() {
        // 11 is older than the process now holding PID 10.
        let procs = [proc(10, 1, "claude.exe", 500, 100), proc(11, 10, "node.exe", 400, 50)];
        let report = analyze(&procs, &[10], &[(11, 400)]);
        assert_eq!(report.per_root_mb[&10], 100);
        assert_eq!(report.total_mb, 100);
        assert_eq!(orphan_pids(&report), [11]);
    }

    #[test]
    fn cycles_end_and_count_once() {
        let procs = [
            proc(10, 12, "claude.exe", 100, 1),
            proc(11, 10, "node.exe", 100, 2),
            proc(12, 11, "node.exe", 100, 4),
            proc(13, 13, "claude.exe", 100, 8),
        ];
        let report = analyze(&procs, &[10, 13], &[]);
        assert_eq!(report.per_root_mb, HashMap::from([(10, 7), (13, 8)]));
        assert_eq!(report.total_mb, 15);
    }

    #[test]
    fn nested_claude_is_counted_once_in_total() {
        // The child comes first, so the outer walk must not add it again.
        let procs = [
            proc(12, 11, "claude.exe", 102, 50),
            proc(11, 10, "node.exe", 101, 10),
            proc(10, 1, "claude.exe", 100, 100),
        ];
        let report = analyze(&procs, &[10, 12], &[]);
        assert_eq!(report.per_root_mb, HashMap::from([(10, 160), (12, 50)]));
        assert_eq!(report.total_mb, 160);
    }

    #[test]
    fn orphans_must_have_been_seen_and_lost_their_parent() {
        let procs = [
            proc(1, 0, "explorer.exe", 1, 1),
            proc(20, 99, "node.exe", 100, 40),  // seen, parent gone
            proc(21, 99, "node.exe", 100, 40),  // never seen: the user's own
            proc(22, 1, "python.exe", 100, 40), // seen, parent alive
            proc(23, 99, "node.exe", 200, 40),  // PID seen, but an earlier process
            proc(24, 99, "git.exe", 100, 40),   // not a helper
            proc(25, 0, "Chrome.EXE", 100, 40), // no recorded parent
        ];
        let seen = [(20, 100), (22, 100), (23, 100), (24, 100), (25, 100)];
        let report = analyze(&procs, &[], &seen);
        assert_eq!(orphan_pids(&report), [20, 25]);
        assert_eq!(report.orphans[0], Orphan { pid: 20, name: "node.exe".into(), mem_mb: 40, start_s: 100 });
    }

    #[test]
    fn a_root_is_never_an_orphan() {
        let procs = [proc(20, 99, "cmd.exe", 100, 4)];
        assert!(analyze(&procs, &[20], &[(20, 100)]).orphans.is_empty());
    }

    #[test]
    fn helper_names() {
        for name in HELPERS {
            assert!(is_helper(name) && is_helper(&format!("{name}.exe")));
        }
        for name in ["claude.exe", "nodejs", "powershell.exe", "node.exe.bak", ""] {
            assert!(!is_helper(name), "{name}");
        }
    }

    #[test]
    fn claude_cli_by_name_and_path() {
        let cli = |name, path: &str| is_claude_cli(name, Some(Path::new(path)));
        assert!(cli("claude.exe", r"C:\Users\me\.local\bin\claude.exe"));
        assert!(cli("claude", r"C:\tools\claude"));
        assert!(!cli("claude.exe", r"C:\Program Files\WindowsApps\Claude_1\claude.exe"));
        assert!(!cli("claude.exe", r"C:\Users\me\AppData\Local\anthropicclaude\claude.exe"));
        assert!(!cli("node.exe", r"C:\node.exe"));
        assert!(!is_claude_cli("claude.exe", None));
    }

    #[test]
    fn seen_helpers_are_remembered_then_forgotten() {
        let mut seen = HashSet::new();
        let before = [
            proc(10, 1, "claude.exe", 100, 1),
            proc(11, 10, "git.exe", 101, 1),
            proc(12, 11, "node.exe", 102, 1),
            proc(50, 1, "node.exe", 90, 1),
        ];
        update_seen(&mut seen, &before, &[10]);
        assert_eq!(seen, HashSet::from([(12, 102)]));

        let after = [before[2].clone(), before[3].clone()];
        update_seen(&mut seen, &after, &[]);
        let list: Vec<_> = seen.iter().copied().collect();
        assert_eq!(orphan_pids(&analyze(&after, &[], &list)), [12]);

        // The same PID with another start time is a different process.
        update_seen(&mut seen, &[proc(12, 1, "node.exe", 300, 1)], &[]);
        assert!(seen.is_empty());
    }

    #[test]
    fn sampler_reads_this_process() {
        let me = std::process::id();
        let report = Sampler::new().sample(&[me]);
        assert!(report.per_root_mb[&me] > 0);
    }

    #[test]
    #[ignore = "timing"]
    fn sampler_timing() {
        let mut sampler = Sampler::new();
        for i in 0..6 {
            let start = std::time::Instant::now();
            sampler.sample(&[std::process::id()]);
            println!("sample {i}: {:?}, {} processes", start.elapsed(), sampler.system.processes().len());
        }
    }
}
