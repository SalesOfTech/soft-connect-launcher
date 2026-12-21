//! On-demand diagnostics for this process and its own WebView2 subtree.
//! No process identifiers come from the webview. No polling thread or OS changes.
use serde_json::Value;

#[cfg(not(windows))]
pub fn snapshot() -> Result<Value, String> {
    Err("unsupported".into())
}

#[cfg(any(windows, test))]
mod sample {
    use serde_json::{json, Value};
    use std::collections::{BTreeMap, BTreeSet};
    use std::time::Duration;

    pub struct Process {
        pub pid: u32,
        pub created: u64,
        pub ticks: u64,
        pub bytes: usize,
    }

    pub struct Sample {
        pub processes: Vec<Process>,
        pub partial: bool,
    }

    // Only the app and chains consisting entirely of msedgewebview2.exe
    // are eligible. Creation times fence off old parents and recycled PIDs.
    pub fn subtree(
        root: Process,
        mut candidates: BTreeMap<u32, Vec<u32>>,
        cutoff: u64,
        mut inspect: impl FnMut(u32) -> Option<Process>,
    ) -> Sample {
        let mut seen = BTreeSet::from([root.pid]);
        let mut processes = vec![root];
        let mut partial = false;
        let mut cursor = 0;
        while cursor < processes.len() {
            let parent = &processes[cursor];
            let born = parent.created;
            let children = candidates.remove(&parent.pid).unwrap_or_default();
            for pid in children {
                if !seen.insert(pid) {
                    continue;
                }
                match inspect(pid) {
                    Some(child) if child.created >= born && child.created <= cutoff => {
                        processes.push(child);
                    }
                    _ => partial = true,
                }
            }
            cursor += 1;
        }
        // A request from a live webview should find at least its browser process.
        partial |= processes.len() == 1;
        processes[1..].sort_unstable_by_key(|p| p.pid);
        Sample { processes, partial }
    }

    pub fn report(now: &Sample, before: Option<(&Sample, Duration)>, cores: u32) -> Value {
        let baseline = before
            .filter(|(_, age)| !age.is_zero() && *age <= Duration::from_secs(30) && cores > 0);
        let mut bytes = 0_u64;
        let mut total = 0_f64;
        let mut partial = now.partial;
        let mut measured = false;
        let mut rows = Vec::with_capacity(now.processes.len());
        for (index, process) in now.processes.iter().enumerate() {
            let percent = baseline.and_then(|(old, age)| {
                let previous = old
                    .processes
                    .iter()
                    .find(|p| p.pid == process.pid && p.created == process.created)?;
                let elapsed = process.ticks.checked_sub(previous.ticks)?;
                // GetProcessTimes measures kernel + user time in 100 ns units.
                let available = age.as_secs_f64() * 10_000_000.0 * f64::from(cores);
                Some((elapsed as f64 * 100.0 / available).min(100.0))
            });
            if let Some(value) = percent {
                measured = true;
                total += value;
            } else if baseline.is_some() {
                partial = true;
            }
            bytes = bytes.saturating_add(process.bytes as u64);
            rows.push(json!({
                "pid": process.pid,
                "kind": if index == 0 { "app" } else { "webview2" },
                "cpuPercent": percent,
                "memoryBytes": process.bytes,
            }));
        }
        json!({
            "cpuPercent": measured.then_some(total.min(100.0)),
            "memoryBytes": bytes,
            "memoryType": "privateBytes",
            "partial": partial,
            "processes": rows,
        })
    }
}

#[cfg(windows)]
pub use win::snapshot;

#[cfg(windows)]
mod win {
    use super::{sample::*, Value};
    use std::collections::BTreeMap;
    use std::mem::size_of;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use windows::core::{Owned, HRESULT};
    use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, FILETIME};
    use windows::Win32::System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        SystemInformation::GetSystemTimePreciseAsFileTime,
        Threading::{
            GetActiveProcessorCount, GetProcessTimes, OpenProcess, ALL_PROCESSOR_GROUPS,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };

    fn ticks(t: FILETIME) -> u64 {
        (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
    }

    fn inspect(pid: u32) -> Option<Process> {
        let mut created = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let mut memory = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        // SAFETY: Owned closes only successfully opened real handles. The
        // counters argument points to an EX buffer and cb is its exact size.
        unsafe {
            let process =
                Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
            GetProcessTimes(*process, &mut created, &mut exit, &mut kernel, &mut user).ok()?;
            if !K32GetProcessMemoryInfo(*process, (&raw mut memory).cast(), memory.cb).as_bool() {
                return None;
            }
        }
        Some(Process {
            pid,
            created: ticks(created),
            ticks: ticks(kernel).saturating_add(ticks(user)),
            bytes: memory.PrivateUsage,
        })
    }

    fn candidates() -> windows::core::Result<BTreeMap<u32, Vec<u32>>> {
        let mut children = BTreeMap::<u32, Vec<u32>>::new();
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: The snapshot handle has one owner. Windows fills one sized
        // entry at a time. No command lines, paths or foreign handles are kept.
        unsafe {
            let snapshot = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
            Process32FirstW(*snapshot, &mut entry)?;
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or_default();
                if String::from_utf16_lossy(&entry.szExeFile[..end])
                    .eq_ignore_ascii_case("msedgewebview2.exe")
                {
                    children
                        .entry(entry.th32ParentProcessID)
                        .or_default()
                        .push(entry.th32ProcessID);
                }
                match Process32NextW(*snapshot, &mut entry) {
                    Ok(()) => {}
                    Err(err) if err.code() == HRESULT::from_win32(ERROR_NO_MORE_FILES.0) => break,
                    Err(err) => return Err(err),
                }
            }
        }
        Ok(children)
    }

    struct Cache {
        at: Instant,
        sample: Sample,
        result: Value,
    }

    pub fn snapshot() -> Result<Value, String> {
        static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
        let mut cache = CACHE.lock().map_err(|_| "unavailable")?;
        let now = Instant::now();
        if let Some(old) = cache.as_ref() {
            if now.duration_since(old.at) < Duration::from_secs(3) {
                return Ok(old.result.clone());
            }
        }
        let root = inspect(std::process::id()).ok_or("unavailable")?;
        // SAFETY: Neither Win32 query takes a pointer or a borrowed handle.
        let cutoff = ticks(unsafe { GetSystemTimePreciseAsFileTime() });
        let cores = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        let sample = subtree(root, candidates().unwrap_or_default(), cutoff, inspect);
        let previous = cache
            .as_ref()
            .map(|old| (&old.sample, now.duration_since(old.at)));
        let result = report(&sample, previous, cores);
        *cache = Some(Cache {
            at: now,
            sample,
            result: result.clone(),
        });
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::sample::*;
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn row(pid: u32, created: u64, ticks: u64) -> Process {
        Process {
            pid,
            created,
            ticks,
            bytes: 100,
        }
    }

    #[test]
    fn only_the_current_webview_tree_is_inspected() {
        let children = BTreeMap::from([
            (1, vec![2, 3, 5, 6]),
            (2, vec![4, 4]),
            (3, vec![7]),
            (88, vec![99]),
        ]);
        let mut inspected = vec![];
        let sample = subtree(row(1, 10, 0), children, 50, |pid| {
            inspected.push(pid);
            match pid {
                2 => Some(row(2, 20, 0)),
                3 => Some(row(3, 9, 0)), // older than current app
                4 => Some(row(4, 30, 0)),
                5 => None,                // exited or access denied
                6 => Some(row(6, 51, 0)), // PID reused since snapshot
                _ => panic!("not a descendant"),
            }
        });
        assert_eq!(inspected, [2, 3, 5, 6, 4]);
        assert!(sample.partial);
        assert_eq!(
            sample.processes.iter().map(|p| p.pid).collect::<Vec<_>>(),
            [1, 2, 4]
        );
    }

    #[test]
    fn cpu_requires_two_recent_samples_of_the_same_process() {
        let old = Sample {
            processes: vec![row(1, 1, 0), row(2, 2, 0)],
            partial: false,
        };
        let mut new = Sample {
            processes: vec![row(1, 1, 10_000_000), row(2, 2, 20_000_000)],
            partial: false,
        };
        let report_for = |sample: &Sample, seconds| {
            report(sample, Some((&old, Duration::from_secs(seconds))), 4)
        };
        assert!(report(&old, None, 4)["cpuPercent"].is_null());
        assert!(report_for(&new, 31)["cpuPercent"].is_null());
        let next = report_for(&new, 3);
        assert_eq!(next["cpuPercent"], 25.0);
        assert_eq!(next["memoryBytes"], 200);
        assert_eq!(next["memoryType"], "privateBytes");
        assert_eq!(next["processes"][0]["kind"], "app");
        assert_eq!(next["processes"][1]["kind"], "webview2");
        assert_eq!(next["partial"], false);
        new.processes[1].created += 1;
        let reused = report_for(&new, 3);
        assert!(reused["processes"][1]["cpuPercent"].is_null());
        assert_eq!(reused["partial"], true);
    }
}
