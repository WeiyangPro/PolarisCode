//! 远端服务器性能监视：采集命令、纯文本解析与前端状态机。
//!
//! SSH 执行在 [`crate::remote`] 中完成；本模块只处理可测试的纯逻辑。
//! 采集命令只读取 Linux `/proc` 与常见 POSIX 工具，不执行任何用户输入。

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// 可选采样间隔（秒）。
pub const MONITOR_INTERVALS: [u64; 5] = [1, 5, 15, 30, 60];
/// 默认采样间隔；一次性 exec 方案比 FileTerm 的常驻采集略保守。
pub const DEFAULT_MONITOR_INTERVAL_SECS: u64 = 5;
/// 网络历史最多保留的点数。
pub const HISTORY_LIMIT: usize = 600;
/// 网络图显示的点数。
pub const CHART_POINTS: usize = 64;
/// 单次采集超时。
pub const MONITOR_TIMEOUT: Duration = Duration::from_secs(4);
/// 采集输出上限。
pub const MAX_MONITOR_OUTPUT: usize = 256 * 1024;
/// 采集已经真正开始后的看门狗；worker 自己的 exec 超时通常更早触发。
const UI_IN_FLIGHT_TIMEOUT: Duration = Duration::from_secs(10);
/// 请求还在 worker 队列中（可能排在大文件传输后面）的等待上限。
const QUEUED_MONITOR_TIMEOUT: Duration = Duration::from_secs(300);
/// 连续失败上限。
const MAX_FAILURES: u32 = 5;
/// 每次失败后的等待时间（秒）。
const RETRY_DELAYS: [u64; 5] = [2, 5, 10, 20, 30];

/// 采集脚本的块标记前缀。
pub const MARKER_PREFIX: &str = "@@ELYCODE_METRICS_";

/// 每次采集使用的唯一块标记。
pub fn marker_prefix() -> String {
    format!("{MARKER_PREFIX}{}_@@", crate::remote::monitor_nonce())
}

/// 一次只读采集命令；`prefix` 由调用方生成，函数会过滤成安全的 shell 字面量。
pub fn monitor_command(prefix: &str) -> String {
    let prefix: String = prefix
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '@' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!(
        r#"LC_ALL=C; export LC_ALL
p='{prefix}'
printf '%sPLATFORM\n' "$p"
uname -s 2>/dev/null || printf 'unknown\n'
printf '%sHOST\n' "$p"
(hostname 2>/dev/null || uname -n 2>/dev/null || printf 'unknown\n')
printf '%sNCPU\n' "$p"
(getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null || grep -c '^processor' /proc/cpuinfo 2>/dev/null || printf '1\n')
printf '%sCPU\n' "$p"
(head -n 1 /proc/stat 2>/dev/null)
printf '%sMEM\n' "$p"
(grep -E '^(MemTotal|MemAvailable|MemFree|Buffers|Cached|SReclaimable|Slab|SwapTotal|SwapFree):' /proc/meminfo 2>/dev/null)
printf '%sLOAD\n' "$p"
(cat /proc/loadavg 2>/dev/null)
printf '%sUPTIME\n' "$p"
(cut -d' ' -f1 /proc/uptime 2>/dev/null)
printf '%sDISK\n' "$p"
(df -Pk / 2>/dev/null | tail -n +2 | head -n 1)
printf '%sNET\n' "$p"
(cat /proc/net/dev 2>/dev/null)
printf '%sPROC\n' "$p"
(ps -eo pid=,rss=,pcpu=,comm= 2>/dev/null)
printf '%sEND\n' "$p"
exit 0
"#
    )
}

/// 监控采集错误；UI 只展示 [`Self::user_message`]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MonitorError {
    /// 目标不支持采集（不是 Linux，或远端缺少 POSIX 工具）。
    Unsupported(String),
    /// SSH 已断开。
    Disconnected(String),
    /// 采集超时。
    Timeout,
    /// 远端命令失败。
    Command(String),
    /// 没有输出。
    NoOutput,
}

impl MonitorError {
    /// 适合直接显示的中文说明。
    pub fn user_message(&self) -> String {
        match self {
            Self::Unsupported(message) | Self::Disconnected(message) | Self::Command(message) => {
                message.clone()
            }
            Self::Timeout => "采集命令超时".to_string(),
            Self::NoOutput => "远端没有返回监控数据".to_string(),
        }
    }
}

/// CPU 原始计数器（`/proc/stat`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuCounters {
    pub total: u64,
    pub idle: u64,
}

/// `/proc/meminfo` 的原始值，单位 KiB。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryCounters {
    pub total_kib: u64,
    pub available_kib: u64,
    pub free_kib: u64,
    pub buffers_kib: u64,
    pub cached_kib: u64,
    pub sreclaimable_kib: u64,
    pub slab_kib: u64,
    pub swap_total_kib: u64,
    pub swap_free_kib: u64,
}

/// 根文件系统的容量。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskUsage {
    pub filesystem: String,
    pub mount: String,
    pub total_kib: u64,
    pub used_kib: u64,
    pub available_kib: u64,
}

/// 一个进程的采样。
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub rss_kib: u64,
    pub cpu_percent: f32,
    pub command: String,
}

/// 一次原始采集结果，供状态机计算差分。
#[derive(Clone, Debug, PartialEq)]
pub struct RawMetrics {
    pub platform: String,
    pub hostname: String,
    pub cpu_count: u32,
    pub cpu: Option<CpuCounters>,
    pub memory: Option<MemoryCounters>,
    pub load: Option<[f32; 3]>,
    pub uptime_secs: Option<u64>,
    pub disk: Option<DiskUsage>,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub processes: Vec<ProcessInfo>,
    /// 目标只有部分指标（例如 macOS/BSD 只能拿到 df/ps）。
    pub partial: bool,
}

impl RawMetrics {
    fn has_data(&self) -> bool {
        self.cpu.is_some()
            || self.memory.is_some()
            || self.disk.is_some()
            || self.load.is_some()
            || self.net_rx_bytes > 0
            || self.net_tx_bytes > 0
            || !self.processes.is_empty()
    }
}

/// 内存分段视图。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryView {
    pub total_kib: u64,
    pub available_kib: u64,
    pub used_kib: u64,
    pub app_kib: u64,
    pub cache_kib: u64,
    pub kernel_kib: u64,
}

/// 已用/总量视图，用于交换和磁盘。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageView {
    pub used_kib: u64,
    pub total_kib: u64,
    pub available_kib: u64,
}

impl UsageView {
    /// 0..1 的使用比例；总量为 0 时为 0。
    pub fn share(&self) -> f32 {
        if self.total_kib == 0 {
            0.0
        } else {
            (self.used_kib as f64 / self.total_kib as f64).clamp(0.0, 1.0) as f32
        }
    }
}

/// 状态机算出的可视化指标。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MetricsView {
    pub platform: String,
    pub hostname: String,
    pub partial: bool,
    pub cpu_percent: Option<f32>,
    pub cpu_count: u32,
    pub load: Option<[f32; 3]>,
    pub uptime_secs: Option<u64>,
    pub memory: Option<MemoryView>,
    pub swap: Option<UsageView>,
    pub disk: Option<UsageView>,
    pub disk_mount: String,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    pub processes: Vec<ProcessInfo>,
}

/// 网络历史点；靠近断线/重试的样本在图里画断点。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NetPoint {
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub break_before: bool,
}

/// 监视器阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonitorPhase {
    #[default]
    NotStarted,
    Starting,
    Healthy,
    Stopped,
    Retrying,
    Failed,
    Disconnected,
    Unsupported,
}

impl MonitorPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::NotStarted => "监控未启动",
            Self::Starting => "正在启动监控",
            Self::Healthy => "监控中",
            Self::Stopped => "监控已停止",
            Self::Retrying => "正在恢复监控",
            Self::Failed => "监控恢复失败",
            Self::Disconnected => "监控已断开",
            Self::Unsupported => "当前目标无法采集监控数据",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::NotStarted => "未启动",
            Self::Starting => "启动中",
            Self::Healthy => "监控中",
            Self::Stopped => "已停止",
            Self::Retrying => "恢复中",
            Self::Failed => "恢复失败",
            Self::Disconnected => "已断开",
            Self::Unsupported => "不支持",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::NotStarted => "打开性能标签后将启动监控。",
            Self::Starting => "正在建立监控通道并等待有效数据。",
            Self::Healthy => "",
            Self::Stopped => "采集和自动重试已停止，点击右上角电源按钮可启动监控。",
            Self::Retrying => "仅恢复监控通道，不会主动重连 SSH 终端。",
            Self::Failed => "已用完本轮重试次数，可手动重试。",
            Self::Disconnected => "SSH 连接已断开，请重新打开远程窗口。",
            Self::Unsupported => "需要 Linux 的 /proc；SFTP 与终端不受影响。",
        }
    }
}

/// 远端性能状态机；UI 每秒调用一次 [`Self::tick`]。
#[derive(Debug)]
pub struct MonitorState {
    enabled: bool,
    ever_started: bool,
    phase: MonitorPhase,
    interval_secs: u64,
    failures: u32,
    seq: u64,
    in_flight: Option<(u64, Instant)>,
    in_flight_started: bool,
    next_at: Instant,
    previous: Option<RawMetrics>,
    previous_at: Option<Instant>,
    view: Option<MetricsView>,
    history: VecDeque<NetPoint>,
    last_error: Option<String>,
    last_sample_at: Option<Instant>,
}

impl Default for MonitorState {
    fn default() -> Self {
        Self::new()
    }
}

impl MonitorState {
    pub fn new() -> Self {
        Self {
            enabled: false,
            ever_started: false,
            phase: MonitorPhase::NotStarted,
            interval_secs: DEFAULT_MONITOR_INTERVAL_SECS,
            failures: 0,
            seq: 0,
            in_flight: None,
            in_flight_started: false,
            next_at: Instant::now(),
            previous: None,
            previous_at: None,
            view: None,
            history: VecDeque::with_capacity(HISTORY_LIMIT),
            last_error: None,
            last_sample_at: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn ever_started(&self) -> bool {
        self.ever_started
    }

    pub fn phase(&self) -> MonitorPhase {
        self.phase
    }

    pub fn interval_secs(&self) -> u64 {
        self.interval_secs
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }

    pub fn max_attempts(&self) -> u32 {
        MAX_FAILURES
    }

    pub fn view(&self) -> Option<&MetricsView> {
        self.view.as_ref()
    }

    pub fn history(&self) -> &VecDeque<NetPoint> {
        &self.history
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn start(&mut self, now: Instant) {
        self.enabled = true;
        self.ever_started = true;
        self.phase = MonitorPhase::Starting;
        self.failures = 0;
        self.in_flight = None;
        self.in_flight_started = false;
        self.previous = None;
        self.previous_at = None;
        self.next_at = now;
        self.last_error = None;
    }

    pub fn stop(&mut self, _now: Instant) {
        self.enabled = false;
        self.phase = MonitorPhase::Stopped;
        self.in_flight = None;
        self.in_flight_started = false;
    }

    pub fn retry(&mut self, now: Instant) {
        self.start(now);
    }

    pub fn set_interval(&mut self, secs: u64, now: Instant) {
        if MONITOR_INTERVALS.contains(&secs) {
            self.interval_secs = secs;
            if self.enabled {
                self.next_at = now + Duration::from_secs(secs);
            }
        }
    }

    /// 到点后返回新的请求序号；同一时刻最多一个请求在途。
    pub fn tick(&mut self, now: Instant) -> Option<u64> {
        if !self.enabled {
            return None;
        }
        if let Some((seq, started)) = self.in_flight {
            let limit = if self.in_flight_started {
                UI_IN_FLIGHT_TIMEOUT
            } else {
                QUEUED_MONITOR_TIMEOUT
            };
            if now.duration_since(started) >= limit {
                self.on_error(seq, MonitorError::Timeout, now);
            }
            return None;
        }
        if matches!(
            self.phase,
            MonitorPhase::Stopped
                | MonitorPhase::Failed
                | MonitorPhase::Disconnected
                | MonitorPhase::Unsupported
        ) {
            return None;
        }
        if now < self.next_at {
            return None;
        }
        self.seq = self.seq.wrapping_add(1);
        self.in_flight = Some((self.seq, now));
        self.in_flight_started = false;
        self.next_at = now + Duration::from_secs(self.interval_secs);
        Some(self.seq)
    }

    /// worker 真正开始执行采集时刷新在途计时，排队时间不计入 exec 超时。
    pub fn on_started(&mut self, seq: u64, now: Instant) {
        if self.in_flight.is_some_and(|(current, _)| current == seq) {
            self.in_flight = Some((seq, now));
            self.in_flight_started = true;
        }
    }

    pub fn on_connected(&mut self, now: Instant) {
        if self.enabled
            && matches!(
                self.phase,
                MonitorPhase::Starting | MonitorPhase::Retrying | MonitorPhase::Disconnected
            )
        {
            self.phase = MonitorPhase::Starting;
            self.next_at = now;
        }
    }

    pub fn on_disconnected(&mut self, _now: Instant) {
        if self.enabled {
            self.enabled = false;
            self.phase = MonitorPhase::Disconnected;
            self.in_flight = None;
            self.last_error = Some("SSH 连接已断开，请重新打开远程窗口".to_string());
        }
    }

    pub fn on_sample(&mut self, seq: u64, raw: RawMetrics, now: Instant) {
        if self.in_flight.is_none_or(|(current, _)| current != seq) {
            return;
        }
        self.in_flight = None;
        self.in_flight_started = false;

        let cpu_percent = match (self.previous.as_ref().and_then(|p| p.cpu), raw.cpu) {
            (Some(previous), Some(current)) => {
                let total = current.total.saturating_sub(previous.total);
                let idle = current.idle.saturating_sub(previous.idle);
                if total == 0 {
                    None
                } else {
                    Some((100.0 * (total.saturating_sub(idle)) as f64 / total as f64) as f32)
                }
            }
            _ => None,
        };
        let (rx_bps, tx_bps, break_before) = match (&self.previous, self.previous_at) {
            (Some(previous), Some(at)) => {
                let elapsed = now.duration_since(at).as_secs_f64().max(0.001);
                (
                    raw.net_rx_bytes.saturating_sub(previous.net_rx_bytes) as f64 / elapsed,
                    raw.net_tx_bytes.saturating_sub(previous.net_tx_bytes) as f64 / elapsed,
                    elapsed > (self.interval_secs as f64 * 2.5).max(3.0),
                )
            }
            _ => (0.0, 0.0, true),
        };

        let memory = raw.memory.map(|memory| {
            let cache = memory
                .buffers_kib
                .saturating_add(memory.cached_kib)
                .saturating_add(memory.sreclaimable_kib);
            let kernel = memory.slab_kib.saturating_sub(memory.sreclaimable_kib);
            let used = memory.total_kib.saturating_sub(memory.available_kib);
            let app = used.saturating_sub(cache.saturating_add(kernel));
            MemoryView {
                total_kib: memory.total_kib,
                available_kib: memory.available_kib,
                used_kib: used,
                app_kib: app,
                cache_kib: cache,
                kernel_kib: kernel,
            }
        });
        let swap = raw.memory.and_then(|memory| {
            (memory.swap_total_kib > 0).then_some(UsageView {
                used_kib: memory.swap_total_kib.saturating_sub(memory.swap_free_kib),
                total_kib: memory.swap_total_kib,
                available_kib: memory.swap_free_kib,
            })
        });
        let disk = raw.disk.as_ref().map(|disk| UsageView {
            used_kib: disk.used_kib,
            total_kib: disk.total_kib,
            available_kib: disk.available_kib,
        });

        self.history.push_back(NetPoint {
            rx_bps,
            tx_bps,
            break_before,
        });
        while self.history.len() > HISTORY_LIMIT {
            self.history.pop_front();
        }
        self.view = Some(MetricsView {
            platform: raw.platform.clone(),
            hostname: raw.hostname.clone(),
            partial: raw.partial,
            cpu_percent,
            cpu_count: raw.cpu_count,
            load: raw.load,
            uptime_secs: raw.uptime_secs,
            memory,
            swap,
            disk,
            disk_mount: raw
                .disk
                .as_ref()
                .map(|disk| disk.mount.clone())
                .unwrap_or_default(),
            net_rx_bps: rx_bps,
            net_tx_bps: tx_bps,
            processes: raw.processes.clone(),
        });
        self.previous = Some(raw);
        self.previous_at = Some(now);
        self.last_sample_at = Some(now);
        self.failures = 0;
        self.phase = MonitorPhase::Healthy;
        self.last_error = None;
    }

    pub fn on_error(&mut self, seq: u64, error: MonitorError, now: Instant) {
        if self.in_flight.is_none_or(|(current, _)| current != seq) {
            return;
        }
        self.in_flight = None;
        self.in_flight_started = false;
        self.last_error = Some(error.user_message());
        if matches!(error, MonitorError::Unsupported(_)) {
            self.enabled = false;
            self.phase = MonitorPhase::Unsupported;
            return;
        }
        if matches!(error, MonitorError::Disconnected(_)) {
            self.enabled = false;
            self.phase = MonitorPhase::Disconnected;
            return;
        }
        self.failures = self.failures.saturating_add(1);
        if self.failures >= MAX_FAILURES {
            self.enabled = false;
            self.phase = MonitorPhase::Failed;
            return;
        }
        let delay =
            RETRY_DELAYS[(self.failures.saturating_sub(1) as usize).min(RETRY_DELAYS.len() - 1)];
        self.next_at = now + Duration::from_secs(delay);
        self.phase = MonitorPhase::Retrying;
    }

    pub fn is_stale(&self, now: Instant) -> bool {
        self.last_sample_at
            .is_some_and(|at| now.duration_since(at).as_secs() > self.interval_secs * 3 + 5)
    }

    pub fn seconds_since_sample(&self, now: Instant) -> Option<u64> {
        self.last_sample_at
            .map(|at| now.duration_since(at).as_secs())
    }
}

/// 解析带块标记的采集输出。
pub fn parse_metrics(raw: &str, prefix: &str) -> Result<RawMetrics, MonitorError> {
    let text = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    let mut current: Option<&str> = None;
    let mut ended = false;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix(prefix)
            && matches!(
                name,
                "PLATFORM"
                    | "HOST"
                    | "NCPU"
                    | "CPU"
                    | "MEM"
                    | "LOAD"
                    | "UPTIME"
                    | "DISK"
                    | "NET"
                    | "PROC"
            )
        {
            current = Some(name);
            blocks.entry(name).or_default();
            continue;
        }
        if line == format!("{prefix}END") {
            ended = true;
            current = None;
            continue;
        }
        if let Some(name) = current {
            if let Some(block) = blocks.get_mut(name) {
                block.push_str(line);
                block.push('\n');
            }
        }
    }
    if !ended {
        return Err(MonitorError::NoOutput);
    }

    let platform = blocks
        .get("PLATFORM")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let hostname = blocks
        .get("HOST")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let cpu_count = blocks
        .get("NCPU")
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(1);
    let cpu = parse_cpu(blocks.get("CPU").map(String::as_str));
    let memory = parse_memory(blocks.get("MEM").map(String::as_str));
    let load = parse_load(blocks.get("LOAD").map(String::as_str));
    let uptime_secs = blocks
        .get("UPTIME")
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse::<f64>().ok())
        .map(|value| value.max(0.0) as u64);
    let disk = parse_disk(blocks.get("DISK").map(String::as_str));
    let (net_rx_bytes, net_tx_bytes) = parse_network(blocks.get("NET").map(String::as_str));
    let processes = parse_processes(blocks.get("PROC").map(String::as_str), cpu_count);
    let partial = platform != "Linux" || cpu.is_none() || memory.is_none();
    let metrics = RawMetrics {
        platform,
        hostname,
        cpu_count,
        cpu,
        memory,
        load,
        uptime_secs,
        disk,
        net_rx_bytes,
        net_tx_bytes,
        processes,
        partial,
    };
    if metrics.has_data() {
        Ok(metrics)
    } else {
        Err(MonitorError::Unsupported(
            "此服务器不支持性能监视（需要 Linux 的 /proc）；SFTP 与终端不受影响。".to_string(),
        ))
    }
}

fn parse_cpu(block: Option<&str>) -> Option<CpuCounters> {
    let line = block?.lines().find(|line| line.starts_with("cpu "))?;
    let values: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|value| value.parse().ok())
        .collect();
    if values.len() < 5 {
        return None;
    }
    let idle = values.get(3).copied().unwrap_or(0) + values.get(4).copied().unwrap_or(0);
    Some(CpuCounters {
        total: values.iter().sum(),
        idle,
    })
}

fn parse_memory(block: Option<&str>) -> Option<MemoryCounters> {
    let block = block?;
    let mut values = std::collections::HashMap::new();
    for line in block.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(value) = rest.split_whitespace().next() else {
            continue;
        };
        if let Ok(value) = value.parse::<u64>() {
            values.insert(key.trim(), value);
        }
    }
    let total_kib = *values.get("MemTotal")?;
    let free_kib = *values.get("MemFree").unwrap_or(&0);
    let buffers_kib = *values.get("Buffers").unwrap_or(&0);
    let cached_kib = *values.get("Cached").unwrap_or(&0);
    let available_kib = values
        .get("MemAvailable")
        .copied()
        .unwrap_or_else(|| free_kib + buffers_kib + cached_kib);
    Some(MemoryCounters {
        total_kib,
        available_kib,
        free_kib,
        buffers_kib,
        cached_kib,
        sreclaimable_kib: *values.get("SReclaimable").unwrap_or(&0),
        slab_kib: *values.get("Slab").unwrap_or(&0),
        swap_total_kib: *values.get("SwapTotal").unwrap_or(&0),
        swap_free_kib: *values.get("SwapFree").unwrap_or(&0),
    })
}

fn parse_load(block: Option<&str>) -> Option<[f32; 3]> {
    let line = block?.lines().next()?;
    let values: Vec<f32> = line
        .split_whitespace()
        .take(3)
        .filter_map(|value| value.parse().ok())
        .collect();
    (values.len() == 3).then(|| [values[0], values[1], values[2]])
}

fn parse_disk(block: Option<&str>) -> Option<DiskUsage> {
    let line = block?.lines().find(|line| !line.trim().is_empty())?;
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 6 {
        return None;
    }
    Some(DiskUsage {
        filesystem: parts[0].to_string(),
        total_kib: parts[1].parse().ok()?,
        used_kib: parts[2].parse().ok()?,
        available_kib: parts[3].parse().ok()?,
        mount: parts[5..].join(" "),
    })
}

fn parse_network(block: Option<&str>) -> (u64, u64) {
    let mut rx = 0_u64;
    let mut tx = 0_u64;
    for line in block.unwrap_or_default().lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        if name.trim() == "lo" {
            continue;
        }
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.len() < 9 {
            continue;
        }
        if let Ok(value) = fields[0].parse::<u64>() {
            rx = rx.saturating_add(value);
        }
        if let Ok(value) = fields[8].parse::<u64>() {
            tx = tx.saturating_add(value);
        }
    }
    (rx, tx)
}

fn parse_processes(block: Option<&str>, cpu_count: u32) -> Vec<ProcessInfo> {
    let mut processes = Vec::new();
    for line in block.unwrap_or_default().lines() {
        let mut parts = line.split_whitespace();
        let (Some(pid), Some(rss), Some(cpu)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(pid), Ok(rss), Ok(cpu)) =
            (pid.parse::<u32>(), rss.parse::<u64>(), cpu.parse::<f32>())
        else {
            continue;
        };
        let command = parts.collect::<Vec<_>>().join(" ");
        let command: String = command
            .chars()
            .filter(|ch| !ch.is_control())
            .take(64)
            .collect();
        processes.push(ProcessInfo {
            pid,
            rss_kib: rss,
            cpu_percent: (cpu / cpu_count.max(1) as f32).clamp(0.0, 100.0),
            command: if command.is_empty() {
                "-".to_string()
            } else {
                command
            },
        });
    }
    processes
}

pub fn format_percent(value: Option<f32>) -> String {
    value
        .map(|value| format!("{}%", value.clamp(0.0, 100.0).round() as u32))
        .unwrap_or_else(|| "—".to_string())
}

pub fn format_kib(kib: u64) -> String {
    let bytes = kib as f64 * 1024.0;
    if bytes >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GB", bytes / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024.0 * 1024.0 {
        format!("{:.0} MB", bytes / (1024.0 * 1024.0))
    } else if bytes >= 1024.0 {
        format!("{:.0} KB", bytes / 1024.0)
    } else {
        format!("{bytes:.0} B")
    }
}

pub fn format_rate(bytes_per_sec: f64) -> String {
    let value = bytes_per_sec.max(0.0);
    if value >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", value / (1024.0 * 1024.0))
    } else if value >= 1024.0 {
        format!("{:.0} KB/s", value / 1024.0)
    } else {
        format!("{value:.0} B/s")
    }
}

pub fn format_uptime(seconds: u64) -> String {
    if seconds < 60 {
        "刚刚".to_string()
    } else if seconds < 3600 {
        format!("{} 分钟", seconds / 60)
    } else if seconds < 86400 {
        format!("{} 小时", seconds / 3600)
    } else {
        format!("{} 天 {} 小时", seconds / 86400, (seconds % 86400) / 3600)
    }
}

pub fn format_load(load: [f32; 3]) -> String {
    format!("{:.2} / {:.2} / {:.2}", load[0], load[1], load[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "@@TEST_METRICS_@@";

    fn fixture() -> String {
        format!(
            "{PREFIX}PLATFORM\nLinux\n\
{PREFIX}HOST\ntest-host\n\
{PREFIX}NCPU\n8\n\
{PREFIX}CPU\ncpu  100 0 100 700 50 0 0 0 0 0\n\
{PREFIX}MEM\nMemTotal:        8192000 kB\nMemAvailable:    4096000 kB\nMemFree:         1000000 kB\nBuffers:          200000 kB\nCached:          2000000 kB\nSReclaimable:     100000 kB\nSlab:             300000 kB\nSwapTotal:       2097152 kB\nSwapFree:        1048576 kB\n\
{PREFIX}LOAD\n0.12 0.34 0.56 1/100 1234\n\
{PREFIX}UPTIME\n90061.23 100.0\n\
{PREFIX}DISK\n/dev/sda1 100000 40000 60000 40% /\n\
{PREFIX}NET\nInter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 999 1 0 0 0 0 0 0 999 1 0 0 0 0 0 0\n  eth0: 1000 1 0 0 0 0 0 0 2000 1 0 0 0 0 0 0\n  eth1: 500 1 0 0 0 0 0 0 1000 1 0 0 0 0 0 0\n\
{PREFIX}PROC\n  1  1000 10.0 systemd\n  2  2000 20.0 worker one\n  3  3000 30.0 worker two\n\
{PREFIX}END\n"
        )
    }

    #[test]
    fn parses_linux_fixture() {
        let raw = parse_metrics(&fixture(), PREFIX).expect("metrics");
        assert_eq!(raw.platform, "Linux");
        assert_eq!(raw.hostname, "test-host");
        assert_eq!(raw.cpu_count, 8);
        assert_eq!(
            raw.cpu,
            Some(CpuCounters {
                total: 950,
                idle: 750
            })
        );
        let memory = raw.memory.expect("memory");
        assert_eq!(memory.total_kib, 8_192_000);
        assert_eq!(memory.available_kib, 4_096_000);
        assert_eq!(raw.load, Some([0.12, 0.34, 0.56]));
        assert_eq!(raw.uptime_secs, Some(90061));
        assert_eq!(raw.disk.as_ref().expect("disk").mount, "/");
        assert_eq!(raw.net_rx_bytes, 1500);
        assert_eq!(raw.net_tx_bytes, 3000);
        assert_eq!(raw.processes.len(), 3);
        assert_eq!(raw.processes[0].command, "systemd");
        assert!((raw.processes[0].cpu_percent - 1.25).abs() < 0.01);
        assert!(!raw.partial);
    }

    #[test]
    fn missing_mem_available_falls_back_to_free_buffers_cached() {
        let block = "MemTotal: 1000 kB\nMemFree: 100 kB\nBuffers: 50 kB\nCached: 100 kB\n";
        let memory = parse_memory(Some(block)).expect("memory");
        assert_eq!(memory.available_kib, 250);
    }

    #[test]
    fn a_non_linux_partial_sample_is_allowed() {
        let raw = format!(
            "{PREFIX}PLATFORM\nDarwin\n{PREFIX}DISK\n/dev/disk1 100 50 50 50% /\n{PREFIX}END\n"
        );
        let metrics = parse_metrics(&raw, PREFIX).expect("partial");
        assert!(metrics.partial);
        assert!(metrics.disk.is_some());
        assert!(metrics.cpu.is_none());
    }

    #[test]
    fn unsupported_or_wrong_prefix_is_refused() {
        assert!(matches!(
            parse_metrics("Microsoft Windows\n", PREFIX),
            Err(MonitorError::NoOutput)
        ));
        let missing = format!("{PREFIX}PLATFORM\nLinux\n{PREFIX}END\n");
        assert!(matches!(
            parse_metrics(&missing, PREFIX),
            Err(MonitorError::Unsupported(_))
        ));
    }

    #[test]
    fn state_computes_cpu_and_network_deltas() {
        let now = Instant::now();
        let mut state = MonitorState::new();
        state.start(now);
        let seq = state.tick(now).expect("first request");
        let mut first = parse_metrics(&fixture(), PREFIX).expect("first");
        state.on_sample(seq, first.clone(), now);
        assert_eq!(state.phase(), MonitorPhase::Healthy);
        assert!(state.view().expect("view").cpu_percent.is_none());

        first.cpu = Some(CpuCounters {
            total: 1950,
            idle: 1450,
        });
        first.net_rx_bytes += 2000;
        first.net_tx_bytes += 4000;
        let later = now + Duration::from_secs(5);
        let seq = state.tick(later).expect("second request");
        state.on_sample(seq, first, later);
        let view = state.view().expect("view");
        assert_eq!(view.cpu_percent, Some(30.0));
        assert!((view.net_rx_bps - 400.0).abs() < 0.01);
        assert!((view.net_tx_bps - 800.0).abs() < 0.01);
        assert_eq!(state.history().len(), 2);
    }

    #[test]
    fn retries_then_fails_and_can_restart() {
        let now = Instant::now();
        let mut state = MonitorState::new();
        state.start(now);
        for attempt in 0..MAX_FAILURES {
            let at = now + Duration::from_secs(attempt as u64 * 120);
            let seq = state.tick(at).expect("request");
            state.on_error(seq, MonitorError::Command("采集失败".to_string()), at);
        }
        assert_eq!(state.phase(), MonitorPhase::Failed);
        assert!(!state.enabled());
        state.retry(now + Duration::from_secs(700));
        assert_eq!(state.phase(), MonitorPhase::Starting);
        assert!(state.enabled());
    }

    #[test]
    fn exec_start_refreshes_the_in_flight_watchdog() {
        let now = Instant::now();
        let mut state = MonitorState::new();
        state.start(now);
        let seq = state.tick(now).expect("request");
        // 排队在大文件传输后面不属于采集超时。
        assert!(state.tick(now + Duration::from_secs(100)).is_none());
        assert_eq!(state.phase(), MonitorPhase::Starting);
        let started = now + Duration::from_secs(100);
        state.on_started(seq, started);
        assert!(state.tick(started + Duration::from_secs(9)).is_none());
        assert_eq!(state.phase(), MonitorPhase::Starting);
        assert!(state.tick(started + Duration::from_secs(11)).is_none());
        assert_eq!(state.phase(), MonitorPhase::Retrying);
    }

    #[test]
    fn stop_ignores_late_samples() {
        let now = Instant::now();
        let mut state = MonitorState::new();
        state.start(now);
        let seq = state.tick(now).expect("request");
        state.stop(now);
        let raw = parse_metrics(&fixture(), PREFIX).expect("metrics");
        state.on_sample(seq, raw, now);
        assert_eq!(state.phase(), MonitorPhase::Stopped);
        assert!(state.view().is_none());
    }

    #[test]
    fn formats_metrics() {
        assert_eq!(format_percent(Some(42.4)), "42%");
        assert_eq!(format_percent(None), "—");
        assert_eq!(format_rate(1536.0), "2 KB/s");
        assert_eq!(format_uptime(90061), "1 天 1 小时");
        assert_eq!(format_kib(1024 * 1024), "1.0 GB");
    }

    #[test]
    fn command_contains_only_safe_prefix_and_constant_scripts() {
        let command = monitor_command("@@TEST_@@");
        assert!(command.contains("p='@@TEST_@@'"));
        assert!(command.contains("/proc/stat"));
        assert!(!command.contains("$HOME"));
        let filtered = monitor_command("x'; rm -rf / #");
        assert!(!filtered.contains("rm -rf"));
    }
}
