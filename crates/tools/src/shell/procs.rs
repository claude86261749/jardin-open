//! Process trees from `/proc`: what the watchdog measures and what a kill stops.

use std::collections::HashMap;

/// `root` and all its descendants, parents before children.
pub fn tree(root: i32) -> Vec<i32> {
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    if let Ok(dir) = std::fs::read_dir("/proc") {
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
                continue;
            };
            if let Some(ppid) =
                stat_fields(pid).and_then(|f| f.get(1).and_then(|p| p.parse::<i32>().ok()))
            {
                children.entry(ppid).or_default().push(pid);
            }
        }
    }
    let mut out = Vec::new();
    let mut todo = vec![root];
    while let Some(p) = todo.pop() {
        out.push(p);
        if let Some(c) = children.get(&p) {
            todo.extend(c);
        }
    }
    out
}

/// The fields of `/proc/<pid>/stat` after the command name (which may hold spaces and
/// parentheses): state, ppid, ...
fn stat_fields(pid: i32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let close = raw.iter().rposition(|b| *b == b')')?;
    let rest = String::from_utf8_lossy(&raw[close + 1..]).into_owned();
    Some(rest.split_whitespace().map(str::to_string).collect())
}

/// Private resident memory (bytes) and CPU seconds (with reaped children) of the processes.
/// Shared pages (libraries, the program itself) would count once per process, so they don't.
pub fn usage(pids: &[i32]) -> (u64, f64) {
    let page = rustix::param::page_size() as u64;
    let tick = rustix::param::clock_ticks_per_second() as f64;
    let (mut rss, mut cpu) = (0u64, 0.0f64);
    for &p in pids {
        let Ok(statm) = std::fs::read_to_string(format!("/proc/{p}/statm")) else {
            continue;
        };
        let f: Vec<u64> = statm
            .split_whitespace()
            .filter_map(|x| x.parse().ok())
            .collect();
        let Some(fields) = stat_fields(p) else {
            continue;
        };
        if f.len() < 3 || fields.len() < 15 {
            continue;
        }
        rss += f[1].saturating_sub(f[2]) * page;
        // utime stime cutime cstime
        let ticks: u64 = fields[11..15]
            .iter()
            .filter_map(|x| x.parse::<u64>().ok())
            .sum();
        cpu += ticks as f64 / tick;
    }
    (rss, cpu)
}

/// SIGKILL to the process and all its descendants, children first.
pub fn kill_tree(root: i32) {
    for p in tree(root).into_iter().rev() {
        if let Some(pid) = rustix::process::Pid::from_raw(p) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process() {
        let me = std::process::id() as i32;
        assert_eq!(tree(me)[0], me);
        let (rss, cpu) = usage(&[me]);
        assert!(rss > 0 && cpu >= 0.0);
    }
}
