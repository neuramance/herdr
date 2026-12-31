//! Sound notifications for agent state changes.
//!
//! Embeds mp3 files in the binary and plays them via system audio tools.
//! Uses afplay (macOS), Windows MediaPlayer, or decoder-capable Linux audio
//! players — no Rust audio dependencies.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(not(any(windows, target_os = "macos")))]
use std::collections::VecDeque;
#[cfg(not(target_os = "macos"))]
use std::io::Write;
#[cfg(not(any(windows, target_os = "macos")))]
use std::io::{Read, Result as IoResult};
#[cfg(any(not(target_os = "macos"), test))]
use std::path::{Path, PathBuf};
#[cfg(any(not(target_os = "macos"), test))]
use std::process::Command;
#[cfg(not(target_os = "macos"))]
use std::process::Output;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(target_os = "macos"))]
use std::sync::mpsc::{self, SyncSender};
#[cfg(not(target_os = "macos"))]
use std::sync::Mutex;
use std::sync::OnceLock;
#[cfg(not(any(windows, target_os = "macos")))]
use std::sync::{Arc, Condvar};
#[cfg(not(target_os = "macos"))]
use std::time::Duration;
use std::time::Instant;

#[cfg(not(target_os = "macos"))]
use tracing::warn;

const DISABLE_SOUND_ENV: &str = "HERDR_DISABLE_SOUND";
const UI_CLICK_MIN_INTERVAL_MS: u64 = 30;
#[cfg(not(target_os = "macos"))]
const STALE_UI_CLICK: Duration = Duration::from_millis(250);
#[cfg(any(windows, test))]
const WINDOWS_SOUND_PATH_ENV: &str = "HERDR_SOUND_PATH";
#[cfg(not(any(windows, target_os = "macos")))]
const AUDIO_PLAYER_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(not(any(windows, target_os = "macos")))]
const AUDIO_PLAYER_POLL_MAX: Duration = Duration::from_millis(25);
#[cfg(not(any(windows, target_os = "macos")))]
const LINUX_UNAVAILABLE_BACKOFF: Duration = Duration::from_secs(60);
#[cfg(not(any(windows, target_os = "macos")))]
const MAX_LINUX_VOICES: usize = 8;
#[cfg(not(any(windows, target_os = "macos")))]
const LINUX_VOICE_REAP_INTERVAL: Duration = Duration::from_millis(50);

#[cfg(any(not(target_os = "macos"), test))]
static SOUND_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
#[cfg(any(not(target_os = "macos"), test))]
static PROCESS_SOUND_NONCE: OnceLock<u64> = OnceLock::new();
static LAST_UI_CLICK_MS: AtomicU64 = AtomicU64::new(0);
static UI_CLICK_EPOCH: OnceLock<Instant> = OnceLock::new();
pub(crate) static SOUND_DONE: &[u8] = include_bytes!("../assets/sounds/done.mp3");
pub(crate) static SOUND_REQUEST: &[u8] = include_bytes!("../assets/sounds/request.mp3");
static SOUND_UI_CLICK: &[u8] = include_bytes!("../assets/sounds/ui_click.mp3");
static SOUND_UI_BUTTON: &[u8] = include_bytes!("../assets/sounds/ui_button.mp3");
static SOUND_DIVINE_ORB: &[u8] = include_bytes!("../assets/sounds/divine_orb.mp3");
static SOUND_CRYSTAL_TAP: &[u8] = include_bytes!("../assets/sounds/crystal_tap.mp3");
static SOUND_TRADE_WOOP: &[u8] = include_bytes!("../assets/sounds/trade_woop.mp3");
static SOUND_DIVINE_TINK: &[u8] = include_bytes!("../assets/sounds/divine_tink.mp3");
static SOUND_CURRENCY_BELL: &[u8] = include_bytes!("../assets/sounds/currency_bell.mp3");
static SOUND_CRISP_CHIME: &[u8] = include_bytes!("../assets/sounds/crisp_chime.mp3");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundboardSound {
    DivineOrb,
    CrystalTap,
    TradeWoop,
    DivineTink,
    CurrencyBell,
    CrispChime,
    CrystalResonance,
    CrystalChord,
}

impl SoundboardSound {
    pub const COUNT: usize = 8;

    pub const ALL: [Self; Self::COUNT] = [
        Self::DivineOrb,
        Self::CrystalTap,
        Self::TradeWoop,
        Self::DivineTink,
        Self::CurrencyBell,
        Self::CrispChime,
        Self::CrystalResonance,
        Self::CrystalChord,
    ];

    pub(crate) fn bytes(self) -> &'static [u8] {
        match self {
            Self::DivineOrb => SOUND_DIVINE_ORB,
            Self::CrystalTap => SOUND_CRYSTAL_TAP,
            Self::TradeWoop => SOUND_TRADE_WOOP,
            Self::DivineTink => SOUND_DIVINE_TINK,
            Self::CurrencyBell => SOUND_CURRENCY_BELL,
            Self::CrispChime => SOUND_CRISP_CHIME,
            Self::CrystalResonance => SOUND_UI_CLICK,
            Self::CrystalChord => SOUND_UI_BUTTON,
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn cache_slot(self) -> usize {
        match self {
            Self::CrystalResonance => 0,
            Self::CrystalChord => 1,
            Self::DivineOrb => 2,
            Self::CrystalTap => 3,
            Self::TradeWoop => 4,
            Self::DivineTink => 5,
            Self::CurrencyBell => 6,
            Self::CrispChime => 7,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiSound {
    Navigation,
    Button,
    Toggle,
    Workspace,
    Focus,
    Create,
}

impl UiSound {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 6] = [
        Self::Navigation,
        Self::Button,
        Self::Toggle,
        Self::Workspace,
        Self::Focus,
        Self::Create,
    ];

    pub(crate) fn bytes(self) -> &'static [u8] {
        match self {
            Self::Navigation => SOUND_UI_CLICK,
            Self::Button => SOUND_UI_BUTTON,
            Self::Toggle => SOUND_DIVINE_TINK,
            Self::Workspace => SOUND_CURRENCY_BELL,
            Self::Focus => SOUND_CRYSTAL_TAP,
            Self::Create => SOUND_CRISP_CHIME,
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Navigation => 0,
            Self::Button => 1,
            Self::Focus => 3,
            Self::Toggle => 5,
            Self::Workspace => 6,
            Self::Create => 7,
        }
    }
}

/// Which notification sound to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// Agent finished work (transitioned to Idle).
    Done,
    /// Agent needs input (transitioned to Blocked).
    Request,
}

pub fn warmup(config: &crate::config::SoundConfig) {
    #[cfg(target_os = "macos")]
    if !sound_playback_disabled_by_env() && (config.ui_enabled || config.enabled) {
        macos::warmup(config);
    }
    #[cfg(not(target_os = "macos"))]
    if !sound_playback_disabled_by_env() && config.ui_enabled {
        warmup_non_macos_ui();
    }
}

pub fn prewarm() {
    #[cfg(target_os = "macos")]
    if !sound_playback_disabled_by_env() {
        macos::prewarm();
    }
    #[cfg(not(target_os = "macos"))]
    if !sound_playback_disabled_by_env() {
        warmup_non_macos_ui();
    }
}

pub fn on_host_resume() {
    #[cfg(target_os = "macos")]
    {
        if !sound_playback_disabled_by_env() {
            macos::on_host_resume();
        }
    }
}

pub fn on_config_reloaded(config: &crate::config::SoundConfig) {
    #[cfg(target_os = "macos")]
    {
        if !sound_playback_disabled_by_env() {
            macos::on_config_reloaded(config);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if !sound_playback_disabled_by_env() && config.ui_enabled {
            warmup_non_macos_ui();
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn warmup_non_macos_ui() {
    static WARMED: OnceLock<()> = OnceLock::new();
    WARMED.get_or_init(|| {
        if let Err(err) = std::thread::Builder::new()
            .name("nerdr-sound-warmup".into())
            .spawn(|| {
                for sound in SoundboardSound::ALL {
                    if let Err(err) = cached_sound_path(sound.cache_slot(), sound.bytes()) {
                        warn!(sound = ?sound, err = %err, "failed to warm ui sound cache");
                    }
                }
                #[cfg(windows)]
                warm_windows_ui_player();
            })
        {
            warn!(err = %err, "failed to spawn ui sound warmup worker");
        }
    });
}

/// Play a notification sound in a background thread.
/// Silently does nothing if no audio player is available.
pub fn play(sound: Sound, config: &crate::config::SoundConfig) {
    if sound_playback_disabled_by_env() {
        return;
    }

    let custom_path = config.path_for(sound);
    #[cfg(target_os = "macos")]
    {
        macos::play_notification(sound, custom_path);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = notification_worker().try_send((sound, custom_path));
    }
}

pub fn play_ui_sound(sound: UiSound, config: &crate::config::SoundConfig) {
    if !config.ui_enabled || sound_playback_disabled_by_env() {
        return;
    }
    if !claim_ui_click_slot(Instant::now()) {
        return;
    }
    let custom_path = config.ui_path();
    #[cfg(target_os = "macos")]
    {
        macos::play_ui_sound(sound, custom_path);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = ui_click_worker().try_send(UiSoundRequest {
            slot_index: sound.index(),
            data: sound.bytes(),
            custom_path,
            triggered_at: Instant::now(),
            drop_if_stale: true,
        });
    }
}

pub fn play_soundboard(sound: SoundboardSound) {
    if sound_playback_disabled_by_env() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        macos::play_soundboard(sound);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = ui_click_worker().try_send(UiSoundRequest {
            slot_index: sound.cache_slot(),
            data: sound.bytes(),
            custom_path: None,
            triggered_at: Instant::now(),
            drop_if_stale: false,
        });
    }
}

fn claim_ui_click_slot(now: Instant) -> bool {
    let epoch = *UI_CLICK_EPOCH.get_or_init(|| now);
    let now_ms = now
        .saturating_duration_since(epoch)
        .as_millis()
        .min(u128::from(u64::MAX - 1)) as u64
        + 1;
    claim_ui_click_slot_at(&LAST_UI_CLICK_MS, now_ms)
}

fn claim_ui_click_slot_at(last_ms: &AtomicU64, now_ms: u64) -> bool {
    let mut prev = last_ms.load(Ordering::Relaxed);
    loop {
        if prev != 0 && now_ms.saturating_sub(prev) < UI_CLICK_MIN_INTERVAL_MS {
            return false;
        }
        match last_ms.compare_exchange_weak(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(current) => prev = current,
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(not(target_os = "macos"))]
fn cached_sound_path(slot_index: usize, data: &'static [u8]) -> Result<PathBuf, String> {
    static CACHED: OnceLock<Mutex<[Option<PathBuf>; SoundboardSound::COUNT]>> = OnceLock::new();
    let cache = CACHED.get_or_init(|| Mutex::new(std::array::from_fn(|_| None)));
    let mut guard = cache
        .lock()
        .map_err(|_| "ui sound cache mutex poisoned".to_owned())?;
    let slot = &mut guard[slot_index];
    if let Some(path) = slot.as_ref() {
        if path.is_file() {
            return Ok(path.clone());
        }
    }
    let path = std::env::temp_dir().join(format!(
        "herdr-ui-{slot_index}-{}-{:016x}.mp3",
        data.len(),
        fnv1a_64(data)
    ));
    if !path
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() == data.len() as u64)
    {
        let tmp = temp_sound_path();
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        file.write_all(data).map_err(|e| e.to_string())?;
        drop(file);
        if let Err(err) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            if !path
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.len() == data.len() as u64)
            {
                return Err(err.to_string());
            }
        }
    }
    *slot = Some(path.clone());
    Ok(path)
}

#[cfg(not(target_os = "macos"))]
fn notification_worker() -> &'static SyncSender<(Sound, Option<PathBuf>)> {
    static SENDER: OnceLock<SyncSender<(Sound, Option<PathBuf>)>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<(Sound, Option<PathBuf>)>(8);
        if let Err(err) = std::thread::Builder::new()
            .name("nerdr-sound-notify".into())
            .spawn(move || {
                while let Ok((sound, custom_path)) = rx.recv() {
                    if let Some(path) = custom_path {
                        match play_file(&path) {
                            Ok(()) => continue,
                            Err(err) => {
                                warn!(path = %path.display(), sound = ?sound, err = %err, "custom sound playback failed, falling back to built-in sound");
                            }
                        }
                    }
                    let data = match sound {
                        Sound::Done => SOUND_DONE,
                        Sound::Request => SOUND_REQUEST,
                    };
                    if let Err(err) = play_bytes(data) {
                        warn!(sound = ?sound, err = %err, "sound playback failed");
                    }
                }
            })
        {
            warn!(err = %err, "failed to spawn notification sound worker");
        }
        tx
    })
}

#[cfg(not(target_os = "macos"))]
struct UiSoundRequest {
    slot_index: usize,
    data: &'static [u8],
    custom_path: Option<PathBuf>,
    triggered_at: Instant,
    drop_if_stale: bool,
}

#[cfg(not(target_os = "macos"))]
fn ui_click_worker() -> &'static SyncSender<UiSoundRequest> {
    static SENDER: OnceLock<SyncSender<UiSoundRequest>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<UiSoundRequest>(16);
        if let Err(err) = std::thread::Builder::new()
            .name("nerdr-ui-sound".into())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    if request.drop_if_stale && request.triggered_at.elapsed() > STALE_UI_CLICK {
                        continue;
                    }
                    if let Some(path) = request.custom_path {
                        if path.is_file() {
                            match play_ui_file(&path) {
                                Ok(()) => continue,
                                Err(err) if err.is_empty() => continue,
                                Err(err) => {
                                    warn!(path = %path.display(), err = %err, "custom ui sound playback failed, falling back to built-in sound");
                                }
                            }
                        } else {
                            warn!(path = %path.display(), "custom ui sound file missing, falling back to built-in sound");
                        }
                    }
                    match cached_sound_path(request.slot_index, request.data)
                        .and_then(|path| play_ui_file(&path))
                    {
                        Ok(()) => {}
                        Err(err) => {
                            if !err.is_empty() {
                                warn!(err = %err, "ui sound playback failed");
                            }
                        }
                    }
                }
            })
        {
            warn!(err = %err, "failed to spawn ui sound worker");
        }
        tx
    })
}

fn sound_playback_disabled_by_env() -> bool {
    #[cfg(test)]
    {
        std::env::var_os(DISABLE_SOUND_ENV).is_some() || std::env::var_os("NEXTEST").is_some()
    }
    #[cfg(not(test))]
    {
        static DISABLED: OnceLock<bool> = OnceLock::new();
        *DISABLED.get_or_init(|| {
            std::env::var_os(DISABLE_SOUND_ENV).is_some() || std::env::var_os("NEXTEST").is_some()
        })
    }
}

#[cfg(not(target_os = "macos"))]
fn play_file(path: &Path) -> Result<(), String> {
    match run_player(path) {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(playback_error(&output)),
        Err(err) => Err(err),
    }
}

#[cfg(not(target_os = "macos"))]
fn play_bytes(data: &[u8]) -> Result<(), String> {
    // Write to a temp file because the supported audio players need a file path.
    let tmp = temp_sound_path();
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    file.write_all(data).map_err(|e| e.to_string())?;
    drop(file);

    let result = run_player(&tmp);

    let _ = std::fs::remove_file(&tmp);

    match result {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(playback_error(&output)),
        Err(e) => Err(e),
    }
}

#[cfg(not(target_os = "macos"))]
fn playback_error(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        format!("player exited with {}", output.status)
    } else {
        format!("player exited with {}: {stderr}", output.status)
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn temp_sound_path() -> PathBuf {
    let nonce = *PROCESS_SOUND_NONCE.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64)
            ^ (u64::from(std::process::id()) << 32)
    });
    let id = SOUND_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "herdr-sound-{}-{nonce:x}-{id}.mp3",
        std::process::id()
    ))
}

#[cfg(windows)]
fn run_player(path: &Path) -> Result<Output, String> {
    run_windows_player(path)
}

#[cfg(windows)]
fn play_ui_file(path: &Path) -> Result<(), String> {
    play_windows_ui_file(path)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn run_player(path: &Path) -> Result<Output, String> {
    run_linux_player(path)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn play_ui_file(path: &Path) -> Result<(), String> {
    play_linux_ui_file(path)
}

#[cfg(any(windows, test))]
fn windows_media_player_script() -> &'static str {
    r#"
$ErrorActionPreference = 'Stop'
$Path = [Environment]::GetEnvironmentVariable('HERDR_SOUND_PATH', 'Process')
if ([string]::IsNullOrWhiteSpace($Path)) { throw 'HERDR_SOUND_PATH is not set' }
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
$resolved = (Resolve-Path -LiteralPath $Path).ProviderPath
$script:player = [System.Windows.Media.MediaPlayer]::new()
$script:frame = [System.Windows.Threading.DispatcherFrame]::new()
$script:timer = [System.Windows.Threading.DispatcherTimer]::new()
$script:timer.Interval = [TimeSpan]::FromSeconds(15)
$script:failed = $null
$script:timedOut = $false
$script:player.add_MediaOpened({ $script:player.Play() })
$script:player.add_MediaEnded({ $script:frame.Continue = $false })
$script:player.add_MediaFailed({
    param($sender, $eventArgs)
    $script:failed = $eventArgs.ErrorException
    $script:frame.Continue = $false
})
$script:timer.add_Tick({
    $script:timedOut = $true
    $script:frame.Continue = $false
})
try {
    $script:player.Open([Uri]::new($resolved))
    $script:timer.Start()
    [System.Windows.Threading.Dispatcher]::PushFrame($script:frame)
} finally {
    $script:timer.Stop()
    $script:player.Close()
}
if ($script:failed) { throw "sound media failed: $($script:failed.Message)" }
if ($script:timedOut) { throw 'sound playback timed out' }
"#
}

/// Builds the same player script with a shorter timer for tests. Production
/// keeps the fixed 15 second bound in `windows_media_player_script`.
#[cfg(test)]
fn windows_media_player_script_with_timeout(timeout_seconds: u64) -> String {
    windows_media_player_script().replace(
        "FromSeconds(15)",
        &format!("FromSeconds({timeout_seconds})"),
    )
}

#[cfg(any(windows, test))]
fn windows_player_command(path: &Path, script: &str) -> Command {
    let mut command = crate::noninteractive_process::command("powershell.exe");
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .env(WINDOWS_SOUND_PATH_ENV, path);
    command
}

#[cfg(windows)]
fn run_windows_player(path: &Path) -> Result<Output, String> {
    windows_player_command(path, windows_media_player_script())
        .output()
        .map_err(|e| format!("Windows MediaPlayer playback failed: {e}"))
}

#[cfg(any(windows, test))]
fn windows_ui_sound_pool_script() -> &'static str {
    r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
$script:dispatcher = [System.Windows.Threading.Dispatcher]::CurrentDispatcher
$script:queue = [System.Collections.Concurrent.ConcurrentQueue[string]]::new()
$script:voices = @(for ($i = 0; $i -lt 8; $i++) {
    $mp = [System.Windows.Media.MediaPlayer]::new()
    $mp.add_MediaOpened({
        param($sender, $eventArgs)
        $sender.Play()
    })
    $mp.add_MediaEnded({
        param($sender, $eventArgs)
        $sender.Close()
    })
    $mp.add_MediaFailed({
        param($sender, $eventArgs)
        $sender.Close()
    })
    $mp
})
$script:nextVoice = 0
$script:onWake = [System.Action]{
    [string]$line = $null
    while ($script:queue.TryDequeue([ref]$line)) {
        if ([string]::IsNullOrWhiteSpace($line)) {
            continue
        }
        try {
            $resolved = (Resolve-Path -LiteralPath $line).ProviderPath
            $player = $script:voices[$script:nextVoice]
            $script:nextVoice = ($script:nextVoice + 1) % $script:voices.Length
            $player.Close()
            $player.Open([System.Uri]::new($resolved))
        } catch {
        }
    }
}
$readerRunspace = [System.Management.Automation.Runspaces.RunspaceFactory]::CreateRunspace()
$readerRunspace.Open()
$readerPs = [System.Management.Automation.PowerShell]::Create()
$readerPs.Runspace = $readerRunspace
$null = $readerPs.AddScript({
    param($queue, $dispatcher, $onWake)
    $reader = $null
    try {
        $reader = [System.IO.StreamReader]::new(
            [System.Console]::OpenStandardInput(),
            [System.Text.UTF8Encoding]::new($false)
        )
        while ($null -ne ($line = $reader.ReadLine())) {
            if (-not [string]::IsNullOrWhiteSpace($line)) {
                $queue.Enqueue($line)
                $null = $dispatcher.BeginInvoke(
                    [System.Windows.Threading.DispatcherPriority]::Normal,
                    $onWake
                )
            }
        }
    } finally {
        if ($null -ne $reader) {
            $reader.Dispose()
        }
        $dispatcher.BeginInvokeShutdown(
            [System.Windows.Threading.DispatcherPriority]::Background
        )
    }
}).AddArgument($script:queue).AddArgument($script:dispatcher).AddArgument($script:onWake)
$null = $readerPs.BeginInvoke()
try {
    if (-not $script:dispatcher.HasShutdownStarted) {
        [System.Windows.Threading.Dispatcher]::Run()
    }
} finally {
    foreach ($mp in $script:voices) {
        if ($null -ne $mp) {
            try { $mp.Close() } catch {}
        }
    }
    try { $readerPs.Stop() } catch {}
    try { $readerPs.Dispose() } catch {}
    try { $readerRunspace.Close() } catch {}
    try { $readerRunspace.Dispose() } catch {}
}
"#
}

#[cfg(any(windows, test))]
fn windows_ui_player_command() -> Command {
    let mut command = crate::noninteractive_process::command("powershell.exe");
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            windows_ui_sound_pool_script(),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

#[cfg(windows)]
struct WindowsUiPlayer {
    stdin: Option<std::process::ChildStdin>,
    child: std::process::Child,
}

#[cfg(windows)]
impl WindowsUiPlayer {
    fn spawn() -> Result<Self, String> {
        let mut child = windows_ui_player_command()
            .spawn()
            .map_err(|e| format!("Windows UI audio pool spawn failed: {e}"))?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Windows UI audio pool stdin was not piped".to_owned());
        };
        Ok(Self {
            stdin: Some(stdin),
            child,
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn send_line(&mut self, path_str: &str) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("Windows UI audio pool stdin is closed".to_owned());
        };
        writeln!(stdin, "{path_str}").map_err(|e| e.to_string())?;
        stdin.flush().map_err(|e| e.to_string())
    }
}

#[cfg(windows)]
impl Drop for WindowsUiPlayer {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(windows)]
fn windows_ui_player() -> &'static Mutex<Option<WindowsUiPlayer>> {
    static PLAYER: OnceLock<Mutex<Option<WindowsUiPlayer>>> = OnceLock::new();
    PLAYER.get_or_init(|| Mutex::new(None))
}

#[cfg(windows)]
fn warm_windows_ui_player() {
    let mut guard = windows_ui_player()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if guard.as_mut().is_none_or(|player| !player.is_alive()) {
        match WindowsUiPlayer::spawn() {
            Ok(player) => *guard = Some(player),
            Err(err) => warn!(err = %err, "failed to warm windows ui sound player"),
        }
    }
}

#[cfg(windows)]
fn play_windows_ui_file(path: &Path) -> Result<(), String> {
    let path_str = path
        .to_str()
        .ok_or_else(|| "Windows UI sound path is not valid UTF-8".to_owned())?;
    if path_str.contains(['\r', '\n']) {
        return Err("Windows UI sound path contains newline".to_owned());
    }
    let mut guard = windows_ui_player()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for attempt in 0..2 {
        if guard.as_mut().is_none_or(|player| !player.is_alive()) {
            *guard = Some(WindowsUiPlayer::spawn()?);
        }
        if let Some(player) = guard.as_mut() {
            match player.send_line(path_str) {
                Ok(()) => return Ok(()),
                Err(_) if attempt == 0 => {
                    *guard = None;
                }
                Err(err) => {
                    *guard = None;
                    return Err(err);
                }
            }
        }
    }
    Err("Windows UI audio pool unavailable".to_owned())
}

#[cfg(not(any(windows, target_os = "macos")))]
#[derive(Debug, Clone, Copy)]
struct AudioPlayer {
    program: &'static str,
    args: &'static [&'static str],
}

#[cfg(not(any(windows, target_os = "macos")))]
impl AudioPlayer {
    fn spawn_detached(self, path: &Path) -> IoResult<std::process::Child> {
        Command::new(self.program)
            .args(self.args)
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    }

    fn output(self, path: &Path) -> std::io::Result<Output> {
        self.output_with_timeout(path, AUDIO_PLAYER_TIMEOUT)
    }

    fn output_with_timeout(self, path: &Path, timeout: Duration) -> std::io::Result<Output> {
        let mut child = Command::new(self.program)
            .args(self.args)
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        let Some(stdout) = child.stdout.take() else {
            terminate_and_reap(&mut child)?;
            return Err(std::io::Error::other("audio player stdout was not piped"));
        };
        let Some(stderr) = child.stderr.take() else {
            terminate_and_reap(&mut child)?;
            return Err(std::io::Error::other("audio player stderr was not piped"));
        };
        let stdout_reader = read_output(stdout);
        let stderr_reader = read_output(stderr);
        let deadline = Instant::now() + timeout;
        let mut poll_delay = Duration::from_millis(1);

        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let (stdout, stderr) = finish_output(stdout_reader, stderr_reader)?;
                    return Ok(Output {
                        status,
                        stdout,
                        stderr,
                    });
                }
                Ok(None) => {}
                Err(wait_err) => {
                    let cleanup_result = terminate_and_reap(&mut child);
                    let _ = finish_output(stdout_reader, stderr_reader);
                    cleanup_result?;
                    return Err(wait_err);
                }
            }

            let now = Instant::now();
            if now >= deadline {
                let cleanup_result = terminate_and_reap(&mut child);
                let _ = finish_output(stdout_reader, stderr_reader);
                cleanup_result?;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("{} playback timed out after {timeout:?}", self.program),
                ));
            }

            std::thread::sleep((deadline - now).min(poll_delay));
            poll_delay = (poll_delay * 2).min(AUDIO_PLAYER_POLL_MAX);
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn read_output<R>(mut reader: R) -> std::thread::JoinHandle<IoResult<Vec<u8>>>
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut output = Vec::new();
        reader.read_to_end(&mut output)?;
        Ok(output)
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn finish_output(
    stdout_reader: std::thread::JoinHandle<IoResult<Vec<u8>>>,
    stderr_reader: std::thread::JoinHandle<IoResult<Vec<u8>>>,
) -> IoResult<(Vec<u8>, Vec<u8>)> {
    let stdout = stdout_reader
        .join()
        .map_err(|_| std::io::Error::other("audio player stdout reader panicked"))??;
    let stderr = stderr_reader
        .join()
        .map_err(|_| std::io::Error::other("audio player stderr reader panicked"))??;
    Ok((stdout, stderr))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn terminate_and_reap(child: &mut std::process::Child) -> std::io::Result<()> {
    if let Err(kill_err) = child.kill() {
        if child.try_wait()?.is_none() {
            return Err(kill_err);
        }
    }
    child.wait().map(|_| ())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn linux_audio_players() -> &'static [AudioPlayer] {
    // Do not add bare aplay here. It does not decode MP3 and plays MP3 bytes as raw PCM.
    &[
        AudioPlayer {
            program: "paplay",
            args: &[],
        },
        AudioPlayer {
            program: "pw-play",
            args: &[],
        },
        AudioPlayer {
            program: "ffplay",
            args: &["-nodisp", "-autoexit", "-loglevel", "quiet"],
        },
        AudioPlayer {
            program: "mpg123",
            args: &["-q"],
        },
        AudioPlayer {
            program: "mpv",
            args: &["--no-video", "--really-quiet"],
        },
    ]
}

#[cfg(not(any(windows, target_os = "macos")))]
enum LinuxAudioBackend {
    Unknown,
    Working(AudioPlayer),
    Unavailable { retry_after: Instant },
}

#[cfg(not(any(windows, target_os = "macos")))]
fn is_remote_headless_ssh() -> bool {
    let is_ssh =
        std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some();
    let has_remote_audio =
        std::env::var_os("PULSE_SERVER").is_some() || std::env::var_os("PIPEWIRE_REMOTE").is_some();
    is_ssh && !has_remote_audio
}

#[cfg(not(any(windows, target_os = "macos")))]
struct LinuxVoice {
    child: std::process::Child,
    started_at: Instant,
}

#[cfg(not(any(windows, target_os = "macos")))]
struct LinuxVoicePoolState {
    voices: VecDeque<LinuxVoice>,
    shutdown: bool,
}

#[cfg(not(any(windows, target_os = "macos")))]
struct LinuxVoicePool {
    shared: Arc<(Mutex<LinuxVoicePoolState>, Condvar)>,
    max_voices: usize,
    timeout: Duration,
    reaper: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(any(windows, target_os = "macos")))]
impl LinuxVoicePool {
    fn new(max_voices: usize, timeout: Duration, poll_interval: Duration) -> Self {
        let max_voices = max_voices.max(1);
        let poll_interval = poll_interval.max(Duration::from_millis(1));
        let shared = Arc::new((
            Mutex::new(LinuxVoicePoolState {
                voices: VecDeque::with_capacity(max_voices),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let reaper_shared = Arc::clone(&shared);
        let reaper = match std::thread::Builder::new()
            .name("nerdr-sound-reaper".into())
            .spawn(move || Self::reap_loop(reaper_shared, timeout, poll_interval))
        {
            Ok(handle) => Some(handle),
            Err(err) => {
                warn!(err = %err, "failed to spawn linux audio reaper");
                None
            }
        };
        Self {
            shared,
            max_voices,
            timeout,
            reaper,
        }
    }

    fn play(&self, player: AudioPlayer, path: &Path) -> IoResult<()> {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut to_terminate = reap_voices_locked(&mut guard.voices, self.timeout, Instant::now());
        while guard.voices.len() >= self.max_voices {
            if let Some(oldest) = guard.voices.pop_front() {
                to_terminate.push(oldest.child);
            }
        }
        for mut child in to_terminate {
            let _ = terminate_and_reap(&mut child);
        }
        let child = player.spawn_detached(path)?;
        guard.voices.push_back(LinuxVoice {
            child,
            started_at: Instant::now(),
        });
        cvar.notify_one();
        Ok(())
    }

    #[cfg(test)]
    fn live_count(&self) -> usize {
        let (lock, _) = &*self.shared;
        lock.lock().unwrap_or_else(|e| e.into_inner()).voices.len()
    }

    fn reap_loop(
        shared: Arc<(Mutex<LinuxVoicePoolState>, Condvar)>,
        timeout: Duration,
        poll_interval: Duration,
    ) {
        let (lock, cvar) = &*shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let timed_out = reap_voices_locked(&mut guard.voices, timeout, Instant::now());
            if !timed_out.is_empty() {
                drop(guard);
                for mut child in timed_out {
                    let _ = terminate_and_reap(&mut child);
                }
                guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }
            if guard.shutdown {
                break;
            }
            if let Some(oldest) = guard.voices.front() {
                let elapsed = Instant::now().saturating_duration_since(oldest.started_at);
                let wait_for = timeout.saturating_sub(elapsed).min(poll_interval);
                if !wait_for.is_zero() {
                    let (next_guard, _) = cvar
                        .wait_timeout(guard, wait_for)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next_guard;
                }
            } else {
                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
impl Drop for LinuxVoicePool {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        let remaining = {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            cvar.notify_all();
            std::mem::take(&mut guard.voices)
        };
        for mut voice in remaining {
            let _ = terminate_and_reap(&mut voice.child);
        }
        if let Some(handle) = self.reaper.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn reap_voices_locked(
    voices: &mut VecDeque<LinuxVoice>,
    timeout: Duration,
    now: Instant,
) -> Vec<std::process::Child> {
    let mut timed_out = Vec::new();
    let mut i = 0;
    while i < voices.len() {
        match voices[i].child.try_wait() {
            Ok(Some(_)) => {
                voices.remove(i);
            }
            Ok(None) if now.saturating_duration_since(voices[i].started_at) >= timeout => {
                if let Some(voice) = voices.remove(i) {
                    timed_out.push(voice.child);
                }
            }
            Ok(None) => {
                i += 1;
            }
            Err(_) => {
                if let Some(voice) = voices.remove(i) {
                    timed_out.push(voice.child);
                }
            }
        }
    }
    timed_out
}

#[cfg(not(any(windows, target_os = "macos")))]
fn linux_audio_backend() -> &'static Mutex<LinuxAudioBackend> {
    static BACKEND: OnceLock<Mutex<LinuxAudioBackend>> = OnceLock::new();
    BACKEND.get_or_init(|| Mutex::new(LinuxAudioBackend::Unknown))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn linux_voice_pool() -> &'static LinuxVoicePool {
    static POOL: OnceLock<LinuxVoicePool> = OnceLock::new();
    POOL.get_or_init(|| {
        LinuxVoicePool::new(
            MAX_LINUX_VOICES,
            AUDIO_PLAYER_TIMEOUT,
            LINUX_VOICE_REAP_INTERVAL,
        )
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn play_linux_ui_file(path: &Path) -> Result<(), String> {
    if is_remote_headless_ssh() {
        return Err(String::new());
    }
    let lock = linux_audio_backend();
    let cached = {
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        match *guard {
            LinuxAudioBackend::Working(player) => Some(player),
            LinuxAudioBackend::Unavailable { retry_after } if Instant::now() < retry_after => {
                return Err(String::new());
            }
            _ => None,
        }
    };

    if let Some(player) = cached {
        if linux_voice_pool().play(player, path).is_ok() {
            return Ok(());
        }
    }

    match run_linux_player(path) {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(playback_error(&output)),
        Err(err) => Err(err),
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn run_linux_player(path: &Path) -> Result<Output, String> {
    if is_remote_headless_ssh() {
        return Err(String::new());
    }
    let lock = linux_audio_backend();
    let cached = {
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        match *guard {
            LinuxAudioBackend::Working(player) => Some(player),
            LinuxAudioBackend::Unavailable { retry_after } if Instant::now() < retry_after => {
                return Err(String::new());
            }
            _ => None,
        }
    };

    if let Some(player) = cached {
        if let Ok(output) = player.output(path) {
            if output.status.success() {
                return Ok(output);
            }
        }
    }

    let mut errors = Vec::new();
    for player in linux_audio_players() {
        match player.output(path) {
            Ok(output) if output.status.success() => {
                *lock.lock().unwrap_or_else(|e| e.into_inner()) =
                    LinuxAudioBackend::Working(*player);
                return Ok(output);
            }
            Ok(output) => errors.push(player_error(*player, &output)),
            Err(err) => errors.push(format!("{} failed: {err}", player.program)),
        }
    }

    *lock.lock().unwrap_or_else(|e| e.into_inner()) = LinuxAudioBackend::Unavailable {
        retry_after: Instant::now() + LINUX_UNAVAILABLE_BACKOFF,
    };
    Err(format!(
        "no mp3-capable audio player available: {}",
        errors.join("; ")
    ))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn player_error(player: AudioPlayer, output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();

    if stderr.is_empty() {
        format!("{} exited with {}", player.program, output.status)
    } else {
        format!("{} exited with {}: {stderr}", player.program, output.status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_sound_paths_are_unique() {
        assert_ne!(temp_sound_path(), temp_sound_path());
    }

    #[test]
    fn ui_click_sound_asset_is_embedded_mp3() {
        for (i, sound) in UiSound::ALL.iter().enumerate() {
            let bytes = sound.bytes();
            assert!(bytes.len() > 16_384);
            assert!(bytes.starts_with(b"ID3") || (bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0));
            for other in &UiSound::ALL[i + 1..] {
                assert_ne!(bytes, other.bytes());
            }
        }
    }

    #[test]
    fn soundboard_sound_assets_are_distinct_embedded_mp3s() {
        for (i, sound) in SoundboardSound::ALL.iter().enumerate() {
            let bytes = sound.bytes();
            assert!(bytes.len() > 16_384);
            assert!(bytes.starts_with(b"ID3") || (bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0));
            for other in &SoundboardSound::ALL[i + 1..] {
                assert_ne!(bytes, other.bytes());
            }
        }
    }

    #[test]
    fn ui_click_slot_debounces_burst_triggers() {
        let last = AtomicU64::new(0);
        assert!(claim_ui_click_slot_at(&last, 1));
        assert!(!claim_ui_click_slot_at(&last, 10));
        assert!(!claim_ui_click_slot_at(&last, UI_CLICK_MIN_INTERVAL_MS));
        assert!(claim_ui_click_slot_at(&last, 1 + UI_CLICK_MIN_INTERVAL_MS));
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn linux_audio_player_does_not_wait_forever() {
        let pid_path = temp_sound_path().with_extension("pid");
        let player = AudioPlayer {
            program: "sh",
            args: &[
                "-c",
                "printf '%s' \"$$\" > \"$1\"; exec sleep 2",
                "herdr-sound-timeout-test",
            ],
        };
        let result = player.output_with_timeout(&pid_path, Duration::from_millis(25));
        let pid = std::fs::read_to_string(&pid_path)
            .expect("hanging test player should record its process ID");
        let _ = std::fs::remove_file(pid_path);

        let err = result.expect_err("hanging audio player should time out");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        let status = Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .expect("test should inspect the timed-out player PID");
        assert!(
            !status.success(),
            "timed-out audio player should be terminated and reaped"
        );
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn linux_audio_player_preserves_completed_output() {
        let player = AudioPlayer {
            program: "sh",
            args: &[
                "-c",
                "printf 0123456789abcdef; head -c 131056 /dev/zero | tr '\\000' 'x'; printf fedcba9876543210 >&2; head -c 131056 /dev/zero | tr '\\000' 'y' >&2; exit 7",
                "herdr-sound-output-test",
            ],
        };

        let output = player
            .output_with_timeout(Path::new("unused.mp3"), Duration::from_secs(5))
            .expect("completed audio player should return its output");

        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout.len(), 131_072);
        assert_eq!(output.stderr.len(), 131_072);
        assert!(output.stdout.starts_with(b"0123456789abcdef"));
        assert!(output.stderr.starts_with(b"fedcba9876543210"));
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn pid_exists(pid: &str) -> bool {
        Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .expect("test should inspect child PID")
            .success()
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn wait_for_pid_file(path: &Path) -> String {
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            if let Ok(contents) = std::fs::read_to_string(path) {
                if contents.contains('\n') {
                    let pid = contents.trim();
                    if !pid.is_empty() {
                        return pid.to_owned();
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for child PID in {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn linux_voice_pool_runs_concurrently_and_evicts_oldest() {
        let pool = LinuxVoicePool::new(2, Duration::from_secs(5), Duration::from_millis(5));
        let player = AudioPlayer {
            program: "sh",
            args: &[
                "-c",
                "printf '%s\\n' \"$$\" > \"$1\"; exec sleep 2",
                "herdr-voice-pool-test",
            ],
        };
        let pid_path_1 = temp_sound_path().with_extension("pid");
        let pid_path_2 = temp_sound_path().with_extension("pid");
        let pid_path_3 = temp_sound_path().with_extension("pid");

        let started = Instant::now();
        pool.play(player, &pid_path_1).unwrap();
        pool.play(player, &pid_path_2).unwrap();
        assert!(started.elapsed() < Duration::from_millis(500));

        let pid_1 = wait_for_pid_file(&pid_path_1);
        let pid_2 = wait_for_pid_file(&pid_path_2);
        assert!(pid_exists(&pid_1));
        assert!(pid_exists(&pid_2));
        assert_eq!(pool.live_count(), 2);

        pool.play(player, &pid_path_3).unwrap();
        assert!(!pid_exists(&pid_1));
        assert!(pid_exists(&pid_2));
        let pid_3 = wait_for_pid_file(&pid_path_3);
        assert!(pid_exists(&pid_3));
        assert_eq!(pool.live_count(), 2);

        drop(pool);
        assert!(!pid_exists(&pid_2));
        assert!(!pid_exists(&pid_3));

        let _ = std::fs::remove_file(pid_path_1);
        let _ = std::fs::remove_file(pid_path_2);
        let _ = std::fs::remove_file(pid_path_3);
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn linux_voice_pool_reaps_exited_and_timed_out_voices() {
        let pool = LinuxVoicePool::new(4, Duration::from_millis(25), Duration::from_millis(5));
        let quick_player = AudioPlayer {
            program: "sh",
            args: &[
                "-c",
                "printf '%s\\n' \"$$\" > \"$1\"",
                "herdr-voice-exit-test",
            ],
        };
        let hanging_player = AudioPlayer {
            program: "sh",
            args: &[
                "-c",
                "printf '%s\\n' \"$$\" > \"$1\"; exec sleep 2",
                "herdr-voice-timeout-test",
            ],
        };
        let exit_pid_path = temp_sound_path().with_extension("pid");
        let hang_pid_path = temp_sound_path().with_extension("pid");
        pool.play(quick_player, &exit_pid_path).unwrap();
        pool.play(hanging_player, &hang_pid_path).unwrap();
        let exit_pid = wait_for_pid_file(&exit_pid_path);
        let hang_pid = wait_for_pid_file(&hang_pid_path);

        let deadline = Instant::now() + Duration::from_millis(500);
        while pid_exists(&exit_pid) || pool.live_count() > 1 {
            assert!(
                Instant::now() < deadline,
                "exited voice process should be reaped"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        let timeout_deadline = Instant::now() + Duration::from_millis(500);
        while pool.live_count() != 0 || pid_exists(&hang_pid) {
            assert!(
                Instant::now() < timeout_deadline,
                "timed-out voice process should be terminated and reaped"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        let _ = std::fs::remove_file(exit_pid_path);
        let _ = std::fs::remove_file(hang_pid_path);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn soundboard_warmup_slots_cover_all_ui_sounds() {
        let mut seen = [false; SoundboardSound::COUNT];
        for sound in SoundboardSound::ALL {
            let slot = sound.cache_slot();
            assert!(!seen[slot]);
            seen[slot] = true;
        }
        assert!(seen.iter().all(|&present| present));
        for ui_sound in UiSound::ALL {
            let matching = SoundboardSound::ALL
                .into_iter()
                .find(|candidate| candidate.cache_slot() == ui_sound.index())
                .expect("every UiSound slot should be covered by SoundboardSound::ALL");
            assert_eq!(matching.bytes(), ui_sound.bytes());
        }
    }

    #[test]
    fn windows_ui_sound_pool_uses_stdin_dispatcher_and_voice_ring() {
        let script = windows_ui_sound_pool_script();
        let command = windows_ui_player_command();
        let args: Vec<&std::ffi::OsStr> = command.get_args().collect();

        assert!(args.contains(&std::ffi::OsStr::new("-STA")));
        assert!(args.contains(&std::ffi::OsStr::new("-WindowStyle")));
        assert!(args.contains(&std::ffi::OsStr::new("Hidden")));
        assert!(args.contains(&std::ffi::OsStr::new("-Command")));
        assert!(args.contains(&std::ffi::OsStr::new(script)));
        assert!(!command
            .get_envs()
            .any(|(key, _)| key == std::ffi::OsStr::new(WINDOWS_SOUND_PATH_ENV)));

        assert!(script.contains("OpenStandardInput()"));
        assert!(script.contains("UTF8Encoding"));
        assert!(script.contains("ReadLine()"));
        assert!(script.contains("Resolve-Path -LiteralPath $line"));
        assert!(script.contains("System.Windows.Media.MediaPlayer"));
        assert!(script.contains("-lt 8"));
        assert!(script.contains("% $script:voices.Length"));
        assert!(script.contains("add_MediaOpened"));
        assert!(script.contains("add_MediaEnded"));
        assert!(script.contains("add_MediaFailed"));
        assert!(script.contains("[System.Windows.Threading.Dispatcher]::Run()"));
        assert!(script.contains("BeginInvokeShutdown"));
        assert!(!script.contains("Invoke-Expression"));
        assert!(!script.contains("HERDR_SOUND_PATH"));
        assert!(!script.contains("param([string]$Path)"));
    }

    #[test]
    fn windows_media_player_uses_process_environment_and_dispatcher() {
        let script = windows_media_player_script();
        let path = Path::new(r"C:\sound dir\döne.mp3");
        let command = windows_player_command(path, script);
        let env_path = command.get_envs().find_map(|(key, value)| {
            (key == std::ffi::OsStr::new(WINDOWS_SOUND_PATH_ENV))
                .then_some(value)
                .flatten()
        });

        assert!(script.contains("GetEnvironmentVariable('HERDR_SOUND_PATH', 'Process')"));
        assert!(!script.contains("param([string]$Path)"));
        assert!(script.contains("Resolve-Path -LiteralPath $Path"));
        assert!(script.contains("Dispatcher]::PushFrame"));
        assert!(script.contains("add_MediaEnded"));
        assert!(script.contains("add_MediaFailed"));
        assert!(script.contains("FromSeconds(15)"));
        assert!(windows_media_player_script_with_timeout(2).contains("FromSeconds(2)"));
        assert_eq!(env_path, Some(path.as_os_str()));
        assert!(!command.get_args().any(|arg| arg == path.as_os_str()));
    }

    #[cfg(windows)]
    #[test]
    fn windows_media_player_reports_invalid_media() {
        let _lock = crate::integration::integration_env_lock();
        let path = temp_sound_path();
        std::fs::write(&path, b"not an mp3").unwrap();
        let script = windows_media_player_script_with_timeout(2);
        // Whether the host media stack raises MediaFailed before the playback
        // timeout is environment-dependent, so use a short test-only timer and
        // accept either terminal error instead of the production 15 second wait.
        let output = windows_player_command(&path, &script).output().unwrap();
        let _ = std::fs::remove_file(path);

        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("sound media failed") || stderr.contains("sound playback timed out"),
            "stderr should report why playback stopped: {stderr}"
        );
    }
}
