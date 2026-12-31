use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use serde::Deserialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use super::render::{display_width, put_text};
use super::{ClientShellConfig, ShellHitMap};
use crate::app::state::Palette;
use crate::client::events::ClientLoopEvent;

const DEFAULT_SSE_PATH: &str = "/api/live?channels=system,gpu";
const DEFAULT_REMOTE_LABEL: &str = "remote";
const MAX_URL_PATH_BYTES: usize = 256;
const MAX_LABEL_CHARS: usize = 12;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const HEADER_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_SILENCE: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_BACKOFF_SECS: u64 = 60;
const HEALTHY_SESSION_MIN: Duration = Duration::from_secs(10);
const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_HEADER_LINES: usize = 64;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const TIB: f64 = GIB * 1024.0;
const HIGH_THRESHOLD: f64 = 0.70;
const CRITICAL_THRESHOLD: f64 = 0.90;
const RULE_CHUNK: &str = "────────────────────────────────────────────────────────────────";
const BAR_CHUNK: &str = "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MetricAmount {
    pub(crate) used: f64,
    pub(crate) total: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct I9SystemMetrics {
    pub(crate) load1: f64,
    pub(crate) cores: u32,
    pub(crate) memory_bytes: MetricAmount,
    pub(crate) disk_bytes: MetricAmount,
    pub(crate) cpu_celsius: MetricAmount,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct I9GpuMetrics {
    pub(crate) watts: MetricAmount,
    pub(crate) gpu_celsius: Option<MetricAmount>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum I9FeedLink {
    Connecting,
    Open,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum I9MetricsUpdate {
    System(I9SystemMetrics),
    SystemFailed,
    Gpu(I9GpuMetrics),
    GpuFailed,
    LinkLost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MetricLevel {
    Good,
    High,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeaderDot {
    Open(MetricLevel),
    OpenMuted,
    Connecting,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CompactText {
    bytes: [u8; 8],
    len: u8,
}

impl CompactText {
    pub(super) fn from_str(text: &str) -> Self {
        let mut bytes = [0u8; 8];
        let mut len = 0usize;
        for ch in text.chars() {
            let ch_len = ch.len_utf8();
            if len + ch_len > bytes.len() {
                break;
            }
            ch.encode_utf8(&mut bytes[len..len + ch_len]);
            len += ch_len;
        }
        Self {
            bytes,
            len: len as u8,
        }
    }

    pub(super) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RenderedMetricRow {
    pub(super) label: &'static str,
    pub(super) value: CompactText,
    pub(super) value_level: Option<MetricLevel>,
    pub(super) value_unavailable: bool,
    pub(super) pct: CompactText,
    pub(super) pct_level: Option<MetricLevel>,
    pub(super) bar_pct: Option<u8>,
    pub(super) bar_level: Option<MetricLevel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct I9DisplaySnapshot {
    header_dot: HeaderDot,
    stale: bool,
    rows: [RenderedMetricRow; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct I9MetricsChange {
    pub(crate) header_changed: bool,
    pub(crate) body_changed: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct I9MetricsState {
    pub(crate) enabled: bool,
    pub(crate) label: Option<String>,
    pub(crate) link: Option<I9FeedLink>,
    pub(crate) system: Option<I9SystemMetrics>,
    pub(crate) system_failed: bool,
    pub(crate) gpu: Option<I9GpuMetrics>,
    pub(crate) gpu_failed: bool,
    configured_url: Option<String>,
    cached_display: Option<I9DisplaySnapshot>,
}

impl I9MetricsState {
    pub(crate) fn title(&self) -> &str {
        self.label.as_deref().unwrap_or(DEFAULT_REMOTE_LABEL)
    }

    pub(crate) fn with_config(url: Option<&str>, label: Option<&str>) -> Self {
        let mut state = Self::default();
        state.set_configured(url, label);
        state
    }

    pub(crate) fn set_configured(&mut self, url: Option<&str>, label: Option<&str>) {
        self.label = label.and_then(sanitize_metrics_label);
        let normalized_url = url
            .map(str::trim)
            .filter(|s| parse_remote_metrics_url(s).is_some());
        if let Some(valid_url) = normalized_url {
            let url_changed = self.configured_url.as_deref() != Some(valid_url);
            self.configured_url = Some(valid_url.to_owned());
            if !self.enabled || url_changed {
                self.enabled = true;
                self.link = Some(I9FeedLink::Connecting);
                self.system = None;
                self.system_failed = false;
                self.gpu = None;
                self.gpu_failed = false;
            }
            self.cached_display = Some(build_display_snapshot(self));
        } else {
            self.enabled = false;
            self.configured_url = None;
            self.link = None;
            self.system = None;
            self.system_failed = false;
            self.gpu = None;
            self.gpu_failed = false;
            self.cached_display = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn enable(&mut self) {
        self.enabled = true;
        if self.label.is_none() {
            self.label = Some("i9".to_owned());
        }
        if self.link.is_none() {
            self.link = Some(I9FeedLink::Connecting);
        }
        self.cached_display = Some(build_display_snapshot(self));
    }

    pub(crate) fn apply_with_change(&mut self, update: I9MetricsUpdate) -> I9MetricsChange {
        let before = self
            .cached_display
            .unwrap_or_else(|| build_display_snapshot(self));
        match update {
            I9MetricsUpdate::System(sample) => {
                self.link = Some(I9FeedLink::Open);
                self.system = Some(sample);
                self.system_failed = false;
            }
            I9MetricsUpdate::SystemFailed => {
                self.link = Some(I9FeedLink::Open);
                self.system = None;
                self.system_failed = true;
            }
            I9MetricsUpdate::Gpu(sample) => {
                self.link = Some(I9FeedLink::Open);
                self.gpu = Some(sample);
                self.gpu_failed = false;
            }
            I9MetricsUpdate::GpuFailed => {
                self.link = Some(I9FeedLink::Open);
                self.gpu = None;
                self.gpu_failed = true;
            }
            I9MetricsUpdate::LinkLost => {
                self.link = Some(I9FeedLink::Lost);
            }
        }
        let after = build_display_snapshot(self);
        self.cached_display = Some(after);
        I9MetricsChange {
            header_changed: before.header_dot != after.header_dot,
            body_changed: before.stale != after.stale || before.rows != after.rows,
        }
    }

    #[cfg(test)]
    pub(crate) fn apply(&mut self, update: I9MetricsUpdate) -> bool {
        let change = self.apply_with_change(update);
        change.header_changed || change.body_changed
    }

    fn display_snapshot(&self) -> I9DisplaySnapshot {
        self.cached_display
            .unwrap_or_else(|| build_display_snapshot(self))
    }
}

#[derive(Deserialize)]
struct RawAmount {
    used: f64,
    total: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSystemSample {
    load1: f64,
    cores: u32,
    memory_bytes: RawAmount,
    disk_bytes: RawAmount,
    cpu_celsius: RawAmount,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGpuSample {
    watts: RawAmount,
    #[serde(default)]
    gpu_celsius: Option<RawAmount>,
}

#[derive(Deserialize)]
#[serde(tag = "_tag")]
enum RawReading<T> {
    #[serde(rename = "measured")]
    Measured { sample: T },
    #[serde(rename = "failed")]
    Failed {},
}

pub(crate) fn parse_sse_event(event: &str, data: &str) -> Option<I9MetricsUpdate> {
    match event {
        "system" => match serde_json::from_str::<RawReading<RawSystemSample>>(data).ok()? {
            RawReading::Measured { sample } => Some(I9MetricsUpdate::System(I9SystemMetrics {
                load1: sample.load1,
                cores: sample.cores,
                memory_bytes: MetricAmount {
                    used: sample.memory_bytes.used,
                    total: sample.memory_bytes.total,
                },
                disk_bytes: MetricAmount {
                    used: sample.disk_bytes.used,
                    total: sample.disk_bytes.total,
                },
                cpu_celsius: MetricAmount {
                    used: sample.cpu_celsius.used,
                    total: sample.cpu_celsius.total,
                },
            })),
            RawReading::Failed {} => Some(I9MetricsUpdate::SystemFailed),
        },
        "gpu" => match serde_json::from_str::<RawReading<RawGpuSample>>(data).ok()? {
            RawReading::Measured { sample } => Some(I9MetricsUpdate::Gpu(I9GpuMetrics {
                watts: MetricAmount {
                    used: sample.watts.used,
                    total: sample.watts.total,
                },
                gpu_celsius: sample.gpu_celsius.map(|temp| MetricAmount {
                    used: temp.used,
                    total: temp.total,
                }),
            })),
            RawReading::Failed {} => Some(I9MetricsUpdate::GpuFailed),
        },
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::client) struct I9MetricsControl {
    pub(in crate::client) visible: bool,
    pub(in crate::client) url: Option<String>,
    pub(in crate::client) wake_gen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LoopbackSseEndpoint {
    pub(crate) addr: SocketAddr,
    pub(crate) host_header: String,
    pub(crate) path: String,
}

pub(super) fn sanitize_metrics_label(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_LABEL_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub(crate) fn parse_remote_metrics_url(raw: &str) -> Option<LoopbackSseEndpoint> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('@')
        || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return None;
    }
    let rest = if let Some(after_scheme) = trimmed.strip_prefix("http://") {
        after_scheme
    } else if trimmed.contains("://") {
        return None;
    } else {
        trimmed
    };
    if rest.is_empty() {
        return None;
    }
    let (authority, raw_path) = match rest.find('/') {
        Some(pos) => (&rest[..pos], &rest[pos..]),
        None => (rest, DEFAULT_SSE_PATH),
    };
    let path = if raw_path == "/" {
        DEFAULT_SSE_PATH
    } else {
        raw_path
    };
    if path.len() > MAX_URL_PATH_BYTES || !path.starts_with('/') {
        return None;
    }
    let (ip, port_str, host_header) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let (host, port_part) = after_bracket.split_once("]:")?;
        if host != "::1" {
            return None;
        }
        (
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            port_part,
            format!("[::1]:{port_part}"),
        )
    } else {
        let (host, port_part) = authority.split_once(':')?;
        if host == "127.0.0.1" {
            (
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                port_part,
                format!("127.0.0.1:{port_part}"),
            )
        } else if host.eq_ignore_ascii_case("localhost") {
            (
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                port_part,
                format!("localhost:{port_part}"),
            )
        } else {
            return None;
        }
    };
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(LoopbackSseEndpoint {
        addr: SocketAddr::new(ip, port),
        host_header,
        path: path.to_owned(),
    })
}

async fn read_bounded_line_async<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut String,
    max_bytes: usize,
    timeout: Duration,
) -> io::Result<usize> {
    out.clear();
    let deadline = tokio::time::Instant::now() + timeout;
    let mut total = 0usize;
    loop {
        let available = tokio::time::timeout_at(deadline, reader.fill_buf())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pdash stream silent"))??;
        if available.is_empty() {
            return Ok(total);
        }
        let (consume, found_newline) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (available.len(), false),
        };
        if total + consume > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "sse line exceeds maximum length",
            ));
        }
        let slice = std::str::from_utf8(&available[..consume])
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        out.push_str(slice);
        reader.consume(consume);
        total += consume;
        if found_newline {
            return Ok(total);
        }
    }
}

fn process_sse_line(
    line: &str,
    event_name: &mut String,
    data_buf: &mut String,
    data_overflow: &mut bool,
    event_tx: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
    received_event: &mut bool,
) -> bool {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        if !*data_overflow && !event_name.is_empty() && !data_buf.is_empty() {
            if let Some(update) = parse_sse_event(event_name, data_buf) {
                *received_event = true;
                if let Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) =
                    event_tx.try_send(ClientLoopEvent::I9Metrics(update))
                {
                    return false;
                }
            }
        }
        event_name.clear();
        data_buf.clear();
        *data_overflow = false;
        return true;
    }
    if let Some(value) = trimmed.strip_prefix("event:") {
        event_name.clear();
        event_name.push_str(value.trim());
    } else if let Some(value) = trimmed.strip_prefix("data:") {
        let payload = value.trim_start();
        let needed = usize::from(!data_buf.is_empty()) + payload.len();
        if data_buf.len().saturating_add(needed) > MAX_LINE_BYTES {
            *data_overflow = true;
        } else {
            if !data_buf.is_empty() {
                data_buf.push('\n');
            }
            data_buf.push_str(payload);
        }
    }
    true
}

async fn read_plain_sse_async<R: AsyncBufRead + Unpin>(
    mut reader: R,
    event_tx: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: &AtomicBool,
    received_event: &mut bool,
) -> io::Result<()> {
    let mut line = String::new();
    let mut event_name = String::new();
    let mut data_buf = String::new();
    let mut data_overflow = false;
    while !should_quit.load(Ordering::Relaxed) && !event_tx.is_closed() {
        let read =
            read_bounded_line_async(&mut reader, &mut line, MAX_LINE_BYTES, MAX_SILENCE).await?;
        if read == 0 {
            break;
        }
        if !process_sse_line(
            &line,
            &mut event_name,
            &mut data_buf,
            &mut data_overflow,
            event_tx,
            received_event,
        ) {
            break;
        }
    }
    Ok(())
}

async fn read_chunked_sse_async<R: AsyncBufRead + Unpin>(
    mut reader: R,
    event_tx: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: &AtomicBool,
    received_event: &mut bool,
) -> io::Result<()> {
    let mut size_line = String::new();
    let mut pending = Vec::new();
    let mut event_name = String::new();
    let mut data_buf = String::new();
    let mut data_overflow = false;
    let mut scratch = vec![0u8; 4096];

    while !should_quit.load(Ordering::Relaxed) && !event_tx.is_closed() {
        let chunk_size = loop {
            let read =
                read_bounded_line_async(&mut reader, &mut size_line, MAX_LINE_BYTES, MAX_SILENCE)
                    .await?;
            if read == 0 {
                return Ok(());
            }
            let trimmed = size_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let hex = trimmed.split(';').next().unwrap_or(trimmed).trim();
            break usize::from_str_radix(hex, 16)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        };
        if chunk_size == 0 {
            break;
        }
        let mut remaining = chunk_size;
        while remaining > 0 {
            let max_len = remaining.min(scratch.len());
            let read = tokio::time::timeout(MAX_SILENCE, reader.read(&mut scratch[..max_len]))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pdash chunk silent"))??;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof inside chunk body",
                ));
            }
            remaining -= read;
            for &byte in &scratch[..read] {
                if pending.len() >= MAX_LINE_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "sse line exceeds maximum length",
                    ));
                }
                pending.push(byte);
                if byte == b'\n' {
                    let line = std::str::from_utf8(&pending)
                        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
                    let keep_going = process_sse_line(
                        line,
                        &mut event_name,
                        &mut data_buf,
                        &mut data_overflow,
                        event_tx,
                        received_event,
                    );
                    pending.clear();
                    if !keep_going {
                        return Ok(());
                    }
                }
            }
        }
        let mut first = [0u8; 1];
        tokio::time::timeout(MAX_SILENCE, reader.read_exact(&mut first))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pdash terminator silent"))??;
        if first[0] == b'\r' {
            let mut second = [0u8; 1];
            tokio::time::timeout(MAX_SILENCE, reader.read_exact(&mut second))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "pdash terminator silent")
                })??;
            if second[0] != b'\n' {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected LF after CR in chunk terminator",
                ));
            }
        } else if first[0] != b'\n' {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid chunk terminator",
            ));
        }
    }
    Ok(())
}

fn is_http_200(status_line: &str) -> bool {
    let mut parts = status_line.split_whitespace();
    let Some(version) = parts.next() else {
        return false;
    };
    let Some(code) = parts.next() else {
        return false;
    };
    version.starts_with("HTTP/1.") && code == "200"
}

async fn connect_and_stream_async(
    endpoint: &LoopbackSseEndpoint,
    event_tx: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: &AtomicBool,
    received_event: &mut bool,
) -> io::Result<()> {
    let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(endpoint.addr))
        .await
        .map_err(|_| {
            io::Error::new(io::ErrorKind::TimedOut, "remote metrics connect timed out")
        })??;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        endpoint.path, endpoint.host_header
    );
    tokio::time::timeout(WRITE_TIMEOUT, stream.write_all(request.as_bytes()))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "remote metrics write timed out"))??;
    tokio::time::timeout(WRITE_TIMEOUT, stream.flush())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "remote metrics flush timed out"))??;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    if read_bounded_line_async(
        &mut reader,
        &mut status_line,
        MAX_LINE_BYTES,
        HEADER_TIMEOUT,
    )
    .await?
        == 0
        || !is_http_200(&status_line)
    {
        return Err(io::Error::other("pdash returned non-200 status"));
    }

    let mut chunked = false;
    let mut is_event_stream = false;
    let mut header = String::new();
    let mut header_count = 0usize;
    loop {
        if header_count >= MAX_HEADER_LINES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many response headers",
            ));
        }
        if read_bounded_line_async(&mut reader, &mut header, MAX_LINE_BYTES, HEADER_TIMEOUT).await?
            == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "eof in headers",
            ));
        }
        let trimmed = header.trim();
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        if let Some((name, value)) = trimmed.split_once(':') {
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            } else if name.eq_ignore_ascii_case("content-type") {
                let media_type = value.split(';').next().unwrap_or(value).trim();
                if media_type.eq_ignore_ascii_case("text/event-stream") {
                    is_event_stream = true;
                }
            } else if name.eq_ignore_ascii_case("content-encoding")
                && !value.is_empty()
                && !value.eq_ignore_ascii_case("identity")
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported content-encoding",
                ));
            }
        }
    }

    if !is_event_stream {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pdash response is not text/event-stream",
        ));
    }

    if chunked {
        read_chunked_sse_async(reader, event_tx, should_quit, received_event).await
    } else {
        read_plain_sse_async(reader, event_tx, should_quit, received_event).await
    }
}

pub(in crate::client) fn spawn_i9_metrics_reader(
    event_tx: tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: Arc<AtomicBool>,
    initial: I9MetricsControl,
) -> tokio::sync::watch::Sender<I9MetricsControl> {
    let (control_tx, mut control_rx) = tokio::sync::watch::channel(initial);
    tokio::spawn(async move {
        let mut backoff_secs = 1u64;
        let mut sent_link_lost = false;
        while !should_quit.load(Ordering::Relaxed) && !event_tx.is_closed() {
            let endpoint = {
                let ctrl = control_rx.borrow();
                ctrl.visible
                    .then(|| ctrl.url.as_deref().and_then(parse_remote_metrics_url))
                    .flatten()
            };
            let Some(endpoint) = endpoint else {
                sent_link_lost = false;
                if control_rx.changed().await.is_err() {
                    break;
                }
                backoff_secs = 1;
                continue;
            };
            let started = Instant::now();
            let mut received_event = false;
            let mut wake_requested = false;
            tokio::select! {
                _ = connect_and_stream_async(&endpoint, &event_tx, &should_quit, &mut received_event) => {}
                changed = control_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    wake_requested = true;
                }
            }
            if should_quit.load(Ordering::Relaxed) || event_tx.is_closed() {
                break;
            }
            if wake_requested {
                sent_link_lost = false;
                backoff_secs = 1;
                continue;
            }
            if received_event {
                sent_link_lost = false;
            }
            if !sent_link_lost {
                sent_link_lost = true;
                let _ = event_tx.try_send(ClientLoopEvent::I9Metrics(I9MetricsUpdate::LinkLost));
            }
            if received_event && started.elapsed() >= HEALTHY_SESSION_MIN {
                backoff_secs = 1;
            } else {
                backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                changed = control_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    sent_link_lost = false;
                    backoff_secs = 1;
                }
            }
        }
    });
    control_tx
}

pub(super) fn ratio_of(used: f64, total: f64) -> Option<f64> {
    if used.is_finite() && total.is_finite() && total > 0.0 {
        Some((used / total).max(0.0))
    } else {
        None
    }
}

pub(super) fn level_of(share: f64) -> MetricLevel {
    if share >= CRITICAL_THRESHOLD {
        MetricLevel::Critical
    } else if share >= HIGH_THRESHOLD {
        MetricLevel::High
    } else {
        MetricLevel::Good
    }
}

fn color_for_level(level: MetricLevel, palette: &Palette) -> Color {
    match level {
        MetricLevel::Critical => palette.red,
        MetricLevel::High => palette.yellow,
        MetricLevel::Good => palette.green,
    }
}

fn worst_share(state: &I9MetricsState) -> Option<f64> {
    let mut worst: Option<f64> = None;
    let mut include = |share: Option<f64>| {
        if let Some(share) = share {
            worst = Some(worst.map_or(share, |current| current.max(share)));
        }
    };
    if let Some(sys) = state.system {
        include(ratio_of(sys.load1, f64::from(sys.cores)));
        include(ratio_of(sys.memory_bytes.used, sys.memory_bytes.total));
        include(ratio_of(sys.disk_bytes.used, sys.disk_bytes.total));
        include(ratio_of(sys.cpu_celsius.used, sys.cpu_celsius.total));
    }
    if let Some(gpu) = state.gpu {
        include(ratio_of(gpu.watts.used, gpu.watts.total));
        if let Some(temp) = gpu.gpu_celsius {
            include(ratio_of(temp.used, temp.total));
        }
    }
    worst
}

pub(super) fn format_bytes_compact(bytes: f64) -> CompactText {
    if !bytes.is_finite() || bytes < 0.0 {
        return CompactText::from_str("  --");
    }
    let gib = bytes / GIB;
    let text = if gib >= 999.5 {
        let tib = bytes / TIB;
        if tib < 9.95 {
            format!("{tib:>3.1}T")
        } else {
            format!("{tib:>3.0}T")
        }
    } else if gib < 9.95 {
        format!("{gib:>3.1}G")
    } else {
        format!("{gib:>3.0}G")
    };
    CompactText::from_str(&text)
}

pub(super) fn format_celsius_compact(celsius: f64) -> CompactText {
    if !celsius.is_finite() {
        return CompactText::from_str(" -°C");
    }
    let rounded = celsius.round();
    let text = if rounded >= 100.0 || rounded <= -10.0 {
        format!("{rounded:>3.0}°")
    } else {
        format!("{rounded:>2.0}°C")
    };
    CompactText::from_str(&text)
}

fn format_pct_compact(share: Option<f64>) -> (CompactText, Option<MetricLevel>, Option<u8>) {
    let Some(share) = share else {
        return (CompactText::from_str(" --"), None, None);
    };
    let level = level_of(share);
    let pct = (share * 100.0).round() as u64;
    let text = if pct >= 100 {
        format!("{pct}%")
    } else {
        format!("{pct:>2}%")
    };
    let bar_pct = pct.min(100) as u8;
    (CompactText::from_str(&text), Some(level), Some(bar_pct))
}

pub(super) fn make_rendered_row(
    label: &'static str,
    share: Option<f64>,
    value: CompactText,
    value_alert_share: Option<f64>,
    value_unavailable: bool,
) -> RenderedMetricRow {
    let (pct, pct_level, bar_pct) = format_pct_compact(share);
    let value_level = value_alert_share
        .filter(|alert| *alert >= HIGH_THRESHOLD)
        .map(level_of);
    RenderedMetricRow {
        label,
        value,
        value_level,
        value_unavailable,
        pct,
        pct_level,
        bar_pct,
        bar_level: pct_level,
    }
}

fn build_display_snapshot(state: &I9MetricsState) -> I9DisplaySnapshot {
    let header_dot = match state.link {
        Some(I9FeedLink::Open) => match worst_share(state) {
            Some(share) => HeaderDot::Open(level_of(share)),
            None => HeaderDot::OpenMuted,
        },
        Some(I9FeedLink::Connecting) => HeaderDot::Connecting,
        Some(I9FeedLink::Lost) | None => HeaderDot::Lost,
    };
    let stale = matches!(state.link, Some(I9FeedLink::Lost));
    let (load, mem, disk) = match state.system {
        Some(sys) => (
            make_rendered_row(
                "ld ",
                ratio_of(sys.load1, f64::from(sys.cores)),
                format_celsius_compact(sys.cpu_celsius.used),
                ratio_of(sys.cpu_celsius.used, sys.cpu_celsius.total),
                false,
            ),
            make_rendered_row(
                "mem",
                ratio_of(sys.memory_bytes.used, sys.memory_bytes.total),
                format_bytes_compact(sys.memory_bytes.used),
                None,
                false,
            ),
            make_rendered_row(
                "dsk",
                ratio_of(sys.disk_bytes.used, sys.disk_bytes.total),
                format_bytes_compact(sys.disk_bytes.used),
                None,
                false,
            ),
        ),
        None => {
            let fallback_temp = if state.system_failed {
                CompactText::from_str(" n/a")
            } else {
                CompactText::from_str(" -°C")
            };
            let fallback_bytes = if state.system_failed {
                CompactText::from_str(" n/a")
            } else {
                CompactText::from_str("  --")
            };
            (
                make_rendered_row("ld ", None, fallback_temp, None, true),
                make_rendered_row("mem", None, fallback_bytes, None, true),
                make_rendered_row("dsk", None, fallback_bytes, None, true),
            )
        }
    };
    let gpu = match state.gpu {
        Some(gpu) => match gpu.gpu_celsius {
            Some(temp) => make_rendered_row(
                "gpu",
                ratio_of(gpu.watts.used, gpu.watts.total),
                format_celsius_compact(temp.used),
                ratio_of(temp.used, temp.total),
                false,
            ),
            None => make_rendered_row(
                "gpu",
                ratio_of(gpu.watts.used, gpu.watts.total),
                CompactText::from_str(" -°C"),
                None,
                true,
            ),
        },
        None => make_rendered_row(
            "gpu",
            None,
            CompactText::from_str(if state.gpu_failed { " n/a" } else { " -°C" }),
            None,
            true,
        ),
    };
    I9DisplaySnapshot {
        header_dot,
        stale,
        rows: [load, mem, disk, gpu],
    }
}

fn put_repeated_chunk(
    buffer: &mut Buffer,
    mut x: u16,
    y: u16,
    mut width: u16,
    chunk: &'static str,
    chunk_cells: u16,
    style: Style,
) {
    while width > 0 {
        let step = width.min(chunk_cells);
        put_text(buffer, x, y, step, chunk, style);
        x = x.saturating_add(step);
        width = width.saturating_sub(step);
    }
}

fn render_bar(
    buffer: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    bar_pct: Option<u8>,
    bar_level: Option<MetricLevel>,
    stale: bool,
    palette: &Palette,
) {
    if width == 0 {
        return;
    }
    let track_style = Style::default().fg(palette.surface1);
    let (Some(pct), Some(level)) = (bar_pct, bar_level) else {
        put_repeated_chunk(buffer, x, y, width, BAR_CHUNK, 64, track_style);
        return;
    };
    let count = u32::from(width);
    let filled = ((u32::from(pct) * count + 50) / 100).min(count) as u16;
    let fill_color = color_for_level(level, palette);
    let fill_style = if stale {
        Style::default().fg(fill_color).add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(fill_color).add_modifier(Modifier::BOLD)
    };
    if filled > 0 {
        put_repeated_chunk(buffer, x, y, filled, BAR_CHUNK, 64, fill_style);
    }
    let remaining = width.saturating_sub(filled);
    if remaining > 0 {
        put_repeated_chunk(
            buffer,
            x.saturating_add(filled),
            y,
            remaining,
            BAR_CHUNK,
            64,
            track_style,
        );
    }
}

pub(super) struct MetricsSectionRender<'a> {
    pub(super) title: &'a str,
    pub(super) header_dot: HeaderDot,
    pub(super) stale: bool,
    pub(super) rows: &'a [RenderedMetricRow],
    pub(super) collapsed: bool,
    pub(super) toggle_hovered: bool,
    pub(super) shares_bottom_row: bool,
}

pub(super) fn render_metrics_section(
    buffer: &mut Buffer,
    area: Rect,
    config: &ClientShellConfig,
    section: MetricsSectionRender<'_>,
    toggle_hit: &mut Rect,
) {
    if area.is_empty() {
        return;
    }
    let palette = &config.palette;
    put_repeated_chunk(
        buffer,
        area.x,
        area.y,
        area.width,
        RULE_CHUNK,
        64,
        Style::default().fg(palette.surface_dim),
    );
    if area.height < 2 {
        return;
    }
    let header_y = area.y + 1;
    let (dot_glyph, dot_color) = match section.header_dot {
        HeaderDot::Open(level) => ("●", color_for_level(level, palette)),
        HeaderDot::OpenMuted => ("●", palette.overlay0),
        HeaderDot::Connecting => ("◐", palette.yellow),
        HeaderDot::Lost => ("·", palette.overlay0),
    };
    let dot_inset = if area.height == 2 && section.shares_bottom_row {
        2u16
    } else {
        0u16
    };
    let right_limit = if area.width >= dot_inset + 3 {
        let dot_x = area.right().saturating_sub(1 + dot_inset);
        put_text(
            buffer,
            dot_x,
            header_y,
            1,
            dot_glyph,
            Style::default().fg(dot_color),
        );
        area.width.saturating_sub(2 + dot_inset)
    } else {
        area.width.saturating_sub(dot_inset)
    };
    let title_width = display_width(section.title);
    if config.mouse_capture || section.collapsed {
        let hovered = section.toggle_hovered && config.mouse_capture;
        if hovered {
            let label = format!(
                " {} {} ",
                if section.collapsed { "▸" } else { "▾" },
                section.title
            );
            let width = title_width.saturating_add(4).min(right_limit);
            put_text(
                buffer,
                area.x,
                header_y,
                width,
                &label,
                Style::default()
                    .fg(palette.text)
                    .bg(palette.surface0)
                    .add_modifier(Modifier::BOLD),
            );
            *toggle_hit = Rect::new(area.x, header_y, width, 1);
        } else {
            let marker = if section.collapsed { " ▸" } else { " ▾" };
            let width = title_width.saturating_add(3).min(right_limit);
            if width >= 2 {
                put_text(
                    buffer,
                    area.x,
                    header_y,
                    2,
                    marker,
                    Style::default()
                        .fg(palette.overlay1)
                        .add_modifier(Modifier::BOLD),
                );
                let title_text = format!(" {}", section.title);
                put_text(
                    buffer,
                    area.x.saturating_add(2),
                    header_y,
                    width.saturating_sub(2),
                    &title_text,
                    Style::default()
                        .fg(palette.overlay0)
                        .add_modifier(Modifier::BOLD),
                );
            } else {
                let label = format!(
                    " {} {}",
                    if section.collapsed { "▸" } else { "▾" },
                    section.title
                );
                put_text(
                    buffer,
                    area.x,
                    header_y,
                    width,
                    &label,
                    Style::default()
                        .fg(palette.overlay0)
                        .add_modifier(Modifier::BOLD),
                );
            }
            if config.mouse_capture {
                *toggle_hit = Rect::new(area.x, header_y, width, 1);
            }
        }
    } else {
        let label = format!(" {}", section.title);
        put_text(
            buffer,
            area.x,
            header_y,
            right_limit,
            &label,
            Style::default()
                .fg(palette.overlay0)
                .add_modifier(Modifier::BOLD),
        );
    }

    if section.collapsed || area.height < 3 {
        return;
    }

    let dim_if_stale = if section.stale {
        Modifier::DIM
    } else {
        Modifier::empty()
    };
    let body_rows = usize::from(area.height.saturating_sub(2));
    let left_pad = 1u16;
    let label_width = 3u16;
    let value_width = 4u16;
    for (index, row) in section.rows.iter().take(body_rows).enumerate() {
        let y = area.y + 2 + index as u16;
        let label_x = area.x.saturating_add(left_pad);
        put_text(
            buffer,
            label_x,
            y,
            label_width.min(area.right().saturating_sub(label_x)),
            row.label,
            Style::default()
                .fg(palette.overlay1)
                .add_modifier(dim_if_stale),
        );

        let value_x = label_x.saturating_add(label_width + 1);
        let value_style = if row.value_unavailable {
            Style::default()
                .fg(palette.overlay0)
                .add_modifier(Modifier::DIM)
        } else if let Some(level) = row.value_level {
            Style::default()
                .fg(color_for_level(level, palette))
                .add_modifier(Modifier::BOLD | dim_if_stale)
        } else {
            Style::default().fg(palette.text).add_modifier(dim_if_stale)
        };
        let value_limit = value_width.min(area.right().saturating_sub(value_x));
        put_text(
            buffer,
            value_x,
            y,
            value_limit,
            row.value.as_str(),
            value_style,
        );

        let pct_str = row.pct.as_str();
        let pct_width = display_width(pct_str).min(area.width);
        let pct_x = area.right().saturating_sub(pct_width);
        let value_end = value_x.saturating_add(value_width);
        if pct_x <= value_end {
            continue;
        }
        let pct_style = match row.pct_level {
            Some(level) => Style::default()
                .fg(color_for_level(level, palette))
                .add_modifier(Modifier::BOLD | dim_if_stale),
            None => Style::default()
                .fg(palette.overlay0)
                .add_modifier(Modifier::DIM),
        };
        put_text(buffer, pct_x, y, pct_width, pct_str, pct_style);

        let bar_x = value_end.saturating_add(1);
        let pct_gap = u16::from(pct_width <= 3);
        let bar_end = pct_x.saturating_sub(pct_gap);
        let bar_width = bar_end.saturating_sub(bar_x);
        render_bar(
            buffer,
            bar_x,
            y,
            bar_width,
            row.bar_pct,
            row.bar_level,
            section.stale,
            palette,
        );
    }
}

pub(super) fn render_i9_metrics_section(
    buffer: &mut Buffer,
    area: Rect,
    state: &I9MetricsState,
    config: &ClientShellConfig,
    collapsed: bool,
    toggle_hovered: bool,
    shares_bottom_row: bool,
    hits: &mut ShellHitMap,
) {
    if area.is_empty() || !state.enabled {
        return;
    }
    let display = state.display_snapshot();
    render_metrics_section(
        buffer,
        area,
        config,
        MetricsSectionRender {
            title: state.title(),
            header_dot: display.header_dot,
            stale: display.stale,
            rows: &display.rows,
            collapsed,
            toggle_hovered,
            shares_bottom_row,
        },
        &mut hits.i9_metrics_toggle,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_remote_metrics_url_enforces_loopback_and_defaults_path() {
        let full = parse_remote_metrics_url("http://127.0.0.1:3030/api/live?channels=system,gpu")
            .expect("full loopback url");
        assert_eq!(full.addr, SocketAddr::from(([127, 0, 0, 1], 3030)));
        assert_eq!(full.host_header, "127.0.0.1:3030");
        assert_eq!(full.path, "/api/live?channels=system,gpu");

        let shorthand = parse_remote_metrics_url("localhost:3030").expect("shorthand loopback");
        assert_eq!(shorthand.addr, SocketAddr::from(([127, 0, 0, 1], 3030)));
        assert_eq!(shorthand.path, DEFAULT_SSE_PATH);

        let ipv6 = parse_remote_metrics_url("http://[::1]:3030/").expect("ipv6 loopback");
        assert_eq!(
            ipv6.addr,
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 3030)
        );
        assert_eq!(ipv6.path, DEFAULT_SSE_PATH);

        assert!(parse_remote_metrics_url("http://192.168.1.10:3030/api/live").is_none());
        assert!(parse_remote_metrics_url("https://127.0.0.1:3030/api/live").is_none());
        assert!(parse_remote_metrics_url("http://127.0.0.1:0/api/live").is_none());
        assert!(parse_remote_metrics_url("http://user@127.0.0.1:3030/api/live").is_none());
        assert!(parse_remote_metrics_url("http://127.0.0.1:3030/api\r\nX-Inject: 1").is_none());
    }

    #[test]
    fn remote_metrics_state_defaults_disabled_and_respects_config() {
        let mut state = I9MetricsState::with_config(None, None);
        assert!(!state.enabled);
        assert_eq!(state.title(), "remote");

        state.set_configured(Some("http://192.168.1.2:3030"), Some("lan"));
        assert!(!state.enabled);

        state.set_configured(Some("127.0.0.1:3030"), Some("  i9\n"));
        assert!(state.enabled);
        assert_eq!(state.title(), "i9");
        assert_eq!(state.link, Some(I9FeedLink::Connecting));

        state.set_configured(None, None);
        assert!(!state.enabled);
        assert_eq!(state.link, None);
    }

    #[test]
    fn parse_sse_event_decodes_system_and_gpu_readings() {
        let system = parse_sse_event(
            "system",
            r#"{"_tag":"measured","sample":{"measuredAt":1,"load1":0.43,"cores":32,"memoryBytes":{"used":17179869184,"total":98577813504},"diskBytes":{"used":1086742110208,"total":1965172678656},"cpuCelsius":{"used":37,"total":100},"networkBytesPerSecond":null}}"#,
        );
        assert!(matches!(
            system,
            Some(I9MetricsUpdate::System(I9SystemMetrics { cores: 32, .. }))
        ));

        let gpu = parse_sse_event(
            "gpu",
            r#"{"_tag":"measured","sample":{"measuredAt":1,"watts":{"used":11.2,"total":380},"memoryBytes":{"used":2097152,"total":17094934528},"gpuCelsius":{"used":36,"total":88}}}"#,
        );
        assert_eq!(
            gpu,
            Some(I9MetricsUpdate::Gpu(I9GpuMetrics {
                watts: MetricAmount {
                    used: 11.2,
                    total: 380.0,
                },
                gpu_celsius: Some(MetricAmount {
                    used: 36.0,
                    total: 88.0,
                }),
            }))
        );

        assert_eq!(
            parse_sse_event("gpu", r#"{"_tag":"failed","at":1,"detail":"nvml"}"#),
            Some(I9MetricsUpdate::GpuFailed)
        );
        assert_eq!(parse_sse_event("servers", r#"{"_tag":"measured"}"#), None);
    }

    #[tokio::test]
    async fn chunked_reader_reassembles_split_sse_lines() {
        let (mut writer, reader) = tokio::io::duplex(64);
        let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(4);
        let should_quit = AtomicBool::new(false);
        let mut received_event = false;

        let producer = tokio::spawn(async move {
            for fragment in [
                b"11\r\nevent: ".as_slice(),
                b"system\ndat\r\n1",
                b"6\r\na: {\"_tag\":",
                b"\"failed\"}\n\n\r\n0\r\n\r\n",
            ] {
                writer.write_all(fragment).await.unwrap();
                tokio::task::yield_now().await;
            }
        });

        read_chunked_sse_async(
            BufReader::new(reader),
            &event_tx,
            &should_quit,
            &mut received_event,
        )
        .await
        .unwrap();
        producer.await.unwrap();

        assert!(received_event);
        assert!(matches!(
            event_rx.try_recv(),
            Ok(ClientLoopEvent::I9Metrics(I9MetricsUpdate::SystemFailed))
        ));
        assert!(event_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn chunked_reader_rejects_bad_terminator_and_handles_bare_lf() {
        let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(4);
        let should_quit = AtomicBool::new(false);
        let mut received_event = false;

        let lf_payload = b"b\nevent: gpu\n\n19\ndata: {\"_tag\":\"failed\"}\n\n\n0\n\n";
        read_chunked_sse_async(
            BufReader::new(&lf_payload[..]),
            &event_tx,
            &should_quit,
            &mut received_event,
        )
        .await
        .unwrap();
        assert!(received_event);
        assert!(matches!(
            event_rx.try_recv(),
            Ok(ClientLoopEvent::I9Metrics(I9MetricsUpdate::GpuFailed))
        ));

        for bad_payload in [
            b"5\r\nhelloXX0\r\n\r\n".as_slice(),
            b"5\r\nhello\rX0\r\n\r\n".as_slice(),
        ] {
            let mut bad_received = false;
            let err = read_chunked_sse_async(
                BufReader::new(bad_payload),
                &event_tx,
                &should_quit,
                &mut bad_received,
            )
            .await
            .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert!(!bad_received);
        }
    }

    #[test]
    fn compact_formatters_stay_within_four_columns_across_boundaries() {
        assert_eq!(format_bytes_compact(9.94 * GIB).as_str(), "9.9G");
        assert_eq!(format_bytes_compact(9.96 * GIB).as_str(), " 10G");
        assert_eq!(format_bytes_compact(999.4 * GIB).as_str(), "999G");
        assert_eq!(format_bytes_compact(999.5 * GIB).as_str(), "1.0T");
        assert_eq!(format_bytes_compact(9.96 * TIB).as_str(), " 10T");
        assert_eq!(format_bytes_compact(f64::NAN).as_str(), "  --");
        assert_eq!(format_celsius_compact(36.4).as_str(), "36°C");
        assert_eq!(format_celsius_compact(100.0).as_str(), "100°");
        assert_eq!(format_celsius_compact(f64::INFINITY).as_str(), " -°C");
    }

    #[test]
    fn metrics_state_apply_ignores_invisible_float_jitter_and_clears_on_failure() {
        let mut state = I9MetricsState::default();
        state.enable();
        let sample = I9SystemMetrics {
            load1: 1.5,
            cores: 32,
            memory_bytes: MetricAmount {
                used: 16.0 * GIB,
                total: 92.0 * GIB,
            },
            disk_bytes: MetricAmount {
                used: 1024.0 * GIB,
                total: 1830.0 * GIB,
            },
            cpu_celsius: MetricAmount {
                used: 38.0,
                total: 100.0,
            },
        };
        assert!(state.apply(I9MetricsUpdate::System(sample)));
        let jittered = I9SystemMetrics {
            load1: 1.51,
            memory_bytes: MetricAmount {
                used: 16.01 * GIB,
                total: 92.0 * GIB,
            },
            ..sample
        };
        assert!(!state.apply(I9MetricsUpdate::System(jittered)));
        assert!(state.apply(I9MetricsUpdate::SystemFailed));
        assert!(state.system.is_none());
        assert!(state.system_failed);
        assert!(state.apply(I9MetricsUpdate::LinkLost));
        assert!(!state.apply(I9MetricsUpdate::LinkLost));
    }
}
