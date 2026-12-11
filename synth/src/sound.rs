use std::{
    collections::VecDeque,
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc, LazyLock, Mutex,
    },
};

#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::fx::{Biquad, Crossfade, Crush, Drive, DriveShape, Echo, Filter, FilterKind, Reverb};
use crate::vocaloid::{Cluster, Consonant, Formant, FormantBank};

#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
#[derive(Debug)]
struct Opt {
    #[cfg(all(
        any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd"),
        feature = "jack"
    ))]
    jack: bool,

    device: String,
}

#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
impl Opt {
    fn from_args() -> Self {
        #[cfg(all(
            any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd"),
            feature = "jack"
        ))]
        let matches = app.get_matches();
        let device = ("default").to_string();

        #[cfg(all(
            any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd"),
            feature = "jack"
        ))]
        return Opt {
            jack: matches.is_present("jack"),
            device,
        };

        #[cfg(any(
            not(any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd")),
            not(feature = "jack")
        ))]
        Opt { device }
    }
}

#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
pub fn init() -> (anyhow::Result<cpal::Stream>, Sender<SoundCommand>) {
    let (singer, audience) = channel::<SoundCommand>();
    (init_sound(audience), singer)
}

#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
pub fn init_sound(audience: Receiver<SoundCommand>) -> anyhow::Result<cpal::Stream> {
    let opt = Opt::from_args();

    // Conditionally compile with jack if the feature is specified.
    #[cfg(all(
        any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd"),
        feature = "jack"
    ))]
    let host = if opt.jack {
        cpal::host_from_id(cpal::available_hosts()
            .into_iter()
            .find(|id| *id == cpal::HostId::Jack)
            .expect(
                "make sure --features jack is specified. only works on OSes where jack is available",
            )).expect("jack host unavailable")
    } else {
        cpal::default_host()
    };

    #[cfg(any(
        not(any(target_os = "linux", target_os = "dragonfly", target_os = "freebsd")),
        not(feature = "jack")
    ))]
    let host = cpal::default_host();

    // Return an error rather than panicking when no device/config is available
    // (e.g. a browser with no/blocked audio): the caller (root.rs) logs it and
    // continues in silence instead of aborting the whole app.
    let device = if opt.device == "default" {
        host.default_output_device()
    } else {
        host.output_devices()?
            .find(|x| x.name().map(|y| y == opt.device).unwrap_or(false))
    }
    .ok_or_else(|| anyhow::anyhow!("no audio output device found"))?;
    println!("Output device: {}", device.name()?);

    let config = device.default_output_config()?;
    println!("Default output config: {:?}", config);

    let sample_format = config.sample_format();
    // Only the wasm block below mutates this; native uses the device default.
    #[allow(unused_mut)]
    let mut stream_config: cpal::StreamConfig = config.into();
    // Web audio runs its callback on the main thread (cpal's ScriptProcessor
    // backend), competing with rendering — a small buffer starves and crackles.
    // Ask for a larger buffer to ride through main-thread hitches. Costs latency
    // (~85ms at 48kHz) but kills the static. Native keeps the device default.
    #[cfg(target_arch = "wasm32")]
    {
        // cpal's WebAudio backend can report a default rate (e.g. 44100) that
        // differs from the browser's real AudioContext rate (often 48000 on
        // Mac hardware). Generating at the wrong rate makes the backend resample
        // every sample → "jumpy" audio. Probe the real rate and generate at it.
        if let Ok(ctx) = web_sys::AudioContext::new() {
            let real = ctx.sample_rate() as u32;
            let _ = ctx.close();
            log::info!(
                "audio: browser AudioContext rate {} Hz (cpal default {} Hz)",
                real,
                stream_config.sample_rate.0
            );
            if real > 0 {
                stream_config.sample_rate = cpal::SampleRate(real);
            }
        }
        stream_config.buffer_size = cpal::BufferSize::Fixed(4096);
    }
    log::info!(
        "audio: {} Hz, {} ch, buffer {:?}",
        stream_config.sample_rate.0,
        stream_config.channels,
        stream_config.buffer_size
    );

    match sample_format {
        cpal::SampleFormat::F32 => run::<f32>(&device, &stream_config, audience),
        cpal::SampleFormat::I16 => run::<i16>(&device, &stream_config, audience),
        cpal::SampleFormat::U16 => run::<u16>(&device, &stream_config, audience),
        // cpal 0.16 added many more sample formats; render f32 into whatever the
        // device wants where we can, else bail with a clear error.
        cpal::SampleFormat::I32 => run::<i32>(&device, &stream_config, audience),
        cpal::SampleFormat::U32 => run::<u32>(&device, &stream_config, audience),
        cpal::SampleFormat::F64 => run::<f64>(&device, &stream_config, audience),
        other => Err(anyhow::anyhow!("unsupported sample format {:?}", other)),
    }
}

/// Live microphone input (`hear`): the input stream's callback writes mono
/// samples here and the mixer reads them a little behind, so a voice can play
/// through a channel's effects as it's spoken. One writer, one reader, no locks:
/// the writer publishes how many samples it has written, and the reader keeps
/// its own position. A ring of 2^15 samples is ~0.7s at 48kHz, far more than the
/// lag the reader keeps.
pub struct LiveIn {
    buf: Box<[std::sync::atomic::AtomicU32]>,
    /// Samples written so far (the next write goes at `written & MASK`).
    written: std::sync::atomic::AtomicUsize,
    /// The input device's sample rate, as f32 bits (0 until a stream opens).
    rate: std::sync::atomic::AtomicU32,
}

const LIVE_LEN: usize = 1 << 15;
const LIVE_MASK: usize = LIVE_LEN - 1;

impl LiveIn {
    pub fn new() -> Self {
        Self {
            buf: (0..LIVE_LEN).map(|_| std::sync::atomic::AtomicU32::new(0)).collect(),
            written: std::sync::atomic::AtomicUsize::new(0),
            rate: std::sync::atomic::AtomicU32::new(0),
        }
    }
    pub fn set_rate(&self, hz: f32) {
        self.rate.store(hz.to_bits(), std::sync::atomic::Ordering::Release);
    }
    fn rate(&self) -> f32 {
        f32::from_bits(self.rate.load(std::sync::atomic::Ordering::Acquire))
    }
    /// Append one sample (the input callback; the only writer).
    pub fn push(&self, s: f32) {
        use std::sync::atomic::Ordering;
        let w = self.written.load(Ordering::Relaxed);
        self.buf[w & LIVE_MASK].store(s.to_bits(), Ordering::Relaxed);
        self.written.store(w.wrapping_add(1), Ordering::Release);
    }
    fn written(&self) -> usize {
        self.written.load(std::sync::atomic::Ordering::Acquire)
    }
    fn at(&self, i: usize) -> f32 {
        f32::from_bits(self.buf[i & LIVE_MASK].load(std::sync::atomic::Ordering::Relaxed))
    }
}

impl Default for LiveIn {
    fn default() -> Self {
        Self::new()
    }
}

/// The native output's live input (what `hear` opens the mic into).
pub static LIVE_IN: LazyLock<Arc<LiveIn>> = LazyLock::new(|| Arc::new(LiveIn::new()));

/// How far behind the newest input sample the mixer reads: enough to ride out
/// the input device delivering in blocks, little enough to talk over. If it
/// falls further behind than `LIVE_MAX_LAG` (a stall, a slow device), it skips
/// ahead to `LIVE_LAG` rather than slowly drifting later.
const LIVE_LAG: f64 = 0.03;
const LIVE_MAX_LAG: f64 = 0.12;
/// A speaking voice into a laptop mic peaks around 0.1-0.3; this brings it near
/// an instrument note's level before the channel's own gain.
const LIVE_GAIN: f32 = 2.0;

/// Open the default input device and stream it into `LIVE_IN` until the
/// returned stream is dropped (which releases the microphone).
#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
pub fn open_live_mic() -> anyhow::Result<cpal::Stream> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| anyhow::anyhow!("no audio input device found"))?;
    let config = device.default_input_config()?;
    let channels = config.channels() as usize;
    LIVE_IN.set_rate(config.sample_rate().0 as f32);
    log::info!("hear: {} Hz, {} ch, live", config.sample_rate().0, channels);
    let stream_config: cpal::StreamConfig = config.clone().into();
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => live_stream::<f32>(&device, &stream_config, channels),
        cpal::SampleFormat::I16 => live_stream::<i16>(&device, &stream_config, channels),
        cpal::SampleFormat::U16 => live_stream::<u16>(&device, &stream_config, channels),
        cpal::SampleFormat::I32 => live_stream::<i32>(&device, &stream_config, channels),
        cpal::SampleFormat::F64 => live_stream::<f64>(&device, &stream_config, channels),
        other => Err(anyhow::anyhow!("unsupported mic sample format {:?}", other)),
    }?;
    stream.play()?;
    Ok(stream)
}

#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
fn live_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
) -> anyhow::Result<cpal::Stream>
where
    T: cpal::SizedSample + Send + 'static,
    f32: cpal::FromSample<T>,
{
    let live = LIVE_IN.clone();
    let ch = channels.max(1);
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            for frame in data.chunks(ch) {
                let mut sum = 0.0f32;
                for s in frame {
                    sum += <f32 as cpal::FromSample<T>>::from_sample_(*s);
                }
                live.push(sum / ch as f32);
            }
        },
        |err| log::warn!("hear: mic stream error: {}", err),
        None,
    )?;
    Ok(stream)
}

/// Name the captured microphone audio is filed under in the loaded-sound bank, so
/// `smpl(id, 'mic')` can rebind the last recording to more slots.
pub const MIC_BANK_NAME: &str = "mic";

/// Longest single microphone capture, in seconds — a snippet sampler, not a tape
/// deck. The record buffer is preallocated to this at capture start.
pub const MAX_MIC_SECS: f32 = 10.0;

/// Open the default audio **input** device and record one mono snippet.
///
/// Captures `secs` of audio, then hands it to the synth as a playable sample: the
/// PCM goes into the loaded-sound bank under `MIC_BANK_NAME` (which carries the
/// input device's own sample rate, so playback pitch is right even when the input
/// and output devices run at different rates) and is bound to instrument slot
/// `id`. After that, `note(440, len, ch, id)` plays the recording at its natural
/// speed — 440 being the base pitch the binding uses.
///
/// The returned stream must be kept alive for the duration; `done` flips to true
/// once the snippet has been sent, so the caller can drop the stream and release
/// the microphone (rather than holding it open and leaving the OS "mic in use"
/// indicator lit).
#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
pub fn record_mic(
    id: usize,
    secs: f32,
    singer: Sender<SoundCommand>,
    done: Arc<std::sync::atomic::AtomicBool>,
) -> anyhow::Result<cpal::Stream> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| anyhow::anyhow!("no audio input device found"))?;
    let config = device.default_input_config()?;
    let sample_rate = config.sample_rate().0 as f32;
    let channels = config.channels() as usize;
    let secs = secs.clamp(0.05, MAX_MIC_SECS);
    let target = (secs * sample_rate) as usize;
    log::info!(
        "mic: {} Hz, {} ch, capturing {:.2}s into slot {}",
        sample_rate,
        channels,
        secs,
        id
    );

    let stream_config: cpal::StreamConfig = config.clone().into();
    let err_fn = |err| log::warn!("mic stream error: {}", err);
    match config.sample_format() {
        cpal::SampleFormat::F32 => capture::<f32>(
            &device,
            &stream_config,
            channels,
            target,
            id,
            sample_rate,
            singer,
            done,
            err_fn,
        ),
        cpal::SampleFormat::I16 => capture::<i16>(
            &device,
            &stream_config,
            channels,
            target,
            id,
            sample_rate,
            singer,
            done,
            err_fn,
        ),
        cpal::SampleFormat::U16 => capture::<u16>(
            &device,
            &stream_config,
            channels,
            target,
            id,
            sample_rate,
            singer,
            done,
            err_fn,
        ),
        cpal::SampleFormat::I32 => capture::<i32>(
            &device,
            &stream_config,
            channels,
            target,
            id,
            sample_rate,
            singer,
            done,
            err_fn,
        ),
        cpal::SampleFormat::F64 => capture::<f64>(
            &device,
            &stream_config,
            channels,
            target,
            id,
            sample_rate,
            singer,
            done,
            err_fn,
        ),
        other => Err(anyhow::anyhow!("unsupported mic sample format {:?}", other)),
    }
}

/// Build the input stream for one capture. The callback owns its record buffer
/// (preallocated here, off the audio thread), downmixes to mono, and when it has
/// `target` samples ships them to the synth and sets `done` — so nothing is
/// allocated or locked in the input callback itself.
#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
#[allow(clippy::too_many_arguments)]
fn capture<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    target: usize,
    id: usize,
    sample_rate: f32,
    singer: Sender<SoundCommand>,
    done: Arc<std::sync::atomic::AtomicBool>,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
) -> anyhow::Result<cpal::Stream>
where
    T: cpal::SizedSample + Send + 'static,
    f32: cpal::FromSample<T>,
{
    use std::sync::atomic::Ordering;
    let mut buf: Vec<f32> = Vec::with_capacity(target);
    let mut sent = false;
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if sent {
                return;
            }
            // Downmix interleaved frames to mono; we only ever sample in mono.
            for frame in data.chunks(channels.max(1)) {
                if buf.len() >= target {
                    break;
                }
                let mut sum = 0.0f32;
                for s in frame {
                    sum += <f32 as cpal::FromSample<T>>::from_sample_(*s);
                }
                buf.push(sum / channels.max(1) as f32);
            }
            if buf.len() >= target {
                // Snippet complete: file it in the name bank (which normalizes it
                // and keeps the input rate for correct playback pitch) and bind it
                // to the requested slot. One move, no copy of the PCM.
                let pcm = std::mem::take(&mut buf);
                let _ = singer.send(SoundCommand::LoadSample(
                    MIC_BANK_NAME.to_string(),
                    pcm,
                    sample_rate,
                ));
                let _ = singer.send(SoundCommand::BindSample(
                    id,
                    MIC_BANK_NAME.to_string(),
                    Some(440.0),
                    Envelope::default(),
                    (0.0, 1.0),
                ));
                sent = true;
                done.store(true, Ordering::Release);
            }
        },
        err_fn,
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

/// Number of independent playback channels ("tracks").
const NUM_CH: usize = 16;
/// Default polyphony lanes per channel — how many notes one channel can sound at
/// once (chords). Generous by default so casual chords "just work" with no
/// config; carve specific channels up/down with `attr{ lanes = {…} }`.
const DEFAULT_LANES: usize = 8;
const TWO_PI: f32 = std::f32::consts::PI * 2.0;

/// Build the per-sample mixer over its own synth state, returned as a closure.
/// Shared by the native cpal stream and the wasm scheduled-buffer output — both
/// just pull f32 samples from it. Drains pending SoundCommands each call, so
/// note triggers stay effectively sample-accurate.
/// What's sounding, as the audio thread last saw it: the transport, each
/// channel's level, every running sequence and every sounding voice. The mixer
/// copies itself in here every `STATE_EVERY` frames with a `try_lock` (it never
/// waits on a reader, and never allocates once the vectors have grown), so a
/// reader (`sounds()` in Lua) sees it at most a few ms old.
#[derive(Clone, Debug, Default)]
pub struct SoundState {
    /// Frame count when taken, and the frames per second, to tell its age.
    pub frame: u64,
    pub sample_rate: f32,
    /// Transport beat and tempo.
    pub beat: f64,
    pub bpm: f32,
    /// Each channel's peak output (after its effects and gain) since the last
    /// snapshot.
    pub peaks: Vec<f32>,
    /// The channel the live input (`hear`) plays into, and its peak since the
    /// last snapshot.
    pub live: Option<usize>,
    pub mic: f32,
    pub seqs: Vec<SeqState>,
    pub voices: Vec<VoiceState>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SeqState {
    pub id: usize,
    pub channel: usize,
    /// The pass the transport is in (0-based), of `loops` (0 = forever).
    pub pass: u32,
    pub loops: u32,
    /// The step last reached, 1-based (0 before the first).
    pub step: usize,
    /// Notes this sequence has started (rests don't count): goes up by one on
    /// every hit, so a display can bump when it changes.
    pub hits: u32,
    /// Beats into the current pass, and beats per pass.
    pub phase: f32,
    pub length: f32,
    /// 0 playing, 1 waiting for `after`, 2 starting on a later beat, 3 playing
    /// out its last pass (replaced by the same id).
    pub state: u8,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct VoiceState {
    pub channel: usize,
    pub lane: usize,
    pub instrument: usize,
    pub freq: f32,
    /// Volume times envelope: how loud the voice is right now.
    pub level: f32,
    /// 0 an oscillator, 1 a sample, 2 a sung note.
    pub kind: u8,
    /// In its release (note-off has passed).
    pub releasing: bool,
}

/// The native output's snapshot (the one `sounds()` reads).
pub static SOUND_STATE: LazyLock<Arc<Mutex<SoundState>>> =
    LazyLock::new(|| Arc::new(Mutex::new(SoundState::default())));

/// Frames between snapshots: ~5ms at 48kHz, under a 60Hz frame.
const STATE_EVERY: u32 = 256;
/// Most voices a snapshot lists (16 channels x their lanes, sounding + fading).
const STATE_VOICES: usize = 256;

/// The mixer as a trait object, for hosts that must store it behind a `Box` (the
/// browser outputs: the main-thread `WebAudioOut` fallback and the AudioWorklet).
pub fn make_mixer_boxed(
    sample_rate: f32,
    audience: Receiver<SoundCommand>,
) -> Box<dyn FnMut() -> f32> {
    Box::new(make_mixer(sample_rate, audience, None, None))
}

fn make_mixer(
    sample_rate: f32,
    audience: Receiver<SoundCommand>,
    state: Option<Arc<Mutex<SoundState>>>,
    live: Option<Arc<LiveIn>>,
) -> impl FnMut() -> f32 {
    // Master gain feeding a soft limiter (the tanh below): single notes stay
    // loud and ~linear, dense polyphony compresses instead of hard-clipping.
    let master_volume = 0.5;

    // Default instrument for notes that don't name one: a plain square wave.
    let default_instr = Instrument::oscillator(usize::MAX, WaveType::Square);
    let mut instruments: FxHashMap<usize, Instrument> = FxHashMap::default();
    let mut samples: FxHashMap<usize, Sample> = FxHashMap::default();
    // Name->(PCM, source sample-rate) bank for sounds loaded from disk
    // (sounds/*.ogg). Consulted only when a `smpl(id, 'name')` binds a file into
    // an integer slot — never in the mixer, which stays purely index-keyed.
    // Buffers are Arc-shared.
    let mut loaded: FxHashMap<String, (Arc<[f32]>, f32)> = FxHashMap::default();

    // The channels ("tracks"). Each owns a pool of polyphony lanes plus its own
    // gain/fade and singing-voice character — a chord sounds across one channel's
    // lanes, so its character/effects stay consistent. `attr{lanes}` resizes them.
    // Built here, on the setup thread before the stream starts, so every
    // buffer-owning effect allocates its delay lines off the audio thread.
    let mut channels: Vec<Channel> = (0..NUM_CH)
        .map(|_| Channel::new(DEFAULT_LANES, sample_rate))
        .collect();

    // The transport: a monotonic frame counter and the tempo it is read against.
    // `Note.duration` was already counted in samples, so a chain never drifted from
    // itself — what was missing was a *start* time, which left every trigger
    // quantised to whichever 60Hz Lua frame sent it.
    let mut frames: u64 = 0;
    let mut bpm: f32 = 120.0;
    // Where the tempo last changed: the frame and the beat it was on then.
    let mut frame0: u64 = 0;
    let mut beat0: f64 = 0.0;
    // Scheduled notes waiting for their frame. A fixed array because the audio
    // thread must not allocate or free; `Note` is Copy, so this costs nothing to
    // fill. Overflow drops the newest and says so rather than growing.
    const MAX_SCHEDULED: usize = 64;
    let mut pending: [Option<(u64, Note, usize)>; MAX_SCHEDULED] = [None; MAX_SCHEDULED];
    // The earliest frame anything is due, so the common case is one comparison per
    // sample instead of a scan of all 64 slots.
    let mut next_due: u64 = u64::MAX;
    // Running sequences, and the earliest frame any of them has a step due.
    let mut seqs: Vec<Playing> = Vec::with_capacity(MAX_SEQS);
    let mut seq_due: u64 = u64::MAX;
    // Per-channel peaks since the last snapshot, and frames until the next.
    let mut peaks: Vec<f32> = vec![0.0; NUM_CH];
    let mut until_state: u32 = 0;
    // Live input (`hear`): the channel it plays into, the reader's position in
    // input samples, and its peak since the last snapshot.
    let mut live_ch: Option<usize> = None;
    let mut live_pos: f64 = 0.0;
    let mut mic_peak: f32 = 0.0;

    move || -> f32 {
        // Drain every pending command each sample so triggers are effectively
        // sample-accurate (the old code polled once per ~2000 samples, which
        // quantised note timing and could drop/merge fast notes).
        while let Ok(cmd) = audience.try_recv() {
            match cmd {
                SoundCommand::SetBpm(b) => {
                    if b > 0.0 {
                        // Carry on from the beat the transport is on now.
                        let fpb = 60.0 / bpm as f64 * sample_rate as f64;
                        beat0 = beat_of(frames, frame0, beat0, fpb);
                        frame0 = frames;
                        bpm = b;
                        // Sequences keep their place in beats; their frames move.
                        seq_due = 0;
                    }
                }
                SoundCommand::Sequence(seq) => {
                    if seq.steps.is_empty() || seq.length <= 0.0 {
                        continue;
                    }
                    let fpb = 60.0 / bpm as f64 * sample_rate as f64;
                    let now_beat = beat_of(frames, frame0, beat0, fpb);
                    let mut start = now_beat;
                    match seq.at {
                        Some(a) => {
                            start = now_beat.max(a as f64);
                            // An explicit start replaces the old pattern outright.
                            seqs.retain(|p| p.seq.id != seq.id || p.ghost);
                        }
                        None => {
                            // Same id already running: hand over at the end of its
                            // pass, so a pattern change never lands mid-bar.
                            seqs.retain(|p| p.seq.id != seq.id || !p.waiting);
                            if let Some(k) =
                                seqs.iter().position(|p| p.seq.id == seq.id && !p.ghost)
                            {
                                let old = &mut seqs[k];
                                let len = old.seq.length as f64;
                                if old.next == 0 {
                                    // Nothing of this pass has played yet: swap now.
                                    start = old.start + old.pass as f64 * len;
                                    seqs.swap_remove(k);
                                } else {
                                    start = old.start + (old.pass + 1) as f64 * len;
                                    old.seq.loops = old.pass + 1;
                                    old.ghost = true;
                                }
                            }
                        }
                    }
                    if let Some(g) = seq.grid.filter(|g| *g > 0.0) {
                        let g = g as f64;
                        // A hair of slack so a start already on the grid stays put.
                        start = ((start - 1e-6) / g).ceil() * g;
                    }
                    let tempo_pending = seq.bpm.is_some_and(|b| b > 0.0);
                    let waiting = seq
                        .after
                        .map(|a| seqs.iter().any(|p| p.seq.id == a && !p.ghost))
                        .unwrap_or(false);
                    if seqs.len() >= MAX_SEQS {
                        eprintln!("sound: too many sequences, {} dropped", seq.id);
                        continue;
                    }
                    seqs.push(Playing {
                        seq,
                        start,
                        pass: 0,
                        next: 0,
                        waiting,
                        ghost: false,
                        tempo_pending,
                        hits: 0,
                        step: 0,
                    });
                    seq_due = 0;
                }
                SoundCommand::StopSequence(id) => match id {
                    Some(id) => seqs.retain(|p| p.seq.id != id),
                    None => seqs.clear(),
                },
                SoundCommand::PlayAt(note, ch, at_beat, quant) => {
                    let c = ch.unwrap_or(0).min(channels.len() - 1);
                    let fpb = 60.0 / bpm as f64 * sample_rate as f64;
                    let now_beat = beat_of(frames, frame0, beat0, fpb);
                    let mut target = (at_beat as f64).max(now_beat);
                    if let Some(g) = quant {
                        if g > 0.0 {
                            let g = g as f64;
                            target = (target / g).ceil() * g;
                        }
                    }
                    let beat_at = frame_of(target, frame0, beat0, fpb);
                    let at = beat_at
                        .saturating_sub(preroll_frames(&note, sample_rate))
                        .max(frames);
                    let mut note = note;
                    note.preroll = (beat_at - at.min(beat_at)) as f32 / sample_rate;
                    match pending.iter_mut().find(|slot| slot.is_none()) {
                        Some(slot) => {
                            *slot = Some((at, note, c));
                            if at < next_due {
                                next_due = at;
                            }
                        }
                        None => eprintln!("sound: schedule queue full, note dropped"),
                    }
                }
                SoundCommand::PlayNote(note, ch) => {
                    let c = ch.unwrap_or(0).min(channels.len() - 1);
                    let l = channels[c].lane_for(&note);
                    channels[c].queues[l].push_back(note);
                }
                SoundCommand::Chain(notes, ch) => {
                    // A song/phrase sequences on a single lane of the channel.
                    let c = ch.unwrap_or(0).min(channels.len() - 1);
                    let l = channels[c].pick_lane();
                    channels[c].queues[l].extend(notes);
                }
                SoundCommand::MakeInstrument(inst) => {
                    instruments.insert(inst.name, inst.normalized());
                }
                SoundCommand::MakeSample(id, mut pcm, base_freq, env) => {
                    let base_freq = if base_freq > 0.0 { base_freq } else { 440.0 };
                    // Loudness-match: samples come in at whatever amplitude the
                    // author happened to bake, so normalise every buffer to a
                    // consistent level (see normalize_pcm) — otherwise one sample
                    // is inaudible and the next is deafening.
                    normalize_pcm(&mut pcm);
                    // Raw Lua PCM has no source rate — treat it as device-rate
                    // (rate_ratio 1.0), preserving the old 1-sample-per-output step.
                    let end = pcm.len();
                    samples.insert(
                        id,
                        Sample {
                            pcm: pcm.into(),
                            base_freq,
                            rate_ratio: 1.0,
                            start: 0,
                            end,
                        },
                    );
                    instruments.insert(id, Instrument::sample(id).with_env(env));
                }
                SoundCommand::LoadSample(name, mut pcm, source_rate) => {
                    // Boot: a sounds/*.ogg was decoded on the host. Stash it in
                    // the name bank (normalised, Arc-shared) with its source
                    // sample-rate; a later `smpl(id, name)` binds it into a slot.
                    normalize_pcm(&mut pcm);
                    let source_rate = if source_rate > 0.0 {
                        source_rate
                    } else {
                        sample_rate
                    };
                    loaded.insert(name, (pcm.into(), source_rate));
                }
                SoundCommand::BindSample(id, name, base, env, (from, to)) => {
                    // `smpl(id, 'name')`: resolve the loaded file once and copy
                    // its (Arc) buffer into integer slot `id`. Missing name =>
                    // leave the slot as-is (the note falls back to a default).
                    if let Some((pcm, source_rate)) = loaded.get(&name) {
                        let n = pcm.len();
                        let start = ((from.clamp(0.0, 1.0) * n as f32) as usize).min(n);
                        let end = ((to.clamp(0.0, 1.0) * n as f32) as usize).clamp(start, n);
                        samples.insert(
                            id,
                            Sample {
                                pcm: Arc::clone(pcm),
                                base_freq: base.filter(|b| *b > 0.0).unwrap_or(440.0),
                                rate_ratio: source_rate / sample_rate,
                                start,
                                end,
                            },
                        );
                        instruments.insert(id, Instrument::sample(id).with_env(env));
                    }
                }
                SoundCommand::Hear(ch) => {
                    // Start (or move) the live input: read from just behind the
                    // newest sample, not from wherever the ring last stood.
                    if let Some(l) = live.as_ref() {
                        if live_ch.is_none() && ch.is_some() {
                            let lag = (l.rate() as f64 * LIVE_LAG).max(1.0);
                            live_pos = l.written() as f64 - lag;
                        }
                    }
                    live_ch = ch.map(|c| c.min(NUM_CH - 1));
                }
                SoundCommand::Reset => {
                    live_ch = None;
                    // App (re)load: wipe user-defined instruments/samples, the
                    // loaded-file bank, and silence every voice so a removed
                    // `smpl`/`instr` (or a since-deleted sound file) can't linger.
                    instruments.clear();
                    samples.clear();
                    loaded.clear();
                    for chan in channels.iter_mut() {
                        chan.reset();
                    }
                    // The transport is persistent audio-thread state like the rest:
                    // a new app must not inherit the old one's tempo, and notes it
                    // never scheduled must not fire into it.
                    bpm = 120.0;
                    frame0 = 0;
                    beat0 = 0.0;
                    pending = [None; MAX_SCHEDULED];
                    next_due = u64::MAX;
                    seqs.clear();
                    seq_due = u64::MAX;
                    frames = 0;
                }
                SoundCommand::Stop(ch) => match ch {
                    Some(c) => {
                        let c = c.min(channels.len() - 1);
                        channels[c].release_all();
                    }
                    None => {
                        for chan in channels.iter_mut() {
                            chan.release_all();
                        }
                    }
                },
                SoundCommand::ReleaseNote(ch, freq) => {
                    // Note-off: end the sustain of the matching voice so the
                    // normal note-off path runs (coda, then the release ramp).
                    // Frequencies come from the same note→Hz formula on both
                    // ends, so an epsilon compare is plenty.
                    let range = match ch {
                        Some(c) => {
                            let c = c.min(channels.len() - 1);
                            c..c + 1
                        }
                        None => 0..channels.len(),
                    };
                    'release: for c in range {
                        for l in 0..channels[c].lanes() {
                            if let Some(v) = channels[c].current[l].as_mut() {
                                if (v.freq - freq).abs() < 0.01 && v.remaining > 0.0 {
                                    v.remaining = 0.0;
                                    break 'release;
                                }
                            }
                        }
                    }
                }
                SoundCommand::VoiceConfig(ch, breath, depth, rate) => {
                    let c = ch.min(channels.len() - 1);
                    let chan = &mut channels[c];
                    chan.breath = breath;
                    chan.vib_depth = depth;
                    chan.vib_rate = if rate > 0.0 { rate } else { 5.5 };
                }
                SoundCommand::FadeChannel(ch, secs, target) => {
                    // Ramp a channel's output gain to `target` over `secs` via a
                    // Crossfade. Fade out (target 0), fade in (1), or crossfade
                    // two channels with a pair of opposite fades.
                    let c = ch.min(channels.len() - 1);
                    let chan = &mut channels[c];
                    chan.fade_from = chan.gain;
                    chan.fade_to = target.clamp(0.0, 1.0);
                    chan.fade = Crossfade::new(secs.max(0.0), sample_rate);
                }
                SoundCommand::EchoChannel(ch, secs, feedback, mix) => {
                    let c = ch.min(channels.len() - 1);
                    channels[c].echo.set(secs, feedback, mix, sample_rate);
                }
                SoundCommand::FilterChannel(ch, kind, cutoff, q, secs) => {
                    let c = ch.min(channels.len() - 1);
                    match kind {
                        Some(k) => channels[c].filter.set(k, cutoff, q, secs, sample_rate),
                        None => channels[c].filter.clear(),
                    }
                }
                SoundCommand::ReverbChannel(ch, room, damp, wet) => {
                    let c = ch.min(channels.len() - 1);
                    channels[c].reverb.set(room, damp, wet);
                }
                SoundCommand::CrushChannel(ch, bits, rate) => {
                    let c = ch.min(channels.len() - 1);
                    channels[c].crush.set(bits, rate, sample_rate);
                }
                SoundCommand::DriveChannel(ch, amount, shape) => {
                    let c = ch.min(channels.len() - 1);
                    channels[c].drive.set(amount, shape);
                }
                SoundCommand::SetLanes(counts) => {
                    // `attr{ lanes = {4,3,5} }`: set per-channel polyphony. Entry i
                    // (1-based in Lua) sets channel (i-1); unlisted channels keep
                    // their current lane count.
                    for (i, &n) in counts.iter().enumerate() {
                        if i < channels.len() {
                            channels[i].set_lanes(n);
                        }
                    }
                }
            }
        }

        // Fire anything the transport has reached. Guarded by `next_due` so a quiet
        // stretch costs one comparison per sample rather than a scan of every slot.
        if frames >= next_due {
            next_due = u64::MAX;
            for slot in pending.iter_mut() {
                match slot {
                    Some((at, note, c)) if *at <= frames => {
                        let (note, c) = (*note, *c);
                        *slot = None;
                        let l = channels[c].lane_for(&note);
                        channels[c].queues[l].push_back(note);
                    }
                    Some((at, _, _)) => {
                        if *at < next_due {
                            next_due = *at;
                        }
                    }
                    None => {}
                }
            }
        }
        // Walk the sequences the transport has reached. Same guard as above: one
        // comparison per sample until a step is due.
        if frames >= seq_due {
            seq_due = u64::MAX;
            // A sequence with its own tempo switches the transport on its first
            // beat. Every other sequence keeps its place in beats.
            for p in seqs.iter_mut() {
                if !p.tempo_pending || p.waiting {
                    continue;
                }
                let fpb = 60.0 / bpm as f64 * sample_rate as f64;
                if frames >= frame_of(p.start, frame0, beat0, fpb) {
                    beat0 = beat_of(frames, frame0, beat0, fpb);
                    frame0 = frames;
                    bpm = p.seq.bpm.unwrap_or(bpm);
                    p.tempo_pending = false;
                }
            }
            let fpb = 60.0 / bpm as f64 * sample_rate as f64;
            let secs_per_beat = 60.0 / bpm;
            let mut i = 0;
            while i < seqs.len() {
                if seqs[i].waiting {
                    i += 1;
                    continue;
                }
                let mut finished = false;
                loop {
                    let p = &mut seqs[i];
                    let step = p.seq.steps[p.next];
                    let mut timed = step.note;
                    let beat_at = match (p.tempo_pending, p.seq.bpm) {
                        // Not started yet, but a pre-rolled onset is due: time it
                        // (and size it) at the tempo it's about to switch to.
                        (true, Some(b)) => {
                            let start = frame_of(p.start, frame0, beat0, fpb);
                            let own = 60.0 / b as f64 * sample_rate as f64;
                            seq_due = seq_due.min(start);
                            timed.duration = step.len * 60.0 / b;
                            start + ((p.next_beat() - p.start) * own) as u64
                        }
                        _ => {
                            timed.duration = step.len * secs_per_beat;
                            frame_of(p.next_beat(), frame0, beat0, fpb)
                        }
                    };
                    let due = beat_at.saturating_sub(preroll_frames(&timed, sample_rate));
                    if due > frames {
                        seq_due = seq_due.min(due);
                        break;
                    }
                    let c = p.seq.channel.min(channels.len() - 1);
                    if p.seq.choke {
                        channels[c].release_all();
                    }
                    // A rest is a step with no pitch: it holds its place and sounds
                    // nothing.
                    if step.note.frequency > 0.0 {
                        let mut note = timed;
                        note.preroll = beat_at.saturating_sub(frames) as f32 / sample_rate;
                        channels[c].start_now(note);
                        p.hits = p.hits.wrapping_add(1);
                    }
                    p.next += 1;
                    p.step = p.next;
                    if p.next >= p.seq.steps.len() {
                        p.next = 0;
                        p.pass += 1;
                        if p.seq.loops > 0 && p.pass >= p.seq.loops {
                            finished = true;
                            break;
                        }
                    }
                }
                if finished {
                    let done = seqs.swap_remove(i);
                    if !done.ghost {
                        // Wake whatever was chained to it, starting on its last beat.
                        let end = done.end_beat();
                        for w in seqs.iter_mut() {
                            if w.waiting && w.seq.after == Some(done.seq.id) {
                                w.waiting = false;
                                w.start = end;
                                if let Some(g) = w.seq.grid.filter(|g| *g > 0.0) {
                                    let g = g as f64;
                                    w.start = ((end - 1e-6) / g).ceil() * g;
                                }
                            }
                        }
                    }
                    // A woken sequence may be due this very frame: look again next
                    // sample rather than reasoning about the swapped-in element.
                    seq_due = frames;
                    continue;
                }
                i += 1;
            }
        }
        frames += 1;

        // One live input sample per output sample, resampled from the input
        // rate by linear interpolation, kept between LIVE_LAG and LIVE_MAX_LAG
        // behind the newest input.
        let mut live_s = 0.0f32;
        if let (Some(_), Some(l)) = (live_ch, live.as_ref()) {
            let rate = l.rate() as f64;
            if rate > 0.0 {
                let w = l.written() as f64;
                if w - live_pos > rate * LIVE_MAX_LAG || live_pos > w {
                    live_pos = w - rate * LIVE_LAG;
                }
                if live_pos >= 0.0 && live_pos + 1.0 < w {
                    let i = live_pos.floor();
                    let f = (live_pos - i) as f32;
                    let a = l.at(i as usize);
                    let b = l.at(i as usize + 1);
                    live_s = (a + (b - a) * f) * LIVE_GAIN;
                    live_pos += rate / sample_rate as f64;
                }
                if live_s.abs() > mic_peak {
                    mic_peak = live_s.abs();
                }
            }
        }

        let mut mix = 0.0f32;
        for (ci, chan) in channels.iter_mut().enumerate() {
            let mut ch_out = 0.0f32;
            // The live input runs through the channel's effects like its voices.
            if live_ch == Some(ci) {
                ch_out += live_s;
            }
            for l in 0..chan.lanes() {
                // Start the next queued note when this lane is idle.
                if chan.current[l].is_none() {
                    if let Some(note) = chan.queues[l].pop_front() {
                        let inc = TWO_PI * note.frequency / sample_rate;
                        let mut voice = Voice::from_note(&note, inc);
                        // Coda (played at note-off) + onset cluster. Each burst is
                        // band-passed noise; the final onset burst crossfades into
                        // the vowel (up to 12ms) so it isn't an abrupt cut.
                        voice.coda_glide = note.coda_glide;
                        voice.coda_locus = note.coda_locus;
                        voice.coda = note.coda;
                        voice.onset = note.onset;
                        // Short syllables keep their vowel: the onset gets at most a
                        // fifth of the note and the coda a seventh (no-op at sung
                        // lengths). At a third each side, a 70ms talk blip like
                        // "shoot" was two-thirds hiss and read as whispered.
                        // A pre-rolled onset has its head start on top (it sounds
                        // before the beat), and the note runs that much longer.
                        voice.onset.squeeze(note.preroll + note.duration * 0.2);
                        voice.remaining += note.preroll;
                        voice.coda.squeeze(note.duration * 0.15);
                        voice.onset_i = 0;
                        voice.onset_xfade_last = true;
                        if let Some(target) = note.formants {
                            start_sung(chan, &mut voice, &note, &target, sample_rate);
                            chan.last_sung = Some(l);
                        }
                        if !voice.onset.is_empty() {
                            let is_last = voice.onset.len() == 1;
                            let k = voice.onset[0];
                            voice.onset_i = 1;
                            voice.load_burst(&k, is_last, sample_rate);
                        }
                        chan.current[l] = Some(voice);
                    }
                }

                // Fading voice: release ramp to silence at the instrument's rate.
                // Rendered *before* the sounding voice: a voice released below
                // moves here, and rendering this after would play it twice in
                // that sample (a one-sample spike, a faint click at every
                // note-off). It picks up its release from the next sample.
                if let Some(v) = chan.fading[l].as_mut() {
                    let instr = instruments.get(&v.instrument).unwrap_or(&default_instr);
                    let rel = if v.sung {
                        instr.env.release.max(SUNG_RELEASE)
                    } else {
                        instr.env.release
                    };
                    v.env -= if rel > 0.0 {
                        1.0 / (rel * sample_rate)
                    } else {
                        1.0
                    };
                    if v.env <= 0.0 {
                        chan.fading[l] = None;
                    } else {
                        ch_out += voice_out(v, instr, &samples, sample_rate) * v.volume * v.env;
                    }
                }
                // Sounding voice: run the attack→decay→sustain envelope, then hand
                // off to `fading` for release at note-off.
                if let Some(v) = chan.current[l].as_mut() {
                    let instr = instruments.get(&v.instrument).unwrap_or(&default_instr);
                    if v.rise > 0.0 {
                        let mut e = instr.env;
                        e.attack = v.rise;
                        v.advance_env(&e, sample_rate);
                    } else {
                        v.advance_env(&instr.env, sample_rate);
                    }
                    ch_out += voice_out(v, instr, &samples, sample_rate) * v.volume * v.env;
                    // One-shot samples play to their natural end, ignoring the note's
                    // duration — otherwise a pitched-DOWN sample (slower playback)
                    // gets cut off mid-buffer while still loud, an audible snap.
                    // voice_out sets remaining=0 when the buffer runs out, so the
                    // release still fires; oscillators use the duration timer.
                    if !matches!(instr.wave, WaveType::Sample(_)) {
                        v.remaining -= 1.0 / sample_rate;
                    }
                    if v.remaining <= 0.0 {
                        // Sustain (or a coda segment) ended. If there's still a
                        // coda to play (a voiced ending or unvoiced bursts), keep
                        // the voice sounding; otherwise release it. `advance_coda`
                        // is a no-op for notes without a coda.
                        if !v.advance_coda(sample_rate) {
                            // Note-off: move to release. Set the stage on the taken
                            // voice so we don't extend `v`'s borrow across the take.
                            if let Some(mut voice) = chan.current[l].take() {
                                voice.stage = EnvStage::Release;
                                chan.fading[l] = Some(voice);
                            }
                        }
                    }
                }
            }

            // Channel effects, in chain order (like a pedal chain): drive and
            // bitcrush generate harmonics first, the filter then tames them, then
            // echo (discrete repeats) and reverb (diffuse tail) — both tails keep
            // ringing after the voices stop — then advance an in-flight fade and
            // apply the gain to the whole channel (dry + wet alike).
            ch_out = chan.drive.process(ch_out);
            ch_out = chan.crush.process(ch_out);
            ch_out = chan.filter.process(ch_out);
            ch_out = chan.echo.process(ch_out);
            ch_out = chan.reverb.process(ch_out);
            if !chan.fade.done() {
                chan.gain = chan.fade.mix(chan.fade_from, chan.fade_to);
                // `mix` returns the blend *before* its last step, so land on the
                // target exactly: otherwise `fade(ch, 0, x)` never reaches x.
                if chan.fade.done() {
                    chan.gain = chan.fade_to;
                }
            }
            let out = ch_out * chan.gain;
            if out.abs() > peaks[ci] {
                peaks[ci] = out.abs();
            }
            mix += out;
        }

        if let Some(st) = state.as_ref() {
            if until_state == 0 {
                // Busy (a reader has it): try again next sample.
                if let Ok(mut s) = st.try_lock() {
                    until_state = STATE_EVERY;
                    let fpb = 60.0 / bpm as f64 * sample_rate as f64;
                    let now_beat = beat_of(frames, frame0, beat0, fpb);
                    s.frame = frames;
                    s.sample_rate = sample_rate;
                    s.beat = now_beat;
                    s.bpm = bpm;
                    s.peaks.clear();
                    s.peaks.extend_from_slice(&peaks);
                    s.live = live_ch;
                    s.mic = mic_peak;
                    mic_peak = 0.0;
                    peaks.iter_mut().for_each(|p| *p = 0.0);
                    s.seqs.clear();
                    if s.seqs.capacity() < MAX_SEQS {
                        s.seqs.reserve(MAX_SEQS);
                    }
                    for p in seqs.iter() {
                        let len = p.seq.length.max(1e-6) as f64;
                        let into = now_beat - p.start;
                        let (pass, phase, state) = if p.waiting {
                            (0, 0.0, 1)
                        } else if into < 0.0 {
                            (0, into, 2)
                        } else {
                            let pass = (into / len).floor();
                            (pass as u32, into - pass * len, if p.ghost { 3 } else { 0 })
                        };
                        s.seqs.push(SeqState {
                            id: p.seq.id,
                            channel: p.seq.channel,
                            pass,
                            loops: p.seq.loops,
                            step: p.step,
                            hits: p.hits,
                            phase: phase as f32,
                            length: p.seq.length,
                            state,
                        });
                    }
                    s.voices.clear();
                    if s.voices.capacity() < STATE_VOICES {
                        s.voices.reserve(STATE_VOICES);
                    }
                    'all: for (ci, chan) in channels.iter().enumerate() {
                        for l in 0..chan.lanes() {
                            for (v, releasing) in
                                [(&chan.current[l], false), (&chan.fading[l], true)]
                            {
                                let Some(v) = v else { continue };
                                if s.voices.len() >= STATE_VOICES {
                                    break 'all;
                                }
                                let sample = instruments
                                    .get(&v.instrument)
                                    .is_some_and(|i| matches!(i.wave, WaveType::Sample(_)));
                                s.voices.push(VoiceState {
                                    channel: ci,
                                    lane: l,
                                    instrument: v.instrument,
                                    freq: v.freq,
                                    level: v.volume * v.env,
                                    kind: if v.sung {
                                        2
                                    } else if sample {
                                        1
                                    } else {
                                        0
                                    },
                                    releasing,
                                });
                            }
                        }
                    }
                }
            } else {
                until_state -= 1;
            }
        }

        // Soft limiter: tanh is ~linear for small signals (a lone note passes
        // through almost untouched) and saturates gently toward ±1 as voices
        // stack up — no harsh hard-clip, and the output is always bounded.
        (mix * master_volume).tanh()
    }
}

/// Native audio output: a cpal stream pulling from the shared mixer.
#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
pub fn run<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    audience: Receiver<SoundCommand>,
) -> Result<cpal::Stream, anyhow::Error>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let out_channels = config.channels as usize;
    let mut next_value = make_mixer(
        config.sample_rate.0 as f32,
        audience,
        Some(SOUND_STATE.clone()),
        Some(LIVE_IN.clone()),
    );
    let err_fn = |err| eprintln!("audio stream error: {}", err);
    // Dev aids for checking sound without ears: `CHOR_WAV=path` records the master
    // bus to a mono WAV, and `CHOR_MUTE=1` sends silence to the device while the
    // mixer (and the recording) runs as normal, so a test needn't play aloud.
    let tap = std::env::var("CHOR_WAV")
        .ok()
        .map(|p| wav_tap(p, config.sample_rate.0));
    let mute = std::env::var("CHOR_MUTE")
        .map(|v| v == "1")
        .unwrap_or(false);
    let mut block: Vec<f32> = Vec::new();
    let stream = device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            if tap.is_none() && !mute {
                write_data(data, out_channels, &mut next_value);
                return;
            }
            // Debug path only: this allocates on the audio thread.
            block.clear();
            let mut capture = || {
                let v = next_value();
                block.push(v);
                if mute {
                    0.0
                } else {
                    v
                }
            };
            write_data(data, out_channels, &mut capture);
            if let Some(tx) = &tap {
                let _ = tx.try_send(block.clone());
            }
        },
        err_fn,
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

/// Start a thread that appends mono f32 blocks to a 16-bit WAV at `path`,
/// rewriting the header's sizes after each block so the file is valid whenever
/// the app is killed. Backs `CHOR_WAV`.
#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
fn wav_tap(path: String, rate: u32) -> std::sync::mpsc::SyncSender<Vec<f32>> {
    use std::io::{Seek, SeekFrom, Write};
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(256);
    std::thread::spawn(move || {
        let mut f = match std::fs::File::create(&path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("CHOR_WAV: can't create {}: {}", path, e);
                return;
            }
        };
        let header = |data_len: u32| {
            let mut h = Vec::with_capacity(44);
            h.extend_from_slice(b"RIFF");
            h.extend_from_slice(&(36 + data_len).to_le_bytes());
            h.extend_from_slice(b"WAVEfmt ");
            h.extend_from_slice(&16u32.to_le_bytes());
            h.extend_from_slice(&1u16.to_le_bytes()); // PCM
            h.extend_from_slice(&1u16.to_le_bytes()); // mono
            h.extend_from_slice(&rate.to_le_bytes());
            h.extend_from_slice(&(rate * 2).to_le_bytes());
            h.extend_from_slice(&2u16.to_le_bytes());
            h.extend_from_slice(&16u16.to_le_bytes());
            h.extend_from_slice(b"data");
            h.extend_from_slice(&data_len.to_le_bytes());
            h
        };
        let _ = f.write_all(&header(0));
        let mut len: u32 = 0;
        for block in rx {
            let bytes: Vec<u8> = block
                .iter()
                .flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
                .collect();
            len += bytes.len() as u32;
            let _ = f.seek(SeekFrom::End(0));
            let _ = f.write_all(&bytes);
            let _ = f.seek(SeekFrom::Start(0));
            let _ = f.write_all(&header(len));
        }
    });
    eprintln!("CHOR_WAV: recording the master bus");
    tx
}

/// Web audio output: schedule short PCM chunks onto the AudioContext's own clock
/// ("two clocks" technique), so playback is glitch-free through main-thread jank
/// as long as we keep `lookahead` seconds queued. cpal's WebAudio backend ran on
/// the main thread and crackled; this bypasses it entirely.
#[cfg(all(feature = "host-io", feature = "web-fallback", target_arch = "wasm32"))]
pub struct WebAudioOut {
    ctx: web_sys::AudioContext,
    mixer: Box<dyn FnMut() -> f32>,
    /// AudioContext time (seconds) at which the next chunk should start.
    next_time: f64,
    chunk_frames: usize,
    /// How far ahead of `currentTime` to keep audio queued. Bigger = smoother
    /// but laggier; this is the responsiveness dial.
    lookahead: f64,
    sr: f32,
    scratch: Vec<f32>,
}

#[cfg(all(feature = "host-io", feature = "web-fallback", target_arch = "wasm32"))]
impl WebAudioOut {
    pub fn new(audience: Receiver<SoundCommand>) -> Result<Self, wasm_bindgen::JsValue> {
        Self::with_context(web_sys::AudioContext::new()?, audience)
    }

    /// Build on an **existing** AudioContext. Important when this is used as the
    /// worklet path's fallback: browsers start a context suspended until a user
    /// gesture, and the engine's gesture handler only knows about the context it
    /// was given (`WebOut::context`). A fallback that made its own context would
    /// never be resumed, and the page would sit silent.
    pub fn with_context(
        ctx: web_sys::AudioContext,
        audience: Receiver<SoundCommand>,
    ) -> Result<Self, wasm_bindgen::JsValue> {
        let sr = ctx.sample_rate();
        let chunk_frames = (sr * 0.03).round().max(64.0) as usize; // ~30ms chunks
        log::info!("web audio: {} Hz, {}-frame chunks", sr, chunk_frames);
        Ok(Self {
            mixer: Box::new(make_mixer(sr, audience, None, None)),
            ctx,
            next_time: 0.0,
            chunk_frames,
            lookahead: 0.09,
            sr,
            scratch: vec![0.0; chunk_frames],
        })
    }

    /// A clone of the AudioContext (a JS reference) so a gesture handler can
    /// resume it — browsers start it suspended until the first user interaction.
    pub fn context(&self) -> web_sys::AudioContext {
        self.ctx.clone()
    }

    /// Generate and schedule chunks until we're `lookahead` ahead of the audio
    /// clock. Call once per frame. Falling behind (backgrounded tab) resyncs to
    /// `now` rather than dumping a backlog.
    pub fn pump(&mut self) {
        // Don't schedule into a suspended context (before the first user
        // gesture) — the browser rejects start() and spams the console. The
        // gesture handler resumes it; until then, stay quiet.
        if self.ctx.state() != web_sys::AudioContextState::Running {
            return;
        }
        let now = self.ctx.current_time();
        if self.next_time < now {
            self.next_time = now;
        }
        let chunk_secs = self.chunk_frames as f64 / self.sr as f64;
        while self.next_time < now + self.lookahead {
            for s in self.scratch.iter_mut() {
                *s = (self.mixer)();
            }
            let buf = match self.ctx.create_buffer(1, self.chunk_frames as u32, self.sr) {
                Ok(b) => b,
                Err(_) => break,
            };
            if buf.copy_to_channel(&mut self.scratch, 0).is_err() {
                break;
            }
            if let Ok(src) = self.ctx.create_buffer_source() {
                src.set_buffer(Some(&buf));
                let _ = src.connect_with_audio_node(&self.ctx.destination());
                let _ = src.start_with_when(self.next_time);
            }
            self.next_time += chunk_secs;
        }
    }
}

/// Create the web audio driver + the command sender the engine sends notes on.
#[cfg(all(feature = "host-io", feature = "web-fallback", target_arch = "wasm32"))]
pub fn init_web() -> (
    Result<WebAudioOut, wasm_bindgen::JsValue>,
    Sender<SoundCommand>,
) {
    let (singer, audience) = channel::<SoundCommand>();
    (WebAudioOut::new(audience), singer)
}

/// Additive synthesis: sum harmonics (index i => harmonic i+1) at the voice's
/// current phase, normalised by the amplitude sum so output stays in ~[-1, 1].
/// Oscillator shape for an instrument. `Additive` sums the harmonic table;
/// the rest are direct waveform generators (cheaper, punchier, more chip-like).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum WaveType {
    Additive,
    Sine,
    Square,
    Saw,
    Triangle,
    Pulse(f32), // duty cycle 0..1 (0.5 == square)
    Noise,
    /// One-shot PCM sample, keyed into the sample store; played back pitched.
    Sample(usize),
}

/// A loaded PCM sample (mono, -1..1). `base_freq` is the pitch at which it plays
/// back 1:1 — a note above/below it resamples faster/slower. `rate_ratio` is the
/// sample's source sample-rate divided by the audio device's rate: it corrects
/// for a buffer recorded at, say, 44.1kHz playing on a 48kHz device, so pitch
/// and tempo stay accurate (raw Lua PCM has no source rate, so it's 1.0). The
/// buffer is an `Arc` so binding one loaded file into several slots shares it.
pub struct Sample {
    pcm: Arc<[f32]>,
    base_freq: f32,
    rate_ratio: f32,
    /// The slice of `pcm` this slot plays, as frame indices `start..end`. A whole
    /// buffer is `0..len`; `smpl(id, 'amen', {from, to})` binds a piece of one, so
    /// a break chops into slots that all share the loaded file's `Arc`.
    start: usize,
    end: usize,
}

/// Longest a sung onset is started ahead of its beat.
const PREROLL_MAX: f32 = 0.06;

/// How far ahead of its beat to start a sung note (in frames): long enough for
/// its unvoiced onset (bursts and aspiration) to sound before the vowel, the
/// way a singer starts an s early so the vowel lands on time — at most 60ms and
/// 60% of the note. Squeezing the s into the note instead made it a click.
fn preroll_frames(note: &Note, sr: f32) -> u64 {
    if note.formants.is_none() || note.onset.is_empty() {
        return 0;
    }
    let onset: f32 = note.onset.iter().map(|k| k.secs + k.vot).sum();
    let secs = onset.min(PREROLL_MAX).min(note.duration * 0.6);
    (secs.max(0.0) * sr) as u64
}

/// Aspiration level (noise into the formants) at the start of the gap between a
/// p/t/k/h and its vowel; fades as the voice comes in.
const ASPIRATION: f32 = 0.4;
/// Shortest release a sung voice gets, so it can hand over to the next syllable
/// (and a closing consonant overlaps a dying vowel, not silence).
const SUNG_RELEASE: f32 = 0.04;

/// Start a sung note's voice: its formants, voicing ramp and aspiration, and —
/// when the channel's previous syllable is still dying away and this one starts
/// voiced (a vowel, or l/r/m/n/w/y) — carry that voice on instead of starting a
/// new one: same phase and filter state, the pitch sliding over, the formants
/// gliding on from where they were. Speech is one continuous sound with shapes
/// moving through it; a fresh beep per syllable is what made it sound typed.
fn start_sung(chan: &mut Channel, voice: &mut Voice, note: &Note, target: &[Formant; 3], sr: f32) {
    voice.sung = true;
    voice.vowel = *target;
    voice.breath = chan.breath;
    voice.vib_depth = chan.vib_depth;
    voice.vib_rate = chan.vib_rate;
    let f0 = note.frequency;
    let glide = note.glide_secs.min(note.duration * 0.4).max(0.005);
    let bursts = !voice.onset.is_empty();
    let vot = voice.onset.last().map(|k| k.vot).unwrap_or(0.0);
    let lanes = chan.lanes();
    let prev = chan.last_sung.filter(|&pl| {
        pl < lanes
            && chan.fading[pl]
                .as_ref()
                .is_some_and(|p| p.sung && p.env > 0.02)
    });
    // Only a voice still voicing carries on. One that ended on s/t/k is in its
    // burst or closed for it: cutting that off to carry on would chop the
    // consonant, so the new syllable starts fresh after it.
    let voicing = |pl: usize| {
        chan.fading[pl].as_ref().is_some_and(|p| {
            p.voicing_to > 0.0 && p.consonant_samples == 0 && p.consonant_xfade.done()
        })
    };
    match prev {
        Some(pl) if !bursts && voicing(pl) => {
            let Some(p) = chan.fading[pl].take() else {
                return;
            };
            voice.phase = p.phase;
            voice.voice_bank = p.voice_bank;
            voice
                .voice_bank
                .glide_on(note.glide_from.as_ref(), 0.03, target, glide.max(0.04), f0);
            voice.porta_from = p.cur_freq.max(1.0);
            voice.porta = Crossfade::new((note.duration * 0.3).min(0.04), sr);
            voice.env = p.env;
            voice.rise = 0.02;
            voice.voicing = p.voicing;
            voice.voice_toward(1.0, 0.02, sr);
        }
        _ => {
            // Started early for its consonant: the syllable before is still
            // sustaining. It closes toward this consonant and lets go halfway
            // through the head start, so the vowel fades into the hiss instead
            // of the two sounding side by side.
            if note.preroll > 0.0 {
                if let Some(pl) = chan.last_sung.filter(|&pl| pl < lanes) {
                    if let Some(p) = chan.current[pl].as_mut().filter(|p| p.sung) {
                        p.remaining = p.remaining.min(note.preroll * 0.5);
                        if let Some(locus) = note.glide_from.as_ref() {
                            let f = p.cur_freq;
                            p.voice_bank.glide_on(None, note.preroll, locus, 0.0, f);
                        }
                    }
                }
            }
            // Starting after a consonant (or from silence). A previous syllable
            // still dying away closes toward this consonant as it goes.
            if let (Some(pl), Some(locus)) = (prev, note.glide_from.as_ref()) {
                if let Some(p) = chan.fading[pl].as_mut() {
                    let f = p.cur_freq;
                    p.voice_bank.glide_on(None, 0.025, locus, 0.0, f);
                }
            }
            match &note.glide_from {
                Some(from) => voice.voice_bank.glide_to(from, target, glide, f0, sr),
                None => voice.voice_bank.set(target, f0, sr),
            }
            voice.voicing = 0.0;
            let ramp = if vot > 0.0 {
                vot
            } else if bursts {
                0.012
            } else {
                0.02
            };
            voice.voice_toward(1.0, ramp, sr);
            voice.asp = if vot > 0.0 { ASPIRATION } else { 0.0 };
        }
    }
}

/// PolyBLEP correction for a ramp's reset at phase `t` (0..1) stepping `dt` per
/// sample: subtract from a naive sawtooth to band-limit its edge.
fn poly_blep(t: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        0.0
    } else if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

/// Full-rate white noise from a per-voice xorshift-ish LCG (advances `rng`).
/// Shared by the noise oscillator and the consonant onsets.
fn white_noise(rng: &mut u32) -> f32 {
    *rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*rng >> 8) as f32 / 8_388_607.5 - 1.0
}

/// Sample one instrument at `phase` (0..2π). `rng` is the voice's noise state.
fn osc(phase: f32, instr: &Instrument, rng: &mut u32) -> f32 {
    const PI: f32 = std::f32::consts::PI;
    match instr.wave {
        WaveType::Additive => {
            let mut total = 0.0;
            for (i, amp) in instr.freqs.iter().enumerate() {
                if *amp != 0.0 {
                    total += (phase * (i + 1) as f32).sin() * amp;
                }
            }
            total / instr.divisor
        }
        WaveType::Sine => phase.sin(),
        WaveType::Square => {
            if phase < PI {
                1.0
            } else {
                -1.0
            }
        }
        WaveType::Pulse(w) => {
            if phase < TWO_PI * w {
                1.0
            } else {
                -1.0
            }
        }
        WaveType::Saw => phase / PI - 1.0, // ramps -1..1 across the cycle
        WaveType::Triangle => {
            let t = phase / TWO_PI;
            if t < 0.5 {
                4.0 * t - 1.0
            } else {
                3.0 - 4.0 * t
            }
        }
        WaveType::Noise => white_noise(rng),
        // Samples are handled in voice_out (they need the store + a cursor).
        WaveType::Sample(_) => 0.0,
    }
}

/// One sample of a voice: advances its cursor and returns the raw signal.
/// Sample instruments resample their PCM by pitch (freq/base_freq) with linear
/// interpolation; everything else advances phase and runs `osc`.
fn voice_out(
    v: &mut Voice,
    instr: &Instrument,
    samples: &FxHashMap<usize, Sample>,
    sr: f32,
) -> f32 {
    if let WaveType::Sample(sid) = instr.wave {
        return if let Some(s) = samples.get(&sid) {
            let i = s.start + v.sample_pos as usize;
            let out = if i + 1 < s.end {
                let frac = v.sample_pos.fract();
                s.pcm[i] * (1.0 - frac) + s.pcm[i + 1] * frac
            } else if i < s.end {
                s.pcm[i]
            } else {
                v.remaining = 0.0; // one-shot finished => release
                0.0
            };
            // Cursor step = pitch ratio × source/device rate ratio, so a note at
            // base_freq plays the buffer at its recorded speed regardless of the
            // device rate (fixes ~8% pitch/tempo drift on a 48kHz device).
            v.sample_pos += (v.freq / s.base_freq * s.rate_ratio).max(0.0);
            out
        } else {
            0.0
        };
    }

    // Pitch of a sung voice: the slide from the previous syllable (legato), then
    // vibrato (a slow LFO). Recompute phase_inc before advancing.
    if v.voice_bank.is_active() {
        let mut f = v.freq;
        if !v.porta.done() {
            let t = v.porta.mix(0.0, 1.0);
            f = v.porta_from * (v.freq / v.porta_from).powf(t);
        }
        v.cur_freq = f;
        let mut wob = 1.0;
        if v.vib_depth > 0.0 {
            v.vib_phase += TWO_PI * v.vib_rate / sr;
            if v.vib_phase >= TWO_PI {
                v.vib_phase -= TWO_PI;
            }
            wob += v.vib_depth * v.vib_phase.sin();
        }
        v.phase_inc = TWO_PI * f * wob / sr;
    }

    // The tonal body of this voice: a sung vowel (sawtooth glottal source through
    // the formant bank) or a plain oscillator. Computed every sample so the
    // formant filters warm up during a consonant onset and are ready for the
    // crossfade. `advance` steps the phase.
    v.advance();
    let body = if v.voice_bank.is_active() {
        // Voicing ramps in once the onset bursts are done (and out into a
        // closing coda), rather than switching on at full strength.
        if v.consonant_samples == 0 && v.onset_i >= v.onset.len() {
            if v.voicing < v.voicing_to {
                v.voicing = (v.voicing + v.voicing_step).min(v.voicing_to);
            } else if v.voicing > v.voicing_to {
                v.voicing = (v.voicing - v.voicing_step).max(v.voicing_to);
            }
        }
        // Glottal source: a band-limited (PolyBLEP) sawtooth. The naive ramp
        // aliases badly at sung pitches, and the folded-back partials land
        // between the harmonics as a gritty hiss of their own.
        let t = v.phase / TWO_PI;
        let dt = v.phase_inc / TWO_PI;
        let saw = 2.0 * t - 1.0 - poly_blep(t, dt);
        // Breath: aspiration noise mixed into the source, then shaped by the same
        // formants — a breathy vowel rather than a hiss on top. It pulses with
        // each glottal cycle (loudest just after the reset, where the folds open),
        // as real aspiration does; steady noise is heard as a separate whisper
        // beside the voice instead of as part of it. While the voice is still
        // coming in after p/t/k/h, unpulsed aspiration fills the gap instead.
        let pulse = 0.35 + 0.65 * (0.5 + 0.5 * v.phase.cos());
        let noise = white_noise(&mut v.rng);
        let air = v.breath * pulse * v.voicing + v.asp * (1.0 - v.voicing);
        let src = saw * v.voicing + air * noise;
        v.voice_bank.process(src)
    } else {
        osc(v.phase, instr, &mut v.rng)
    };

    // Advance the consonant queue: when the active burst is spent and another is
    // queued (an onset cluster like s+t, or the coda bursts), start the next.
    // The final onset burst crossfades into the vowel; coda bursts don't.
    if v.consonant_samples == 0 && v.consonant_xfade.done() && v.onset_i < v.onset.len() {
        let k = v.onset[v.onset_i];
        v.onset_i += 1;
        let xfade = v.onset_i >= v.onset.len() && v.onset_xfade_last;
        v.load_burst(&k, xfade, sr);
    }

    if v.consonant_samples > 0 {
        // Pure consonant: a shaped, band-passed noise burst.
        v.consonant_samples -= 1;
        let g = v.burst_shape();
        v.consonant_filter.process(white_noise(&mut v.rng)) * g
    } else if !v.consonant_xfade.done() {
        // Onset tail: crossfade the consonant noise out and the vowel body in.
        let g = v.burst_shape();
        let cons = v.consonant_filter.process(white_noise(&mut v.rng)) * g;
        v.consonant_xfade.mix(cons, body)
    } else {
        body
    }
}

#[cfg(all(feature = "host-io", not(target_arch = "wasm32")))]
fn write_data<T>(output: &mut [T], out_channels: usize, next_sample: &mut dyn FnMut() -> f32)
where
    T: cpal::Sample + cpal::FromSample<f32>,
{
    for frame in output.chunks_mut(out_channels) {
        let value: T = T::from_sample(next_sample());
        for sample in frame.iter_mut() {
            *sample = value;
        }
    }
}

/// `Copy` again, now that the consonant clusters are fixed-size: a note is plain
/// data the audio thread can take by value and forget, with nothing to free.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Note {
    instrument: usize,
    pub frequency: f32,
    /// Sustain length in seconds (before the release ramp).
    pub duration: f32,
    pub volume: f32,
    /// A sung note: the vowel's three formants. `None` = a normal instrument
    /// note. When set, the voice uses a sawtooth glottal source shaped by these
    /// formants (see `vocaloid`), ignoring the instrument's waveform.
    pub formants: Option<[Formant; 3]>,
    /// Onset consonant cluster: unvoiced noise bursts played in order before the
    /// vowel (e.g. s+t for "st").
    pub onset: Cluster,
    /// Optional starting formants to glide *from* into `formants` (a voiced
    /// onset consonant, or a diphthong's first vowel), over `glide_secs`.
    pub glide_from: Option<[Formant; 3]>,
    pub glide_secs: f32,
    /// Optional voiced coda to glide *to* at note-off (a nasal/liquid ending
    /// like the "n" in "sun").
    pub coda_glide: Option<[Formant; 3]>,
    /// Where the vowel closes toward before an unvoiced coda (see
    /// `SungSyllable::coda_locus`).
    #[serde(default)]
    pub coda_locus: Option<[Formant; 3]>,
    /// Seconds this note was started ahead of its beat so its unvoiced onset
    /// (s, t, sh...) sounds *before* the beat and the vowel lands on it. Set by
    /// the scheduler (see `preroll_frames`), not by the caller.
    #[serde(default)]
    pub preroll: f32,
    /// Coda consonant cluster: unvoiced bursts played after the vowel (the "t"
    /// in "cat", "t"+"s" in "cats").
    pub coda: Cluster,
}
impl Note {
    pub fn new(instrument: usize, frequency: f32, duration: f32, volume: f32) -> Self {
        Self {
            instrument,
            frequency,
            duration,
            volume,
            formants: None,
            onset: Cluster::default(),
            glide_from: None,
            glide_secs: 0.0,
            coda_glide: None,
            coda_locus: None,
            preroll: 0.0,
            coda: Cluster::default(),
        }
    }
    /// A sung note at `frequency` from a parsed syllable (onset cluster + vowel +
    /// optional glides + coda cluster).
    pub fn sung(
        frequency: f32,
        duration: f32,
        volume: f32,
        syllable: &crate::vocaloid::SungSyllable,
    ) -> Self {
        Self {
            instrument: 0,
            frequency,
            duration,
            volume,
            formants: Some(syllable.vowel),
            onset: syllable.onset,
            glide_from: syllable.glide_from,
            glide_secs: syllable.glide_secs,
            coda_glide: syllable.coda_glide,
            coda_locus: syllable.coda_locus,
            preroll: 0.0,
            coda: syllable.coda,
        }
    }
}

/// One step of a [`Sequence`]: a note placed on the pattern's beat grid.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Step {
    /// Where the step starts, in beats from the top of the pattern.
    pub at: f32,
    /// How long it sounds, in beats. Stays in beats until the step fires and is
    /// converted there, because the tempo belongs to the audio thread.
    pub len: f32,
    pub note: Note,
}

/// A sequence (`seq`): steps on a beat grid, played once, a counted number of
/// times, or forever, on one channel. The audio thread walks it against the
/// transport, so every pass lands on the sample clock — a looped break never
/// drifts from the bass under it, which a Lua loop calling `note` each frame
/// would.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sequence {
    /// The caller's handle. Sending the same id again swaps the pattern at the end
    /// of the current pass; `after` names another sequence by it.
    pub id: usize,
    /// Sorted by `at`. Steps sharing an `at` sound together (a chord).
    pub steps: Vec<Step>,
    /// Beats per pass.
    pub length: f32,
    /// How many passes to play. `0` = forever.
    pub loops: u32,
    pub channel: usize,
    /// Absolute transport beat to start on; `None` = now (or the end of the pass,
    /// when replacing a running sequence of the same id).
    pub at: Option<f32>,
    /// Snap the start up to the next multiple of this many beats.
    pub grid: Option<f32>,
    /// Start when the sequence with this id finishes, rather than now. A chained
    /// intro → verse → loop is a few `seq` calls with `after`.
    pub after: Option<usize>,
    /// Cut whatever is still sounding on the channel when a step fires: chopped
    /// breaks want each slice to stop the last, the way a sampler's choke group
    /// does.
    pub choke: bool,
    /// Tempo to switch the whole transport to when this sequence starts (its
    /// first beat). `None` leaves the tempo alone. A later `bpm()` still
    /// overrides it, which is what playing live wants.
    #[serde(default)]
    pub bpm: Option<f32>,
}

/// A sequence on the audio thread: where it started and how far it has got.
struct Playing {
    seq: Sequence,
    /// Transport beat of the first pass's beat 0.
    start: f64,
    pass: u32,
    /// Index of the next step to fire.
    next: usize,
    /// Chained with `after` and its predecessor is still playing.
    waiting: bool,
    /// Superseded by a newer sequence of the same id: plays out its current pass,
    /// then ends without starting anything chained to the id.
    ghost: bool,
    /// Has a `bpm` it hasn't applied yet; it does on its start beat.
    tempo_pending: bool,
    /// Notes started, and the step last reached (1-based), for `SoundState`.
    hits: u32,
    step: usize,
}

/// The transport's beat at `frame`. The tempo changes at `frame0`, where the beat
/// was `beat0`, so a tempo change carries on from the current beat rather than
/// rereading the whole run at the new tempo (which jumped every running sequence
/// forward or back).
fn beat_of(frame: u64, frame0: u64, beat0: f64, fpb: f64) -> f64 {
    beat0 + (frame as f64 - frame0 as f64) / fpb
}

/// The frame the transport reaches `beat` at the current tempo.
fn frame_of(beat: f64, frame0: u64, beat0: f64, fpb: f64) -> u64 {
    (frame0 as f64 + (beat - beat0) * fpb).max(0.0) as u64
}

impl Playing {
    fn next_beat(&self) -> f64 {
        self.start + self.pass as f64 * self.seq.length as f64 + self.seq.steps[self.next].at as f64
    }
    /// The beat this sequence's last pass ends on (only meaningful when counted).
    fn end_beat(&self) -> f64 {
        self.start + self.seq.loops as f64 * self.seq.length as f64
    }
}

/// Most sequences playing at once; the store is preallocated so starting one
/// doesn't grow it on the audio thread.
const MAX_SEQS: usize = 32;

/// Per-instrument ADSR envelope. Times are in seconds; `sustain` is a level
/// (0..1) held while the note sounds. Defaults reproduce the old fixed envelope
/// (fast attack, no decay, full sustain, short release) so untouched instruments
/// sound exactly as before.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
}
impl Default for Envelope {
    fn default() -> Self {
        Self {
            attack: 0.004,
            decay: 0.0,
            sustain: 1.0,
            release: 0.012,
        }
    }
}

/// Which segment of the ADSR a voice is currently in.
#[derive(Clone, Copy, PartialEq)]
enum EnvStage {
    Attack,
    Decay,
    Sustain,
    Release,
}

/// How far a sung voice has progressed through its coda (the consonants after
/// the vowel) once its sustain ends. `None` until note-off; then a voiced glide
/// (nasal/liquid ending), then any unvoiced bursts, then `Done` → release.
#[derive(Clone, Copy, PartialEq)]
enum CodaStage {
    None,
    Glide,
    Bursts,
    Done,
}

/// One playback channel — a "track". It owns a pool of `lanes` monophonic voice
/// slots (its polyphony: a chord uses several lanes of the *same* channel, so a
/// chord's character/effects stay consistent), plus channel-level state that
/// applies to everything sounding on it: output `gain` with an in-flight `fade`,
/// and the singing-voice character (`breath`/`vibrato`) stamped onto sung notes
/// started here. Effects live on the channel; timbre/polyphony live in its lanes.
struct Channel {
    /// Per-lane pending-note queue (a phrase/song sequences on one lane).
    queues: Vec<VecDeque<Note>>,
    /// Per-lane sounding voice.
    current: Vec<Option<Voice>>,
    /// Per-lane releasing voice (ramping down so consecutive notes don't click).
    fading: Vec<Option<Voice>>,
    /// Round-robin lane to steal when all lanes are busy.
    steal: usize,
    /// Output gain (multiplies the whole channel's mix).
    gain: f32,
    /// In-flight gain ramp (a channel-level `fade`).
    fade: Crossfade,
    fade_from: f32,
    fade_to: f32,
    /// Channel-level waveshaping distortion (`grit`); a no-op until configured.
    drive: Drive,
    /// Channel-level bitcrusher (`crsh`); a no-op until configured.
    crush: Crush,
    /// Channel-level resonant filter (`filt`); a no-op until configured.
    filter: Filter,
    /// Channel-level feedback delay (`echo`); a no-op until configured.
    echo: Echo,
    /// Channel-level reverb (`verb`); a no-op until configured.
    reverb: Reverb,
    /// Singing-voice character applied to sung notes started on this channel.
    breath: f32,
    vib_depth: f32,
    vib_rate: f32,
    /// The lane of the last sung note started here, for legato hand-over.
    last_sung: Option<usize>,
}
impl Channel {
    /// Build a channel with `lanes` polyphony slots. Takes the device
    /// `sample_rate` so the buffer-owning effects (echo, reverb) can allocate
    /// their delay lines **here**, off the audio thread — see `Echo::new`.
    fn new(lanes: usize, sample_rate: f32) -> Self {
        let lanes = lanes.max(1);
        Self {
            queues: (0..lanes).map(|_| VecDeque::new()).collect(),
            current: (0..lanes).map(|_| None).collect(),
            fading: (0..lanes).map(|_| None).collect(),
            steal: 0,
            gain: 1.0,
            fade: Crossfade::default(),
            fade_from: 1.0,
            fade_to: 1.0,
            drive: Drive::default(),
            crush: Crush::default(),
            filter: Filter::default(),
            echo: Echo::new(sample_rate),
            reverb: Reverb::new(sample_rate),
            breath: 0.0,
            vib_depth: 0.0,
            vib_rate: 5.5,
            last_sung: None,
        }
    }
    fn lanes(&self) -> usize {
        self.current.len()
    }
    /// Resize the lane pool (a config event via `attr{lanes}`, never the hot path).
    ///
    /// NOTE: these `resize_with`s allocate, and this runs on the audio thread —
    /// fine while `attr{lanes}` is a boot/config-time call, but if lanes ever
    /// become something games retune during play, preallocate a max lane pool
    /// (like `Echo`/`Reverb` do) and just move an active count instead.
    fn set_lanes(&mut self, lanes: usize) {
        let lanes = lanes.max(1);
        self.queues.resize_with(lanes, VecDeque::new);
        self.current.resize_with(lanes, || None);
        self.fading.resize_with(lanes, || None);
        if self.steal >= lanes {
            self.steal = 0;
        }
    }
    /// Pick a lane for a new note: the first fully-idle lane, else round-robin
    /// steal (the channel's polyphony cap = its lane count).
    /// The lane for a new note. A sung note goes to the lane of the syllable
    /// before it when that one has been released (it may carry its voice on):
    /// a lane starts its queued note *before* rendering its releasing voice, so
    /// the hand-over happens between samples. On another lane, the old voice
    /// could already have rendered this sample and the new one would render it
    /// again — a one-sample jump in phase and filter state, heard as a faint
    /// click at every join.
    fn lane_for(&mut self, note: &Note) -> usize {
        if note.formants.is_some() {
            if let Some(l) = self.last_sung {
                if l < self.lanes() && self.current[l].is_none() && self.queues[l].is_empty() {
                    return l;
                }
            }
        }
        self.pick_lane()
    }
    fn pick_lane(&mut self) -> usize {
        let lanes = self.lanes();
        (0..lanes)
            .find(|&l| {
                self.current[l].is_none() && self.fading[l].is_none() && self.queues[l].is_empty()
            })
            .unwrap_or_else(|| {
                let l = self.steal;
                self.steal = (self.steal + 1) % lanes;
                l
            })
    }
    /// Start a note on this frame. `pick_lane` steals a busy lane when they're all
    /// taken, and a stolen lane's queue would hold the note until its voice ends —
    /// fine for `note`, but a sequencer step that starts late is a wrong note. So
    /// the voice in the way is sent to its release instead.
    fn start_now(&mut self, note: Note) {
        let l = self.lane_for(&note);
        if let Some(v) = self.current[l].take() {
            self.fading[l] = Some(v);
        }
        self.queues[l].clear();
        self.queues[l].push_back(note);
    }
    /// Release every lane (clear queues, ramp sounding voices down): `mute`/`Stop`.
    fn release_all(&mut self) {
        for l in 0..self.lanes() {
            self.queues[l].clear();
            if let Some(v) = self.current[l].take() {
                self.fading[l] = Some(v);
            }
        }
    }
    /// App reload: silence everything and restore channel defaults (incl. the
    /// default lane count, so a new game that never calls `attr` starts clean).
    fn reset(&mut self) {
        self.set_lanes(DEFAULT_LANES);
        for q in self.queues.iter_mut() {
            q.clear();
        }
        for c in self.current.iter_mut() {
            *c = None;
        }
        for f in self.fading.iter_mut() {
            *f = None;
        }
        self.steal = 0;
        self.gain = 1.0;
        self.fade = Crossfade::default();
        self.fade_from = 1.0;
        self.fade_to = 1.0;
        self.drive.clear();
        self.crush.clear();
        self.filter.clear();
        self.echo.clear();
        self.reverb.clear();
        self.breath = 0.0;
        self.last_sung = None;
        self.vib_depth = 0.0;
        self.vib_rate = 5.5;
    }
}

/// Runtime state for one sounding note: a wrapped phase accumulator plus an ADSR
/// envelope. Kept separate from `Note` (the queued spec).
struct Voice {
    phase: f32,
    phase_inc: f32,
    instrument: usize,
    remaining: f32,
    volume: f32,
    env: f32,
    stage: EnvStage,
    /// Per-voice noise RNG state (seeded from the note so it varies per voice).
    rng: u32,
    /// Playback cursor (float index) for Sample instruments.
    sample_pos: f32,
    /// The note's frequency, kept so Sample voices can resample by pitch.
    freq: f32,
    /// Formant filters for a sung (voice) note; inactive for normal notes.
    voice_bank: FormantBank,
    /// The active consonant burst: remaining samples of band-passed noise.
    consonant_samples: u32,
    consonant_filter: Biquad,
    /// Blends the *final* onset burst's noise into the vowel (skipped mid-cluster
    /// and for coda bursts, which have no vowel to land on).
    consonant_xfade: Crossfade,
    /// Consonant bursts still to play (onset cluster before the vowel, then reused
    /// for the coda cluster after it), advanced through by `onset_i`.
    onset: Cluster,
    onset_i: usize,
    /// Whether the last burst in `onset` crossfades into the vowel (onset) or just
    /// ends (coda).
    onset_xfade_last: bool,
    /// The landed vowel formants, kept so a voiced coda can glide *from* them.
    vowel: [Formant; 3],
    /// Voiced coda ending to glide to at note-off (nasal/liquid), and the unvoiced
    /// coda bursts to play after it; `coda_stage` tracks progress.
    coda_glide: Option<[Formant; 3]>,
    coda: Cluster,
    coda_stage: CodaStage,
    /// Voice character (sung notes only): breath (aspiration noise mix) and a
    /// vibrato LFO (depth as a pitch fraction, rate in Hz, running phase).
    breath: f32,
    vib_depth: f32,
    vib_rate: f32,
    vib_phase: f32,
    /// A sung note (formant voice), for the articulation below.
    sung: bool,
    /// How much of the glottal source is sounding (0..1), moving toward
    /// `voicing_to` by `voicing_step` per sample once the bursts are done. The
    /// voice fades in after a consonant and out into a closing one instead of
    /// switching on and off.
    voicing: f32,
    voicing_to: f32,
    voicing_step: f32,
    /// Aspiration (breath through the formants) filling the gap while voicing
    /// comes in after p/t/k/h.
    asp: f32,
    /// The active burst's length and position (samples), for shaping it.
    burst_len: u32,
    burst_pos: u32,
    burst_plosive: bool,
    /// The burst ends in silence or another burst (a coda, mid-cluster), not a
    /// crossfade into the vowel, so it has to fade out on its own.
    burst_tail: bool,
    /// Pitch slide from the previous syllable (legato).
    porta_from: f32,
    porta: Crossfade,
    /// The pitch sounding right now (slide included), for the next syllable.
    cur_freq: f32,
    /// Where the vowel closes toward before an unvoiced coda.
    coda_locus: Option<[Formant; 3]>,
    /// Attack time override (seconds) for a legato start rising from the
    /// previous syllable's level; 0 = the instrument's.
    rise: f32,
}
impl Voice {
    fn from_note(note: &Note, phase_inc: f32) -> Self {
        Self {
            phase: 0.0,
            phase_inc,
            instrument: note.instrument,
            remaining: note.duration.max(0.0),
            volume: note.volume,
            env: 0.0,
            stage: EnvStage::Attack,
            rng: note.frequency.to_bits() | 1, // nonzero, varies per note
            sample_pos: 0.0,
            freq: note.frequency,
            voice_bank: FormantBank::default(),
            consonant_samples: 0,
            consonant_filter: Biquad::default(),
            consonant_xfade: Crossfade::default(),
            onset: Cluster::default(),
            onset_i: 0,
            onset_xfade_last: true,
            vowel: [Formant::default(); 3],
            coda_glide: None,
            coda: Cluster::default(),
            coda_stage: CodaStage::None,
            breath: 0.0,
            vib_depth: 0.0,
            vib_rate: 0.0,
            vib_phase: 0.0,
            sung: false,
            voicing: 1.0,
            voicing_to: 1.0,
            voicing_step: 1.0,
            asp: 0.0,
            burst_len: 0,
            burst_pos: 0,
            burst_plosive: false,
            burst_tail: false,
            porta_from: note.frequency,
            porta: Crossfade::default(),
            cur_freq: note.frequency,
            coda_locus: None,
            rise: 0.0,
        }
    }
    /// Set the voicing ramp: toward `to` over `secs`.
    fn voice_toward(&mut self, to: f32, secs: f32, sr: f32) {
        self.voicing_to = to;
        self.voicing_step = 1.0 / (secs.max(0.001) * sr);
    }
    /// Load the next queued consonant burst into the active-burst slot. The final
    /// onset burst crossfades into the vowel; mid-cluster and coda bursts don't.
    fn load_burst(&mut self, k: &Consonant, xfade_into_vowel: bool, sr: f32) {
        let total = (k.secs * sr) as u32;
        if xfade_into_vowel {
            // A hiss thins out under the vowel as it starts (up to 30ms); a stop's
            // burst is over almost at once.
            let most = if k.plosive { 0.012 } else { 0.03 };
            let xfade_secs = (k.secs * 0.5).min(most);
            let xfade_samps = (xfade_secs * sr) as u32;
            self.consonant_samples = total.saturating_sub(xfade_samps);
            self.consonant_xfade = Crossfade::new(xfade_secs, sr);
        } else {
            self.consonant_samples = total.max(1);
            self.consonant_xfade = Crossfade::default(); // done → no blend
        }
        self.consonant_filter = Biquad::bandpass(k.freq, k.q, k.gain, sr);
        self.burst_len = total.max(1);
        self.burst_pos = 0;
        self.burst_plosive = k.plosive;
        self.burst_tail = !xfade_into_vowel;
    }
    /// The active burst's amplitude shape at its current position: a stop
    /// snaps on and decays (most of it in the first third), a fricative swells
    /// in and (into silence) fades out. Square-edged noise is what made consonants
    /// sound pasted on.
    fn burst_shape(&mut self) -> f32 {
        let t = self.burst_pos as f32 / self.burst_len as f32;
        self.burst_pos = self.burst_pos.saturating_add(1);
        let smooth = |x: f32| x * x * (3.0 - 2.0 * x);
        if self.burst_plosive {
            let tail = if self.burst_tail && t > 0.7 {
                smooth(((1.0 - t) / 0.3).clamp(0.0, 1.0))
            } else {
                1.0
            };
            (-t * 3.5).exp() * tail
        } else {
            // A hiss is a breath pushed through a gap: it swells over its first
            // 40% and, ending in silence, fades over its last 40%. A flat-topped
            // block of noise is a valve opening and shutting.
            let rise = smooth((t / 0.4).min(1.0));
            let fall = if self.burst_tail {
                smooth(((1.0 - t) / 0.4).clamp(0.0, 1.0))
            } else {
                1.0
            };
            rise * fall
        }
    }
    /// Advance the coda one segment when the sustain (or a prior coda segment)
    /// runs out. Returns `true` if it set up more sound to play (a voiced glide
    /// or a burst run), `false` when the coda is finished and the voice should
    /// release. A no-op (returns `false`) for notes without a coda.
    fn advance_coda(&mut self, sr: f32) -> bool {
        loop {
            match self.coda_stage {
                CodaStage::None => self.coda_stage = CodaStage::Glide,
                CodaStage::Glide => {
                    self.coda_stage = CodaStage::Bursts;
                    if let Some(target) = self.coda_glide.take() {
                        // Glide the vowel into the nasal/liquid ending, staying tonal.
                        self.voice_bank
                            .glide_on(None, 0.08, &target, 0.0, self.freq);
                        self.remaining = 0.08;
                        return true;
                    }
                    if let Some(target) = self.coda_locus.take() {
                        // Close toward the coming stop/fricative: the formants
                        // slide to its locus while the voice dies away, so the
                        // burst lands at the end of a closing vowel.
                        let secs = self
                            .coda
                            .iter()
                            .map(|k| k.secs)
                            .sum::<f32>()
                            .clamp(0.015, 0.035);
                        self.voice_bank
                            .glide_on(None, secs, &target, 0.0, self.freq);
                        self.voice_toward(0.0, secs, sr);
                        self.asp = 0.0;
                        self.remaining = secs;
                        return true;
                    }
                }
                CodaStage::Bursts => {
                    self.coda_stage = CodaStage::Done;
                    if !self.coda.is_empty() {
                        // Reuse the onset burst machinery to play the coda bursts
                        // (no vowel to blend into → no final xfade).
                        self.onset = std::mem::take(&mut self.coda);
                        self.onset_i = 0;
                        self.onset_xfade_last = false;
                        self.consonant_samples = 0;
                        self.consonant_xfade = Crossfade::default();
                        let total: f32 = self.onset.iter().map(|k| k.secs).sum();
                        self.remaining = total.max(0.001);
                        return true;
                    }
                }
                CodaStage::Done => return false,
            }
        }
    }
    /// Advance and wrap the phase to keep f32 precision indefinitely.
    fn advance(&mut self) {
        self.phase += self.phase_inc;
        if self.phase >= TWO_PI {
            self.phase -= TWO_PI;
        }
    }
    /// Step the attack→decay→sustain portion of the envelope one sample. Release
    /// is driven separately (in the fading block) after note-off.
    fn advance_env(&mut self, env: &Envelope, sr: f32) {
        match self.stage {
            EnvStage::Attack => {
                self.env += if env.attack > 0.0 {
                    1.0 / (env.attack * sr)
                } else {
                    1.0
                };
                if self.env >= 1.0 {
                    self.env = 1.0;
                    self.stage = EnvStage::Decay;
                }
            }
            EnvStage::Decay => {
                if env.decay > 0.0 && env.sustain < 1.0 {
                    self.env -= (1.0 - env.sustain) / (env.decay * sr);
                    if self.env <= env.sustain {
                        self.env = env.sustain;
                        self.stage = EnvStage::Sustain;
                    }
                } else {
                    self.env = env.sustain;
                    self.stage = EnvStage::Sustain;
                }
            }
            EnvStage::Sustain => self.env = env.sustain,
            EnvStage::Release => {} // handled after note-off
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Instrument {
    name: usize,
    wave: WaveType,
    /// Harmonic amplitudes (Additive only); index i is harmonic (i+1).
    freqs: Vec<f32>,
    divisor: f32,
    env: Envelope,
}

impl Instrument {
    /// Additive instrument from a harmonic-amplitude table.
    pub fn additive(name: usize, freqs: Vec<f32>) -> Self {
        let divisor = Self::compute_divisor(&freqs);
        Self {
            name,
            wave: WaveType::Additive,
            freqs,
            divisor,
            env: Envelope::default(),
        }
    }
    /// Direct-waveform instrument (square/saw/triangle/pulse/noise/sine).
    pub fn oscillator(name: usize, wave: WaveType) -> Self {
        Self {
            name,
            wave,
            freqs: Vec::new(),
            divisor: 1.0,
            env: Envelope::default(),
        }
    }
    /// Sample-playback instrument, keyed to a stored sample of the same id.
    pub fn sample(name: usize) -> Self {
        Self {
            name,
            wave: WaveType::Sample(name),
            freqs: Vec::new(),
            divisor: 1.0,
            env: Envelope::default(),
        }
    }
    /// Set the envelope (builder style, used by the command layer).
    pub fn with_env(mut self, env: Envelope) -> Self {
        self.env = env;
        self
    }
    fn compute_divisor(freqs: &[f32]) -> f32 {
        let sum: f32 = freqs.iter().map(|a| a.abs()).sum();
        if sum > 0.0 {
            sum
        } else {
            1.0
        }
    }
    /// Recompute the normalisation divisor (after freqs are set by the caller).
    fn normalized(mut self) -> Self {
        self.divisor = Self::compute_divisor(&self.freqs);
        self
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum SoundCommand {
    /// Play the live input into this channel (through its effects), or stop.
    Hear(Option<usize>),
    /// Transport tempo, shared by every channel. One clock with per-channel
    /// subdivisions is what gives polyrhythm; independent tempos per channel would
    /// only give drift (see PLAN.md, sound clock).
    SetBpm(f32),
    /// Play a note at a point on the transport rather than on arrival.
    ///
    /// `at_beat` is an absolute transport beat, clamped forward to now — a command
    /// cannot land in the past. `quant`, if set, snaps that up to the next multiple
    /// of itself (1.0 = next beat, 0.25 = next sixteenth), which is what makes a
    /// trigger fired from a jittery 60Hz Lua frame land exactly on the grid.
    ///
    /// Beats are converted to frames *here*, on the audio thread, so tempo has one
    /// owner and a bpm change cannot race a scheduled note.
    PlayAt(Note, Option<usize>, f32, Option<f32>),
    /// Start (or swap in) a sequence. Backs `seq(id, steps, cfg)`.
    Sequence(Sequence),
    /// Stop a sequence by id (`None` = all). Notes already sounding ring out.
    StopSequence(Option<usize>),
    MakeInstrument(Instrument),
    /// Store a PCM sample (id, mono samples -1..1, base pitch, envelope) and
    /// register a same-id instrument that plays it.
    MakeSample(usize, Vec<f32>, f32, Envelope),
    /// Stash a disk-loaded sound in the name bank (name, mono PCM, source
    /// sample-rate). Sent by the asset loader at boot; bound later by BindSample.
    LoadSample(String, Vec<f32>, f32),
    /// Bind a name-banked sound into integer instrument slot `id`, optionally
    /// overriding its base pitch, with an envelope and the slice of the file to
    /// play (`from`, `to` as 0..1 fractions; `(0, 1)` = all of it). Backs
    /// `smpl(id, 'name', cfg?)`.
    BindSample(usize, String, Option<f32>, Envelope, (f32, f32)),
    /// Play one note. `Some(ch)` targets a channel; `None` = channel 0 (the
    /// default track). The note takes a free lane of that channel, so overlapping
    /// notes on one channel form a chord (up to its lane count).
    PlayNote(Note, Option<usize>),
    /// Queue a sequence on a single lane of a channel (`None` = channel 0).
    Chain(Vec<Note>, Option<usize>),
    /// Release a channel — all its lanes (`None` = every channel).
    Stop(Option<usize>),
    /// Release the sounding voice at `frequency` on a channel (`None` = search
    /// every channel) — a real per-note *note-off*, as opposed to `Stop`, which
    /// cuts a whole channel. Backs MIDI note-off, where a held key must sustain
    /// until released; only the first match is released, so repeated notes at the
    /// same pitch unwind one per note-off.
    ReleaseNote(Option<usize>, f32),
    /// Ramp a channel's output gain: (channel, seconds, target gain 0..1).
    FadeChannel(usize, f32, f32),
    /// Set a channel's echo (feedback delay): (channel, delay secs, feedback
    /// 0..1, wet mix). `secs <= 0` disables it.
    EchoChannel(usize, f32, f32, f32),
    /// Set a channel's resonant filter: (channel, kind or `None` = off, cutoff
    /// Hz, resonance q, sweep secs — 0 = immediate). Backs `filt`.
    FilterChannel(usize, Option<FilterKind>, f32, f32, f32),
    /// Set a channel's reverb: (channel, room/decay 0..1, damping 0..1, wet mix).
    /// `room <= 0` disables it. Backs `verb`.
    ReverbChannel(usize, f32, f32, f32),
    /// Set a channel's bitcrusher: (channel, bit depth, target sample-rate Hz).
    /// `bits <= 0` disables it. Backs `crsh`.
    CrushChannel(usize, f32, f32),
    /// Set a channel's drive/distortion: (channel, amount 0..1, curve).
    /// `amount <= 0` disables it. Backs `grit`.
    DriveChannel(usize, f32, DriveShape),
    /// Set a channel's singing-voice character for its later sung notes:
    /// (channel, breath, vibrato depth as a pitch fraction, vibrato rate Hz).
    VoiceConfig(usize, f32, f32, f32),
    /// Set per-channel polyphony lane counts: entry i sets channel i (`attr{lanes}`).
    SetLanes(Vec<usize>),
    /// Drop all user instruments/samples and silence every voice (app reload).
    Reset,
}

/// Loudness-match a sample buffer in place. Samples arrive at arbitrary
/// amplitude, so we scale toward a target RMS (perceived loudness) while
/// clamping the gain so the peak can't clip. Decaying one-shots (mostly quiet)
/// end up peak-limited — the loudest safe level — while sustained buffers hit
/// the RMS target. The result is comparable in loudness to the oscillators,
/// which run near full scale.
fn normalize_pcm(pcm: &mut [f32]) {
    let mut peak = 0.0f32;
    let mut sum_sq = 0.0f64;
    for &s in pcm.iter() {
        peak = peak.max(s.abs());
        sum_sq += (s as f64) * (s as f64);
    }
    if peak <= 0.0 {
        return; // silent buffer, nothing to scale
    }
    let rms = (sum_sq / pcm.len() as f64).sqrt() as f32;
    const TARGET_RMS: f32 = 0.4; // ~ a mid-loud oscillator
    const PEAK_CEIL: f32 = 0.98; // headroom against clipping
    let gain = if rms > 0.0 {
        (TARGET_RMS / rms).min(PEAK_CEIL / peak)
    } else {
        PEAK_CEIL / peak
    };
    for s in pcm.iter_mut() {
        *s *= gain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pull `n` samples from a fresh mixer and return the peak amplitude.
    fn peak_of(cmds: Vec<SoundCommand>, n: usize) -> f32 {
        let (tx, rx) = channel::<SoundCommand>();
        for c in cmds {
            tx.send(c).unwrap();
        }
        let mut mixer = make_mixer_boxed(48000.0, rx);
        let mut peak = 0.0f32;
        for _ in 0..n {
            peak = peak.max(mixer().abs());
        }
        peak
    }

    /// Step the mixer and report the first sample index at which it makes sound.
    /// The point of the transport is *when* a note starts, so a peak test cannot
    /// check it — this can.
    fn first_sound_at(cmds: Vec<SoundCommand>, n: usize) -> Option<usize> {
        let (tx, rx) = channel::<SoundCommand>();
        for c in cmds {
            tx.send(c).unwrap();
        }
        let mut mixer = make_mixer_boxed(48000.0, rx);
        (0..n).find(|_| mixer().abs() > 0.001)
    }

    /// A scheduled note starts on the frame its beat lands on, not when the command
    /// arrived. At 120bpm a beat is 24000 frames, so beat 1 is frame 24000.
    #[test]
    fn a_scheduled_note_starts_on_its_beat() {
        let at = first_sound_at(
            vec![
                SoundCommand::SetBpm(120.0),
                SoundCommand::PlayAt(Note::new(0, 440.0, 0.5, 1.0), None, 1.0, None),
            ],
            48000,
        )
        .expect("scheduled note never sounded");
        // Allowing a few frames: the voice's attack ramp has to clear the threshold.
        assert!(
            (23_990..=24_100).contains(&at),
            "expected the note at ~frame 24000 (beat 1 at 120bpm), got {}",
            at
        );
    }

    /// Tempo is read on the audio thread, so the same beat means a different frame
    /// at a different bpm — 240bpm halves it.
    #[test]
    fn tempo_scales_the_schedule() {
        let at = first_sound_at(
            vec![
                SoundCommand::SetBpm(240.0),
                SoundCommand::PlayAt(Note::new(0, 440.0, 0.5, 1.0), None, 1.0, None),
            ],
            48000,
        )
        .expect("scheduled note never sounded");
        assert!(
            (11_990..=12_100).contains(&at),
            "expected ~frame 12000 (beat 1 at 240bpm), got {}",
            at
        );
    }

    /// Quantising is the point of the whole thing: a trigger fired at an arbitrary
    /// moment — as a 60Hz game loop does — must still land on the grid. Beat 0 with a
    /// one-beat grid snaps to the next whole beat.
    #[test]
    fn quantise_snaps_a_late_trigger_onto_the_grid() {
        let at = first_sound_at(
            vec![
                SoundCommand::SetBpm(120.0),
                SoundCommand::PlayAt(Note::new(0, 440.0, 0.5, 1.0), None, 0.0, Some(1.0)),
            ],
            48000,
        )
        .expect("scheduled note never sounded");
        // Frame 0 is exactly on the grid, so "next beat" is beat 0 itself.
        assert!(
            at < 100,
            "expected an immediate start on the grid, got {}",
            at
        );
    }

    /// A note scheduled for a beat already gone must not be dropped or fire in the
    /// past — it plays now.
    #[test]
    fn a_past_beat_plays_immediately() {
        let at = first_sound_at(
            vec![
                SoundCommand::SetBpm(120.0),
                SoundCommand::PlayAt(Note::new(0, 440.0, 0.5, 1.0), None, -5.0, None),
            ],
            4800,
        )
        .expect("a past-dated note was dropped");
        assert!(at < 100, "expected an immediate start, got {}", at);
    }

    /// Frames (at 48kHz) where sound starts after a stretch of silence: one entry
    /// per note a sequence fired, as long as the notes are shorter than the gaps.
    fn onsets(cmds: Vec<SoundCommand>, n: usize) -> Vec<usize> {
        let (tx, rx) = channel::<SoundCommand>();
        for c in cmds {
            tx.send(c).unwrap();
        }
        let mut mixer = make_mixer_boxed(48000.0, rx);
        let mut out = Vec::new();
        let mut quiet = 1000;
        for i in 0..n {
            if mixer().abs() > 0.001 {
                if quiet >= 1000 {
                    out.push(i);
                }
                quiet = 0;
            } else {
                quiet += 1;
            }
        }
        out
    }

    fn seq_of(id: usize, beats: &[f32], loops: u32, after: Option<usize>) -> Sequence {
        let mut at = 0.0;
        let mut steps = Vec::new();
        for &b in beats {
            steps.push(Step {
                at,
                len: 0.1,
                note: Note::new(0, 440.0, 0.0, 1.0),
            });
            at += b;
        }
        Sequence {
            id,
            steps,
            length: at,
            loops,
            channel: 0,
            at: None,
            grid: None,
            after,
            choke: false,
            bpm: None,
        }
    }

    /// Like `onsets`, with commands sent part-way through, at the given frames.
    fn onsets_with(
        cmds: Vec<SoundCommand>,
        mut later: Vec<(usize, SoundCommand)>,
        n: usize,
    ) -> Vec<usize> {
        let (tx, rx) = channel::<SoundCommand>();
        for c in cmds {
            tx.send(c).unwrap();
        }
        later.reverse();
        let mut mixer = make_mixer_boxed(48000.0, rx);
        let mut out = Vec::new();
        let mut quiet = 1000;
        for i in 0..n {
            while later.last().is_some_and(|(f, _)| *f == i) {
                tx.send(later.pop().unwrap().1).unwrap();
            }
            if mixer().abs() > 0.001 {
                if quiet >= 1000 {
                    out.push(i);
                }
                quiet = 0;
            } else {
                quiet += 1;
            }
        }
        out
    }

    fn near(hits: &[usize], want: &[usize]) -> bool {
        hits.len() == want.len() && hits.iter().zip(want).all(|(&h, &w)| h >= w && h < w + 100)
    }

    /// `hear`: input written into the live ring plays out of its channel at the
    /// output rate (a 44.1kHz tone comes out at its own pitch at 48kHz), shows in
    /// the snapshot, goes through the channel's gain, and stops on `Hear(None)`.
    #[test]
    fn live_input_plays_through_its_channel() {
        let (tx, rx) = channel::<SoundCommand>();
        let live = Arc::new(LiveIn::new());
        live.set_rate(44100.0);
        let st = Arc::new(Mutex::new(SoundState::default()));
        let mut mixer = make_mixer(48000.0, rx, Some(st.clone()), Some(live.clone()));
        let tone = |live: &LiveIn, from: usize, n: usize| {
            for i in from..from + n {
                live.push((i as f32 * 330.0 / 44100.0 * TWO_PI).sin() * 0.2);
            }
        };
        // A device delivers in blocks: ~10ms of input per 10ms of output.
        let mut fed = 0;
        let mut run = |mixer: &mut dyn FnMut() -> f32, ms: usize, fed: &mut usize| {
            let mut out = Vec::new();
            for _ in 0..ms / 10 {
                tone(&live, *fed, 441);
                *fed += 441;
                for _ in 0..480 {
                    out.push(mixer());
                }
            }
            out
        };
        let quiet = run(&mut mixer, 200, &mut fed);
        assert!(quiet.iter().all(|v| v.abs() < 1e-6), "plays before hear");
        tx.send(SoundCommand::Hear(Some(4))).unwrap();
        let out = run(&mut mixer, 500, &mut fed);
        let tail = &out[out.len() - 9600..];
        let peak = tail.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.1, "live input quiet: {}", peak);
        // Pitch by zero crossings over the last 0.2s: 330Hz = 66 rising.
        let rising = tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((64..=68).contains(&rising), "pitch off: {} crossings", rising);
        let s = st.lock().unwrap().clone();
        assert_eq!(s.live, Some(4));
        assert!(s.mic > 0.1 && s.peaks[4] > 0.05, "{} {:?}", s.mic, s.peaks);
        // Through the channel: its gain silences it.
        tx.send(SoundCommand::FadeChannel(4, 0.0, 0.0)).unwrap();
        let out = run(&mut mixer, 100, &mut fed);
        assert!(out[480..].iter().all(|v| v.abs() < 1e-4), "ignored channel gain");
        tx.send(SoundCommand::FadeChannel(4, 0.0, 1.0)).unwrap();
        tx.send(SoundCommand::Hear(None)).unwrap();
        let out = run(&mut mixer, 100, &mut fed);
        assert!(out.iter().all(|v| v.abs() < 1e-4), "still playing after stop");
    }

    /// The mixer's snapshot follows a running sequence: its pass, phase and hit
    /// count, the voice it started, and the channel's level.
    #[test]
    fn the_snapshot_follows_a_sequence() {
        let (tx, rx) = channel::<SoundCommand>();
        tx.send(SoundCommand::SetBpm(120.0)).unwrap();
        let mut sq = seq_of(5, &[1.0, 1.0], 0, None);
        sq.channel = 3;
        tx.send(SoundCommand::Sequence(sq)).unwrap();
        let st = Arc::new(Mutex::new(SoundState::default()));
        let mut mixer = make_mixer(48000.0, rx, Some(st.clone()), None);
        // 1.05 beats in: the second step (beat 1) is sounding (its notes are
        // 0.1 beats long).
        for _ in 0..25200 {
            mixer();
        }
        let s = st.lock().unwrap().clone();
        assert!((s.beat - 1.05).abs() < 0.02, "beat {}", s.beat);
        assert_eq!(s.bpm, 120.0);
        assert_eq!(s.seqs.len(), 1);
        let q = s.seqs[0];
        assert_eq!(
            (q.id, q.channel, q.pass, q.loops, q.step, q.hits, q.state),
            (5, 3, 0, 0, 2, 2, 0)
        );
        assert!((q.phase - 1.05).abs() < 0.02 && q.length == 2.0, "{:?}", q);
        assert!(
            s.voices.iter().any(|v| v.channel == 3 && v.freq == 440.0),
            "{:?}",
            s.voices
        );
        assert!(s.peaks[3] > 0.01 && s.peaks[0] == 0.0, "{:?}", s.peaks);
        // Into the second pass: the pass counts and the phase wraps.
        for _ in 0..48000 {
            mixer();
        }
        let q = st.lock().unwrap().seqs[0];
        assert_eq!((q.pass, q.hits), (1, 4), "{:?}", q);
        assert!((q.phase - 1.05).abs() < 0.02, "{:?}", q);
    }

    /// A tempo change mid-sequence carries on from the current beat. It used to
    /// reread the whole run at the new tempo: speeding up jumped the beat ahead
    /// and fired every step in between at once.
    #[test]
    fn speeding_up_carries_on_from_the_beat() {
        // 120bpm (24000 frames a beat) to 240 at beat 2.5: beat 3 is half a
        // beat (12000 frames at 240) later.
        let hits = onsets_with(
            vec![
                SoundCommand::SetBpm(120.0),
                SoundCommand::Sequence(seq_of(1, &[1.0], 0, None)),
            ],
            vec![(60000, SoundCommand::SetBpm(240.0))],
            96000,
        );
        assert!(
            near(&hits, &[0, 24000, 48000, 66000, 78000, 90000]),
            "got {:?}",
            hits
        );
    }

    /// Slowing down didn't stall the sequence until the run caught up.
    #[test]
    fn slowing_down_carries_on_from_the_beat() {
        // 240bpm to 120 at beat 2.5 (frame 30000): beat 3 is 12000 frames on.
        let hits = onsets_with(
            vec![
                SoundCommand::SetBpm(240.0),
                SoundCommand::Sequence(seq_of(1, &[1.0], 0, None)),
            ],
            vec![(30000, SoundCommand::SetBpm(120.0))],
            80000,
        );
        assert!(
            near(&hits, &[0, 12000, 24000, 42000, 66000]),
            "got {:?}",
            hits
        );
    }

    /// A sequence with a `bpm` sets the tempo on its first beat; one without
    /// leaves whatever tempo it finds.
    #[test]
    fn a_sequence_tempo_starts_with_the_sequence() {
        let mut fast = seq_of(2, &[1.0], 2, Some(1));
        fast.bpm = Some(240.0);
        let hits = onsets(
            vec![
                SoundCommand::SetBpm(120.0),
                SoundCommand::Sequence(seq_of(1, &[1.0], 2, None)),
                SoundCommand::Sequence(fast),
                SoundCommand::Sequence(seq_of(3, &[1.0], 2, Some(2))),
            ],
            100000,
        );
        // 2 beats at 120, then 4 at 240 (2 with its own tempo, 2 inheriting it).
        assert!(
            near(&hits, &[0, 24000, 48000, 60000, 72000, 84000]),
            "got {:?}",
            hits
        );
    }

    /// A `bpm()` while a sequence with its own tempo plays overrides it.
    #[test]
    fn a_live_tempo_change_overrides_a_sequence_tempo() {
        let mut fast = seq_of(1, &[1.0], 0, None);
        fast.bpm = Some(240.0);
        let hits = onsets_with(
            vec![SoundCommand::SetBpm(120.0), SoundCommand::Sequence(fast)],
            vec![(30000, SoundCommand::SetBpm(120.0))],
            80000,
        );
        assert!(
            near(&hits, &[0, 12000, 24000, 42000, 66000]),
            "got {:?}",
            hits
        );
    }

    /// A counted loop plays its pattern that many times, each pass on the beat,
    /// and then stops. 120bpm: a beat is 24000 frames.
    #[test]
    fn a_counted_sequence_loops_then_stops() {
        let hits = onsets(
            vec![
                SoundCommand::SetBpm(120.0),
                SoundCommand::Sequence(seq_of(1, &[1.0, 1.0], 3, None)),
            ],
            48000 * 4,
        );
        assert_eq!(hits.len(), 6, "2 steps x 3 passes, got {:?}", hits);
        for (k, &h) in hits.iter().enumerate() {
            let want = k * 24000;
            assert!(
                h >= want && h < want + 100,
                "hit {} at {}, want ~{}",
                k,
                h,
                want
            );
        }
    }

    /// `after` starts a sequence on the beat its predecessor's last pass ends.
    #[test]
    fn a_chained_sequence_starts_when_the_first_ends() {
        let hits = onsets(
            vec![
                SoundCommand::SetBpm(120.0),
                SoundCommand::Sequence(seq_of(1, &[1.0], 2, None)),
                SoundCommand::Sequence(seq_of(2, &[1.0], 1, Some(1))),
            ],
            48000 * 3,
        );
        assert_eq!(hits.len(), 3, "got {:?}", hits);
        assert!(
            (48000..48100).contains(&hits[2]),
            "chained start at {}",
            hits[2]
        );
    }

    /// An infinite loop keeps going until stopped.
    #[test]
    fn a_forever_sequence_stops_on_request() {
        let (tx, rx) = channel::<SoundCommand>();
        tx.send(SoundCommand::SetBpm(240.0)).unwrap();
        tx.send(SoundCommand::Sequence(seq_of(7, &[1.0], 0, None)))
            .unwrap();
        let mut mixer = make_mixer_boxed(48000.0, rx);
        let mut loud_late = 0.0f32;
        for i in 0..48000 * 2 {
            let v = mixer().abs();
            if i > 48000 + 2000 {
                loud_late = loud_late.max(v);
            }
        }
        assert!(loud_late > 0.01, "forever loop went quiet");
        tx.send(SoundCommand::StopSequence(Some(7))).unwrap();
        let mut after = 0.0f32;
        for i in 0..48000 {
            let v = mixer().abs();
            if i > 6000 {
                after = after.max(v);
            }
        }
        assert!(after < 0.001, "stopped loop still sounding: {}", after);
    }

    /// A bound slice plays only its part of the file: a slice of the silent half
    /// is silent.
    #[test]
    fn a_sample_slice_plays_only_its_range() {
        let mut pcm = vec![0.0f32; 8000];
        for (i, s) in pcm.iter_mut().enumerate().take(4000) {
            *s = (i as f32 * 0.05).sin();
        }
        let peak = peak_of(
            vec![
                SoundCommand::LoadSample("half".into(), pcm, 48000.0),
                SoundCommand::BindSample(3, "half".into(), None, Envelope::default(), (0.5, 1.0)),
                SoundCommand::PlayNote(Note::new(3, 440.0, 1.0, 1.0), None),
            ],
            8000,
        );
        assert!(peak < 0.001, "silent slice made sound: {}", peak);
    }

    /// The most basic contract there is: `note()` must make sound. Guards the
    /// whole chain (channel/lane allocation, envelope, oscillator, effect chain,
    /// master limiter) against silent regressions.
    #[test]
    fn plain_note_makes_sound() {
        let peak = peak_of(
            vec![SoundCommand::PlayNote(Note::new(0, 440.0, 1.0, 1.0), None)],
            4800, // 100ms
        );
        assert!(peak > 0.01, "expected signal, got peak {}", peak);
    }

    /// Explicit channels must sound too (the default is channel 0).
    #[test]
    fn note_on_explicit_channel_makes_sound() {
        let peak = peak_of(
            vec![SoundCommand::PlayNote(
                Note::new(0, 440.0, 1.0, 1.0),
                Some(3),
            )],
            4800,
        );
        assert!(peak > 0.01, "expected signal, got peak {}", peak);
    }

    /// A decaying sine, standing in for a loaded ogg.
    fn fake_pcm(n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = i as f32 / n as f32;
                (i as f32 * 0.06).sin() * (1.0 - t)
            })
            .collect()
    }

    /// What the `sounder` piano actually does: bind a loaded sound into a slot and
    /// play notes through it on an explicit channel. Covers the sampler path, which
    /// the oscillator tests above don't touch.
    #[test]
    fn bound_sample_makes_sound() {
        let peak = peak_of(
            vec![
                SoundCommand::LoadSample("tone".into(), fake_pcm(22050), 44100.0),
                SoundCommand::BindSample(2, "tone".into(), None, Envelope::default(), (0.0, 1.0)),
                SoundCommand::PlayNote(Note::new(2, 440.0, 0.5, 1.0), Some(2)),
            ],
            4800,
        );
        assert!(peak > 0.01, "expected signal, got peak {}", peak);
    }

    /// Same, but with the bitcrush the piano applies to that channel. Extreme
    /// settings must still pass signal, not mute it.
    #[test]
    fn crushed_channel_still_makes_sound() {
        let peak = peak_of(
            vec![
                SoundCommand::LoadSample("tone".into(), fake_pcm(22050), 44100.0),
                SoundCommand::BindSample(2, "tone".into(), None, Envelope::default(), (0.0, 1.0)),
                SoundCommand::CrushChannel(2, 4.0, 600.0),
                SoundCommand::PlayNote(Note::new(2, 440.0, 0.5, 1.0), Some(2)),
            ],
            4800,
        );
        assert!(peak > 0.01, "expected signal, got peak {}", peak);
    }

    /// A reload sends Reset before the new app configures anything; notes after it
    /// must still sound.
    #[test]
    fn note_after_reset_makes_sound() {
        let peak = peak_of(
            vec![
                SoundCommand::Reset,
                SoundCommand::PlayNote(Note::new(0, 440.0, 1.0, 1.0), Some(2)),
            ],
            4800,
        );
        assert!(peak > 0.01, "expected signal, got peak {}", peak);
    }

    /// A sung note must sound, including its consonants. The onset/coda clusters
    /// went from `Vec` to a fixed-size `Cluster` to keep the audio thread away from
    /// the allocator, and nothing else covered the singing path — "sun" exercises an
    /// unvoiced onset burst, a vowel, and a voiced coda glide in one note.
    #[test]
    fn sung_note_makes_sound() {
        let syllable = crate::vocaloid::parse_syllable("sun");
        assert!(!syllable.onset.is_empty(), "expected an /s/ onset burst");
        let peak = peak_of(
            vec![SoundCommand::PlayNote(
                Note::sung(220.0, 1.0, 1.0, &syllable),
                None,
            )],
            9600, // 200ms — long enough to get past the onset into the vowel
        );
        assert!(peak > 0.01, "expected signal, got peak {}", peak);
    }

    /// A cluster longer than `Cluster::MAX` must truncate, not panic or corrupt:
    /// the voice indexes bursts by position, so an over-long word has to stay
    /// in bounds. "strengths" is the nastiest thing English offers here.
    #[test]
    fn overlong_cluster_truncates_and_still_sounds() {
        let syllable = crate::vocaloid::parse_syllable("strengths");
        assert!(
            syllable.onset.len() <= Cluster::MAX && syllable.coda.len() <= Cluster::MAX,
            "clusters must be capped at {}",
            Cluster::MAX
        );
        let peak = peak_of(
            vec![SoundCommand::PlayNote(
                Note::sung(220.0, 1.0, 1.0, &syllable),
                None,
            )],
            9600,
        );
        assert!(peak > 0.01, "expected signal, got peak {}", peak);
    }

    /// Render a sung syllable on its own and return the samples.
    fn sing_alone(syl: &str, hz: f32, secs: f32, n: usize) -> Vec<f32> {
        let (tx, rx) = channel::<SoundCommand>();
        let s = crate::vocaloid::parse_syllable(syl);
        tx.send(SoundCommand::PlayNote(
            Note::sung(hz, secs, 1.0, &s),
            Some(1),
        ))
        .unwrap();
        let mut mixer = make_mixer_boxed(48000.0, rx);
        (0..n).map(|_| mixer()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Every vowel at every pitch comes out equally loud. Before the bank was
    /// levelled, /u/ was 10× louder at 330 Hz than at 520 Hz, so a melody pumped
    /// and its high notes went quiet enough for the consonants and breath to
    /// read as a whisper.
    #[test]
    fn vowels_are_equally_loud_at_any_pitch() {
        let mut levels = Vec::new();
        for v in ["a", "ee", "oo", "o", "ae", "uh"] {
            for hz in [130.0, 220.0, 330.0, 520.0, 700.0] {
                let x = sing_alone(v, hz, 0.6, 24000);
                levels.push((v, hz, rms(&x[9600..24000])));
            }
        }
        let lo = levels.iter().map(|l| l.2).fold(f32::MAX, f32::min);
        let hi = levels.iter().map(|l| l.2).fold(0.0, f32::max);
        assert!(lo > 0.01, "a vowel went silent: {:?}", levels);
        assert!(
            hi / lo < 1.2,
            "vowel levels spread {:.2}x: {:?}",
            hi / lo,
            levels
        );
    }

    /// A consonant is quieter than the vowel it leads into (real speech puts an
    /// /s/ 10–15 dB down). At equal loudness every syllable starts with a hiss.
    #[test]
    fn consonants_sit_under_the_vowel() {
        for c in ["s", "f", "h", "t", "k", "p", "j", "sh"] {
            let x = sing_alone(&format!("{}a", c), 220.0, 0.4, 19200);
            let burst = rms(&x[..480]);
            let vowel = rms(&x[9600..16800]);
            assert!(
                burst < vowel * 0.45,
                "'{}' burst {:.3} vs vowel {:.3}",
                c,
                burst,
                vowel
            );
        }
    }

    /// Sing syllables at (start, length, hz), 60bpm so beats are seconds.
    fn sing_phrase(sylls: &[(&str, f32, f32, f32)], n: usize) -> Vec<f32> {
        let (tx, rx) = channel::<SoundCommand>();
        tx.send(SoundCommand::SetBpm(60.0)).unwrap();
        for (sy, at, len, hz) in sylls {
            let s = crate::vocaloid::parse_syllable(sy);
            tx.send(SoundCommand::PlayAt(
                Note::sung(*hz, *len, 1.0, &s),
                Some(1),
                *at,
                None,
            ))
            .unwrap();
        }
        let mut mixer = make_mixer_boxed(48000.0, rx);
        (0..n).map(|_| mixer()).collect()
    }

    /// How periodic a stretch is: its best normalised correlation with itself
    /// shifted by a pitch period (150-600 Hz). One voice scores near 1; two
    /// voices at different pitches sounding together score far lower.
    fn periodicity(f: &[f32]) -> f32 {
        let mut best = 0.0f32;
        for lag in 80..320 {
            let (a, b) = (&f[..f.len() - lag], &f[lag..]);
            let ab: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let aa: f32 = a.iter().map(|x| x * x).sum();
            let bb: f32 = b.iter().map(|x| x * x).sum();
            if aa > 0.0 && bb > 0.0 {
                best = best.max(ab / (aa * bb).sqrt());
            }
        }
        best
    }

    /// Two voiced syllables in a row are one continuous voice: the second takes
    /// over the first (phase, filters, a pitch slide) instead of a new beep
    /// starting while the old one dies away. Without the hand-over the join
    /// is two pitches at once and periodicity falls to ~0.6; with it, ~0.92+.
    #[test]
    fn voiced_syllables_run_together() {
        let x = sing_phrase(
            &[("la", 0.0, 0.092, 300.0), ("lo", 0.1, 0.092, 260.0)],
            9600,
        );
        let worst = (4600..6200)
            .step_by(160)
            .map(|i| periodicity(&x[i..i + 480]))
            .fold(1.0f32, f32::min);
        assert!(worst > 0.85, "join periodicity fell to {:.2}", worst);
    }

    /// A consonant that ends a word fades out instead of cutting to silence.
    #[test]
    fn a_final_hiss_fades_out() {
        let x = sing_phrase(&[("yes", 0.0, 0.3, 220.0)], 24000);
        let last = x.iter().rposition(|v| v.abs() > 1e-4).unwrap();
        let tail = rms(&x[last - 96..last]);
        let body = rms(&x[last - 2400..last - 1200]);
        assert!(
            tail < body * 0.25,
            "hiss ends at {:.3} (body {:.3})",
            tail,
            body
        );
    }

    /// A note-off doesn't play the voice twice in one sample. Releasing used to
    /// move the voice to `fading` and then render `fading` in the same sample:
    /// one sample at double level, a faint click at the end of every note.
    #[test]
    fn note_off_has_no_spike() {
        let x = sing_phrase(&[("a", 0.0, 0.07, 330.0)], 7200);
        // How far a sample sticks out from the line through its neighbours.
        let spike = |i: usize| (x[i] - (x[i - 1] + x[i + 1]) * 0.5).abs();
        let steady = (1000..3000).map(spike).fold(0.0f32, f32::max);
        let off = (3200..3500).map(spike).fold(0.0f32, f32::max);
        assert!(
            off < steady * 1.5,
            "note-off spike {:.4} vs steady {:.4}",
            off,
            steady
        );
    }

    /// Carrying the voice on to a new pitch doesn't step the filters or the
    /// level: the formants glide on from exactly where they were. (Refitting
    /// the starting shape to the new pitch made a one-sample spike per join.)
    #[test]
    fn pitch_change_hand_over_is_smooth() {
        let x = sing_phrase(&[("a", 0.0, 0.07, 330.0), ("a", 0.076, 0.07, 390.0)], 9600);
        let spike = |i: usize| (x[i] - (x[i - 1] + x[i + 1]) * 0.5).abs();
        let steady = (1000..3000).map(spike).fold(0.0f32, f32::max);
        let join = (3500..4000).map(spike).fold(0.0f32, f32::max);
        assert!(
            join < steady * 1.5,
            "hand-over spike {:.4} vs steady {:.4}",
            join,
            steady
        );
    }

    /// A sung onset consonant starts ahead of the beat so the vowel lands on it:
    /// "sa" on beat 0.2s hisses before 0.2s and is voicing by 0.215s. Squeezed
    /// into the note instead, a short syllable's s was a ~20ms click.
    #[test]
    fn onset_consonant_starts_before_the_beat() {
        let x = sing_phrase(&[("sa", 0.2, 0.12, 220.0)], 19200);
        let before = rms(&x[7440..9360]); // 155..195ms
        assert!(
            before > 0.002,
            "nothing before the beat (rms {:.4})",
            before
        );
        let vowel = periodicity(&x[10320..11280]); // 215..235ms
        assert!(
            vowel > 0.85,
            "vowel not voicing just after the beat ({:.2})",
            vowel
        );
    }
}
