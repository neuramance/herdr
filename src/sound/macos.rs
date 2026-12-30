use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use tracing::warn;

use super::SOUND_UI_CLICK;

const SAMPLE_RATE: f64 = 48_000.0;
const CHANNELS: u32 = 2;
const FRAMES_PER_BUFFER: usize = 256;
const SAMPLES_PER_BUFFER: usize = FRAMES_PER_BUFFER * CHANNELS as usize;
const BUFFER_BYTES: u32 = (SAMPLES_PER_BUFFER * std::mem::size_of::<f32>()) as u32;
const NUM_BUFFERS: usize = 3;
const MAX_VOICES: usize = 4;
const MAX_DECODE_FRAMES: usize = 48_000 * 10;
const IDLE_SILENT_BUFFERS: u32 = 60;
const WORKER_IDLE_POLL: Duration = Duration::from_millis(50);

const K_AUDIO_FILE_MP3_TYPE: u32 = u32::from_be_bytes(*b"MPG3");
const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
const K_EXT_AUDIO_FILE_PROPERTY_CLIENT_DATA_FORMAT: u32 = u32::from_be_bytes(*b"cfmt");

type OsStatus = i32;
type AudioFileId = *mut c_void;
type ExtAudioFileRef = *mut c_void;
type AudioQueueRef = *mut c_void;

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
struct AudioQueueBuffer {
    audio_data_bytes_capacity: u32,
    audio_data: *mut c_void,
    audio_data_byte_size: u32,
    user_data: *mut c_void,
    packet_description_capacity: u32,
    packet_descriptions: *mut c_void,
    packet_description_count: u32,
}

type AudioQueueBufferRef = *mut AudioQueueBuffer;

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

    fn AudioQueueNewOutput(
        in_format: *const AudioStreamBasicDescription,
        in_callback_proc: extern "C" fn(*mut c_void, AudioQueueRef, AudioQueueBufferRef),
        in_user_data: *mut c_void,
        in_callback_run_loop: *const c_void,
        in_callback_run_loop_mode: *const c_void,
        in_flags: u32,
        out_aq: *mut AudioQueueRef,
    ) -> OsStatus;
    fn AudioQueueAllocateBuffer(
        in_aq: AudioQueueRef,
        in_buffer_byte_size: u32,
        out_buffer: *mut AudioQueueBufferRef,
    ) -> OsStatus;
    fn AudioQueueEnqueueBuffer(
        in_aq: AudioQueueRef,
        in_buffer: AudioQueueBufferRef,
        in_num_packet_descs: u32,
        in_packet_descs: *const c_void,
    ) -> OsStatus;
    fn AudioQueueStart(in_aq: AudioQueueRef, in_start_time: *const c_void) -> OsStatus;
    fn AudioQueueStop(in_aq: AudioQueueRef, in_immediate: u8) -> OsStatus;
    fn AudioQueueDispose(in_aq: AudioQueueRef, in_immediate: u8) -> OsStatus;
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

    let mut pcm = Vec::new();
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

#[derive(Clone, Copy)]
struct SendBufferPtr(AudioQueueBufferRef);

unsafe impl Send for SendBufferPtr {}

struct Voice {
    pcm: Arc<Vec<f32>>,
    cursor: usize,
}

struct MixerState {
    voices: [Option<Voice>; MAX_VOICES],
    parked: [SendBufferPtr; NUM_BUFFERS],
    parked_len: usize,
    silent_buffers: u32,
    running: bool,
}

impl MixerState {
    fn new(buffers: [AudioQueueBufferRef; NUM_BUFFERS]) -> Self {
        Self {
            voices: std::array::from_fn(|_| None),
            parked: [
                SendBufferPtr(buffers[0]),
                SendBufferPtr(buffers[1]),
                SendBufferPtr(buffers[2]),
            ],
            parked_len: NUM_BUFFERS,
            silent_buffers: 0,
            running: false,
        }
    }

    fn push_voice(&mut self, pcm: Arc<Vec<f32>>) {
        self.silent_buffers = 0;
        if let Some(slot) = self.voices.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(Voice { pcm, cursor: 0 });
            return;
        }
        let steal_index = self
            .voices
            .iter()
            .enumerate()
            .max_by_key(|(_, voice)| voice.as_ref().map_or(usize::MAX, |v| v.cursor))
            .map_or(0, |(index, _)| index);
        self.voices[steal_index] = Some(Voice { pcm, cursor: 0 });
    }

    fn park(&mut self, buffer: AudioQueueBufferRef) {
        if self.parked_len < NUM_BUFFERS {
            let index = self.parked_len;
            self.parked[index] = SendBufferPtr(buffer);
            self.parked_len = index + 1;
        }
    }

    fn mix_into(&mut self, out: &mut [f32]) -> bool {
        out.fill(0.0);
        let mut active = false;
        for slot in &mut self.voices {
            let Some(voice) = slot.as_mut() else {
                continue;
            };
            let remaining = voice.pcm.len().saturating_sub(voice.cursor);
            if remaining == 0 {
                *slot = None;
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
                *slot = None;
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

fn fill_audio_queue_buffer(mixer: &mut MixerState, buffer: AudioQueueBufferRef) -> bool {
    let samples = unsafe {
        let buf = &mut *buffer;
        buf.audio_data_byte_size = BUFFER_BYTES;
        std::slice::from_raw_parts_mut(buf.audio_data.cast::<f32>(), SAMPLES_PER_BUFFER)
    };
    mixer.mix_into(samples)
}

extern "C" fn audio_queue_callback(
    user_data: *mut c_void,
    queue: AudioQueueRef,
    buffer: AudioQueueBufferRef,
) {
    let state = unsafe { &*(user_data as *const Mutex<MixerState>) };
    let Ok(mut mixer) = state.lock() else {
        return;
    };
    if !mixer.running {
        return;
    }
    let active = fill_audio_queue_buffer(&mut mixer, buffer);
    if active {
        mixer.silent_buffers = 0;
    } else {
        mixer.silent_buffers = mixer.silent_buffers.saturating_add(1);
    }
    if mixer.silent_buffers <= IDLE_SILENT_BUFFERS {
        let status = unsafe { AudioQueueEnqueueBuffer(queue, buffer, 0, ptr::null()) };
        if status != 0 {
            mixer.park(buffer);
        }
    } else {
        mixer.park(buffer);
    }
}

struct OutputQueue {
    queue: AudioQueueRef,
    mixer_ptr: *mut Mutex<MixerState>,
}

impl OutputQueue {
    fn new() -> Result<Self, String> {
        let fmt = pcm_format();
        let placeholder = [ptr::null_mut(); NUM_BUFFERS];
        let mixer_ptr = Box::into_raw(Box::new(Mutex::new(MixerState::new(placeholder))));
        let mut queue: AudioQueueRef = ptr::null_mut();
        let status = unsafe {
            AudioQueueNewOutput(
                &fmt,
                audio_queue_callback,
                mixer_ptr.cast::<c_void>(),
                ptr::null(),
                ptr::null(),
                0,
                &mut queue,
            )
        };
        if status != 0 || queue.is_null() {
            unsafe { drop(Box::from_raw(mixer_ptr)) };
            return Err(format!("AudioQueueNewOutput failed ({status})"));
        }

        let mut buffers = [ptr::null_mut(); NUM_BUFFERS];
        for slot in &mut buffers {
            let alloc_status = unsafe { AudioQueueAllocateBuffer(queue, BUFFER_BYTES, slot) };
            if alloc_status != 0 || slot.is_null() {
                unsafe {
                    AudioQueueDispose(queue, 1);
                    drop(Box::from_raw(mixer_ptr));
                }
                return Err(format!("AudioQueueAllocateBuffer failed ({alloc_status})"));
            }
        }
        if let Ok(mut mixer) = unsafe { &*mixer_ptr }.lock() {
            for (index, &buf) in buffers.iter().enumerate() {
                mixer.parked[index] = SendBufferPtr(buf);
            }
            mixer.parked_len = NUM_BUFFERS;
        }
        Ok(Self { queue, mixer_ptr })
    }

    fn mixer(&self) -> &Mutex<MixerState> {
        unsafe { &*self.mixer_ptr }
    }

    fn trigger(&mut self, pcm: Arc<Vec<f32>>) -> Result<(), String> {
        let needs_start = {
            let mut mixer = self
                .mixer()
                .lock()
                .map_err(|_| "ui audio mixer mutex poisoned".to_owned())?;
            mixer.push_voice(pcm);
            let parked_len = mixer.parked_len;
            let mut to_enqueue = [ptr::null_mut(); NUM_BUFFERS];
            for (index, slot) in to_enqueue.iter_mut().take(parked_len).enumerate() {
                *slot = mixer.parked[index].0;
            }
            mixer.parked_len = 0;
            let needs_start = !mixer.running;
            mixer.running = true;
            for &buf in to_enqueue.iter().take(parked_len) {
                fill_audio_queue_buffer(&mut mixer, buf);
                let status = unsafe { AudioQueueEnqueueBuffer(self.queue, buf, 0, ptr::null()) };
                if status != 0 {
                    mixer.running = false;
                    return Err(format!("AudioQueueEnqueueBuffer failed ({status})"));
                }
            }
            needs_start
        };
        if needs_start {
            let status = unsafe { AudioQueueStart(self.queue, ptr::null()) };
            if status != 0 {
                return Err(format!("AudioQueueStart failed ({status})"));
            }
        }
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.mixer().lock().is_ok_and(|mixer| mixer.running)
    }

    fn stop_if_idle(&mut self) {
        let should_stop = self.mixer().lock().is_ok_and(|mut mixer| {
            if mixer.running && mixer.parked_len == NUM_BUFFERS {
                mixer.running = false;
                true
            } else {
                false
            }
        });
        if should_stop {
            unsafe {
                AudioQueueStop(self.queue, 1);
            }
        }
    }
}

impl Drop for OutputQueue {
    fn drop(&mut self) {
        if let Ok(mut mixer) = self.mixer().lock() {
            mixer.running = false;
        }
        unsafe {
            AudioQueueDispose(self.queue, 1);
            drop(Box::from_raw(self.mixer_ptr));
        }
    }
}

struct CachedCustomPcm {
    path: PathBuf,
    modified: Option<SystemTime>,
    pcm: Arc<Vec<f32>>,
}

struct UiSoundWorker {
    output: Option<OutputQueue>,
    builtin_pcm: Option<Arc<Vec<f32>>>,
    custom_pcm: Option<CachedCustomPcm>,
}

impl UiSoundWorker {
    fn new() -> Self {
        Self {
            output: None,
            builtin_pcm: None,
            custom_pcm: None,
        }
    }

    fn builtin(&mut self) -> Result<Arc<Vec<f32>>, String> {
        if let Some(pcm) = self.builtin_pcm.as_ref() {
            return Ok(Arc::clone(pcm));
        }
        let pcm = Arc::new(decode_mp3_bytes(SOUND_UI_CLICK)?);
        self.builtin_pcm = Some(Arc::clone(&pcm));
        Ok(pcm)
    }

    fn resolve_pcm(&mut self, custom_path: Option<&Path>) -> Result<Arc<Vec<f32>>, String> {
        if let Some(path) = custom_path {
            let modified = std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok();
            if let Some(cached) = self.custom_pcm.as_ref() {
                if cached.path == path && cached.modified == modified {
                    return Ok(Arc::clone(&cached.pcm));
                }
            }
            match std::fs::read(path)
                .and_then(|bytes| decode_mp3_bytes(&bytes).map_err(std::io::Error::other))
            {
                Ok(decoded) => {
                    let pcm = Arc::new(decoded);
                    self.custom_pcm = Some(CachedCustomPcm {
                        path: path.to_path_buf(),
                        modified,
                        pcm: Arc::clone(&pcm),
                    });
                    return Ok(pcm);
                }
                Err(err) => {
                    warn!(path = %path.display(), err = %err, "custom ui sound decode failed, falling back to built-in sound");
                }
            }
        }
        self.builtin()
    }

    fn handle_trigger(&mut self, custom_path: Option<PathBuf>) {
        let pcm = match self.resolve_pcm(custom_path.as_deref()) {
            Ok(pcm) => pcm,
            Err(err) => {
                warn!(err = %err, "ui sound decode failed");
                return;
            }
        };
        if self.output.is_none() {
            match OutputQueue::new() {
                Ok(queue) => self.output = Some(queue),
                Err(err) => {
                    warn!(err = %err, "ui audio queue init failed");
                    return;
                }
            }
        }
        if let Some(output) = self.output.as_mut() {
            if let Err(first_err) = output.trigger(Arc::clone(&pcm)) {
                self.output = None;
                match OutputQueue::new().and_then(|mut queue| {
                    queue.trigger(pcm)?;
                    Ok(queue)
                }) {
                    Ok(queue) => self.output = Some(queue),
                    Err(err) => {
                        warn!(first_err = %first_err, err = %err, "ui audio playback failed");
                    }
                }
            }
        }
    }

    fn is_running(&self) -> bool {
        self.output.as_ref().is_some_and(OutputQueue::is_running)
    }

    fn stop_if_idle(&mut self) {
        if let Some(output) = self.output.as_mut() {
            output.stop_if_idle();
        }
    }
}

fn worker_sender() -> &'static SyncSender<Option<PathBuf>> {
    static SENDER: OnceLock<SyncSender<Option<PathBuf>>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Option<PathBuf>>(4);
        let _ = std::thread::Builder::new()
            .name("nerdr-ui-sound".into())
            .spawn(move || {
                let mut worker = UiSoundWorker::new();
                loop {
                    let message = if worker.is_running() {
                        match rx.recv_timeout(WORKER_IDLE_POLL) {
                            Ok(path) => Some(path),
                            Err(RecvTimeoutError::Timeout) => {
                                worker.stop_if_idle();
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match rx.recv() {
                            Ok(path) => Some(path),
                            Err(_) => break,
                        }
                    };
                    if let Some(custom_path) = message {
                        worker.handle_trigger(custom_path);
                    }
                }
            });
        tx
    })
}

pub(super) fn play_ui_click(custom_path: Option<PathBuf>) {
    let _ = worker_sender().try_send(custom_path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_embedded_ui_click_mp3() {
        let pcm = decode_mp3_bytes(SOUND_UI_CLICK).expect("embedded crystal resonance mp3 decodes");
        assert!(pcm.len() > 48_000);
        assert!(pcm.iter().any(|sample| sample.abs() > 0.05));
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
