use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use tracing::warn;

use super::{Sound, SoundboardSound, UiSound};

const SAMPLE_RATE: f64 = 48_000.0;
const CHANNELS: u32 = 2;
#[cfg(test)]
const NUM_BUFFERS: usize = 3;
const MAX_VOICES: usize = 8;
const MAX_DECODE_FRAMES: usize = 48_000 * 10;
const IDLE_SILENT_FRAMES: u64 = 48_000 * 60;
const WORKER_IDLE_POLL: Duration = Duration::from_millis(200);
const STALE_UI_CLICK: Duration = Duration::from_millis(250);
const CALLBACK_STALL_MS: u64 = 2_000;
const CUSTOM_STAT_TTL: Duration = Duration::from_secs(5);
const CUSTOM_CACHE_SLOTS: usize = 4;
const LEADING_SILENCE_THRESHOLD: f32 = 1e-4;
const LEADING_PREROLL_SAMPLES: usize = 24 * CHANNELS as usize;
const SILENCE_THRESHOLD: f32 = 1e-5;
const SILENCE_TAIL_SAMPLES: usize = 2_400 * CHANNELS as usize;

const K_AUDIO_FILE_MP3_TYPE: u32 = u32::from_be_bytes(*b"MPG3");
const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
const K_EXT_AUDIO_FILE_PROPERTY_CLIENT_DATA_FORMAT: u32 = u32::from_be_bytes(*b"cfmt");

const K_AUDIO_UNIT_TYPE_OUTPUT: u32 = u32::from_be_bytes(*b"auou");
const K_AUDIO_UNIT_SUBTYPE_DEFAULT_OUTPUT: u32 = u32::from_be_bytes(*b"def ");
const K_AUDIO_UNIT_MANUFACTURER_APPLE: u32 = u32::from_be_bytes(*b"appl");
const K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT: u32 = 8;
const K_AUDIO_UNIT_PROPERTY_SET_RENDER_CALLBACK: u32 = 23;
const K_AUDIO_UNIT_SCOPE_INPUT: u32 = 1;
const K_AUDIO_UNIT_RENDER_ACTION_OUTPUT_IS_SILENCE: u32 = 1 << 4;

const K_AUDIO_OBJECT_SYSTEM_OBJECT: u32 = 1;
const K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE: u32 = u32::from_be_bytes(*b"dOut");
const K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN: u32 = 0;

type OsStatus = i32;
type AudioFileId = *mut c_void;
type ExtAudioFileRef = *mut c_void;
type AudioComponent = *mut c_void;
type AudioComponentInstance = *mut c_void;
type AudioObjectId = u32;
#[cfg(test)]
type AudioQueueBufferRef = *mut c_void;

static AUDIO_EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_CALLBACK_MS: AtomicU64 = AtomicU64::new(0);
static OUTPUT_DEVICE_CHANGED: AtomicBool = AtomicBool::new(false);

fn monotonic_ms() -> u64 {
    let epoch = *AUDIO_EPOCH.get_or_init(Instant::now);
    Instant::now()
        .saturating_duration_since(epoch)
        .as_millis()
        .min(u128::from(u64::MAX - 1)) as u64
        + 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltinSound {
    UiNavigation,
    UiButton,
    Done,
    Request,
    DivineOrb,
    CrystalTap,
    TradeWoop,
    DivineTink,
    CurrencyBell,
    CrispChime,
}

impl BuiltinSound {
    const ALL: [Self; 10] = [
        Self::UiNavigation,
        Self::UiButton,
        Self::Done,
        Self::Request,
        Self::DivineOrb,
        Self::CrystalTap,
        Self::TradeWoop,
        Self::DivineTink,
        Self::CurrencyBell,
        Self::CrispChime,
    ];

    fn from_ui(sound: UiSound) -> Self {
        match sound {
            UiSound::Navigation => Self::UiNavigation,
            UiSound::Button => Self::UiButton,
            UiSound::Toggle => Self::DivineTink,
            UiSound::Workspace => Self::CurrencyBell,
            UiSound::Focus => Self::CrystalTap,
            UiSound::Create => Self::CrispChime,
        }
    }

    fn from_notification(sound: Sound) -> Self {
        match sound {
            Sound::Done => Self::Done,
            Sound::Request => Self::Request,
        }
    }

    fn from_soundboard(sound: SoundboardSound) -> Self {
        match sound {
            SoundboardSound::DivineOrb => Self::DivineOrb,
            SoundboardSound::CrystalTap => Self::CrystalTap,
            SoundboardSound::TradeWoop => Self::TradeWoop,
            SoundboardSound::DivineTink => Self::DivineTink,
            SoundboardSound::CurrencyBell => Self::CurrencyBell,
            SoundboardSound::CrispChime => Self::CrispChime,
            SoundboardSound::CrystalResonance => Self::UiNavigation,
            SoundboardSound::CrystalChord => Self::UiButton,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::UiNavigation => 0,
            Self::UiButton => 1,
            Self::Done => 2,
            Self::Request => 3,
            Self::DivineOrb => 4,
            Self::CrystalTap => 5,
            Self::TradeWoop => 6,
            Self::DivineTink => 7,
            Self::CurrencyBell => 8,
            Self::CrispChime => 9,
        }
    }

    fn bytes(self) -> &'static [u8] {
        match self {
            Self::UiNavigation => UiSound::Navigation.bytes(),
            Self::UiButton => UiSound::Button.bytes(),
            Self::Done => super::SOUND_DONE,
            Self::Request => super::SOUND_REQUEST,
            Self::DivineOrb => SoundboardSound::DivineOrb.bytes(),
            Self::CrystalTap => SoundboardSound::CrystalTap.bytes(),
            Self::TradeWoop => SoundboardSound::TradeWoop.bytes(),
            Self::DivineTink => SoundboardSound::DivineTink.bytes(),
            Self::CurrencyBell => SoundboardSound::CurrencyBell.bytes(),
            Self::CrispChime => SoundboardSound::CrispChime.bytes(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct AudioBuffer {
    number_channels: u32,
    data_byte_size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    number_buffers: u32,
    buffers: [AudioBuffer; 1],
}

#[repr(C)]
struct AudioComponentDescription {
    component_type: u32,
    component_sub_type: u32,
    component_manufacturer: u32,
    component_flags: u32,
    component_flags_mask: u32,
}

#[repr(C)]
struct AURenderCallbackStruct {
    input_proc: extern "C" fn(
        *mut c_void,
        *mut u32,
        *const c_void,
        u32,
        u32,
        *mut AudioBufferList,
    ) -> OsStatus,
    input_proc_ref_con: *mut c_void,
}

#[repr(C)]
struct AudioObjectPropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioFileOpenWithCallbacks(
        in_client_data: *mut c_void,
        in_read_func: extern "C" fn(*mut c_void, i64, u32, *mut c_void, *mut u32) -> OsStatus,
        in_write_func: *const c_void,
        in_get_size_func: extern "C" fn(*mut c_void) -> i64,
        in_set_size_func: *const c_void,
        in_file_type_hint: u32,
        out_audio_file: *mut AudioFileId,
    ) -> OsStatus;
    fn AudioFileClose(in_audio_file: AudioFileId) -> OsStatus;

    fn ExtAudioFileWrapAudioFileID(
        in_file_id: AudioFileId,
        in_for_writing: u8,
        out_ext_audio_file: *mut ExtAudioFileRef,
    ) -> OsStatus;
    fn ExtAudioFileSetProperty(
        in_ext_audio_file: ExtAudioFileRef,
        in_property_id: u32,
        in_property_data_size: u32,
        in_property_data: *const c_void,
    ) -> OsStatus;
    fn ExtAudioFileRead(
        in_ext_audio_file: ExtAudioFileRef,
        io_number_frames: *mut u32,
        io_data: *mut AudioBufferList,
    ) -> OsStatus;
    fn ExtAudioFileDispose(in_ext_audio_file: ExtAudioFileRef) -> OsStatus;

    fn AudioComponentFindNext(
        in_component: AudioComponent,
        in_desc: *const AudioComponentDescription,
    ) -> AudioComponent;
    fn AudioComponentInstanceNew(
        in_component: AudioComponent,
        out_instance: *mut AudioComponentInstance,
    ) -> OsStatus;
    fn AudioComponentInstanceDispose(in_instance: AudioComponentInstance) -> OsStatus;
    fn AudioUnitSetProperty(
        in_unit: AudioComponentInstance,
        in_id: u32,
        in_scope: u32,
        in_element: u32,
        in_data: *const c_void,
        in_data_size: u32,
    ) -> OsStatus;
    fn AudioUnitInitialize(in_unit: AudioComponentInstance) -> OsStatus;
    fn AudioUnitUninitialize(in_unit: AudioComponentInstance) -> OsStatus;
    fn AudioOutputUnitStart(ci: AudioComponentInstance) -> OsStatus;
    fn AudioOutputUnitStop(ci: AudioComponentInstance) -> OsStatus;
}

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectAddPropertyListener(
        in_object_id: AudioObjectId,
        in_address: *const AudioObjectPropertyAddress,
        in_listener: extern "C" fn(
            AudioObjectId,
            u32,
            *const AudioObjectPropertyAddress,
            *mut c_void,
        ) -> OsStatus,
        in_client_data: *mut c_void,
    ) -> OsStatus;
}

extern "C" fn default_output_device_listener(
    _object_id: AudioObjectId,
    _num_addresses: u32,
    _addresses: *const AudioObjectPropertyAddress,
    _client_data: *mut c_void,
) -> OsStatus {
    OUTPUT_DEVICE_CHANGED.store(true, Ordering::Release);
    0
}

fn register_default_output_listener() {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    REGISTERED.get_or_init(|| {
        let address = AudioObjectPropertyAddress {
            selector: K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
            scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        unsafe {
            let _ = AudioObjectAddPropertyListener(
                K_AUDIO_OBJECT_SYSTEM_OBJECT,
                &address,
                default_output_device_listener,
                ptr::null_mut(),
            );
        }
    });
}

fn pcm_format() -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        sample_rate: SAMPLE_RATE,
        format_id: K_AUDIO_FORMAT_LINEAR_PCM,
        format_flags: K_AUDIO_FORMAT_FLAG_IS_FLOAT | K_AUDIO_FORMAT_FLAG_IS_PACKED,
        bytes_per_packet: CHANNELS * 4,
        frames_per_packet: 1,
        bytes_per_frame: CHANNELS * 4,
        channels_per_frame: CHANNELS,
        bits_per_channel: 32,
        reserved: 0,
    }
}

struct MemoryCursor<'a> {
    bytes: &'a [u8],
}

extern "C" fn memory_read_proc(
    client_data: *mut c_void,
    position: i64,
    request_count: u32,
    buffer: *mut c_void,
    actual_count: *mut u32,
) -> OsStatus {
    let cursor = unsafe { &*(client_data as *const MemoryCursor<'_>) };
    if position < 0 {
        unsafe { *actual_count = 0 };
        return 0;
    }
    let offset = position as usize;
    if offset >= cursor.bytes.len() {
        unsafe { *actual_count = 0 };
        return 0;
    }
    let available = cursor.bytes.len() - offset;
    let count = (request_count as usize).min(available);
    unsafe {
        ptr::copy_nonoverlapping(
            cursor.bytes.as_ptr().add(offset),
            buffer.cast::<u8>(),
            count,
        );
        *actual_count = count as u32;
    }
    0
}

extern "C" fn memory_size_proc(client_data: *mut c_void) -> i64 {
    let cursor = unsafe { &*(client_data as *const MemoryCursor<'_>) };
    cursor.bytes.len() as i64
}

pub(super) fn decode_mp3_bytes(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let mut cursor = MemoryCursor { bytes };
    let mut audio_file: AudioFileId = ptr::null_mut();
    let status = unsafe {
        AudioFileOpenWithCallbacks(
            (&mut cursor as *mut MemoryCursor<'_>).cast::<c_void>(),
            memory_read_proc,
            ptr::null(),
            memory_size_proc,
            ptr::null(),
            K_AUDIO_FILE_MP3_TYPE,
            &mut audio_file,
        )
    };
    if status != 0 || audio_file.is_null() {
        return Err(format!("AudioFileOpenWithCallbacks failed ({status})"));
    }

    let mut ext_file: ExtAudioFileRef = ptr::null_mut();
    let wrap_status = unsafe { ExtAudioFileWrapAudioFileID(audio_file, 0, &mut ext_file) };
    if wrap_status != 0 || ext_file.is_null() {
        unsafe { AudioFileClose(audio_file) };
        return Err(format!(
            "ExtAudioFileWrapAudioFileID failed ({wrap_status})"
        ));
    }

    let fmt = pcm_format();
    let prop_status = unsafe {
        ExtAudioFileSetProperty(
            ext_file,
            K_EXT_AUDIO_FILE_PROPERTY_CLIENT_DATA_FORMAT,
            std::mem::size_of::<AudioStreamBasicDescription>() as u32,
            (&fmt as *const AudioStreamBasicDescription).cast::<c_void>(),
        )
    };
    if prop_status != 0 {
        unsafe {
            ExtAudioFileDispose(ext_file);
            AudioFileClose(audio_file);
        }
        return Err(format!("ExtAudioFileSetProperty failed ({prop_status})"));
    }

    let initial_cap = bytes
        .len()
        .saturating_mul(8)
        .min(MAX_DECODE_FRAMES * CHANNELS as usize);
    let mut pcm = Vec::with_capacity(initial_cap);
    let mut chunk = vec![0.0_f32; 4096 * CHANNELS as usize];
    let mut decoded_frames = 0usize;
    let mut read_err = None;
    while decoded_frames < MAX_DECODE_FRAMES {
        let mut frames = (MAX_DECODE_FRAMES - decoded_frames).min(4096) as u32;
        let mut abl = AudioBufferList {
            number_buffers: 1,
            buffers: [AudioBuffer {
                number_channels: CHANNELS,
                data_byte_size: (frames as usize * CHANNELS as usize * std::mem::size_of::<f32>())
                    as u32,
                data: chunk.as_mut_ptr().cast::<c_void>(),
            }],
        };
        let status = unsafe { ExtAudioFileRead(ext_file, &mut frames, &mut abl) };
        if status != 0 {
            read_err = Some(format!("ExtAudioFileRead failed ({status})"));
            break;
        }
        if frames == 0 {
            break;
        }
        let samples = frames as usize * CHANNELS as usize;
        pcm.extend_from_slice(&chunk[..samples]);
        decoded_frames += frames as usize;
    }

    unsafe {
        ExtAudioFileDispose(ext_file);
        AudioFileClose(audio_file);
    }

    if let Some(err) = read_err {
        return Err(err);
    }
    if pcm.is_empty() {
        return Err("decoded audio buffer was empty".to_owned());
    }
    Ok(pcm)
}

fn trim_silence(mut pcm: Vec<f32>) -> Vec<f32> {
    if let Some(first_audible) = pcm
        .iter()
        .position(|&s| s.abs() >= LEADING_SILENCE_THRESHOLD)
    {
        let start = first_audible.saturating_sub(LEADING_PREROLL_SAMPLES);
        let aligned_start = start - (start % CHANNELS as usize);
        if aligned_start > 0 && pcm.len().saturating_sub(aligned_start) >= CHANNELS as usize * 1024
        {
            pcm.drain(..aligned_start);
        }
    }
    if let Some(last_audible) = pcm.iter().rposition(|&s| s.abs() >= SILENCE_THRESHOLD) {
        let target = last_audible
            .saturating_add(1)
            .saturating_add(SILENCE_TAIL_SAMPLES)
            .min(pcm.len());
        let aligned = target - (target % CHANNELS as usize);
        if aligned >= CHANNELS as usize * 1024 {
            pcm.truncate(aligned);
            pcm.shrink_to_fit();
        }
    }
    pcm
}

struct Voice {
    pcm: Arc<Vec<f32>>,
    cursor: usize,
}

struct MixerState {
    voices: [Option<Voice>; MAX_VOICES],
    retired: [Option<Arc<Vec<f32>>>; MAX_VOICES],
    silent_frames: u64,
    running: bool,
}

impl MixerState {
    fn empty() -> Self {
        Self {
            voices: std::array::from_fn(|_| None),
            retired: std::array::from_fn(|_| None),
            silent_frames: 0,
            running: false,
        }
    }

    #[cfg(test)]
    fn new(_buffers: [AudioQueueBufferRef; NUM_BUFFERS]) -> Self {
        Self::empty()
    }

    fn take_retired(&mut self) -> [Option<Arc<Vec<f32>>>; MAX_VOICES] {
        std::array::from_fn(|i| self.retired[i].take())
    }

    fn retire_pcm(&mut self, pcm: Arc<Vec<f32>>) {
        if let Some(slot) = self.retired.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(pcm);
        }
    }

    fn push_voice(&mut self, pcm: Arc<Vec<f32>>) -> Option<Voice> {
        self.silent_frames = 0;
        if let Some(slot) = self.voices.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(Voice { pcm, cursor: 0 });
            return None;
        }
        let steal_index = self
            .voices
            .iter()
            .enumerate()
            .max_by_key(|(_, voice)| voice.as_ref().map_or(usize::MAX, |v| v.cursor))
            .map_or(0, |(index, _)| index);
        self.voices[steal_index].replace(Voice { pcm, cursor: 0 })
    }

    fn mix_into(&mut self, out: &mut [f32]) -> bool {
        out.fill(0.0);
        let mut active = false;
        let mut finished: [Option<Arc<Vec<f32>>>; MAX_VOICES] = std::array::from_fn(|_| None);
        let mut finished_len = 0usize;
        for slot in &mut self.voices {
            let Some(voice) = slot.as_mut() else {
                continue;
            };
            let remaining = voice.pcm.len().saturating_sub(voice.cursor);
            if remaining == 0 {
                if let Some(done) = slot.take() {
                    finished[finished_len] = Some(done.pcm);
                    finished_len += 1;
                }
                continue;
            }
            active = true;
            let count = remaining.min(out.len());
            let src = &voice.pcm[voice.cursor..voice.cursor + count];
            for (dst, &sample) in out[..count].iter_mut().zip(src) {
                *dst += sample;
            }
            voice.cursor += count;
            if voice.cursor >= voice.pcm.len() {
                if let Some(done) = slot.take() {
                    finished[finished_len] = Some(done.pcm);
                    finished_len += 1;
                }
            }
        }
        for item in finished.iter_mut().take(finished_len) {
            if let Some(pcm) = item.take() {
                self.retire_pcm(pcm);
            }
        }
        if active {
            for sample in out.iter_mut() {
                *sample = soft_clip(*sample);
            }
        }
        active
    }
}

fn soft_clip(sample: f32) -> f32 {
    let abs = sample.abs();
    if abs <= 0.85 {
        sample
    } else {
        let excess = (abs - 0.85) / 0.15;
        sample.signum() * (0.85 + 0.13 * excess.tanh())
    }
}

extern "C" fn render_callback(
    in_ref_con: *mut c_void,
    io_action_flags: *mut u32,
    _in_time_stamp: *const c_void,
    _in_bus_number: u32,
    in_number_frames: u32,
    io_data: *mut AudioBufferList,
) -> OsStatus {
    LAST_CALLBACK_MS.store(monotonic_ms(), Ordering::Relaxed);
    if io_data.is_null() || in_ref_con.is_null() {
        return 0;
    }
    let list = unsafe { &mut *io_data };
    if list.number_buffers == 0 {
        return 0;
    }
    let buf = &mut list.buffers[0];
    if buf.data.is_null() || buf.data_byte_size == 0 {
        return 0;
    }
    let max_samples = buf.data_byte_size as usize / std::mem::size_of::<f32>();
    let sample_count = (in_number_frames as usize * CHANNELS as usize).min(max_samples);
    let samples = unsafe { std::slice::from_raw_parts_mut(buf.data.cast::<f32>(), sample_count) };

    let state = unsafe { &*(in_ref_con as *const Mutex<MixerState>) };
    let mut locked = None;
    for _ in 0..64 {
        if let Ok(guard) = state.try_lock() {
            locked = Some(guard);
            break;
        }
        std::hint::spin_loop();
    }
    let Some(mut mixer) = locked else {
        samples.fill(0.0);
        if !io_action_flags.is_null() {
            unsafe { *io_action_flags |= K_AUDIO_UNIT_RENDER_ACTION_OUTPUT_IS_SILENCE };
        }
        return 0;
    };
    if !mixer.running {
        samples.fill(0.0);
        if !io_action_flags.is_null() {
            unsafe { *io_action_flags |= K_AUDIO_UNIT_RENDER_ACTION_OUTPUT_IS_SILENCE };
        }
        return 0;
    }
    let active = mixer.mix_into(samples);
    if active {
        mixer.silent_frames = 0;
        if !io_action_flags.is_null() {
            unsafe { *io_action_flags &= !K_AUDIO_UNIT_RENDER_ACTION_OUTPUT_IS_SILENCE };
        }
    } else {
        mixer.silent_frames = mixer
            .silent_frames
            .saturating_add(u64::from(in_number_frames));
        if !io_action_flags.is_null() {
            unsafe { *io_action_flags |= K_AUDIO_UNIT_RENDER_ACTION_OUTPUT_IS_SILENCE };
        }
    }
    0
}

struct OutputUnit {
    unit: AudioComponentInstance,
    mixer_ptr: *mut Mutex<MixerState>,
}

impl OutputUnit {
    fn new() -> Result<Self, String> {
        let desc = AudioComponentDescription {
            component_type: K_AUDIO_UNIT_TYPE_OUTPUT,
            component_sub_type: K_AUDIO_UNIT_SUBTYPE_DEFAULT_OUTPUT,
            component_manufacturer: K_AUDIO_UNIT_MANUFACTURER_APPLE,
            component_flags: 0,
            component_flags_mask: 0,
        };
        let comp = unsafe { AudioComponentFindNext(ptr::null_mut(), &desc) };
        if comp.is_null() {
            return Err("DefaultOutput AudioComponent not found".to_owned());
        }
        let mut unit: AudioComponentInstance = ptr::null_mut();
        let status = unsafe { AudioComponentInstanceNew(comp, &mut unit) };
        if status != 0 || unit.is_null() {
            return Err(format!("AudioComponentInstanceNew failed ({status})"));
        }

        let fmt = pcm_format();
        let status = unsafe {
            AudioUnitSetProperty(
                unit,
                K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT,
                K_AUDIO_UNIT_SCOPE_INPUT,
                0,
                (&fmt as *const AudioStreamBasicDescription).cast::<c_void>(),
                std::mem::size_of::<AudioStreamBasicDescription>() as u32,
            )
        };
        if status != 0 {
            unsafe { AudioComponentInstanceDispose(unit) };
            return Err(format!(
                "AudioUnitSetProperty(StreamFormat) failed ({status})"
            ));
        }

        let mixer_ptr = Box::into_raw(Box::new(Mutex::new(MixerState::empty())));
        let cb = AURenderCallbackStruct {
            input_proc: render_callback,
            input_proc_ref_con: mixer_ptr.cast::<c_void>(),
        };
        let status = unsafe {
            AudioUnitSetProperty(
                unit,
                K_AUDIO_UNIT_PROPERTY_SET_RENDER_CALLBACK,
                K_AUDIO_UNIT_SCOPE_INPUT,
                0,
                (&cb as *const AURenderCallbackStruct).cast::<c_void>(),
                std::mem::size_of::<AURenderCallbackStruct>() as u32,
            )
        };
        if status != 0 {
            unsafe {
                AudioComponentInstanceDispose(unit);
                drop(Box::from_raw(mixer_ptr));
            }
            return Err(format!(
                "AudioUnitSetProperty(SetRenderCallback) failed ({status})"
            ));
        }

        let status = unsafe { AudioUnitInitialize(unit) };
        if status != 0 {
            unsafe {
                AudioComponentInstanceDispose(unit);
                drop(Box::from_raw(mixer_ptr));
            }
            return Err(format!("AudioUnitInitialize failed ({status})"));
        }

        Ok(Self { unit, mixer_ptr })
    }

    fn mixer(&self) -> &Mutex<MixerState> {
        unsafe { &*self.mixer_ptr }
    }

    fn trigger(&mut self, pcm: Arc<Vec<f32>>) -> Result<(), String> {
        let (_retired, _stolen, was_running) = {
            let mut mixer = self
                .mixer()
                .lock()
                .map_err(|_| "ui audio mixer mutex poisoned".to_owned())?;
            let retired = mixer.take_retired();
            let was_running = mixer.running;
            let stolen = mixer.push_voice(pcm);
            mixer.running = true;
            (retired, stolen, was_running)
        };

        if !was_running {
            LAST_CALLBACK_MS.store(monotonic_ms(), Ordering::Relaxed);
            let status = unsafe { AudioOutputUnitStart(self.unit) };
            if status != 0 {
                if let Ok(mut mixer) = self.mixer().lock() {
                    mixer.running = false;
                }
                return Err(format!("AudioOutputUnitStart failed ({status})"));
            }
        } else {
            let last_cb = LAST_CALLBACK_MS.load(Ordering::Relaxed);
            if last_cb != 0 && monotonic_ms().saturating_sub(last_cb) > CALLBACK_STALL_MS {
                return Err("audio unit callback stalled".to_owned());
            }
        }
        Ok(())
    }

    fn prewarm(&mut self) -> Result<(), String> {
        let (_retired, was_running) = {
            let mut mixer = self
                .mixer()
                .lock()
                .map_err(|_| "ui audio mixer mutex poisoned".to_owned())?;
            let retired = mixer.take_retired();
            mixer.silent_frames = 0;
            let was_running = mixer.running;
            mixer.running = true;
            (retired, was_running)
        };

        if !was_running {
            LAST_CALLBACK_MS.store(monotonic_ms(), Ordering::Relaxed);
            let status = unsafe { AudioOutputUnitStart(self.unit) };
            if status != 0 {
                if let Ok(mut mixer) = self.mixer().lock() {
                    mixer.running = false;
                }
                return Err(format!("AudioOutputUnitStart failed ({status})"));
            }
        }
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.mixer().lock().is_ok_and(|mixer| mixer.running)
    }

    fn stop_if_idle(&mut self) -> bool {
        let (_retired, should_stop, stalled) = self.mixer().lock().map_or(
            (std::array::from_fn(|_| None), false, false),
            |mut mixer| {
                let retired = mixer.take_retired();
                if !mixer.running {
                    return (retired, false, false);
                }
                let idle_done = mixer.silent_frames >= IDLE_SILENT_FRAMES
                    && mixer.voices.iter().all(Option::is_none);
                if idle_done {
                    mixer.running = false;
                    (retired, true, false)
                } else {
                    let last_cb = LAST_CALLBACK_MS.load(Ordering::Relaxed);
                    let stalled =
                        last_cb != 0 && monotonic_ms().saturating_sub(last_cb) > CALLBACK_STALL_MS;
                    if stalled {
                        mixer.running = false;
                    }
                    (retired, false, stalled)
                }
            },
        );
        if should_stop {
            unsafe {
                AudioOutputUnitStop(self.unit);
            }
        }
        stalled
    }
}

impl Drop for OutputUnit {
    fn drop(&mut self) {
        if let Ok(mut mixer) = self.mixer().lock() {
            mixer.running = false;
        }
        unsafe {
            AudioOutputUnitStop(self.unit);
            AudioUnitUninitialize(self.unit);
            AudioComponentInstanceDispose(self.unit);
            drop(Box::from_raw(self.mixer_ptr));
        }
    }
}

struct CachedCustomEntry {
    path: PathBuf,
    modified: Option<SystemTime>,
    checked_at: Instant,
    pcm: Option<Arc<Vec<f32>>>,
}

enum WorkerCommand {
    Warmup {
        custom_paths: Vec<PathBuf>,
    },
    PrewarmOutput,
    Play {
        builtin: BuiltinSound,
        custom_path: Option<PathBuf>,
        triggered_at: Instant,
        drop_if_stale: bool,
    },
    ResetOutput,
}

struct SoundWorker {
    output: Option<OutputUnit>,
    builtin_pcm: [Option<Arc<Vec<f32>>>; 10],
    custom_cache: Vec<CachedCustomEntry>,
}

impl SoundWorker {
    fn new() -> Self {
        Self {
            output: None,
            builtin_pcm: std::array::from_fn(|_| None),
            custom_cache: Vec::with_capacity(CUSTOM_CACHE_SLOTS),
        }
    }

    fn builtin(&mut self, sound: BuiltinSound) -> Result<Arc<Vec<f32>>, String> {
        let slot = &mut self.builtin_pcm[sound.index()];
        if let Some(pcm) = slot.as_ref() {
            return Ok(Arc::clone(pcm));
        }
        let pcm = Arc::new(trim_silence(decode_mp3_bytes(sound.bytes())?));
        *slot = Some(Arc::clone(&pcm));
        Ok(pcm)
    }

    fn resolve_custom(&mut self, path: &Path) -> Option<Arc<Vec<f32>>> {
        let now = Instant::now();
        if let Some(pos) = self
            .custom_cache
            .iter()
            .position(|entry| entry.path == path)
        {
            if now.duration_since(self.custom_cache[pos].checked_at) < CUSTOM_STAT_TTL {
                return self.custom_cache[pos].pcm.as_ref().map(Arc::clone);
            }
            let modified = std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok();
            if self.custom_cache[pos].modified == modified {
                self.custom_cache[pos].checked_at = now;
                return self.custom_cache[pos].pcm.as_ref().map(Arc::clone);
            }
            self.custom_cache.remove(pos);
        }

        let modified = std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok();
        let decoded = std::fs::read(path)
            .and_then(|bytes| decode_mp3_bytes(&bytes).map_err(std::io::Error::other));
        let pcm = match decoded {
            Ok(samples) => Some(Arc::new(trim_silence(samples))),
            Err(err) => {
                warn!(path = %path.display(), err = %err, "custom sound decode failed, falling back to built-in sound");
                None
            }
        };
        if self.custom_cache.len() >= CUSTOM_CACHE_SLOTS {
            self.custom_cache.remove(0);
        }
        self.custom_cache.push(CachedCustomEntry {
            path: path.to_path_buf(),
            modified,
            checked_at: now,
            pcm: pcm.as_ref().map(Arc::clone),
        });
        pcm
    }

    fn resolve_pcm(
        &mut self,
        sound: BuiltinSound,
        custom_path: Option<&Path>,
    ) -> Result<Arc<Vec<f32>>, String> {
        if let Some(path) = custom_path {
            if let Some(pcm) = self.resolve_custom(path) {
                return Ok(pcm);
            }
        }
        self.builtin(sound)
    }

    fn handle_warmup(&mut self, custom_paths: Vec<PathBuf>) {
        self.custom_cache.clear();
        for sound in BuiltinSound::ALL {
            let _ = self.builtin(sound);
        }
        for path in custom_paths {
            let _ = self.resolve_custom(&path);
        }
        if OUTPUT_DEVICE_CHANGED.swap(false, Ordering::AcqRel) {
            self.output = None;
        }
        if self.output.is_none() {
            match OutputUnit::new() {
                Ok(unit) => self.output = Some(unit),
                Err(err) => warn!(err = %err, "audio unit warmup failed"),
            }
        }
        self.handle_prewarm();
    }

    fn handle_prewarm(&mut self) {
        if !self.is_running() && OUTPUT_DEVICE_CHANGED.swap(false, Ordering::AcqRel) {
            self.output = None;
        }
        if self.output.is_none() {
            match OutputUnit::new() {
                Ok(unit) => self.output = Some(unit),
                Err(err) => {
                    warn!(err = %err, "audio unit prewarm init failed");
                    return;
                }
            }
        }
        if let Some(output) = self.output.as_mut() {
            if output.prewarm().is_err() {
                self.output = None;
                if let Ok(mut unit) = OutputUnit::new() {
                    if unit.prewarm().is_ok() {
                        self.output = Some(unit);
                    }
                }
            }
        }
    }

    fn handle_play(
        &mut self,
        sound: BuiltinSound,
        custom_path: Option<PathBuf>,
        triggered_at: Instant,
        drop_if_stale: bool,
    ) {
        if drop_if_stale && triggered_at.elapsed() > STALE_UI_CLICK {
            return;
        }
        if !self.is_running() && OUTPUT_DEVICE_CHANGED.swap(false, Ordering::AcqRel) {
            self.output = None;
        }
        let pcm = match self.resolve_pcm(sound, custom_path.as_deref()) {
            Ok(pcm) => pcm,
            Err(err) => {
                warn!(err = %err, "sound decode failed");
                return;
            }
        };
        if self.output.is_none() {
            match OutputUnit::new() {
                Ok(unit) => self.output = Some(unit),
                Err(err) => {
                    warn!(err = %err, "audio unit init failed");
                    return;
                }
            }
        }
        if let Some(output) = self.output.as_mut() {
            if let Err(first_err) = output.trigger(Arc::clone(&pcm)) {
                self.output = None;
                match OutputUnit::new().and_then(|mut unit| {
                    unit.trigger(pcm)?;
                    Ok(unit)
                }) {
                    Ok(unit) => self.output = Some(unit),
                    Err(err) => {
                        warn!(first_err = %first_err, err = %err, "audio playback failed");
                    }
                }
            }
        }
    }

    fn handle_reset(&mut self) {
        self.output = None;
        self.custom_cache.clear();
    }

    fn is_running(&self) -> bool {
        self.output.as_ref().is_some_and(OutputUnit::is_running)
    }

    fn poll_idle(&mut self) {
        if let Some(output) = self.output.as_mut() {
            if output.stop_if_idle() {
                self.output = None;
            }
        }
        if !self.is_running() && OUTPUT_DEVICE_CHANGED.swap(false, Ordering::AcqRel) {
            self.output = None;
        }
    }
}

fn worker_sender() -> &'static SyncSender<WorkerCommand> {
    static SENDER: OnceLock<SyncSender<WorkerCommand>> = OnceLock::new();
    SENDER.get_or_init(|| {
        register_default_output_listener();
        let (tx, rx) = mpsc::sync_channel::<WorkerCommand>(16);
        if let Err(err) = std::thread::Builder::new()
            .name("nerdr-sound".into())
            .spawn(move || {
                let mut worker = SoundWorker::new();
                loop {
                    let first = if worker.is_running() {
                        match rx.recv_timeout(WORKER_IDLE_POLL) {
                            Ok(cmd) => cmd,
                            Err(RecvTimeoutError::Timeout) => {
                                worker.poll_idle();
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match rx.recv() {
                            Ok(cmd) => cmd,
                            Err(_) => break,
                        }
                    };

                    let mut batch = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        batch.push(next);
                    }

                    let mut latest_ui: Option<(BuiltinSound, Option<PathBuf>, Instant)> = None;
                    let mut prewarm_requested = false;
                    let mut played = false;
                    for cmd in batch {
                        match cmd {
                            WorkerCommand::Warmup { custom_paths } => {
                                worker.handle_warmup(custom_paths);
                                prewarm_requested = false;
                            }
                            WorkerCommand::PrewarmOutput => {
                                prewarm_requested = true;
                            }
                            WorkerCommand::ResetOutput => {
                                worker.handle_reset();
                                prewarm_requested = false;
                            }
                            WorkerCommand::Play {
                                builtin,
                                custom_path,
                                triggered_at,
                                drop_if_stale: true,
                            } => {
                                latest_ui = Some((builtin, custom_path, triggered_at));
                            }
                            WorkerCommand::Play {
                                builtin,
                                custom_path,
                                triggered_at,
                                drop_if_stale: false,
                            } => {
                                worker.handle_play(builtin, custom_path, triggered_at, false);
                                played = true;
                            }
                        }
                    }
                    if let Some((builtin, custom_path, triggered_at)) = latest_ui {
                        worker.handle_play(builtin, custom_path, triggered_at, true);
                        played = true;
                    }
                    if prewarm_requested && !played {
                        worker.handle_prewarm();
                    }
                }
            })
        {
            warn!(err = %err, "failed to spawn macOS audio worker thread");
        }
        tx
    })
}

pub(super) fn warmup(config: &crate::config::SoundConfig) {
    let mut custom_paths = Vec::new();
    for path in [
        config.ui_path(),
        config.path_for(Sound::Done),
        config.path_for(Sound::Request),
    ]
    .into_iter()
    .flatten()
    {
        if !custom_paths.contains(&path) {
            custom_paths.push(path);
        }
    }
    let _ = worker_sender().try_send(WorkerCommand::Warmup { custom_paths });
}

pub(super) fn prewarm() {
    let _ = worker_sender().try_send(WorkerCommand::PrewarmOutput);
}

pub(super) fn play_ui_sound(sound: UiSound, custom_path: Option<PathBuf>) {
    let _ = worker_sender().try_send(WorkerCommand::Play {
        builtin: BuiltinSound::from_ui(sound),
        custom_path,
        triggered_at: Instant::now(),
        drop_if_stale: true,
    });
}

pub(super) fn play_soundboard(sound: SoundboardSound) {
    let _ = worker_sender().try_send(WorkerCommand::Play {
        builtin: BuiltinSound::from_soundboard(sound),
        custom_path: None,
        triggered_at: Instant::now(),
        drop_if_stale: false,
    });
}

pub(super) fn play_notification(sound: Sound, custom_path: Option<PathBuf>) {
    let _ = worker_sender().try_send(WorkerCommand::Play {
        builtin: BuiltinSound::from_notification(sound),
        custom_path,
        triggered_at: Instant::now(),
        drop_if_stale: false,
    });
}

pub(super) fn on_host_resume() {
    let _ = worker_sender().try_send(WorkerCommand::ResetOutput);
}

pub(super) fn on_config_reloaded(config: &crate::config::SoundConfig) {
    if config.ui_enabled || config.enabled {
        warmup(config);
    } else {
        let _ = worker_sender().try_send(WorkerCommand::ResetOutput);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_sounds_alias_soundboard_mp3_assets() {
        for sound in UiSound::ALL {
            let soundboard = match sound {
                UiSound::Navigation => SoundboardSound::CrystalResonance,
                UiSound::Button => SoundboardSound::CrystalChord,
                UiSound::Toggle => SoundboardSound::DivineTink,
                UiSound::Workspace => SoundboardSound::CurrencyBell,
                UiSound::Focus => SoundboardSound::CrystalTap,
                UiSound::Create => SoundboardSound::CrispChime,
            };
            assert!(std::ptr::eq(sound.bytes(), soundboard.bytes()));
            assert_eq!(
                BuiltinSound::from_ui(sound),
                BuiltinSound::from_soundboard(soundboard)
            );
        }
    }

    #[test]
    fn decodes_embedded_soundboard_mp3s() {
        for sound in SoundboardSound::ALL {
            let pcm = trim_silence(
                decode_mp3_bytes(sound.bytes()).expect("embedded soundboard mp3 decodes"),
            );
            assert!(pcm.len() > 48_000);
            assert!(pcm.iter().any(|sample| sample.abs() > 0.05));
            let first_onset_frames = pcm
                .iter()
                .position(|sample| sample.abs() >= 0.08)
                .map(|i| i / CHANNELS as usize)
                .expect("soundboard mp3 has audible onset");
            assert!(
                first_onset_frames <= 480,
                "expected onset within 10ms, got {first_onset_frames} frames for {sound:?}"
            );
        }
    }

    #[test]
    fn mixer_blends_polyphonic_voices_without_clipping() {
        let mut mixer = MixerState::new([ptr::null_mut(); NUM_BUFFERS]);
        let voice = Arc::new(vec![0.6_f32; 8]);
        for _ in 0..MAX_VOICES {
            mixer.push_voice(Arc::clone(&voice));
        }
        let mut out = [0.0_f32; 8];
        assert!(mixer.mix_into(&mut out));
        assert!(out.iter().all(|&sample| sample > 0.85 && sample <= 1.0));
        assert!(!mixer.mix_into(&mut out));
    }
}
