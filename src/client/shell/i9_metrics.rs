use std::io;
#[cfg(test)]
use std::io::{BufRead, Read};
use std::net::SocketAddr;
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

const PDASH_ADDR: ([u8; 4], u16) = ([127, 0, 0, 1], 3030);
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
enum MetricLevel {
    Good,
    High,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeaderDot {
    Open(MetricLevel),
    OpenMuted,
    Connecting,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CompactText {
    bytes: [u8; 8],
    len: u8,
}

impl CompactText {
    fn from_str(text: &str) -> Self {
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

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderedMetricRow {
    label: &'static str,
    value: CompactText,
    value_level: Option<MetricLevel>,
    value_unavailable: bool,
    pct: CompactText,
    pct_level: Option<MetricLevel>,
    bar_pct: Option<u8>,
    bar_level: Option<MetricLevel>,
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
    pub(crate) link: Option<I9FeedLink>,
    pub(crate) system: Option<I9SystemMetrics>,
    pub(crate) system_failed: bool,
    pub(crate) gpu: Option<I9GpuMetrics>,
    pub(crate) gpu_failed: bool,
    cached_display: Option<I9DisplaySnapshot>,
}

impl I9MetricsState {
    pub(crate) fn enable(&mut self) {
        self.enabled = true;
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

#[cfg(test)]
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    out: &mut String,
    max_bytes: usize,
) -> io::Result<usize> {
    out.clear();
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf()?;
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

#[cfg(test)]
struct ChunkedReader<R> {
    inner: R,
    remaining: usize,
    done: bool,
}

#[cfg(test)]
impl<R: BufRead> ChunkedReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            remaining: 0,
            done: false,
        }
    }

    fn read_chunk_size(&mut self) -> io::Result<usize> {
        let mut line = String::new();
        loop {
            let read = read_bounded_line(&mut self.inner, &mut line, MAX_LINE_BYTES)?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof before chunk size",
                ));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let hex = trimmed.split(';').next().unwrap_or(trimmed).trim();
            return usize::from_str_radix(hex, 16)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err));
        }
    }

    fn consume_chunk_terminator(&mut self) -> io::Result<()> {
        let mut first = [0u8; 1];
        self.inner.read_exact(&mut first)?;
        match first[0] {
            b'\n' => Ok(()),
            b'\r' => {
                let mut second = [0u8; 1];
                self.inner.read_exact(&mut second)?;
                if second[0] == b'\n' {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "expected LF after CR in chunk terminator",
                    ))
                }
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid chunk terminator",
            )),
        }
    }

    fn drain_trailers(&mut self) -> io::Result<()> {
        let mut line = String::new();
        for _ in 0..MAX_HEADER_LINES {
            let read = read_bounded_line(&mut self.inner, &mut line, MAX_LINE_BYTES)?;
            if read == 0 || line.trim().is_empty() {
                return Ok(());
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "too many chunked trailers",
        ))
    }
}

#[cfg(test)]
impl<R: BufRead> Read for ChunkedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let size = self.read_chunk_size()?;
            if size == 0 {
                self.done = true;
                let _ = self.drain_trailers();
                return Ok(0);
            }
            self.remaining = size;
        }
        let max_len = buf.len().min(self.remaining);
        let read = self.inner.read(&mut buf[..max_len])?;
        if read == 0 {
            self.done = true;
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "eof inside chunk body",
            ));
        }
        self.remaining -= read;
        if self.remaining == 0 {
            self.consume_chunk_terminator()?;
        }
        Ok(read)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::client) struct I9MetricsControl {
    pub(in crate::client) visible: bool,
    pub(in crate::client) wake_gen: u64,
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
    event_tx: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: &AtomicBool,
    received_event: &mut bool,
) -> io::Result<()> {
    let addr = SocketAddr::from(PDASH_ADDR);
    let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pdash connect timed out"))??;
    let request = b"GET /api/live?channels=system,gpu HTTP/1.1\r\nHost: 127.0.0.1:3030\r\nAccept: text/event-stream\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n";
    tokio::time::timeout(WRITE_TIMEOUT, stream.write_all(request))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pdash write timed out"))??;
    tokio::time::timeout(WRITE_TIMEOUT, stream.flush())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pdash flush timed out"))??;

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
    initial_visible: bool,
) -> tokio::sync::watch::Sender<I9MetricsControl> {
    let (control_tx, mut control_rx) = tokio::sync::watch::channel(I9MetricsControl {
        visible: initial_visible,
        wake_gen: 0,
    });
    tokio::spawn(async move {
        let mut backoff_secs = 1u64;
        let mut sent_link_lost = false;
        while !should_quit.load(Ordering::Relaxed) && !event_tx.is_closed() {
            if !control_rx.borrow().visible {
                if control_rx.changed().await.is_err() {
                    break;
                }
                backoff_secs = 1;
                continue;
            }
            let started = Instant::now();
            let mut received_event = false;
            let mut wake_requested = false;
            tokio::select! {
                _ = connect_and_stream_async(&event_tx, &should_quit, &mut received_event) => {}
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
                if !control_rx.borrow().visible {
                    continue;
                }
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
                    backoff_secs = 1;
                }
            }
        }
    });
    control_tx
}

fn ratio_of(used: f64, total: f64) -> Option<f64> {
    if used.is_finite() && total.is_finite() && total > 0.0 {
        Some((used / total).max(0.0))
    } else {
        None
    }
}

fn level_of(share: f64) -> MetricLevel {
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

fn format_bytes_compact(bytes: f64) -> CompactText {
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

fn format_celsius_compact(celsius: f64) -> CompactText {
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

fn make_rendered_row(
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

pub(super) fn render_i9_metrics_section(
    buffer: &mut Buffer,
    area: Rect,
    state: &I9MetricsState,
    config: &ClientShellConfig,
    collapsed: bool,
    toggle_hovered: bool,
    hits: &mut ShellHitMap,
) {
    if area.is_empty() || !state.enabled {
        return;
    }
    let palette = &config.palette;
    let display = state.display_snapshot();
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
    let (dot_glyph, dot_color) = match display.header_dot {
        HeaderDot::Open(level) => ("●", color_for_level(level, palette)),
        HeaderDot::OpenMuted => ("●", palette.overlay0),
        HeaderDot::Connecting => ("◐", palette.yellow),
        HeaderDot::Lost => ("·", palette.overlay0),
    };
    let dot_inset = if area.height == 2 { 2u16 } else { 0u16 };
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
    if config.mouse_capture || collapsed {
        let hovered = toggle_hovered && config.mouse_capture;
        if hovered {
            let label = if collapsed { " ▸ i9 " } else { " ▾ i9 " };
            let width = 6u16.min(right_limit);
            put_text(
                buffer,
                area.x,
                header_y,
                width,
                label,
                Style::default()
                    .fg(palette.text)
                    .bg(palette.surface0)
                    .add_modifier(Modifier::BOLD),
            );
            hits.i9_metrics_toggle = Rect::new(area.x, header_y, width, 1);
        } else {
            let marker = if collapsed { " ▸" } else { " ▾" };
            let width = 5u16.min(right_limit);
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
                put_text(
                    buffer,
                    area.x.saturating_add(2),
                    header_y,
                    width.saturating_sub(2),
                    " i9",
                    Style::default()
                        .fg(palette.overlay0)
                        .add_modifier(Modifier::BOLD),
                );
            } else {
                put_text(
                    buffer,
                    area.x,
                    header_y,
                    width,
                    if collapsed { " ▸ i9" } else { " ▾ i9" },
                    Style::default()
                        .fg(palette.overlay0)
                        .add_modifier(Modifier::BOLD),
                );
            }
            if config.mouse_capture {
                hits.i9_metrics_toggle = Rect::new(area.x, header_y, width, 1);
            }
        }
    } else {
        put_text(
            buffer,
            area.x,
            header_y,
            right_limit,
            " i9",
            Style::default()
                .fg(palette.overlay0)
                .add_modifier(Modifier::BOLD),
        );
    }

    if collapsed || area.height < 3 {
        return;
    }

    let dim_if_stale = if display.stale {
        Modifier::DIM
    } else {
        Modifier::empty()
    };
    let body_rows = usize::from(area.height.saturating_sub(2));
    let left_pad = 1u16;
    let label_width = 3u16;
    let value_width = 4u16;
    for (index, row) in display.rows.iter().take(body_rows).enumerate() {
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
            display.stale,
            palette,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use super::*;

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

    #[test]
    fn chunked_reader_reassembles_split_sse_lines() {
        let payload =
            b"11\r\nevent: system\ndat\r\n16\r\na: {\"_tag\":\"failed\"}\n\n\r\n0\r\n\r\n";
        let mut reader = ChunkedReader::new(Cursor::new(&payload[..]));
        let mut decoded = String::new();
        reader.read_to_string(&mut decoded).unwrap();
        assert_eq!(decoded, "event: system\ndata: {\"_tag\":\"failed\"}\n\n");
    }

    #[test]
    fn chunked_reader_rejects_bad_terminator_and_handles_bare_lf() {
        let lf_payload = b"5\nhello\n0\n\n";
        let mut reader = ChunkedReader::new(Cursor::new(&lf_payload[..]));
        let mut decoded = String::new();
        reader.read_to_string(&mut decoded).unwrap();
        assert_eq!(decoded, "hello");

        let bad_payload = b"5\r\nhelloXX0\r\n\r\n";
        let mut bad_reader = ChunkedReader::new(Cursor::new(&bad_payload[..]));
        let mut out = String::new();
        assert!(bad_reader.read_to_string(&mut out).is_err());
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
