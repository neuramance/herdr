#[cfg(target_os = "macos")]
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[cfg(target_os = "macos")]
use std::time::Duration;

use ratatui::{buffer::Buffer, layout::Rect};

use super::i9_metrics::{
    format_bytes_compact, format_celsius_compact, level_of, make_rendered_row, ratio_of,
    render_metrics_section, CompactText, HeaderDot, MetricAmount, MetricsSectionRender,
    RenderedMetricRow,
};
#[cfg(any(target_os = "macos", test))]
use super::i9_metrics::{sanitize_metrics_label, I9MetricsChange};
use super::{ClientShellConfig, ShellHitMap};
#[cfg(target_os = "macos")]
use crate::client::events::ClientLoopEvent;

#[cfg(target_os = "macos")]
const POLL_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(target_os = "macos")]
const THERMAL_CEILING_CELSIUS: f64 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct M4MetricsSample {
    pub(crate) load1: f64,
    pub(crate) cores: u32,
    pub(crate) memory_bytes: Option<MetricAmount>,
    pub(crate) disk_bytes: Option<MetricAmount>,
    pub(crate) cpu_celsius: Option<MetricAmount>,
    pub(crate) gpu_util_pct: Option<f64>,
    pub(crate) gpu_celsius: Option<MetricAmount>,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum M4MetricsUpdate {
    Sample(M4MetricsSample),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct M4DisplaySnapshot {
    header_dot: HeaderDot,
    rows: [RenderedMetricRow; 4],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct M4MetricsState {
    pub(crate) enabled: bool,
    pub(crate) label: Option<String>,
    pub(crate) sample: Option<M4MetricsSample>,
    cached_display: Option<M4DisplaySnapshot>,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_macos_chip_label(brand: &str) -> String {
    let lower = brand.to_ascii_lowercase();
    if let Some(pos) = lower.find("apple m") {
        let rest = &lower[pos + "apple m".len()..];
        let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return format!("m{digits}");
        }
    }
    "mac".to_owned()
}

pub(crate) fn detect_local_chip_label() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        static DETECTED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        DETECTED
            .get_or_init(|| {
                macos_collector::read_cpu_brand_string()
                    .map(|brand| parse_macos_chip_label(&brand))
                    .unwrap_or_else(|| "mac".to_owned())
            })
            .as_str()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "mac"
    }
}

impl M4MetricsState {
    pub(crate) fn title(&self) -> &str {
        match self.label.as_deref() {
            Some(label) => label,
            None => detect_local_chip_label(),
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn set_configured(&mut self, enabled: bool, label: Option<&str>) {
        self.label = label.and_then(sanitize_metrics_label);
        if enabled {
            if !self.enabled {
                self.enabled = true;
                self.cached_display = Some(build_display_snapshot(self));
            }
        } else {
            self.enabled = false;
            self.sample = None;
            self.cached_display = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn enable(&mut self) {
        self.enabled = true;
        self.cached_display = Some(build_display_snapshot(self));
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn apply_with_change(&mut self, update: M4MetricsUpdate) -> I9MetricsChange {
        let before = self
            .cached_display
            .unwrap_or_else(|| build_display_snapshot(self));
        match update {
            M4MetricsUpdate::Sample(sample) => {
                self.sample = Some(sample);
            }
        }
        let after = build_display_snapshot(self);
        self.cached_display = Some(after);
        I9MetricsChange {
            header_changed: before.header_dot != after.header_dot,
            body_changed: before.rows != after.rows,
        }
    }

    #[cfg(test)]
    pub(crate) fn apply(&mut self, update: M4MetricsUpdate) -> bool {
        let change = self.apply_with_change(update);
        change.header_changed || change.body_changed
    }

    fn display_snapshot(&self) -> M4DisplaySnapshot {
        self.cached_display
            .unwrap_or_else(|| build_display_snapshot(self))
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::client) struct M4MetricsControl {
    pub(in crate::client) visible: bool,
    pub(in crate::client) wake_gen: u64,
}

fn worst_share(sample: &M4MetricsSample) -> Option<f64> {
    let mut worst: Option<f64> = None;
    let mut include = |share: Option<f64>| {
        if let Some(share) = share {
            worst = Some(worst.map_or(share, |current| current.max(share)));
        }
    };
    include(ratio_of(sample.load1, f64::from(sample.cores)));
    if let Some(mem) = sample.memory_bytes {
        include(ratio_of(mem.used, mem.total));
    }
    if let Some(disk) = sample.disk_bytes {
        include(ratio_of(disk.used, disk.total));
    }
    if let Some(temp) = sample.cpu_celsius {
        include(ratio_of(temp.used, temp.total));
    }
    if let Some(util) = sample.gpu_util_pct {
        include(ratio_of(util, 100.0));
    }
    if let Some(temp) = sample.gpu_celsius {
        include(ratio_of(temp.used, temp.total));
    }
    worst
}

fn build_display_snapshot(state: &M4MetricsState) -> M4DisplaySnapshot {
    let Some(sample) = state.sample else {
        return M4DisplaySnapshot {
            header_dot: HeaderDot::Connecting,
            rows: [
                make_rendered_row("ld ", None, CompactText::from_str(" -°C"), None, true),
                make_rendered_row("mem", None, CompactText::from_str("  --"), None, true),
                make_rendered_row("dsk", None, CompactText::from_str("  --"), None, true),
                make_rendered_row("gpu", None, CompactText::from_str(" -°C"), None, true),
            ],
        };
    };

    let header_dot = match worst_share(&sample) {
        Some(share) => HeaderDot::Open(level_of(share)),
        None => HeaderDot::OpenMuted,
    };
    let load = match sample.cpu_celsius {
        Some(temp) => make_rendered_row(
            "ld ",
            ratio_of(sample.load1, f64::from(sample.cores)),
            format_celsius_compact(temp.used),
            ratio_of(temp.used, temp.total),
            false,
        ),
        None => make_rendered_row(
            "ld ",
            ratio_of(sample.load1, f64::from(sample.cores)),
            CompactText::from_str(" -°C"),
            None,
            true,
        ),
    };
    let mem = match sample.memory_bytes {
        Some(mem) => make_rendered_row(
            "mem",
            ratio_of(mem.used, mem.total),
            format_bytes_compact(mem.used),
            None,
            false,
        ),
        None => make_rendered_row("mem", None, CompactText::from_str("  --"), None, true),
    };
    let disk = match sample.disk_bytes {
        Some(disk) => make_rendered_row(
            "dsk",
            ratio_of(disk.used, disk.total),
            format_bytes_compact(disk.used),
            None,
            false,
        ),
        None => make_rendered_row("dsk", None, CompactText::from_str("  --"), None, true),
    };
    let gpu = match sample.gpu_celsius {
        Some(temp) => make_rendered_row(
            "gpu",
            sample.gpu_util_pct.and_then(|util| ratio_of(util, 100.0)),
            format_celsius_compact(temp.used),
            ratio_of(temp.used, temp.total),
            false,
        ),
        None => make_rendered_row(
            "gpu",
            sample.gpu_util_pct.and_then(|util| ratio_of(util, 100.0)),
            CompactText::from_str(" -°C"),
            None,
            true,
        ),
    };
    M4DisplaySnapshot {
        header_dot,
        rows: [load, mem, disk, gpu],
    }
}

pub(super) fn render_m4_metrics_section(
    buffer: &mut Buffer,
    area: Rect,
    state: &M4MetricsState,
    config: &ClientShellConfig,
    collapsed: bool,
    toggle_hovered: bool,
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
            stale: false,
            rows: &display.rows,
            collapsed,
            toggle_hovered,
            shares_bottom_row: true,
        },
        &mut hits.m4_metrics_toggle,
    );
}

#[cfg(target_os = "macos")]
pub(in crate::client) fn spawn_m4_metrics_reader(
    event_tx: tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: Arc<AtomicBool>,
    initial_visible: bool,
) -> tokio::sync::watch::Sender<M4MetricsControl> {
    let (control_tx, mut control_rx) = tokio::sync::watch::channel(M4MetricsControl {
        visible: initial_visible,
        wake_gen: 0,
    });
    tokio::spawn(async move {
        let mut sampler: Option<macos_collector::MacosTelemetrySampler> = None;
        while !should_quit.load(Ordering::Relaxed) && !event_tx.is_closed() {
            if !control_rx.borrow().visible {
                if control_rx.changed().await.is_err() {
                    break;
                }
                continue;
            }
            let current = sampler.take();
            let result = tokio::task::spawn_blocking(move || {
                let mut active =
                    current.unwrap_or_else(macos_collector::MacosTelemetrySampler::new);
                let sample = active.sample();
                (active, sample)
            })
            .await;
            let Ok((active, sample)) = result else {
                break;
            };
            sampler = Some(active);
            if let Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) =
                event_tx.try_send(ClientLoopEvent::M4Metrics(M4MetricsUpdate::Sample(sample)))
            {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(POLL_INTERVAL) => {}
                changed = control_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
        }
    });
    control_tx
}

#[cfg(target_os = "macos")]
mod macos_collector {
    use std::ffi::{c_char, c_void};
    use std::mem::{self, MaybeUninit};
    use std::ptr;

    use super::{M4MetricsSample, MetricAmount, THERMAL_CEILING_CELSIUS};

    const KERN_SUCCESS: libc::kern_return_t = 0;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT64_TYPE: isize = 4;
    const SMC_SELECTOR_YPC_EVENT: u32 = 2;
    const SMC_CMD_READ_BYTES: u8 = 5;
    const SMC_CMD_READ_INDEX: u8 = 8;
    const SMC_CMD_READ_KEYINFO: u8 = 9;
    const SMC_TYPE_FLT: u32 = u32::from_be_bytes(*b"flt ");
    const SMC_TYPE_UI32: u32 = u32::from_be_bytes(*b"ui32");
    const SMC_KEY_COUNT: u32 = u32::from_be_bytes(*b"#KEY");

    type IoObjectT = u32;
    type IoConnectT = u32;
    type IoIteratorT = u32;
    type CfTypeRef = *const c_void;
    type CfStringRef = *const c_void;
    type CfDictionaryRef = *const c_void;
    type CfTypeId = usize;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmcKeyDataVers {
        major: c_char,
        minor: c_char,
        build: c_char,
        reserved: c_char,
        release: u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmcPLimitData {
        version: u16,
        length: u16,
        cpu_plimit: u32,
        gpu_plimit: u32,
        mem_plimit: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmcKeyInfoData {
        data_size: u32,
        data_type: u32,
        data_attributes: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmcKeyData {
        key: u32,
        vers: SmcKeyDataVers,
        p_limit_data: SmcPLimitData,
        key_info: SmcKeyInfoData,
        result: u8,
        status: u8,
        data8: u8,
        data32: u32,
        bytes: [u8; 32],
    }

    const _: () = assert!(mem::size_of::<SmcKeyData>() == 80);

    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_host_self() -> libc::mach_port_t;
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            port: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CfDictionaryRef;
        fn IOServiceGetMatchingService(
            main_port: libc::mach_port_t,
            matching: CfDictionaryRef,
        ) -> IoObjectT;
        fn IOServiceGetMatchingServices(
            main_port: libc::mach_port_t,
            matching: CfDictionaryRef,
            existing: *mut IoIteratorT,
        ) -> libc::kern_return_t;
        fn IOServiceOpen(
            service: IoObjectT,
            owning_task: libc::mach_port_t,
            kind: u32,
            connect: *mut IoConnectT,
        ) -> libc::kern_return_t;
        fn IOServiceClose(connect: IoConnectT) -> libc::kern_return_t;
        fn IOConnectCallStructMethod(
            connection: IoConnectT,
            selector: u32,
            input_struct: *const c_void,
            input_struct_cnt: usize,
            output_struct: *mut c_void,
            output_struct_cnt: *mut usize,
        ) -> libc::kern_return_t;
        fn IOIteratorNext(iterator: IoIteratorT) -> IoObjectT;
        fn IOObjectRelease(object: IoObjectT) -> libc::kern_return_t;
        fn IORegistryEntryCreateCFProperty(
            entry: IoObjectT,
            key: CfStringRef,
            allocator: CfTypeRef,
            options: u32,
        ) -> CfTypeRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            alloc: CfTypeRef,
            c_str: *const c_char,
            encoding: u32,
        ) -> CfStringRef;
        fn CFGetTypeID(cf: CfTypeRef) -> CfTypeId;
        fn CFDictionaryGetTypeID() -> CfTypeId;
        fn CFDictionaryGetValue(the_dict: CfDictionaryRef, key: CfTypeRef) -> CfTypeRef;
        fn CFNumberGetTypeID() -> CfTypeId;
        fn CFNumberGetValue(number: CfTypeRef, the_type: isize, value_ptr: *mut c_void) -> bool;
        fn CFRelease(cf: CfTypeRef);
    }

    struct SmcHandle {
        conn: IoConnectT,
        cpu_temp_keys: Vec<u32>,
        gpu_temp_keys: Vec<u32>,
    }

    impl SmcHandle {
        fn open() -> Option<Self> {
            unsafe {
                let matching = IOServiceMatching(c"AppleSMC".as_ptr());
                if matching.is_null() {
                    return None;
                }
                let service = IOServiceGetMatchingService(0, matching);
                if service == 0 {
                    return None;
                }
                let mut conn: IoConnectT = 0;
                let kr = IOServiceOpen(service, mach_task_self_, 0, &mut conn);
                IOObjectRelease(service);
                if kr != KERN_SUCCESS || conn == 0 {
                    return None;
                }
                let mut handle = Self {
                    conn,
                    cpu_temp_keys: Vec::new(),
                    gpu_temp_keys: Vec::new(),
                };
                handle.discover_keys();
                Some(handle)
            }
        }

        fn call(&self, input: &SmcKeyData) -> Option<SmcKeyData> {
            let mut output = SmcKeyData::default();
            let mut out_size = mem::size_of::<SmcKeyData>();
            let kr = unsafe {
                IOConnectCallStructMethod(
                    self.conn,
                    SMC_SELECTOR_YPC_EVENT,
                    (input as *const SmcKeyData).cast(),
                    mem::size_of::<SmcKeyData>(),
                    (&mut output as *mut SmcKeyData).cast(),
                    &mut out_size,
                )
            };
            (kr == KERN_SUCCESS).then_some(output)
        }

        fn read_key_info(&self, key: u32) -> Option<(u32, u32)> {
            let input = SmcKeyData {
                key,
                data8: SMC_CMD_READ_KEYINFO,
                ..SmcKeyData::default()
            };
            let output = self.call(&input)?;
            if output.key_info.data_size == 0 {
                return None;
            }
            Some((output.key_info.data_size, output.key_info.data_type))
        }

        fn read_float_checked(&self, key: u32) -> Option<f64> {
            let input = SmcKeyData {
                key,
                key_info: SmcKeyInfoData {
                    data_size: 4,
                    data_type: 0,
                    data_attributes: 0,
                },
                data8: SMC_CMD_READ_BYTES,
                ..SmcKeyData::default()
            };
            let output = self.call(&input)?;
            let raw = [
                output.bytes[0],
                output.bytes[1],
                output.bytes[2],
                output.bytes[3],
            ];
            let val = f64::from(f32::from_le_bytes(raw));
            val.is_finite().then_some(val)
        }

        fn read_u32_be(&self, key: u32) -> Option<u32> {
            let (size, dtype) = self.read_key_info(key)?;
            if size != 4 || dtype != SMC_TYPE_UI32 {
                return None;
            }
            let input = SmcKeyData {
                key,
                key_info: SmcKeyInfoData {
                    data_size: 4,
                    data_type: 0,
                    data_attributes: 0,
                },
                data8: SMC_CMD_READ_BYTES,
                ..SmcKeyData::default()
            };
            let output = self.call(&input)?;
            Some(u32::from_be_bytes([
                output.bytes[0],
                output.bytes[1],
                output.bytes[2],
                output.bytes[3],
            ]))
        }

        fn discover_keys(&mut self) {
            let count = self.read_u32_be(SMC_KEY_COUNT).unwrap_or(0).min(8192);
            for idx in 0..count {
                let input = SmcKeyData {
                    data8: SMC_CMD_READ_INDEX,
                    data32: idx,
                    ..SmcKeyData::default()
                };
                let Some(output) = self.call(&input) else {
                    continue;
                };
                let key = output.key;
                let b = key.to_be_bytes();
                let is_cpu_temp = (b[0] == b'T')
                    && ((b[1] == b'e' && b[2] == b'0')
                        || ((b[1] == b'p' || b[1] == b'c') && (b[2] == b'0' || b[2] == b'1')));
                let is_gpu_temp = b[0] == b'T' && b[1] == b'g' && (b[2] == b'0' || b[2] == b'1');
                if !is_cpu_temp && !is_gpu_temp {
                    continue;
                }
                if let Some((4, SMC_TYPE_FLT)) = self.read_key_info(key) {
                    if is_cpu_temp {
                        self.cpu_temp_keys.push(key);
                    } else {
                        self.gpu_temp_keys.push(key);
                    }
                }
            }
        }

        fn mean_temperature(&self, keys: &[u32]) -> Option<f64> {
            let mut sum = 0.0;
            let mut count = 0u32;
            for &key in keys {
                if let Some(temp) = self.read_float_checked(key) {
                    if (10.0..=120.0).contains(&temp) {
                        sum += temp;
                        count += 1;
                    }
                }
            }
            (count > 0).then(|| sum / f64::from(count))
        }
    }

    impl Drop for SmcHandle {
        fn drop(&mut self) {
            unsafe {
                IOServiceClose(self.conn);
            }
        }
    }

    pub(super) struct MacosTelemetrySampler {
        host_port: libc::mach_port_t,
        cores: u32,
        total_memory_bytes: u64,
        page_size: u64,
        smc: Option<SmcHandle>,
        cf_perf_stats: CfStringRef,
        cf_device_util: CfStringRef,
    }

    unsafe impl Send for MacosTelemetrySampler {}

    impl MacosTelemetrySampler {
        pub(super) fn new() -> Self {
            let host_port = unsafe { mach_host_self() };
            let cores = sysctl_u32(c"hw.ncpu").unwrap_or(1).max(1);
            let total_memory_bytes = sysctl_u64(c"hw.memsize").unwrap_or(0);
            let page_size = unsafe {
                let raw = libc::sysconf(libc::_SC_PAGESIZE);
                if raw > 0 {
                    raw as u64
                } else {
                    16384
                }
            };
            let smc = SmcHandle::open();
            let cf_perf_stats = unsafe {
                CFStringCreateWithCString(
                    ptr::null(),
                    c"PerformanceStatistics".as_ptr(),
                    K_CF_STRING_ENCODING_UTF8,
                )
            };
            let cf_device_util = unsafe {
                CFStringCreateWithCString(
                    ptr::null(),
                    c"Device Utilization %".as_ptr(),
                    K_CF_STRING_ENCODING_UTF8,
                )
            };
            Self {
                host_port,
                cores,
                total_memory_bytes,
                page_size,
                smc,
                cf_perf_stats,
                cf_device_util,
            }
        }

        pub(super) fn sample(&mut self) -> M4MetricsSample {
            let load1 = read_load1().unwrap_or(0.0);
            let memory_bytes = self.read_memory_bytes();
            let disk_bytes = read_disk_bytes();
            let gpu_util_pct = self.read_gpu_utilization_pct();
            let (cpu_celsius, gpu_celsius) = self.read_smc_temperatures();
            M4MetricsSample {
                load1,
                cores: self.cores,
                memory_bytes,
                disk_bytes,
                cpu_celsius,
                gpu_util_pct,
                gpu_celsius,
            }
        }

        fn read_smc_temperatures(&mut self) -> (Option<MetricAmount>, Option<MetricAmount>) {
            let read_once = |smc: &SmcHandle| {
                let cpu_c = smc
                    .mean_temperature(&smc.cpu_temp_keys)
                    .map(|used| MetricAmount {
                        used,
                        total: THERMAL_CEILING_CELSIUS,
                    });
                let gpu_c = smc
                    .mean_temperature(&smc.gpu_temp_keys)
                    .map(|used| MetricAmount {
                        used,
                        total: THERMAL_CEILING_CELSIUS,
                    });
                (cpu_c, gpu_c)
            };
            if let Some(smc) = self.smc.as_ref() {
                let reading = read_once(smc);
                if reading.0.is_some()
                    || reading.1.is_some()
                    || (smc.cpu_temp_keys.is_empty() && smc.gpu_temp_keys.is_empty())
                {
                    return reading;
                }
                self.smc = SmcHandle::open();
                if let Some(reopened) = self.smc.as_ref() {
                    return read_once(reopened);
                }
            }
            (None, None)
        }

        fn read_memory_bytes(&self) -> Option<MetricAmount> {
            if self.total_memory_bytes == 0 {
                return None;
            }
            let mut vm_stat = MaybeUninit::<libc::vm_statistics64>::zeroed();
            let mut count = libc::HOST_VM_INFO64_COUNT;
            let kr = unsafe {
                libc::host_statistics64(
                    self.host_port,
                    libc::HOST_VM_INFO64,
                    vm_stat.as_mut_ptr().cast(),
                    &mut count,
                )
            };
            if kr != KERN_SUCCESS {
                return None;
            }
            let vm = unsafe { vm_stat.assume_init() };
            let app_pages =
                u64::from(vm.internal_page_count).saturating_sub(u64::from(vm.purgeable_count));
            let wired_pages = u64::from(vm.wire_count);
            let compressed_pages = u64::from(vm.compressor_page_count);
            let used_bytes = app_pages
                .saturating_add(wired_pages)
                .saturating_add(compressed_pages)
                .saturating_mul(self.page_size)
                .min(self.total_memory_bytes);
            Some(MetricAmount {
                used: used_bytes as f64,
                total: self.total_memory_bytes as f64,
            })
        }

        fn read_gpu_utilization_pct(&self) -> Option<f64> {
            if self.cf_perf_stats.is_null() || self.cf_device_util.is_null() {
                return None;
            }
            unsafe {
                let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
                if matching.is_null() {
                    return None;
                }
                let mut iter: IoIteratorT = 0;
                if IOServiceGetMatchingServices(0, matching, &mut iter) != KERN_SUCCESS {
                    return None;
                }
                let dict_type = CFDictionaryGetTypeID();
                let num_type = CFNumberGetTypeID();
                let mut max_util: Option<f64> = None;
                loop {
                    let svc = IOIteratorNext(iter);
                    if svc == 0 {
                        break;
                    }
                    let props =
                        IORegistryEntryCreateCFProperty(svc, self.cf_perf_stats, ptr::null(), 0);
                    IOObjectRelease(svc);
                    if props.is_null() {
                        continue;
                    }
                    if CFGetTypeID(props) == dict_type {
                        let val = CFDictionaryGetValue(props, self.cf_device_util);
                        if !val.is_null() && CFGetTypeID(val) == num_type {
                            let mut pct: i64 = 0;
                            if CFNumberGetValue(
                                val,
                                K_CF_NUMBER_SINT64_TYPE,
                                (&mut pct as *mut i64).cast(),
                            ) {
                                let clamped = (pct as f64).clamp(0.0, 100.0);
                                max_util = Some(max_util.map_or(clamped, |c| c.max(clamped)));
                            }
                        }
                    }
                    CFRelease(props);
                }
                IOObjectRelease(iter);
                max_util
            }
        }
    }

    impl Drop for MacosTelemetrySampler {
        fn drop(&mut self) {
            unsafe {
                if !self.cf_perf_stats.is_null() {
                    CFRelease(self.cf_perf_stats);
                }
                if !self.cf_device_util.is_null() {
                    CFRelease(self.cf_device_util);
                }
                if self.host_port != 0 {
                    mach_port_deallocate(mach_task_self_, self.host_port);
                }
            }
        }
    }

    fn read_load1() -> Option<f64> {
        let mut avg = [0.0f64; 1];
        let count = unsafe { libc::getloadavg(avg.as_mut_ptr(), 1) };
        (count >= 1 && avg[0].is_finite() && avg[0] >= 0.0).then_some(avg[0])
    }

    fn read_disk_bytes() -> Option<MetricAmount> {
        for path in [c"/System/Volumes/Data", c"/"] {
            let mut st = MaybeUninit::<libc::statfs>::zeroed();
            if unsafe { libc::statfs(path.as_ptr(), st.as_mut_ptr()) } == 0 {
                let st = unsafe { st.assume_init() };
                let block_size = u64::from(st.f_bsize);
                let total = st.f_blocks.saturating_mul(block_size);
                if total > 0 {
                    let avail = st.f_bavail.saturating_mul(block_size);
                    let used = total.saturating_sub(avail);
                    return Some(MetricAmount {
                        used: used as f64,
                        total: total as f64,
                    });
                }
            }
        }
        None
    }

    pub(super) fn read_cpu_brand_string() -> Option<String> {
        let mut size: usize = 0;
        let rc = unsafe {
            libc::sysctlbyname(
                c"machdep.cpu.brand_string".as_ptr(),
                ptr::null_mut(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || size == 0 || size > 256 {
            return None;
        }
        let mut buf = vec![0u8; size];
        let rc = unsafe {
            libc::sysctlbyname(
                c"machdep.cpu.brand_string".as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || size == 0 {
            return None;
        }
        buf.truncate(size);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        String::from_utf8(buf).ok()
    }

    fn sysctl_u32(name: &std::ffi::CStr) -> Option<u32> {
        let mut value: u32 = 0;
        let mut size = mem::size_of::<u32>();
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut value as *mut u32).cast(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && size == mem::size_of::<u32>()).then_some(value)
    }

    fn sysctl_u64(name: &std::ffi::CStr) -> Option<u64> {
        let mut value: u64 = 0;
        let mut size = mem::size_of::<u64>();
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut value as *mut u64).cast(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && size == mem::size_of::<u64>()).then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    #[test]
    fn parse_macos_chip_label_handles_apple_silicon_and_fallback() {
        assert_eq!(parse_macos_chip_label("Apple M4 Max"), "m4");
        assert_eq!(parse_macos_chip_label("Apple M3 Pro"), "m3");
        assert_eq!(parse_macos_chip_label("Apple M2 Ultra"), "m2");
        assert_eq!(parse_macos_chip_label("Apple M1"), "m1");
        assert_eq!(parse_macos_chip_label("Apple M5"), "m5");
        assert_eq!(parse_macos_chip_label("Intel(R) Core(TM) i9-9980HK"), "mac");
        assert_eq!(parse_macos_chip_label(""), "mac");

        let mut state = M4MetricsState::default();
        state.set_configured(true, Some("  studio\t"));
        assert!(state.enabled);
        assert_eq!(state.title(), "studio");
        state.set_configured(false, None);
        assert!(!state.enabled);
    }

    #[test]
    fn m4_state_builds_four_rows_and_filters_invisible_jitter() {
        let mut state = M4MetricsState::default();
        state.enable();
        let initial = state.display_snapshot();
        assert_eq!(initial.header_dot, HeaderDot::Connecting);
        assert_eq!(
            initial.rows.map(|row| row.label),
            ["ld ", "mem", "dsk", "gpu"]
        );

        let sample = M4MetricsSample {
            load1: 1.44,
            cores: 16,
            memory_bytes: Some(MetricAmount {
                used: 27.0 * GIB,
                total: 128.0 * GIB,
            }),
            disk_bytes: Some(MetricAmount {
                used: 288.0 * GIB,
                total: 926.0 * GIB,
            }),
            cpu_celsius: Some(MetricAmount {
                used: 46.2,
                total: 100.0,
            }),
            gpu_util_pct: Some(31.0),
            gpu_celsius: Some(MetricAmount {
                used: 42.1,
                total: 100.0,
            }),
        };
        assert!(state.apply(M4MetricsUpdate::Sample(sample)));
        let snap = state.display_snapshot();
        assert_eq!(snap.rows[0].value.as_str(), "46°C");
        assert_eq!(snap.rows[0].pct.as_str(), " 9%");
        assert_eq!(snap.rows[1].value.as_str(), " 27G");
        assert_eq!(snap.rows[1].pct.as_str(), "21%");
        assert_eq!(snap.rows[2].value.as_str(), "288G");
        assert_eq!(snap.rows[2].pct.as_str(), "31%");
        assert_eq!(snap.rows[3].value.as_str(), "42°C");
        assert_eq!(snap.rows[3].pct.as_str(), "31%");

        let jittered = M4MetricsSample {
            load1: 1.45,
            cpu_celsius: Some(MetricAmount {
                used: 46.3,
                total: 100.0,
            }),
            ..sample
        };
        assert!(!state.apply(M4MetricsUpdate::Sample(jittered)));

        let hot = M4MetricsSample {
            cpu_celsius: Some(MetricAmount {
                used: 92.0,
                total: 100.0,
            }),
            ..sample
        };
        let change = state.apply_with_change(M4MetricsUpdate::Sample(hot));
        assert!(change.header_changed);
        assert!(change.body_changed);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_local_telemetry_sampler_reads_live_hardware() {
        let label = detect_local_chip_label();
        assert!(!label.is_empty());
        if let Some(brand) = macos_collector::read_cpu_brand_string() {
            assert_eq!(label, parse_macos_chip_label(&brand));
        }
        let mut sampler = macos_collector::MacosTelemetrySampler::new();
        let sample = sampler.sample();
        assert!(sample.cores >= 1);
        assert!(sample.load1.is_finite() && sample.load1 >= 0.0);
        let mem = sample.memory_bytes.expect("macOS memory reading");
        assert!(mem.total > 0.0 && mem.used > 0.0 && mem.used <= mem.total);
        let disk = sample.disk_bytes.expect("macOS disk reading");
        assert!(disk.total > 0.0 && disk.used > 0.0 && disk.used <= disk.total);
    }
}
