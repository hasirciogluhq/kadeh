//! Host process table from `ps`, process trees and display names (Windows exe names for Wine).

use std::collections::{HashMap, HashSet, VecDeque};

use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsRow {
    pub pid: u32,
    pub ppid: u32,
    pub rss_bytes: u64,
    pub args: String,
}

/// Snapshot of every host process (`ps -axww -o pid=,ppid=,rss=,args=`).
pub async fn table() -> std::io::Result<Vec<PsRow>> {
    let out = Command::new("/bin/ps").args(["-axww", "-o", "pid=,ppid=,rss=,args="]).output().await?;
    Ok(String::from_utf8_lossy(&out.stdout).lines().filter_map(parse_row).collect())
}

/// Full argument line of one pid (empty when it does not exist).
pub async fn args_of(pid: u32) -> String {
    match Command::new("/bin/ps").args(["-ww", "-o", "args=", "-p", &pid.to_string()]).output().await {
        Ok(out) => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        Err(_) => String::new(),
    }
}

pub fn parse_row(line: &str) -> Option<PsRow> {
    let (pid, rest) = take_field(line)?;
    let (ppid, rest) = take_field(rest)?;
    let (rss, rest) = take_field(rest)?;
    Some(PsRow {
        pid: pid.parse().ok()?,
        ppid: ppid.parse().ok()?,
        rss_bytes: rss.parse::<u64>().ok()? * 1024,
        args: rest.trim().to_string(),
    })
}

fn take_field(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    (end > 0).then(|| (&s[..end], &s[end..]))
}

/// Name shown for a host process: the Windows exe for Wine processes
/// (`C:\...\steamwebhelper.exe --type=renderer` -> `steamwebhelper.exe`), else the basename
/// of argv[0].
pub fn display_name(args: &str) -> String {
    let lower = args.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find(".exe") {
        let end = from + rel + 4;
        if lower[end..].chars().next().is_none_or(char::is_whitespace) {
            let head = &args[..from + rel];
            let start = head
                .rfind('\\')
                .map(|p| p + 1)
                .or_else(|| head.rfind(char::is_whitespace).map(|p| p + 1))
                .unwrap_or(0);
            return args[start..end].to_string();
        }
        from = end;
    }
    args.split_whitespace()
        .next()
        .map(|argv0| argv0.rsplit('/').next().unwrap_or(argv0).to_string())
        .unwrap_or_default()
}

/// True when argv[0] is the wineserver binary.
pub fn is_wineserver(args: &str) -> bool {
    args.split_whitespace().next().is_some_and(|a| a.rsplit('/').next() == Some("wineserver"))
}

/// True for Wine client processes: argv0 is a wine loader, or (after Wine rewrites the
/// argument area) the command line starts with a Windows path such as `C:\windows\...`.
/// Wine overwrites the environment too, so WINEPREFIX cannot be read from these processes.
pub fn looks_like_wine(args: &str) -> bool {
    let b = args.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        return true;
    }
    let argv0 = args.split_whitespace().next().unwrap_or("");
    matches!(argv0.rsplit('/').next(), Some("wine" | "wine64" | "wine-preloader" | "wine64-preloader"))
}

/// Current working directory of a process (`proc_pidinfo` PROC_PIDVNODEPATHINFO).
/// Wine keeps it inside the prefix (`drive_c/windows`, the game dir), so it tells which
/// bottle an orphaned Wine process (ppid 1) belongs to.
pub fn cwd_of(pid: u32) -> Option<std::path::PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: `info` is a correctly sized, writable buffer for this flavor.
    let n = unsafe {
        libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDVNODEPATHINFO, 0, (&mut info as *mut libc::proc_vnodepathinfo).cast(), size)
    };
    if n != size {
        return None;
    }
    // SAFETY: the kernel NUL-terminates vip_path.
    let path = unsafe { CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
    let bytes = path.to_bytes();
    (!bytes.is_empty()).then(|| std::path::PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

/// The entry in `prefixes` (canonical WINEPREFIX dirs) that contains `cwd`, longest first.
pub fn owner_by_cwd<'a, T>(cwd: &std::path::Path, prefixes: &'a [(std::path::PathBuf, T)]) -> Option<&'a T> {
    prefixes
        .iter()
        .filter(|(p, _)| cwd.starts_with(p))
        .max_by_key(|(p, _)| p.as_os_str().len())
        .map(|(_, t)| t)
}

pub fn children_map(rows: &[PsRow]) -> HashMap<u32, Vec<u32>> {
    let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
    for r in rows {
        map.entry(r.ppid).or_default().push(r.pid);
    }
    map
}

/// Every descendant of `root` (breadth first, root excluded).
pub fn descendants(root: u32, children: &HashMap<u32, Vec<u32>>) -> Vec<u32> {
    let mut out = Vec::new();
    let mut seen = HashSet::from([root]);
    let mut queue = VecDeque::from([root]);
    while let Some(p) = queue.pop_front() {
        for c in children.get(&p).into_iter().flatten() {
            if seen.insert(*c) {
                out.push(*c);
                queue.push_back(*c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_lines_with_spaces_in_args() {
        let r = parse_row("  123     1  2048 /usr/bin/foo  a b").unwrap();
        assert_eq!((r.pid, r.ppid, r.rss_bytes), (123, 1, 2048 * 1024));
        assert_eq!(r.args, "/usr/bin/foo  a b");
        assert!(parse_row("garbage").is_none());
    }

    #[test]
    fn wine_names_come_from_the_windows_exe() {
        assert_eq!(
            display_name(r"wine64-preloader C:\Program Files (x86)\Steam\steamwebhelper.exe --type=renderer"),
            "steamwebhelper.exe"
        );
        assert_eq!(display_name(r"wine C:\windows\system32\services.exe"), "services.exe");
        assert_eq!(display_name("/opt/wine/bin/wineserver -f -p"), "wineserver");
        assert_eq!(display_name("/usr/bin/sandbox-exec -f x.sb wine"), "sandbox-exec");
        assert!(is_wineserver("/opt/wine/bin/wineserver -f"));
        assert!(!is_wineserver("/opt/wine/bin/wine64"));
    }

    #[test]
    fn wine_processes_are_recognized() {
        assert!(looks_like_wine(r"C:\windows\system32\services.exe"));
        assert!(looks_like_wine(r"C:\Program Files (x86)\Steam\steam.exe -silent"));
        assert!(looks_like_wine("/opt/rt/bin/wine64-preloader /opt/rt/bin/wine cmd"));
        assert!(looks_like_wine("/opt/rt/bin/wine winecfg"));
        assert!(!looks_like_wine("/opt/rt/bin/wineserver -f"));
        assert!(!looks_like_wine("/bin/zsh"));
        assert!(!looks_like_wine("C:"));
    }

    #[test]
    fn cwd_of_self_matches_current_dir() {
        let here = std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        assert_eq!(cwd_of(std::process::id()), Some(here));
        assert_eq!(cwd_of(u32::MAX - 1), None);
    }

    #[test]
    fn owner_by_cwd_prefers_the_longest_prefix() {
        use std::path::PathBuf;
        let prefixes = vec![(PathBuf::from("/k/bottles/a/prefix"), 1), (PathBuf::from("/k/bottles/ab/prefix"), 2)];
        let cwd = PathBuf::from("/k/bottles/ab/prefix/drive_c/windows");
        assert_eq!(owner_by_cwd(&cwd, &prefixes), Some(&2));
        assert_eq!(owner_by_cwd(&PathBuf::from("/k/bottles/a/prefix/drive_c"), &prefixes), Some(&1));
        assert_eq!(owner_by_cwd(&PathBuf::from("/elsewhere"), &prefixes), None);
    }

    #[test]
    fn descendants_walks_the_tree() {
        let rows = vec![
            PsRow { pid: 10, ppid: 1, rss_bytes: 0, args: String::new() },
            PsRow { pid: 11, ppid: 10, rss_bytes: 0, args: String::new() },
            PsRow { pid: 12, ppid: 11, rss_bytes: 0, args: String::new() },
            PsRow { pid: 20, ppid: 1, rss_bytes: 0, args: String::new() },
        ];
        let map = children_map(&rows);
        assert_eq!(descendants(10, &map), vec![11, 12]);
        assert!(descendants(20, &map).is_empty());
    }
}
