use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::config::Config;

use super::models::{
    DiskInfo, DiskUsage, HostMetricsInfo, HostMetricsStatus, NetworkMetricsStatus,
    ProcessMetricsStatus,
};

#[derive(Debug, Clone, Copy)]
struct CpuSample {
    idle: u64,
    total: u64,
}

#[derive(Debug, Clone, Copy)]
struct NetworkSample {
    rx_bytes: u64,
    tx_bytes: u64,
    timestamp: Instant,
}

#[derive(Debug, Default)]
pub struct HostSampler {
    cpu: Option<CpuSample>,
    process: Option<(Instant, u64)>,
    network: Option<NetworkSample>,
}

impl HostSampler {
    pub fn sample(&mut self, config: &Config, metrics_db_path: &Path) -> HostMetricsStatus {
        let timestamp = chrono::Utc::now().timestamp();
        let cpu_percent = read_cpu_sample().and_then(|next| {
            let percent = self.cpu.and_then(|prev| cpu_percent(prev, next));
            self.cpu = Some(next);
            percent
        });
        let mem = read_meminfo();
        let network_raw = read_network_totals().map(|(rx_bytes, tx_bytes)| NetworkSample {
            rx_bytes,
            tx_bytes,
            timestamp: Instant::now(),
        });
        let (rx_bytes_per_sec, tx_bytes_per_sec) = match (self.network, network_raw) {
            (Some(prev), Some(next)) if next.timestamp > prev.timestamp => {
                let secs = next.timestamp.duration_since(prev.timestamp).as_secs_f64();
                self.network = Some(next);
                (
                    next.rx_bytes
                        .checked_sub(prev.rx_bytes)
                        .map(|n| n as f64 / secs),
                    next.tx_bytes
                        .checked_sub(prev.tx_bytes)
                        .map(|n| n as f64 / secs),
                )
            }
            (_, Some(next)) => {
                self.network = Some(next);
                (None, None)
            }
            _ => (None, None),
        };
        let (tcp_established, tcp_time_wait) = read_tcp_sockstat();
        let (load_1, load_5, load_15) = read_loadavg();

        HostMetricsStatus {
            timestamp,
            uptime_secs: read_uptime_secs(),
            cpu_percent,
            load_1,
            load_5,
            load_15,
            memory_used_bytes: mem
                .as_ref()
                .and_then(|m| m.mem_total.checked_sub(m.mem_available)),
            memory_total_bytes: mem.as_ref().map(|m| m.mem_total),
            memory_available_bytes: mem.as_ref().map(|m| m.mem_available),
            swap_used_bytes: mem
                .as_ref()
                .and_then(|m| m.swap_total.checked_sub(m.swap_free)),
            swap_total_bytes: mem.as_ref().map(|m| m.swap_total),
            disks: read_disk_usage(config, metrics_db_path),
            network: NetworkMetricsStatus {
                rx_bytes_per_sec,
                tx_bytes_per_sec,
                tcp_established,
                tcp_time_wait,
            },
            process: read_process_status(&mut self.process),
        }
    }
}

pub fn host_info(config: &Config, metrics_db_path: &Path) -> HostMetricsInfo {
    HostMetricsInfo {
        hostname: read_hostname(),
        os_name: read_os_release_value("PRETTY_NAME").or_else(|| read_os_release_value("NAME")),
        os_version: read_os_release_value("VERSION"),
        kernel_version: read_command_stdout("uname", &["-r"]),
        arch: std::env::consts::ARCH.to_string(),
        cpu_brand: read_cpu_brand(),
        cpu_cores: std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
        memory_total_bytes: read_meminfo().map(|m| m.mem_total),
        disks: read_disk_usage(config, metrics_db_path)
            .into_iter()
            .map(|disk| DiskInfo {
                name: disk.label,
                mount_point: disk.mount_point,
                total_bytes: disk.total_bytes,
            })
            .collect(),
    }
}

#[derive(Debug, Clone)]
struct MemInfo {
    mem_total: u64,
    mem_available: u64,
    swap_total: u64,
    swap_free: u64,
}

fn read_cpu_sample() -> Option<CpuSample> {
    let content = std::fs::read_to_string("/proc/stat").ok()?;
    let line = content.lines().next()?;
    let values = line
        .split_whitespace()
        .skip(1)
        .filter_map(|value| value.parse::<u64>().ok())
        .collect::<Vec<_>>();
    if values.len() < 4 {
        return None;
    }
    let idle = values.get(3).copied().unwrap_or(0) + values.get(4).copied().unwrap_or(0);
    // guest and guest_nice are included in user and nice.
    let total = values.iter().take(8).copied().sum();
    Some(CpuSample { idle, total })
}

fn cpu_percent(prev: CpuSample, next: CpuSample) -> Option<f64> {
    let total_delta = next.total.checked_sub(prev.total)?;
    let idle_delta = next.idle.checked_sub(prev.idle)?;
    if total_delta == 0 {
        return None;
    }
    Some(
        ((total_delta.saturating_sub(idle_delta)) as f64 * 100.0 / total_delta as f64)
            .clamp(0.0, 100.0),
    )
}

fn read_meminfo() -> Option<MemInfo> {
    let content = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut values = HashMap::new();
    for line in content.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let kb = rest
            .split_whitespace()
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        values.insert(key.to_string(), kb.saturating_mul(1024));
    }
    Some(MemInfo {
        mem_total: *values.get("MemTotal")?,
        mem_available: values
            .get("MemAvailable")
            .copied()
            .or_else(|| values.get("MemFree").copied())?,
        swap_total: values.get("SwapTotal").copied().unwrap_or(0),
        swap_free: values.get("SwapFree").copied().unwrap_or(0),
    })
}

fn read_network_totals() -> Option<(u64, u64)> {
    let content = std::fs::read_to_string("/proc/net/dev").ok()?;
    let mut rx = 0_u64;
    let mut tx = 0_u64;
    for line in content.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        if iface.trim() == "lo" {
            continue;
        }
        let values = rest
            .split_whitespace()
            .filter_map(|value| value.parse::<u64>().ok())
            .collect::<Vec<_>>();
        if values.len() >= 16 {
            rx = rx.saturating_add(values[0]);
            tx = tx.saturating_add(values[8]);
        }
    }
    Some((rx, tx))
}

fn tcp_established(snmp: &str) -> Option<u64> {
    let mut tcp = snmp.lines().filter(|l| l.starts_with("Tcp:"));
    let index = tcp
        .next()?
        .split_whitespace()
        .position(|s| s == "CurrEstab")?;
    tcp.next()?.split_whitespace().nth(index)?.parse().ok()
}

fn read_tcp_sockstat() -> (Option<u64>, Option<u64>) {
    let established = std::fs::read_to_string("/proc/net/snmp")
        .ok()
        .and_then(|s| tcp_established(&s));
    let time_wait = std::fs::read_to_string("/proc/net/sockstat")
        .ok()
        .and_then(|s| {
            let mut fields = s
                .lines()
                .find(|l| l.starts_with("TCP:"))?
                .split_whitespace();
            fields.find(|v| *v == "tw")?;
            fields.next()?.parse().ok()
        });
    (established, time_wait)
}

fn read_loadavg() -> (Option<f64>, Option<f64>, Option<f64>) {
    let content = match std::fs::read_to_string("/proc/loadavg") {
        Ok(content) => content,
        Err(_) => return (None, None, None),
    };
    let values = content
        .split_whitespace()
        .take(3)
        .map(|value| value.parse::<f64>().ok())
        .collect::<Vec<_>>();
    (
        values.first().copied().flatten(),
        values.get(1).copied().flatten(),
        values.get(2).copied().flatten(),
    )
}

fn read_uptime_secs() -> Option<u64> {
    let content = std::fs::read_to_string("/proc/uptime").ok()?;
    let raw = content.split_whitespace().next()?;
    raw.parse::<f64>().ok().map(|value| value.max(0.0) as u64)
}

fn read_process_status(baseline: &mut Option<(Instant, u64)>) -> ProcessMetricsStatus {
    let mut cpu_percent = None;
    let mut uptime_secs = None;
    // SAFETY: sysconf has no pointer arguments. A non-positive result is unknown.
    #[cfg(unix)]
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    #[cfg(not(unix))]
    let hz = 0;
    if hz > 0
        && let Some((ticks, start)) = std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|s| process_ticks(&s))
    {
        let now = Instant::now();
        uptime_secs = read_uptime_secs().map(|secs| secs.saturating_sub(start / hz as u64));
        if let Some((prev, old)) = baseline.replace((now, ticks))
            && now > prev
            && ticks >= old
        {
            cpu_percent = Some(
                (ticks - old) as f64 * 100.0 / hz as f64 / now.duration_since(prev).as_secs_f64(),
            );
        }
    }
    let open_fds = std::fs::read_dir("/proc/self/fd")
        .ok()
        .map(|entries| entries.count() as u64);
    let max_fds = crate::fd::soft_limit();
    let fd_usage_percent = match (open_fds, max_fds) {
        (Some(open), Some(max)) if max > 0 => Some(open as f64 * 100.0 / max as f64),
        _ => None,
    };
    let (threads, rss_bytes) = read_self_status();
    ProcessMetricsStatus {
        open_fds,
        max_fds,
        fd_usage_percent,
        threads,
        rss_bytes,
        cpu_percent,
        uptime_secs,
    }
}

fn read_self_status() -> (Option<u64>, Option<u64>) {
    let content = match std::fs::read_to_string("/proc/self/status") {
        Ok(content) => content,
        Err(_) => return (None, None),
    };
    let mut threads = None;
    let mut rss_bytes = None;
    for line in content.lines() {
        if let Some(value) = line.strip_prefix("Threads:") {
            threads = value.trim().parse().ok();
        } else if let Some(value) = line.strip_prefix("VmRSS:") {
            rss_bytes = value
                .split_whitespace()
                .next()
                .and_then(|kb| kb.parse::<u64>().ok())
                .map(|kb| kb.saturating_mul(1024));
        }
    }
    (threads, rss_bytes)
}

fn process_ticks(stat: &str) -> Option<(u64, u64)> {
    // comm can contain spaces and parentheses. The first remaining field is 3.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let user: u64 = fields.nth(11)?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    Some((user.checked_add(system)?, fields.nth(6)?.parse().ok()?))
}

fn read_disk_usage(config: &Config, metrics_db_path: &Path) -> Vec<DiskUsage> {
    let paths = vec![
        ("root".to_string(), PathBuf::from("/")),
        ("business db".to_string(), config.database.path.clone()),
        ("metrics db".to_string(), metrics_db_path.to_path_buf()),
        (
            "logs".to_string(),
            crate::router_log::directory(&config.data_dir),
        ),
    ];
    let mut seen_mounts = HashSet::new();
    let mut disks: Vec<DiskUsage> = Vec::new();
    for (label, path) in paths {
        if let Some(mut usage) = disk_usage(&path) {
            if !seen_mounts.insert(usage.mount_point.clone()) {
                if let Some(existing) = disks
                    .iter_mut()
                    .find(|disk| disk.mount_point == usage.mount_point)
                {
                    existing.label = format!("{}, {label}", existing.label);
                }
                continue;
            }
            usage.label = label;
            disks.push(usage);
        }
    }
    disks
}

#[cfg(unix)]
fn disk_usage(path: &Path) -> Option<DiskUsage> {
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    let mut path = std::path::absolute(path).ok()?;
    while !path.exists() {
        if !path.pop() {
            return None;
        }
    }
    let mut mount = path.canonicalize().ok()?;
    let device = mount.metadata().ok()?.dev();
    while let Some(parent) = mount.parent() {
        if parent.metadata().ok()?.dev() != device {
            break;
        }
        mount = parent.to_owned();
    }
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut buf = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated and buf is read only after a successful call.
    let stat = unsafe {
        if libc::statvfs(path.as_ptr(), buf.as_mut_ptr()) != 0 {
            return None;
        }
        buf.assume_init()
    };
    Some(DiskUsage {
        label: String::new(),
        mount_point: mount.to_string_lossy().into_owned(),
        total_bytes: (stat.f_blocks as u64).saturating_mul(stat.f_frsize as u64),
        used_bytes: (stat.f_blocks.saturating_sub(stat.f_bfree) as u64)
            .saturating_mul(stat.f_frsize as u64),
    })
}
#[cfg(not(unix))]
fn disk_usage(_path: &Path) -> Option<DiskUsage> {
    None
}

fn read_hostname() -> Option<String> {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| read_command_stdout("hostname", &[]))
}

fn read_os_release_value(key: &str) -> Option<String> {
    let content = std::fs::read_to_string("/etc/os-release").ok()?;
    for line in content.lines() {
        let Some((line_key, value)) = line.split_once('=') else {
            continue;
        };
        if line_key == key {
            return Some(value.trim_matches('"').to_string());
        }
    }
    None
}

fn read_cpu_brand() -> Option<String> {
    let content = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    for line in content.lines() {
        if let Some(value) = line.strip_prefix("model name") {
            let name = value.trim_start_matches(':').trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn read_command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proc_fields_are_not_socket_inuse_or_naively_split() {
        assert_eq!(
            tcp_established("Tcp: InSegs CurrEstab ActiveOpens\nTcp: 100 7 35"),
            Some(7)
        );
        assert_eq!(
            process_ticks("1 (task ) name) S 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22"),
            Some((29, 22))
        );
    }
}
