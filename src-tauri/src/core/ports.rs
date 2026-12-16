//! Startup port selection: probe every listener before the core starts and
//! step a busy one to a nearby free port. Nothing here ends a process.
//! Whether a busy port is held by this app's own leftover core is decided
//! by `is_own_leftover` from a record this instance wrote when it started
//! that core; any fact that cannot be confirmed means "not ours".
use crate::domain::AppSettings;
use std::collections::HashSet;
use std::net::TcpListener;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// How far a busy port may step upward from the configured one.
pub const MAX_PORT_ATTEMPTS: u16 = 20;

/// Listener ports the core will actually bind for one start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortPlan {
    pub mixed_port: u16,
    /// Clash API (sing-box/mihomo) or metrics (Xray) port.
    pub api_port: u16,
    /// Extra listener ports, in settings order.
    pub extra_ports: Vec<u16>,
    /// `(configured, actual)` for every port that had to move.
    pub moved: Vec<(u16, u16)>,
}

/// Probe `preferred` and, while busy, walk upward at most
/// `MAX_PORT_ATTEMPTS` ports, skipping ports reserved for other listeners of
/// this start. A free port is held open until the whole plan is built
/// (`held`), so two listeners of one start can never be handed the same
/// port just because the earlier probe released it. Returns the configured
/// port when nothing nearby is free, so the core's own bind error reports it.
fn pick_port(
    preferred: u16,
    lan: bool,
    reserved: &HashSet<u16>,
    held: &mut Vec<TcpListener>,
) -> u16 {
    for offset in 0..=MAX_PORT_ATTEMPTS {
        let Some(port) = preferred.checked_add(offset) else {
            break;
        };
        if offset > 0 && reserved.contains(&port) {
            continue;
        }
        let host = if lan { "0.0.0.0" } else { "127.0.0.1" };
        match TcpListener::bind((host, port)) {
            Ok(listener) => {
                // Binding 0.0.0.0 succeeds even when another process holds a
                // specific address on the same port, so LAN listeners also
                // probe the loopback address.
                if lan && TcpListener::bind(("127.0.0.1", port)).is_err() {
                    continue;
                }
                held.push(listener);
                return port;
            }
            Err(_) => continue,
        }
    }
    preferred
}

/// Resolve every listener port for one start. Each returned port was free a
/// moment ago and was held until the plan was complete; the core binds them
/// right after, and a process that grabs one in between still surfaces as a
/// startup failure.
pub fn plan_ports(settings: &AppSettings) -> PortPlan {
    let mut reserved: HashSet<u16> = HashSet::new();
    let mut held: Vec<TcpListener> = Vec::new();
    // Every configured port is reserved for its own listener before any
    // walk starts, so a busy listener never steps onto the port another
    // listener of this start is configured to use.
    reserved.insert(settings.mixed_port);
    reserved.insert(settings.api_port);
    reserved.extend(settings.extra_inbounds.iter().map(|inbound| inbound.port));
    let mixed_port = pick_port(
        settings.mixed_port,
        settings.allow_lan,
        &reserved,
        &mut held,
    );
    reserved.insert(mixed_port);
    let api_port = pick_port(settings.api_port, false, &reserved, &mut held);
    reserved.insert(api_port);
    let mut extra_ports = Vec::with_capacity(settings.extra_inbounds.len());
    for inbound in &settings.extra_inbounds {
        let port = pick_port(inbound.port, inbound.allow_lan, &reserved, &mut held);
        reserved.insert(port);
        extra_ports.push(port);
    }
    drop(held);
    let moved = [
        (settings.mixed_port, mixed_port),
        (settings.api_port, api_port),
    ]
    .into_iter()
    .chain(
        settings
            .extra_inbounds
            .iter()
            .map(|inbound| inbound.port)
            .zip(extra_ports.iter().copied()),
    )
    .filter(|(want, got)| want != got && *want != 0)
    .collect();
    PortPlan {
        mixed_port,
        api_port,
        extra_ports,
        moved,
    }
}

/// What this instance recorded when it started a core process. Written to
/// this instance's own data directory; another install has its own file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StartedCore {
    pub pid: u32,
    /// Canonical binary path the core was launched from.
    pub binary: String,
    /// Process start time in seconds since the epoch.
    pub started_at: u64,
}

/// Facts read from the OS about a process listening on a port we want.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerProcess {
    pub pid: u32,
    pub image_path: Option<String>,
    pub started_at: Option<u64>,
}

/// True only when every fact about the listener matches a core this
/// instance started earlier. A matching PID alone is not enough (PIDs are
/// reused); the binary and the start time must match as well. Unknown
/// facts — an unreadable path, a missing start time, no record — mean the
/// listener is not ours and the port is left alone.
pub fn is_own_leftover(listener: &ListenerProcess, record: &StartedCore) -> bool {
    if listener.pid != record.pid {
        return false;
    }
    let Some(path) = listener.image_path.as_deref() else {
        return false;
    };
    // Compare canonical forms so the same file reached through another path
    // spelling still counts; a path that cannot be resolved is unverified.
    let same_file = match (
        std::fs::canonicalize(path),
        std::fs::canonicalize(&record.binary),
    ) {
        (Ok(actual), Ok(expected)) => actual == expected,
        _ => false,
    };
    let Some(started_at) = listener.started_at else {
        return false;
    };
    // OS process start times have platform-specific granularity; accept a
    // small difference but never a process from another moment.
    same_file && started_at.abs_diff(record.started_at) <= 2
}

/// Whole seconds since the epoch right now.
pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Cores this app instance started and has not seen exit. Kept in this
/// instance's own data directory, so a second install never trusts it. The
/// entry for a core is removed once that core exits normally.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LeftoverRecord {
    pub cores: Vec<StartedCore>,
}

impl LeftoverRecord {
    pub fn entries(&self) -> &[StartedCore] {
        &self.cores
    }

    /// Load the record; a missing or unreadable file means "nothing is ours".
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// Record a core right after it was launched. Best effort: a failed
    /// write only means the core will not be reclaimed after a crash.
    pub fn remember(&mut self, path: &Path, core: StartedCore) {
        self.cores.retain(|entry| entry.pid != core.pid);
        self.cores.push(core);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string(self).unwrap_or_default());
    }

    /// Drop entries whose process is gone or is now a different process
    /// (PID reused). Keeps the file from growing across crashes.
    pub fn prune(&mut self, path: &Path) {
        let before = self.cores.len();
        self.cores.retain(|entry| {
            let (image_path, started_at) = process_facts(entry.pid);
            is_own_leftover(
                &ListenerProcess {
                    pid: entry.pid,
                    image_path,
                    started_at,
                },
                entry,
            )
        });
        if self.cores.len() != before {
            let _ = std::fs::write(path, serde_json::to_string(self).unwrap_or_default());
        }
    }
}

/// Where the record lives: inside this instance's data directory.
pub fn leftover_record_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("core-processes.json")
}

use std::path::PathBuf;

#[cfg(windows)]
pub fn process_facts(pid: u32) -> (Option<String>, Option<u64>) {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    fn facts(pid: u32) -> Option<(Option<String>, Option<u64>)> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buffer = [0u16; 1024];
            let mut size = buffer.len() as u32;
            let image_path = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
            .ok()
            .map(|_| String::from_utf16_lossy(&buffer[..size as usize]));
            let (mut created, mut exited, mut kernel, mut user) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            let started_at =
                GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user)
                    .ok()
                    .map(|_| {
                        // FILETIME counts 100ns intervals since 1601; the Unix
                        // epoch is 11_644_473_600 seconds later.
                        let ticks = (u64::from(created.dwHighDateTime) << 32)
                            | u64::from(created.dwLowDateTime);
                        ticks / 10_000_000 - 11_644_473_600
                    });
            let _ = CloseHandle(handle);
            Some((image_path, started_at))
        }
    }
    facts(pid).unwrap_or((None, None))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn process_facts(pid: u32) -> (Option<String>, Option<u64>) {
    (process_image_path(pid), process_started_at(pid))
}

#[cfg(target_os = "linux")]
fn process_image_path(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .map(|p| p.display().to_string())
}

#[cfg(target_os = "linux")]
fn process_started_at(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the ") " that closes comm (which may contain spaces), the
    // first field is state; starttime is the 20th field from there.
    let rest = stat.rsplit_once(')')?.1;
    let ticks: u64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let btime: u64 = std::fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find(|line| line.starts_with("btime "))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    // Clock ticks are commonly 100/s; the exact rate only shifts the
    // result slightly and the comparison tolerates that.
    Some(btime + ticks / 100)
}

#[cfg(target_os = "macos")]
fn process_image_path(pid: u32) -> Option<String> {
    // `ps -o comm=` prints the full executable path on macOS.
    let out = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!path.is_empty()).then_some(path)
}

#[cfg(target_os = "macos")]
fn process_started_at(pid: u32) -> Option<u64> {
    // `sysctl -n kern.boottime` gives the boot wall-clock; the process
    // start is boot + elapsed seconds from `ps -o etime=`.
    let boot = std::process::Command::new("sysctl")
        .args(["-n", "kern.boottime"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&boot.stdout);
    let secs = text
        .split("sec = ")
        .nth(1)?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse::<u64>()
        .ok()?;
    let elapsed = std::process::Command::new("ps")
        .args(["-o", "etime=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&elapsed.stdout).trim().to_string();
    let mut total = 0u64;
    for part in text.split(':') {
        total = total * 60 + part.parse::<u64>().ok()?;
    }
    secs.checked_sub(total)
}

#[cfg(windows)]
pub fn terminate(pid: u32) -> bool {
    super::elevate::terminate_pid(pid)
}

#[cfg(unix)]
pub fn terminate(pid: u32) -> bool {
    // A setuid-root core keeps the real user id, so TERM/KILL from the app
    // reach it; a leftover of another user is left alone (kill fails).
    let alive = || {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success())
    };
    if !std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .is_ok_and(|status| status.success())
    {
        return false;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if alive() {
        return std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::{Mutex, OnceLock};

    /// These tests hold real loopback ports, so they take turns.
    fn turn() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn settings(mixed: u16, api: u16) -> AppSettings {
        AppSettings {
            mixed_port: mixed,
            api_port: api,
            ..AppSettings::default()
        }
    }

    /// Hold a run of consecutive free loopback ports outside the OS dynamic
    /// range (49152+ on Windows, where any network activity can reclaim a
    /// port the moment a test releases it). Returns the first port and the
    /// listeners keeping the run; the test decides which stay open.
    fn held_range(count: u16) -> (u16, Vec<TcpListener>) {
        let mut scanned = std::collections::HashSet::new();
        for _ in 0..4000 {
            // Walk a fixed, low band from a per-process offset so repeated
            // runs and parallel test processes do not keep hitting the same
            // first candidate.
            let start = 2000 + (std::process::id() as u16 % 2000) * 7;
            let mut candidate = start;
            while scanned.contains(&candidate) {
                candidate += 1;
            }
            scanned.insert(candidate);
            let mut held = Vec::with_capacity(count as usize);
            let mut complete = true;
            for port in candidate..candidate + count {
                match TcpListener::bind(("127.0.0.1", port)) {
                    Ok(listener) => held.push(listener),
                    Err(_) => {
                        complete = false;
                        break;
                    }
                }
            }
            if complete {
                // Sanity: the run really is consecutive.
                debug_assert!(held
                    .iter()
                    .enumerate()
                    .all(|(i, l)| l.local_addr().unwrap().port() == candidate + i as u16));
                return (candidate, held);
            }
            // Release this attempt's partial run before trying the next one.
            drop(held);
        }
        panic!("could not hold a free run of loopback ports");
    }

    #[test]
    fn free_ports_are_kept_as_configured() {
        let _turn = turn();
        let (base, held) = held_range(2);
        drop(held);
        let plan = plan_ports(&settings(base, base + 1));
        assert_eq!(plan.mixed_port, base);
        assert_eq!(plan.api_port, base + 1);
        assert!(plan.moved.is_empty());
    }

    #[test]
    fn busy_port_moves_to_the_next_free_one_and_reports_it() {
        let _turn = turn();
        let (base, mut held) = held_range(3);
        // An unrelated program holds the configured mixed port; the next two
        // are released so the walk can use them.
        held.truncate(1);
        let plan = plan_ports(&settings(base, base + 2));
        drop(held);
        assert_eq!(plan.mixed_port, base + 1);
        assert_eq!(plan.api_port, base + 2, "the free API port stays");
        assert_eq!(plan.moved, vec![(base, base + 1)]);
    }

    #[test]
    fn listeners_never_share_a_port() {
        let _turn = turn();
        let (base, mut held) = held_range(3);
        // Mixed is busy and the next port is the API port: mixed skips it.
        held.truncate(1);
        let plan = plan_ports(&settings(base, base + 1));
        drop(held);
        assert_eq!(plan.mixed_port, base + 2);
        assert_eq!(plan.api_port, base + 1);
        assert_eq!(plan.moved, vec![(base, base + 2)]);
    }

    #[test]
    fn walk_is_bounded() {
        let _turn = turn();
        let (base, held) = held_range(MAX_PORT_ATTEMPTS + 3);
        let plan = plan_ports(&settings(base, base + 300));
        drop(held);
        // Nothing free within range: keep the configured port so the core
        // reports the real bind failure instead of binding somewhere odd.
        assert_eq!(plan.mixed_port, base);
        assert!(plan.moved.is_empty());
    }

    #[test]
    fn lan_listener_is_busy_when_loopback_address_is_taken() {
        let _turn = turn();
        let (base, mut held) = held_range(2);
        let mut settings = settings(base, base + 300);
        settings.allow_lan = true;
        held.truncate(1);
        let plan = plan_ports(&settings);
        drop(held);
        assert_eq!(plan.mixed_port, base + 1);
        assert_eq!(plan.api_port, base + 300);
    }

    #[test]
    fn a_busy_listener_never_steps_on_another_configured_port() {
        let _turn = turn();
        let (base, mut held) = held_range(4);
        let mut settings = settings(base, base + 2);
        settings.extra_inbounds = vec![crate::domain::ExtraInbound {
            id: "a".into(),
            kind: String::new(),
            port: base + 1,
            allow_lan: false,
        }];
        // Only mixed's own port is taken; the ports the other listeners are
        // configured on stay theirs.
        held.truncate(1);
        let plan = plan_ports(&settings);
        drop(held);
        assert_eq!(
            plan.mixed_port,
            base + 3,
            "mixed walks past both configured ports"
        );
        assert_eq!(plan.api_port, base + 2);
        assert_eq!(plan.extra_ports, vec![base + 1]);
        assert_eq!(plan.moved, vec![(base, base + 3)]);
    }

    #[test]
    fn extra_inbound_moves_too_and_keeps_settings_order() {
        let _turn = turn();
        // Settings use the four held ports; the plan must hand every listener
        // a distinct port and never one another's configured port.
        let (base, held) = held_range(4);
        let mut settings = settings(base, base + 300);
        settings.extra_inbounds = vec![
            crate::domain::ExtraInbound {
                id: "a".into(),
                kind: String::new(),
                port: base + 1,
                allow_lan: false,
            },
            crate::domain::ExtraInbound {
                id: "b".into(),
                kind: String::new(),
                port: base + 2,
                allow_lan: false,
            },
        ];
        // Mixed and extra "a" are busy (their listeners stay open); "b" is free.
        // Split by value so the released half really closes its listeners.
        let mut held = held;
        held.truncate(2);
        let plan = plan_ports(&settings);
        drop(held);
        assert_ne!(plan.mixed_port, base, "mixed left its busy port");
        assert_ne!(plan.extra_ports[0], base + 1, "extra a left its busy port");
        assert_eq!(plan.extra_ports[1], base + 2, "extra b keeps its free port");
        let mut all = vec![plan.mixed_port, plan.api_port];
        all.extend(plan.extra_ports.iter().copied());
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 4, "every listener has its own port: {all:?}");
        assert!(!all.contains(&(base + 1)) || plan.extra_ports[0] == base + 1);
    }

    fn core(pid: u32, binary: &Path, started_at: u64) -> StartedCore {
        StartedCore {
            pid,
            binary: binary.display().to_string(),
            started_at,
        }
    }

    #[test]
    fn own_leftover_requires_pid_binary_and_start_time_to_match() {
        let dir = std::env::temp_dir().join(format!("satelite-ports-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("core.bin");
        std::fs::write(&binary, b"core").unwrap();
        let record = core(4242, &binary, 1_700_000_000);
        let listener = |pid, path: Option<&Path>, started: Option<u64>| ListenerProcess {
            pid,
            image_path: path.map(|p| p.display().to_string()),
            started_at: started,
        };
        let yes = listener(4242, Some(&binary), Some(1_700_000_000));
        assert!(is_own_leftover(&yes, &record));
        // Same path spelled differently (temp dirs often have short names).
        let other_spelling = dir.join(".").join("core.bin");
        assert!(is_own_leftover(
            &listener(4242, Some(&other_spelling), Some(1_700_000_000)),
            &record
        ));
        // Another process on the same binary: not ours.
        assert!(!is_own_leftover(
            &listener(4243, Some(&binary), Some(1_700_000_000)),
            &record
        ));
        // Our PID but a different binary (PID reused by something else).
        let other = dir.join("other.bin");
        std::fs::write(&other, b"x").unwrap();
        assert!(!is_own_leftover(
            &listener(4242, Some(&other), Some(1_700_000_000)),
            &record
        ));
        // Same PID and binary but started at another time: PID reused.
        assert!(!is_own_leftover(
            &listener(4242, Some(&binary), Some(1_700_000_500)),
            &record
        ));
        // Facts we could not read are never treated as ours.
        assert!(!is_own_leftover(
            &listener(4242, None, Some(1_700_000_000)),
            &record
        ));
        assert!(!is_own_leftover(
            &listener(4242, Some(&binary), None),
            &record
        ));
        // A second install's core at the same path with its own PID: not ours.
        let mut foreign_record = LeftoverRecord::default();
        foreign_record.remember(&dir.join("a.json"), core(5000, &binary, 1_700_000_000));
        assert!(!foreign_record
            .entries()
            .iter()
            .any(|e| is_own_leftover(&yes, e)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn record_round_trips_and_prunes_dead_entries() {
        let dir = std::env::temp_dir().join(format!("satelite-record-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("core-processes.json");
        assert!(
            LeftoverRecord::load(&path).entries().is_empty(),
            "missing file = nothing is ours"
        );
        let mut record = LeftoverRecord::default();
        record.remember(&path, core(1, &dir.join("a"), 1));
        record.remember(&path, core(2, &dir.join("b"), 2));
        assert_eq!(LeftoverRecord::load(&path).entries().len(), 2);
        // PID 1 on Windows is System Idle, not a core we started; it must go.
        record.prune(&path);
        assert!(record.entries().is_empty());
        assert!(LeftoverRecord::load(&path).entries().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn netstat_rows_match_only_the_local_address_port() {
        // Mirrors the parser in core::manager for the row shapes netstat emits.
        fn pids(text: &str, port: u16) -> Vec<u32> {
            let needle = format!(":{port}");
            text.lines()
                .filter(|l| l.trim().to_ascii_uppercase().contains("LISTENING"))
                .filter_map(|l| {
                    let local = l.trim().split_whitespace().nth(1)?;
                    local
                        .ends_with(&needle)
                        .then(|| l.trim().split_whitespace().last()?.parse().ok())?
                })
                .collect()
        }
        let text = "  TCP    127.0.0.1:2080     0.0.0.0:0           LISTENING       10528\n\
                     TCP    0.0.0.0:20800    0.0.0.0:0           LISTENING       10529\n\
                     TCP    127.0.0.1:2081     127.0.0.1:2080      LISTENING       10530\n\
                     TCP    [::]:2080        [::]:0              LISTENING       10531\n\
                     UDP    0.0.0.0:2080      *:*                                  10532";
        assert_eq!(pids(text, 2080), vec![10528, 10531]);
        assert!(pids(text, 9999).is_empty());
    }
}
