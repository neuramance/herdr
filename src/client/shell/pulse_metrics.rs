use std::io::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use serde::Deserialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use super::render::{display_width, put_text};
use super::{ClientShellConfig, ShellHitMap};
use crate::app::state::Palette;
use crate::client::events::ClientLoopEvent;
use crate::kitty_graphics::{GraphicsOperation, GraphicsOutput, HostCellSize};
use crate::ui::{
    dither_chart_accent, dither_chart_palette_signature, rasterize_dither_area_rgba,
    render_dither_area_braille, DitherAreaChart,
};

const RULE_CHUNK: &str = "────────────────────────────────────────────────────────────────";
const TICK_INTERVAL: Duration = Duration::from_millis(320);
const SERIES_LEN: usize = 24;
const PULSE_IMAGE_ID_A: u32 = 0x6000_0001;
const PULSE_IMAGE_ID_B: u32 = 0x6000_0002;
const PULSE_PLACEMENT_ID: u32 = 1;
const MAX_CANVAS_W: u32 = 720;
const MAX_CANVAS_H: u32 = 540;
const FEED_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const FEED_IO_TIMEOUT: Duration = Duration::from_secs(3);
const FEED_MAX_BODY_BYTES: usize = 64 * 1024;
const FEED_MAX_HEADER_LINES: usize = 64;
const FEED_MAX_LINE_BYTES: usize = 8 * 1024;
const FEED_MIN_REFRESH_SECS: u64 = 5;
const FEED_MAX_REFRESH_SECS: u64 = 3600;
const FEED_MAX_BACKOFF_SECS: u64 = 60;

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct PulseFeedRange {
    #[serde(default)]
    pub(crate) key: String,
    #[serde(default)]
    pub(crate) ref_line: Option<f32>,
    #[serde(default)]
    pub(crate) points: Vec<f32>,
    #[serde(default)]
    pub(crate) focus_index: Option<usize>,
}

impl PulseFeedRange {
    fn sanitized(mut self) -> Option<Self> {
        if self.points.len() < 2 || self.points.len() > 128 {
            return None;
        }
        for pt in &mut self.points {
            if !pt.is_finite() {
                return None;
            }
            *pt = pt.clamp(0.0, 1.0);
        }
        self.ref_line = self
            .ref_line
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0));
        self.focus_index = self
            .focus_index
            .map(|idx| idx.min(self.points.len().saturating_sub(1)));
        self.key = sanitize_short_label(&self.key);
        if self.key.is_empty() {
            return None;
        }
        Some(self)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct PulseFeedPayload {
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) updated_epoch: u64,
    #[serde(default)]
    pub(crate) value: String,
    #[serde(default)]
    pub(crate) default_range: String,
    #[serde(default)]
    pub(crate) ranges: Vec<PulseFeedRange>,
}

impl PulseFeedPayload {
    fn sanitized(self) -> Option<Self> {
        let ranges: Vec<PulseFeedRange> = self
            .ranges
            .into_iter()
            .take(4)
            .filter_map(PulseFeedRange::sanitized)
            .collect();
        if ranges.is_empty() {
            return None;
        }
        let label = sanitize_short_label(&self.label);
        let status = truncate_field(&self.status, 16);
        let value = truncate_field(&self.value, 24);
        let default_range = sanitize_short_label(&self.default_range);
        Some(Self {
            label,
            status,
            updated_epoch: self.updated_epoch,
            value,
            default_range,
            ranges,
        })
    }

    fn is_stale(&self) -> bool {
        self.status.eq_ignore_ascii_case("stale")
    }
}

fn truncate_field(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect()
}

fn sanitize_short_label(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .take(5)
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PulseFeedUpdate {
    Snapshot(Box<PulseFeedPayload>),
    LinkLost,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::client) struct PulseFeedControl {
    pub(in crate::client) visible: bool,
    pub(in crate::client) url: Option<String>,
    pub(in crate::client) refresh_secs: u64,
    pub(in crate::client) wake_gen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LoopbackEndpoint {
    addr: SocketAddr,
    host_header: String,
    path: String,
}

fn parse_loopback_http_url(raw: &str) -> Option<LoopbackEndpoint> {
    let rest = raw.trim().strip_prefix("http://")?;
    if rest.is_empty() || rest.contains('@') || rest.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let (authority, path) = match rest.find('/') {
        Some(pos) => (&rest[..pos], &rest[pos..]),
        None => (rest, "/"),
    };
    if path.len() > 256 || !path.starts_with('/') {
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
    Some(LoopbackEndpoint {
        addr: SocketAddr::new(ip, port),
        host_header,
        path: path.to_owned(),
    })
}

async fn read_bounded_line_async<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut String,
    max_bytes: usize,
    deadline: tokio::time::Instant,
) -> io::Result<usize> {
    out.clear();
    let mut total = 0usize;
    loop {
        let available = tokio::time::timeout_at(deadline, reader.fill_buf())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pulse feed timed out"))??;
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
                "pulse feed line too long",
            ));
        }
        let slice = std::str::from_utf8(&available[..consume])
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        out.push_str(slice);
        reader.consume(consume);
        total += consume;
        if found_newline {
            return Ok(total);
        }
    }
}

async fn read_chunked_body_async<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    deadline: tokio::time::Instant,
) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut line = String::new();
    loop {
        let read =
            read_bounded_line_async(reader, &mut line, FEED_MAX_LINE_BYTES, deadline).await?;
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
        let size = usize::from_str_radix(hex, 16)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if size == 0 {
            return Ok(body);
        }
        if body.len().saturating_add(size) > FEED_MAX_BODY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pulse feed body too large",
            ));
        }
        let start = body.len();
        body.resize(start + size, 0);
        tokio::time::timeout_at(deadline, reader.read_exact(&mut body[start..]))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pulse feed chunk timed out"))??;
        read_bounded_line_async(reader, &mut line, 16, deadline).await?;
    }
}

async fn fetch_loopback_feed(endpoint: &LoopbackEndpoint) -> io::Result<PulseFeedPayload> {
    let mut stream = tokio::time::timeout(FEED_CONNECT_TIMEOUT, TcpStream::connect(endpoint.addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pulse feed connect timed out"))??;
    let deadline = tokio::time::Instant::now() + FEED_IO_TIMEOUT;
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        endpoint.path, endpoint.host_header
    );
    tokio::time::timeout_at(deadline, stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pulse feed write timed out"))??;
    tokio::time::timeout_at(deadline, stream.flush())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pulse feed flush timed out"))??;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let status_read =
        read_bounded_line_async(&mut reader, &mut line, FEED_MAX_LINE_BYTES, deadline).await?;
    if status_read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "pulse feed empty response",
        ));
    }
    let status_code = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok());
    if status_code != Some(200) {
        return Err(io::Error::other("pulse feed returned non-200 status"));
    }

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut header_count = 0usize;
    loop {
        header_count += 1;
        if header_count > FEED_MAX_HEADER_LINES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pulse feed too many headers",
            ));
        }
        let read =
            read_bounded_line_async(&mut reader, &mut line, FEED_MAX_LINE_BYTES, deadline).await?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().ok();
            } else if name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
            {
                chunked = true;
            }
        }
    }

    let body = if chunked {
        read_chunked_body_async(&mut reader, deadline).await?
    } else if let Some(len) = content_length {
        if len > FEED_MAX_BODY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pulse feed body exceeds limit",
            ));
        }
        let mut buf = vec![0u8; len];
        tokio::time::timeout_at(deadline, reader.read_exact(&mut buf))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pulse feed body timed out"))??;
        buf
    } else {
        let mut buf = Vec::new();
        let mut limited = reader.take((FEED_MAX_BODY_BYTES + 1) as u64);
        tokio::time::timeout_at(deadline, limited.read_to_end(&mut buf))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pulse feed body timed out"))??;
        if buf.len() > FEED_MAX_BODY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pulse feed body exceeds limit",
            ));
        }
        buf
    };

    let parsed: PulseFeedPayload =
        serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    parsed
        .sanitized()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid pulse feed payload"))
}

pub(in crate::client) fn spawn_pulse_feed_reader(
    event_tx: tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: Arc<AtomicBool>,
    initial: PulseFeedControl,
) -> tokio::sync::watch::Sender<PulseFeedControl> {
    let (control_tx, mut control_rx) = tokio::sync::watch::channel(initial);
    tokio::spawn(async move {
        let mut backoff_secs = 5u64;
        let mut sent_link_lost = false;
        while !should_quit.load(Ordering::Relaxed) && !event_tx.is_closed() {
            let (visible, url, refresh_secs) = {
                let ctrl = control_rx.borrow();
                (
                    ctrl.visible,
                    ctrl.url.clone(),
                    ctrl.refresh_secs
                        .clamp(FEED_MIN_REFRESH_SECS, FEED_MAX_REFRESH_SECS),
                )
            };
            let Some(endpoint) = url
                .filter(|_| visible)
                .as_deref()
                .and_then(parse_loopback_http_url)
            else {
                if control_rx.changed().await.is_err() {
                    break;
                }
                backoff_secs = 5;
                sent_link_lost = false;
                continue;
            };

            let fetch_result = tokio::select! {
                res = fetch_loopback_feed(&endpoint) => Some(res),
                changed = control_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    backoff_secs = 5;
                    sent_link_lost = false;
                    None
                }
            };
            let Some(result) = fetch_result else {
                continue;
            };
            if should_quit.load(Ordering::Relaxed) || event_tx.is_closed() {
                break;
            }
            let wait_secs = match result {
                Ok(payload) => {
                    sent_link_lost = false;
                    backoff_secs = 5;
                    let _ = event_tx.try_send(ClientLoopEvent::PulseFeed(
                        PulseFeedUpdate::Snapshot(Box::new(payload)),
                    ));
                    refresh_secs
                }
                Err(_) => {
                    if !sent_link_lost {
                        sent_link_lost = true;
                        let _ = event_tx
                            .try_send(ClientLoopEvent::PulseFeed(PulseFeedUpdate::LinkLost));
                    }
                    let wait = backoff_secs;
                    backoff_secs = (backoff_secs * 2).min(FEED_MAX_BACKOFF_SECS);
                    wait
                }
            };
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                changed = control_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    backoff_secs = 5;
                    sent_link_lost = false;
                }
            }
        }
    });
    control_tx
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CanvasRenderKey {
    width: u32,
    height: u32,
    tick: u64,
    feed_configured: bool,
    feed_version: u64,
    feed_stale: bool,
    feed_range_idx: usize,
    palette_hash: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PulseMetricsState {
    pub(crate) tick: u64,
    pub(crate) next_tick_at: Option<Instant>,
    feed_configured: bool,
    feed_snapshot: Option<PulseFeedPayload>,
    feed_stale: bool,
    feed_version: u64,
    selected_range: Option<String>,
    active_image_id: Option<u32>,
    placed_rect: Option<Rect>,
    last_render_key: Option<CanvasRenderKey>,
}

impl PulseMetricsState {
    pub(crate) fn with_feed_configured(configured: bool) -> Self {
        Self {
            feed_configured: configured,
            ..Self::default()
        }
    }

    pub(crate) fn set_feed_configured(&mut self, configured: bool) {
        if self.feed_configured == configured {
            return;
        }
        self.feed_configured = configured;
        if !configured {
            self.feed_snapshot = None;
            self.feed_stale = false;
            self.selected_range = None;
        }
        self.feed_version = self.feed_version.wrapping_add(1);
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.feed_configured
    }

    pub(crate) fn animates_on_timer(&self) -> bool {
        false
    }

    pub(crate) fn active_range_index(&self) -> Option<usize> {
        let snap = self.feed_snapshot.as_ref()?;
        if snap.ranges.is_empty() {
            return None;
        }
        if let Some(selected) = self.selected_range.as_deref() {
            if let Some(idx) = snap
                .ranges
                .iter()
                .position(|r| r.key.eq_ignore_ascii_case(selected))
            {
                return Some(idx);
            }
        }
        if !snap.default_range.is_empty() {
            if let Some(idx) = snap
                .ranges
                .iter()
                .position(|r| r.key.eq_ignore_ascii_case(&snap.default_range))
            {
                return Some(idx);
            }
        }
        Some(0)
    }

    fn active_range(&self) -> Option<&PulseFeedRange> {
        let idx = self.active_range_index()?;
        self.feed_snapshot.as_ref()?.ranges.get(idx)
    }

    pub(crate) fn select_range(&mut self, index: usize) -> bool {
        let Some(key) = self
            .feed_snapshot
            .as_ref()
            .and_then(|snap| snap.ranges.get(index))
            .map(|range| range.key.clone())
        else {
            return false;
        };
        if self.active_range_index() == Some(index) && self.selected_range.as_deref() == Some(&key)
        {
            return false;
        }
        self.selected_range = Some(key);
        true
    }

    pub(crate) fn apply_feed_update(&mut self, update: PulseFeedUpdate) -> bool {
        match update {
            PulseFeedUpdate::Snapshot(payload) => {
                let stale = payload.is_stale();
                let changed = self.feed_snapshot.as_ref() != Some(payload.as_ref())
                    || self.feed_stale != stale;
                self.feed_snapshot = Some(*payload);
                self.feed_stale = stale;
                if changed {
                    self.feed_version = self.feed_version.wrapping_add(1);
                }
                changed
            }
            PulseFeedUpdate::LinkLost => {
                if self.feed_stale {
                    return false;
                }
                self.feed_stale = true;
                self.feed_version = self.feed_version.wrapping_add(1);
                true
            }
        }
    }

    pub(crate) fn next_deadline(&self, active: bool) -> Option<Instant> {
        active.then_some(self.next_tick_at).flatten()
    }

    pub(crate) fn arm_if_needed(&mut self, now: Instant, active: bool) {
        if active {
            if self.next_tick_at.is_none() {
                self.next_tick_at = Some(now + TICK_INTERVAL);
            }
        } else {
            self.next_tick_at = None;
        }
    }

    pub(crate) fn advance_if_due(&mut self, now: Instant, active: bool) -> bool {
        if !active {
            self.next_tick_at = None;
            return false;
        }
        match self.next_tick_at {
            Some(deadline) if now >= deadline => {
                self.tick = self.tick.wrapping_add(1);
                self.next_tick_at = Some(now + TICK_INTERVAL);
                true
            }
            None => {
                self.next_tick_at = Some(now + TICK_INTERVAL);
                false
            }
            Some(_) => false,
        }
    }

    pub(crate) fn encode_kitty_output(
        &mut self,
        canvas_rect: Rect,
        visible: bool,
        cell_size: HostCellSize,
        palette: &Palette,
    ) -> GraphicsOutput {
        if !visible || canvas_rect.is_empty() || !cell_size.is_known() {
            return self.encode_hide();
        }
        let (width, height) = canvas_pixel_dimensions(canvas_rect, cell_size);
        let tick_key = if self.feed_configured { 0 } else { self.tick };
        let key = CanvasRenderKey {
            width,
            height,
            tick: tick_key,
            feed_configured: self.feed_configured,
            feed_version: self.feed_version,
            feed_stale: self.feed_stale,
            feed_range_idx: self.active_range_index().unwrap_or(0),
            palette_hash: dither_chart_palette_signature(palette),
        };
        let mut output = GraphicsOutput::default();
        if self.last_render_key == Some(key) {
            if let Some(active_id) = self.active_image_id {
                let mut bytes = Vec::with_capacity(64);
                encode_place(&mut bytes, canvas_rect, active_id);
                output.push_bytes(bytes);
                self.placed_rect = Some(canvas_rect);
                return output;
            }
        }

        let rgba = rasterize_pulse_state(width, height, self, palette);
        let next_id = match self.active_image_id {
            Some(PULSE_IMAGE_ID_A) => PULSE_IMAGE_ID_B,
            _ => PULSE_IMAGE_ID_A,
        };
        let old_id = self.active_image_id;
        output.operations.push(GraphicsOperation::Upload {
            control: format!("a=t,t=d,f=32,s={width},v={height},i={next_id},q=2"),
            data: Arc::from(rgba),
        });
        let mut bytes = Vec::with_capacity(128);
        encode_place(&mut bytes, canvas_rect, next_id);
        if let Some(previous_id) = old_id {
            if previous_id != next_id {
                crate::kitty_graphics::encode_delete_image(&mut bytes, previous_id);
            }
        }
        output.push_bytes(bytes);
        self.active_image_id = Some(next_id);
        self.placed_rect = Some(canvas_rect);
        self.last_render_key = Some(key);
        output
    }

    pub(crate) fn encode_hide(&mut self) -> GraphicsOutput {
        let mut output = GraphicsOutput::default();
        if let Some(id) = self.active_image_id.take() {
            let mut bytes = Vec::with_capacity(32);
            crate::kitty_graphics::encode_delete_image(&mut bytes, id);
            output.push_bytes(bytes);
        }
        self.placed_rect = None;
        self.last_render_key = None;
        output
    }
}

fn encode_place(out: &mut Vec<u8>, rect: Rect, image_id: u32) {
    let _ = write!(
        out,
        "\x1b[{};{}H\x1b_Ga=p,i={image_id},p={PULSE_PLACEMENT_ID},c={},r={},z=1,C=1,q=2;\x1b\\",
        rect.y + 1,
        rect.x + 1,
        rect.width,
        rect.height
    );
}

fn canvas_pixel_dimensions(rect: Rect, cell_size: HostCellSize) -> (u32, u32) {
    let base_w = u32::from(rect.width).saturating_mul(cell_size.width_px);
    let base_h = u32::from(rect.height).saturating_mul(cell_size.height_px);
    let scale = if cell_size.width_px < 14 || base_w < 320 || base_h < 160 {
        2
    } else {
        1
    };
    let raw_w = base_w.saturating_mul(scale);
    let raw_h = base_h.saturating_mul(scale);
    if raw_w <= MAX_CANVAS_W && raw_h <= MAX_CANVAS_H {
        return (raw_w.max(64), raw_h.max(64));
    }
    let sx = MAX_CANVAS_W as f32 / raw_w.max(1) as f32;
    let sy = MAX_CANVAS_H as f32 / raw_h.max(1) as f32;
    let s = sx.min(sy);
    (
        ((raw_w as f32 * s).round() as u32).clamp(64, MAX_CANVAS_W),
        ((raw_h as f32 * s).round() as u32).clamp(64, MAX_CANVAS_H),
    )
}

struct DemoSeries {
    points: [f32; SERIES_LEN],
    p90: f32,
    focus: usize,
    value_mbps: u32,
}

fn sample_demo_series(tick: u64) -> DemoSeries {
    let t = tick as f32 * 0.18;
    let mut points = [0.0f32; SERIES_LEN];
    for (i, slot) in points.iter_mut().enumerate() {
        let u = i as f32 / (SERIES_LEN - 1) as f32;
        let arch = if u < 0.10 {
            0.12 + 0.04 * (u / 0.10) + 0.02 * (t + u * 6.0).sin()
        } else if u < 0.80 {
            let s = (u - 0.10) / 0.70;
            let curve = 1.0 - (1.0 - s).powf(1.8);
            0.16 + 0.73 * curve + 0.03 * (s * 5.0 + t * 0.75).sin()
        } else if u < 0.93 {
            let s = (u - 0.80) / 0.13;
            let smooth = s * s * (3.0 - 2.0 * s);
            0.89 * (1.0 - smooth) + 0.13 * smooth
        } else {
            0.13 - 0.02 * ((u - 0.93) / 0.07) + 0.01 * (t * 0.8).cos()
        };
        *slot = arch.clamp(0.08, 0.94);
    }
    let mut sorted = points;
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p90 = sorted[((SERIES_LEN - 1) * 72) / 100];
    let focus = (SERIES_LEN * 3 / 4)
        .saturating_add_signed((((t * 0.55 + 1.2).cos() * 2.0).round() as isize).clamp(-3, 2))
        .min(SERIES_LEN - 3);
    let value_mbps = (240.0 + p90 * 64.0).round() as u32;
    DemoSeries {
        points,
        p90,
        focus,
        value_mbps,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PulseRenderOptions {
    pub(crate) collapsed: bool,
    pub(crate) toggle_hovered: bool,
    pub(crate) hovered_range: Option<usize>,
    pub(crate) use_kitty_canvas: bool,
    pub(crate) shares_bottom_row: bool,
}

pub(in crate::client::shell) fn render_pulse_section(
    buffer: &mut Buffer,
    area: Rect,
    pulse: &PulseMetricsState,
    config: &ClientShellConfig,
    options: PulseRenderOptions,
    hits: &mut ShellHitMap,
) {
    hits.pulse_section_toggle = Rect::default();
    hits.pulse_range_tabs = [Rect::default(); 4];
    hits.pulse_canvas = Rect::default();
    if area.height < 2 || area.width < 12 {
        return;
    }

    let palette = &config.palette;
    let mut rx = area.x;
    let mut remaining = area.width;
    let rule_style = Style::default().fg(palette.surface_dim);
    while remaining > 0 {
        let step = remaining.min(64);
        put_text(buffer, rx, area.y, step, RULE_CHUNK, rule_style);
        rx = rx.saturating_add(step);
        remaining = remaining.saturating_sub(step);
    }

    let header_y = area.y + 1;
    let right_limit = if area.height == 2 && options.shares_bottom_row {
        area.width.saturating_sub(2)
    } else {
        area.width
    };
    render_pulse_header(
        buffer,
        Rect::new(area.x, header_y, right_limit, 1),
        options.collapsed,
        options.toggle_hovered && config.mouse_capture,
        config.mouse_capture,
        palette,
        hits,
    );

    if options.collapsed || area.height < 6 {
        return;
    }

    let kpi_y = area.y + 2;
    let footer_y = area.bottom().saturating_sub(1);
    render_kpi_row(
        buffer,
        Rect::new(area.x, kpi_y, area.width, 1),
        pulse,
        palette,
    );
    let footer_width = if options.shares_bottom_row {
        area.width.saturating_sub(2)
    } else {
        area.width
    };
    render_footer_row(
        buffer,
        Rect::new(area.x, footer_y, footer_width, 1),
        pulse,
        FooterContext {
            mouse_capture: config.mouse_capture,
            hovered_range: options.hovered_range,
            palette,
        },
        hits,
    );

    let canvas_rect = pulse_canvas_rect(area, false);
    if canvas_rect.is_empty() {
        return;
    }
    hits.pulse_canvas = canvas_rect;
    let bg_style = Style::default().fg(palette.text).bg(palette.sidebar_bg);
    buffer.set_style(canvas_rect, bg_style);
    if !options.use_kitty_canvas {
        render_braille_fallback(buffer, canvas_rect, pulse, palette);
    }
}

pub(in crate::client::shell) fn render_pulse_text_rows(
    buffer: &mut Buffer,
    area: Rect,
    pulse: &PulseMetricsState,
    config: &ClientShellConfig,
    hovered_range: Option<usize>,
    shares_bottom_row: bool,
    hits: &mut ShellHitMap,
) -> [Option<u16>; 2] {
    hits.pulse_range_tabs = [Rect::default(); 4];
    if area.height < 6 || area.width < 12 {
        return [None, None];
    }
    let palette = &config.palette;
    let kpi_y = area.y + 2;
    let footer_y = area.bottom().saturating_sub(1);
    let bg_style = Style::default().fg(palette.text).bg(palette.sidebar_bg);
    for y in [kpi_y, footer_y] {
        let rect = Rect::new(area.x, y, area.width, 1);
        for x in rect.x..rect.right() {
            if let Some(cell) = buffer.cell_mut((x, y)) {
                cell.reset();
                cell.set_style(bg_style);
            }
        }
    }
    render_kpi_row(
        buffer,
        Rect::new(area.x, kpi_y, area.width, 1),
        pulse,
        palette,
    );
    let footer_width = if shares_bottom_row {
        area.width.saturating_sub(2)
    } else {
        area.width
    };
    render_footer_row(
        buffer,
        Rect::new(area.x, footer_y, footer_width, 1),
        pulse,
        FooterContext {
            mouse_capture: config.mouse_capture,
            hovered_range,
            palette,
        },
        hits,
    );
    [Some(kpi_y), Some(footer_y)]
}

pub(in crate::client::shell) fn pulse_canvas_rect(area: Rect, collapsed: bool) -> Rect {
    if collapsed || area.height < 6 || area.width < 4 {
        return Rect::default();
    }
    let kpi_y = area.y + 2;
    let footer_y = area.bottom().saturating_sub(1);
    let canvas_y = kpi_y.saturating_add(1);
    let canvas_h = footer_y.saturating_sub(canvas_y);
    if canvas_h == 0 {
        Rect::default()
    } else {
        Rect::new(
            area.x.saturating_add(1),
            canvas_y,
            area.width.saturating_sub(1),
            canvas_h,
        )
    }
}

fn render_pulse_header(
    buffer: &mut Buffer,
    area: Rect,
    collapsed: bool,
    hovered: bool,
    clickable: bool,
    palette: &Palette,
    hits: &mut ShellHitMap,
) {
    let width = if hovered { 9u16 } else { 8u16 }.min(area.width);
    if hovered {
        let label = if collapsed {
            " ▸ pulse "
        } else {
            " ▾ pulse "
        };
        put_text(
            buffer,
            area.x,
            area.y,
            width,
            label,
            Style::default()
                .fg(palette.text)
                .bg(palette.surface0)
                .add_modifier(Modifier::BOLD),
        );
    } else {
        let marker = if collapsed { " ▸" } else { " ▾" };
        if width >= 2 {
            put_text(
                buffer,
                area.x,
                area.y,
                2,
                marker,
                Style::default()
                    .fg(palette.overlay1)
                    .add_modifier(Modifier::BOLD),
            );
        }
        if width > 2 {
            put_text(
                buffer,
                area.x.saturating_add(2),
                area.y,
                width.saturating_sub(2),
                " pulse",
                Style::default()
                    .fg(palette.overlay0)
                    .add_modifier(Modifier::BOLD),
            );
        }
    }
    if clickable {
        hits.pulse_section_toggle = Rect::new(area.x, area.y, width, 1);
    }
}

fn render_kpi_row(buffer: &mut Buffer, rect: Rect, pulse: &PulseMetricsState, palette: &Palette) {
    if rect.width < 10 {
        return;
    }
    let mut x = rect.x.saturating_add(1);
    let end = rect.right();
    let mut write_seg = |text: &str, style: Style| {
        let avail = end.saturating_sub(x);
        if avail == 0 {
            return;
        }
        let w = display_width(text).min(avail);
        put_text(buffer, x, rect.y, w, text, style);
        x = x.saturating_add(w);
    };

    if pulse.feed_configured {
        if let Some(snap) = pulse.feed_snapshot.as_ref() {
            let (dot, dot_col) = if pulse.feed_stale {
                ("·", palette.overlay0)
            } else {
                ("●", palette.green)
            };
            write_seg(dot, Style::default().fg(dot_col).bg(palette.sidebar_bg));
            write_seg(" ", Style::default().bg(palette.sidebar_bg));
            let val_style = if pulse.feed_stale {
                Style::default()
                    .fg(palette.text)
                    .bg(palette.sidebar_bg)
                    .add_modifier(Modifier::BOLD | Modifier::DIM)
            } else {
                Style::default()
                    .fg(palette.text)
                    .bg(palette.sidebar_bg)
                    .add_modifier(Modifier::BOLD)
            };
            write_seg(&snap.value, val_style);
        } else if pulse.feed_stale {
            write_seg(
                "· offline",
                Style::default()
                    .fg(palette.overlay0)
                    .bg(palette.sidebar_bg)
                    .add_modifier(Modifier::DIM),
            );
        } else {
            write_seg(
                "◐ ",
                Style::default().fg(palette.yellow).bg(palette.sidebar_bg),
            );
            write_seg(
                "sync...",
                Style::default().fg(palette.overlay1).bg(palette.sidebar_bg),
            );
        }
    } else {
        let demo = sample_demo_series(pulse.tick);
        let val = format!("{}", demo.value_mbps);
        write_seg(
            &val,
            Style::default()
                .fg(palette.text)
                .bg(palette.sidebar_bg)
                .add_modifier(Modifier::BOLD),
        );
        let unit = if rect.width >= 20 { " Mbps" } else { "M" };
        write_seg(
            unit,
            Style::default().fg(palette.overlay1).bg(palette.sidebar_bg),
        );
    }
}

struct FooterContext<'a> {
    mouse_capture: bool,
    hovered_range: Option<usize>,
    palette: &'a Palette,
}

fn render_footer_row(
    buffer: &mut Buffer,
    rect: Rect,
    pulse: &PulseMetricsState,
    ctx: FooterContext<'_>,
    hits: &mut ShellHitMap,
) {
    if rect.width < 10 {
        return;
    }
    let palette = ctx.palette;
    let active_accent = dither_chart_accent(palette);
    let start = rect.x.saturating_add(1);
    let usable = rect.width.saturating_sub(1);
    let end = start.saturating_add(usable);
    if !pulse.feed_configured {
        return;
    }
    let Some(snap) = pulse.feed_snapshot.as_ref() else {
        return;
    };
    let count = snap.ranges.len().min(hits.pulse_range_tabs.len());
    if count == 0 {
        return;
    }
    let total_w: u16 = snap.ranges[..count]
        .iter()
        .map(|r| display_width(&r.key))
        .sum::<u16>()
        + count.saturating_sub(1) as u16;
    if total_w > usable {
        return;
    }
    let active_idx = pulse.active_range_index();
    let mut cx = end.saturating_sub(total_w).max(start);
    for (idx, range) in snap.ranges[..count].iter().enumerate() {
        let w = display_width(&range.key);
        if cx.saturating_add(w) > end {
            break;
        }
        let tab_rect = Rect::new(cx, rect.y, w, 1);
        let style = if active_idx == Some(idx) {
            Style::default()
                .fg(active_accent)
                .bg(palette.surface0)
                .add_modifier(Modifier::BOLD)
        } else if ctx.mouse_capture && ctx.hovered_range == Some(idx) {
            Style::default().fg(palette.subtext0).bg(palette.surface0)
        } else {
            Style::default().fg(palette.overlay0).bg(palette.sidebar_bg)
        };
        put_text(buffer, cx, rect.y, w, &range.key, style);
        if ctx.mouse_capture {
            hits.pulse_range_tabs[idx] = tab_rect;
        }
        cx = cx.saturating_add(w).saturating_add(1);
    }
}

const DEFAULT_GRID_LINES: &[f32] = &[0.5];

fn rasterize_pulse_state(
    width: u32,
    height: u32,
    pulse: &PulseMetricsState,
    palette: &Palette,
) -> Vec<u8> {
    if pulse.feed_configured {
        let Some(range) = pulse.active_range() else {
            let empty = DitherAreaChart {
                points: &[],
                ref_line: None,
                grid_lines: &[],
                focus_index: None,
                dim: 1.0,
            };
            return rasterize_dither_area_rgba(width, height, &empty, palette);
        };
        let chart = DitherAreaChart {
            points: &range.points,
            ref_line: range.ref_line,
            grid_lines: if range.ref_line.is_some() {
                &[]
            } else {
                DEFAULT_GRID_LINES
            },
            focus_index: range.focus_index,
            dim: if pulse.feed_stale { 0.58 } else { 1.0 },
        };
        rasterize_dither_area_rgba(width, height, &chart, palette)
    } else {
        let demo = sample_demo_series(pulse.tick);
        let chart = DitherAreaChart {
            points: &demo.points,
            ref_line: Some(demo.p90),
            grid_lines: &[],
            focus_index: Some(demo.focus),
            dim: 1.0,
        };
        rasterize_dither_area_rgba(width, height, &chart, palette)
    }
}

fn render_braille_fallback(
    buffer: &mut Buffer,
    rect: Rect,
    pulse: &PulseMetricsState,
    palette: &Palette,
) {
    if pulse.feed_configured {
        let Some(range) = pulse.active_range() else {
            let empty = DitherAreaChart {
                points: &[],
                ref_line: None,
                grid_lines: &[],
                focus_index: None,
                dim: 1.0,
            };
            render_dither_area_braille(buffer, rect, &empty, palette);
            return;
        };
        let chart = DitherAreaChart {
            points: &range.points,
            ref_line: range.ref_line,
            grid_lines: &[],
            focus_index: range.focus_index,
            dim: if pulse.feed_stale { 0.58 } else { 1.0 },
        };
        render_dither_area_braille(buffer, rect, &chart, palette);
    } else {
        let demo = sample_demo_series(pulse.tick);
        let chart = DitherAreaChart {
            points: &demo.points,
            ref_line: Some(demo.p90),
            grid_lines: &[],
            focus_index: Some(demo.focus),
            dim: 1.0,
        };
        render_dither_area_braille(buffer, rect, &chart, palette);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_url_parser_enforces_local_http_only() {
        let v4 = parse_loopback_http_url("http://127.0.0.1:18080/pulse").expect("v4 loopback");
        assert_eq!(
            v4.addr,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18080)
        );
        assert_eq!(v4.path, "/pulse");

        let v6 = parse_loopback_http_url("http://[::1]:18080/feed").expect("v6 loopback");
        assert_eq!(
            v6.addr,
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 18080)
        );

        let lh = parse_loopback_http_url("http://localhost:18080").expect("localhost");
        assert_eq!(lh.path, "/");

        for rejected in [
            "https://127.0.0.1:18080/pulse",
            "http://example.com:80/pulse",
            "http://10.0.0.1:18080/pulse",
            "http://user:pass@127.0.0.1:18080/pulse",
            "http://127.0.0.1:0/pulse",
            "http://127.0.0.1:18080/a\r\nX-Bad: 1",
        ] {
            assert!(
                parse_loopback_http_url(rejected).is_none(),
                "expected rejection for {rejected}"
            );
        }
    }

    #[test]
    fn feed_state_stops_timer_animation_and_switches_ranges() {
        let mut state = PulseMetricsState::with_feed_configured(true);
        assert!(!state.animates_on_timer());
        let payload = PulseFeedPayload {
            label: "bal".into(),
            status: "live".into(),
            updated_epoch: 100,
            value: "$42.50".into(),
            default_range: "Y".into(),
            ranges: vec![
                PulseFeedRange {
                    key: "M".into(),
                    ref_line: None,
                    points: vec![0.56, 0.56, 0.56, 0.56],
                    focus_index: Some(3),
                },
                PulseFeedRange {
                    key: "Y".into(),
                    ref_line: Some(0.40),
                    points: vec![0.93, 0.66, 0.40, 0.39],
                    focus_index: Some(3),
                },
                PulseFeedRange {
                    key: "YTD".into(),
                    ref_line: Some(0.50),
                    points: vec![0.80, 0.60, 0.50, 0.45],
                    focus_index: Some(3),
                },
            ],
        };
        assert!(state.apply_feed_update(PulseFeedUpdate::Snapshot(Box::new(payload.clone()))));
        assert_eq!(state.active_range_index(), Some(1));
        assert!(!state.apply_feed_update(PulseFeedUpdate::Snapshot(Box::new(payload))));
        assert!(state.select_range(0));
        assert_eq!(state.active_range_index(), Some(0));
        assert!(!state.select_range(0));
        assert!(state.select_range(2));
        assert_eq!(state.active_range_index(), Some(2));
        assert!(state.apply_feed_update(PulseFeedUpdate::LinkLost));
        assert!(!state.apply_feed_update(PulseFeedUpdate::LinkLost));

        let rgba = rasterize_pulse_state(512, 224, &state, &Palette::catppuccin());
        assert_eq!(rgba.len(), 512 * 224 * 4);
    }

    #[test]
    fn rasterizes_compact_dither_canvas_in_dark_and_light_themes() {
        for palette in [Palette::catppuccin(), Palette::catppuccin_latte()] {
            let state = PulseMetricsState {
                tick: 7,
                ..PulseMetricsState::default()
            };
            let rgba = rasterize_pulse_state(512, 224, &state, &palette);
            assert_eq!(rgba.len(), 512 * 224 * 4);
            let mut distinct_rgb = std::collections::HashSet::new();
            for px in rgba.chunks_exact(4) {
                assert_eq!(px[3], 255);
                distinct_rgb.insert((px[0], px[1], px[2]));
            }
            assert!(
                distinct_rgb.len() >= 10,
                "expected multi-tier dither detail, got {}",
                distinct_rgb.len()
            );
        }
    }

    #[test]
    fn kitty_output_double_buffers_and_cleans_up_on_hide() {
        let palette = Palette::catppuccin();
        let mut state = PulseMetricsState::default();
        let rect = Rect::new(1, 20, 16, 4);
        let cell = HostCellSize {
            width_px: 16,
            height_px: 28,
        };

        let first = state.encode_kitty_output(rect, true, cell, &palette);
        assert_eq!(first.operations.len(), 2);
        let first_bytes = first.into_inline_bytes();
        let first_str = String::from_utf8_lossy(&first_bytes);
        assert!(first_str.contains(&format!("i={PULSE_IMAGE_ID_A}")));

        state.tick += 1;
        let second = state.encode_kitty_output(rect, true, cell, &palette);
        assert_eq!(second.operations.len(), 2);
        let second_bytes = second.into_inline_bytes();
        let second_str = String::from_utf8_lossy(&second_bytes);
        assert!(second_str.contains(&format!("i={PULSE_IMAGE_ID_B}")));
        assert!(second_str.contains(&format!("a=d,d=I,i={PULSE_IMAGE_ID_A}")));

        let hidden = state.encode_kitty_output(rect, false, cell, &palette);
        let hidden_bytes = hidden.into_inline_bytes();
        let hidden_str = String::from_utf8_lossy(&hidden_bytes);
        assert!(hidden_str.contains(&format!("a=d,d=I,i={PULSE_IMAGE_ID_B}")));
        assert!(state.encode_hide().is_empty());
    }

    #[test]
    fn braille_fallback_draws_non_blank_cells() {
        let palette = Palette::catppuccin();
        let rect = Rect::new(0, 0, 16, 4);
        let mut buffer = Buffer::empty(rect);
        let state = PulseMetricsState {
            tick: 3,
            ..PulseMetricsState::default()
        };
        render_braille_fallback(&mut buffer, rect, &state, &palette);
        let non_empty = buffer
            .content
            .iter()
            .filter(|cell| cell.symbol() != "\u{2800}" && cell.symbol() != " ")
            .count();
        assert!(non_empty > 5, "expected braille cells");
    }
}
