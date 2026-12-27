//! Finds the audio stream, decodes it and plays it: all inside this process.
use anyhow::{anyhow, bail, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde_json::{json, Value};
use crate::{
    api,
    audio::{self, Opus, Resampler},
    online, stats, store,
};
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_OPUS},
    errors::Error as MediaError,
    formats::{FormatOptions, FormatReader, Packet, SeekMode, SeekTo},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
    units::Time,
};

pub const SPECTRUM_SIZE: usize = 2048;
const BUFFER_SECONDS: usize = 4;

#[derive(Default)]
struct Shared {
    buffer: Mutex<VecDeque<f32>>, // stereo, interleaved
    recent: Mutex<VecDeque<f32>>, // mono, what was just heard
    generation: AtomicU64,        // bumps on every new track or seek
    frames_played: AtomicU64,
    secs: AtomicU32, // length of the current song, 0 while unknown
    volume: AtomicU32, // percent
    decoded_all: AtomicBool,
    got_audio: AtomicBool,
    finished: AtomicBool,
    device_lost: AtomicBool,
    error: Mutex<Option<String>>,
}

#[derive(Clone)]
struct Source {
    url: String,
    /// "webm" (Opus) or "m4a" (AAC).
    kind: &'static str,
    secs: u32,
    agent: String,
    at: Instant,
}

type Cache = Arc<Mutex<HashMap<String, Source>>>;

pub struct Player {
    shared: Arc<Shared>,
    cache: Cache,
    stream: cpal::Stream,
    pub rate: u32,
    current: Option<String>,
    offset: f64,
    pub paused: bool,
}

fn open_output(shared: Arc<Shared>) -> Result<(cpal::Stream, u32)> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| anyhow!("no audio output device"))?;
    let supported = device.default_output_config()?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let stream = match format {
        cpal::SampleFormat::F32 => build::<f32>(&device, &config, shared)?,
        cpal::SampleFormat::I16 => build::<i16>(&device, &config, shared)?,
        cpal::SampleFormat::I32 => build::<i32>(&device, &config, shared)?,
        cpal::SampleFormat::U16 => build::<u16>(&device, &config, shared)?,
        other => bail!("unsupported audio format {other:?}"),
    };
    Ok((stream, config.sample_rate.0))
}

fn build<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: Arc<Shared>,
) -> Result<cpal::Stream> {
    let channels = config.channels as usize;
    let lost = shared.clone();
    Ok(device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            let volume = shared.volume.load(SeqCst) as f32 / 100.0;
            let gain = volume * volume; // closer to how loudness is heard
            let mut buffer = shared.buffer.lock().unwrap();
            let mut recent = shared.recent.lock().unwrap();
            let mut played = 0;
            for frame in out.chunks_mut(channels) {
                let (l, r) = if buffer.len() >= 2 {
                    played += 1;
                    let l = buffer.pop_front().unwrap_or(0.0);
                    let r = buffer.pop_front().unwrap_or(0.0);
                    recent.push_back((l + r) * 0.5);
                    (l, r)
                } else {
                    (0.0, 0.0)
                };
                for (i, sample) in frame.iter_mut().enumerate() {
                    let v = match (channels, i) {
                        (1, _) => (l + r) * 0.5,
                        (_, 0) => l,
                        (_, 1) => r,
                        _ => 0.0,
                    };
                    *sample = T::from_sample(v * gain);
                }
            }
            let excess = recent.len().saturating_sub(SPECTRUM_SIZE);
            recent.drain(..excess);
            shared.frames_played.fetch_add(played, SeqCst);
            if buffer.len() < 2 && shared.decoded_all.swap(false, SeqCst) {
                shared.finished.store(true, SeqCst);
            }
        },
        move |_| lost.device_lost.store(true, SeqCst),
        None,
    )?)
}

/// One connection pool for everything, so later requests skip the handshake.
fn http() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build())
}

/// YouTube wants to see an anonymous visitor id; one lasts the whole run.
static VISITOR: Mutex<Option<String>> = Mutex::new(None);

fn visitor() -> Result<String> {
    let mut slot = VISITOR.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = slot.as_ref() {
        return Ok(v.clone());
    }
    let page = http()
        .get("https://www.youtube.com/sw.js_data")
        .timeout(Duration::from_secs(5))
        .call()?
        .into_string()?;
    stats::downloaded(page.len());
    let found = page
        .split('"')
        .find(|p| p.len() > 22 && p.starts_with("Cg"))
        .ok_or_else(|| anyhow!("no visitor id"))?;
    *slot = Some(found.to_string());
    Ok(found.to_string())
}

/// Who we ask YouTube's player API as: (app name, version, user agent, device).
/// Both answer with plain audio links. Undocumented, so this may need updating one day.
const CLIENTS: [(&str, &str, &str, &str); 2] = [
    // The Vision Pro app: nearly every song.
    ("VISIONOS", "0.1", api::UA, r#"{"deviceMake":"Apple","deviceModel":"RealityDevice14,1","osName":"visionOS","osVersion":"1.3.21O771"}"#),
    // The kids app: the children's songs the first one refuses.
    (
        "ANDROID_KIDS",
        "9.20.1",
        "com.google.android.apps.youtube.kids/9.20.1 (Linux; U; Android 11) gzip",
        r#"{"androidSdkVersion":30,"osName":"Android","osVersion":"11"}"#,
    ),
];

/// Ask YouTube for a direct audio link (about 0.1 s).
fn direct(id: &str) -> Result<Source> {
    let mut failure = anyhow!("no direct link");
    for client in CLIENTS {
        match ask(id, client) {
            Ok(source) => return Ok(source),
            Err(e) => failure = e,
        }
    }
    Err(failure)
}

fn ask(id: &str, (name, version, agent, device): (&str, &str, &str, &str)) -> Result<Source> {
    let visitor = visitor()?;
    let mut client: Value = serde_json::from_str(device)?;
    client["clientName"] = name.into();
    client["clientVersion"] = version.into();
    client["hl"] = "en".into();
    client["visitorData"] = visitor.clone().into();
    let answer = http()
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .timeout(Duration::from_secs(5))
        .set("User-Agent", agent)
        .set("X-Goog-Visitor-Id", &visitor)
        .send_json(json!({
            "videoId": id,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": { "client": client },
        }))?
        .into_string()?;
    stats::downloaded(answer.len());
    let answer: Value = serde_json::from_str(&answer)?;
    // Opus 160k is what YouTube's own web player uses; AAC 128k if a song lacks it.
    let formats = answer["streamingData"]["adaptiveFormats"].as_array();
    let pick = |itag: u64| formats.and_then(|all| all.iter().find(|f| f["itag"] == itag && f["url"].is_string()));
    let (audio, kind) = pick(251)
        .map(|f| (f, "webm"))
        .or_else(|| pick(140).map(|f| (f, "m4a")))
        .ok_or_else(|| anyhow!("no direct audio"))?;
    let url = audio["url"].as_str().ok_or_else(|| anyhow!("no direct link"))?;
    let len: u64 = audio["contentLength"].as_str().and_then(|n| n.parse().ok()).unwrap_or(0);
    // Some links stop partway through: make sure the very end is served.
    let end = http()
        .get(url)
        .timeout(Duration::from_secs(5))
        .set("User-Agent", agent)
        .set("Range", &format!("bytes={}-", len.saturating_sub(1)))
        .call()?;
    if len == 0 || end.status() != 206 {
        bail!("the direct link is incomplete");
    }
    let millis: u64 = audio["approxDurationMs"].as_str().and_then(|n| n.parse().ok()).unwrap_or(0);
    let secs = (millis / 1000) as u32;
    Ok(Source { url: url.into(), kind, secs, agent: agent.into(), at: Instant::now() })
}

/// A direct audio URL for a song (cached).
fn resolve(id: &str, cache: &Cache, wanted: impl Fn() -> bool) -> Result<Source> {
    if let Some(s) = cache.lock().unwrap().get(id).filter(|s| s.at.elapsed() < Duration::from_secs(3600)) {
        return Ok(s.clone());
    }
    if !wanted() {
        bail!("superseded");
    }
    let source = direct(id).or_else(|_| {
        *VISITOR.lock().unwrap_or_else(|e| e.into_inner()) = None; // may be worn out
        direct(id)
    })?;
    cache.lock().unwrap().insert(id.into(), source.clone());
    Ok(source)
}

/// The remote audio file, fetched one small range at a time.
struct HttpSource {
    url: String,
    user_agent: String,
    chunk: Vec<u8>,
    start: u64,
    pos: u64,
    len: u64,
    /// Seeking makes the MP4 reader scan the whole file first, so only on demand.
    seekable: bool,
    save: Option<Saving>,
}

/// A copy of the file being made from the chunks as they arrive; it is kept
/// only if every byte came through, in order.
struct Saving {
    id: String,
    file: File,
    partial: PathBuf,
    path: PathBuf,
    written: u64,
    done: bool,
}

impl Saving {
    fn new(id: &str, kind: &str) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = store::song_path(id, kind)?;
        let partial = path.with_extension(format!("{}-{}.part", std::process::id(), NEXT.fetch_add(1, SeqCst)));
        std::fs::create_dir_all(store::dir()).ok()?;
        Some(Self { id: id.into(), file: File::create(&partial).ok()?, partial, path, written: 0, done: false })
    }

    fn finish(&mut self) {
        self.done = self.file.flush().is_ok() && std::fs::rename(&self.partial, &self.path).is_ok();
        if let Some(old) = store::old_song(&self.id).filter(|_| self.done) {
            let _ = std::fs::remove_file(old); // replaced by the better copy
        }
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.partial);
        }
    }
}

const CHUNK: u64 = 1024 * 1024;
const FIRST_CHUNK: u64 = 128 * 1024;

impl HttpSource {
    fn open(source: &Source) -> Result<Self> {
        let mut s = Self {
            url: source.url.clone(),
            user_agent: source.agent.clone(),
            chunk: Vec::new(),
            start: 0,
            pos: 0,
            len: u64::MAX,
            seekable: false,
            save: None,
        };
        s.fetch()?;
        Ok(s)
    }

    fn fetch(&mut self) -> Result<()> {
        let size = if self.pos == 0 { FIRST_CHUNK } else { CHUNK };
        let end = (self.pos + size).min(self.len) - 1;
        let mut tries = 0;
        loop {
            tries += 1;
            let result = http()
                .get(&self.url)
                .set("User-Agent", &self.user_agent)
                .set("Range", &format!("bytes={}-{end}", self.pos))
                .call()
                .map_err(|e| anyhow!("download failed: {}", e.kind()))
                .and_then(|r| {
                    let total = r
                        .header("Content-Range")
                        .and_then(|h| h.rsplit('/').next())
                        .and_then(|n| n.parse::<u64>().ok())
                        .ok_or_else(|| anyhow!("server ignored the range request"))?;
                    let mut data = Vec::with_capacity(size as usize);
                    r.into_reader().take(size).read_to_end(&mut data)?;
                    Ok((total, data))
                });
            match result {
                Ok((total, data)) => {
                    stats::downloaded(data.len());
                    (self.len, self.chunk, self.start) = (total, data, self.pos);
                    self.keep();
                    return Ok(());
                }
                Err(e) if tries >= 3 => return Err(e),
                Err(_) => thread::sleep(Duration::from_secs(1)),
            }
        }
    }
}

impl HttpSource {
    /// Start saving; the first chunk is already here.
    fn save_as(&mut self, id: &str, kind: &str) {
        // Hour-long mixes are streamed, not stored.
        if self.len <= 80_000_000 {
            self.save = Saving::new(id, kind);
            self.keep();
        }
    }

    fn keep(&mut self) {
        let Some(save) = &mut self.save else { return };
        if save.written != self.start {
            return;
        }
        if save.file.write_all(&self.chunk).is_err() {
            self.save = None;
            return;
        }
        save.written += self.chunk.len() as u64;
        if save.written >= self.len {
            save.finish();
            self.save = None;
        }
    }
}

impl Read for HttpSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len {
            return Ok(0);
        }
        if self.pos < self.start || self.pos >= self.start + self.chunk.len() as u64 {
            self.fetch().map_err(|e| io::Error::other(e.to_string()))?;
        }
        let from = (self.pos - self.start) as usize;
        let n = out.len().min(self.chunk.len() - from);
        out[..n].copy_from_slice(&self.chunk[from..from + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HttpSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        };
        self.pos = target.ok_or_else(|| io::Error::other("bad seek"))?;
        Ok(self.pos)
    }
}

impl MediaSource for HttpSource {
    fn is_seekable(&self) -> bool {
        self.seekable
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

/// An open song: the file on disk if we have it, the network otherwise.
struct Song {
    format: Box<dyn FormatReader>,
    track: u32,
    params: CodecParameters,
    secs: u32,
    /// The network copy is being saved, so read all of it without waiting.
    saving: bool,
}

fn probe(input: Box<dyn MediaSource>, extension: &str) -> Result<Song> {
    let format = symphonia::default::get_probe()
        .format(
            Hint::new().with_extension(extension),
            MediaSourceStream::new(input, Default::default()),
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )?
        .format;
    let track = format
        .tracks()
        .iter()
        .find(|t| [CODEC_TYPE_OPUS, CODEC_TYPE_AAC].contains(&t.codec_params.codec))
        .ok_or_else(|| anyhow!("no audio track"))?;
    let (track, params) = (track.id, track.codec_params.clone());
    let length = params.time_base.zip(params.n_frames).map(|(base, n)| base.calc_time(n).seconds as u32);
    Ok(Song { format, track, params, secs: length.unwrap_or(0), saving: false })
}

/// A song from disk; a damaged file is removed so that it is fetched again.
fn open_file(path: PathBuf) -> Option<Song> {
    let extension = path.extension()?.to_str()?.to_string();
    match File::open(&path).map_err(Into::into).and_then(|f| probe(Box::new(f), &extension)) {
        // A .aac file has no length field.
        Ok(song) if extension == "aac" => {
            Some(Song { secs: saved_length(&path, song.params.sample_rate), ..song })
        }
        Ok(song) => Some(song),
        Err(_) => {
            let _ = std::fs::remove_file(path);
            None
        }
    }
}

fn open_remote(id: &str, cache: &Cache, seek: bool, wanted: impl Fn() -> bool) -> Result<Song> {
    let source = resolve(id, cache, wanted)?;
    let mut remote = HttpSource::open(&source).inspect_err(|_| {
        cache.lock().unwrap().remove(id); // the URL may have expired
    })?;
    remote.seekable = seek;
    if !seek {
        remote.save_as(id, source.kind);
    }
    let saving = !seek && remote.len <= 80_000_000;
    Ok(Song { secs: source.secs, saving, ..probe(Box::new(remote), source.kind)? })
}

fn open(id: &str, cache: &Cache, seek: bool, wanted: impl Fn() -> bool) -> Result<Song> {
    if let Some(song) = store::best_song(id).and_then(open_file) {
        return Ok(song);
    }
    // A copy from an earlier version is upgraded when online.
    let old = || store::old_song(id).and_then(open_file);
    if online::offline() {
        if let Some(song) = old() {
            return Ok(song);
        }
    }
    open_remote(id, cache, seek, wanted).or_else(|e| old().ok_or(e))
}

/// A saved .aac file: count its frames (1024 samples each).
fn saved_length(path: &std::path::Path, rate: Option<u32>) -> u32 {
    let data = std::fs::read(path).unwrap_or_default();
    let (mut at, mut frames) = (0, 0u64);
    while at + 7 <= data.len() {
        let size = ((data[at + 3] as usize & 3) << 11) | ((data[at + 4] as usize) << 3) | (data[at + 5] as usize >> 5);
        if size < 7 {
            break;
        }
        at += size;
        frames += 1;
    }
    rate.map_or(0, |r| (frames * 1024 / u64::from(r.max(1))) as u32)
}

/// The next audio packet, or None at the end of the song.
fn next_packet(song: &mut Song) -> Result<Option<Packet>> {
    loop {
        match song.format.next_packet() {
            Ok(p) if p.track_id() == song.track => return Ok(Some(p)),
            Ok(_) => {}
            Err(MediaError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Put a song on disk without playing it.
fn download(id: &str, cache: &Cache) -> Result<()> {
    if store::best_song(id).is_some() {
        return Ok(());
    }
    let source = resolve(id, cache, || true)?;
    let mut remote = HttpSource::open(&source).inspect_err(|_| {
        cache.lock().unwrap().remove(id);
    })?;
    remote.save_as(id, source.kind);
    while remote.save.is_some() {
        remote.pos = remote.start + remote.chunk.len() as u64;
        remote.fetch()?;
    }
    Ok(())
}

/// Whichever decoder the song needs; both give stereo.
enum Sound {
    Opus(Opus),
    Aac(Box<dyn Decoder>, Option<SampleBuffer<f32>>),
}

impl Sound {
    fn new(params: &CodecParameters) -> Result<(Self, u32)> {
        if params.codec == CODEC_TYPE_OPUS {
            let head = params.extra_data.as_deref().unwrap_or_default();
            return Ok((Sound::Opus(Opus::new(head)?), audio::OPUS_RATE));
        }
        let rate = params.sample_rate.ok_or_else(|| anyhow!("unknown sample rate"))?;
        let decoder = symphonia::default::get_codecs().make(params, &DecoderOptions::default())?;
        Ok((Sound::Aac(decoder, None), rate))
    }

    /// Replace `out` with the interleaved stereo samples of `packet`.
    fn decode(&mut self, packet: &Packet, out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        match self {
            Sound::Opus(opus) => out.extend_from_slice(opus.decode(&packet.data)),
            Sound::Aac(decoder, samples) => {
                let audio = match decoder.decode(packet) {
                    Ok(a) => a,
                    Err(MediaError::DecodeError(_)) => return Ok(()),
                    Err(e) => return Err(e.into()),
                };
                let spec = *audio.spec();
                let channels = spec.channels.count().max(1);
                let needed = audio.capacity() * channels;
                if samples.as_ref().is_none_or(|s| s.capacity() < needed) {
                    *samples = Some(SampleBuffer::new(audio.capacity() as u64, spec));
                }
                let Some(buffer) = samples else { return Ok(()) };
                buffer.copy_interleaved_ref(audio);
                out.extend(buffer.samples().chunks_exact(channels).flat_map(|f| [f[0], f[channels.min(2) - 1]]));
            }
        }
        Ok(())
    }
}

fn decode(id: &str, at: f64, rate: u32, generation: u64, shared: &Shared, cache: &Cache) -> Result<()> {
    let current = || shared.generation.load(SeqCst) == generation;
    let mut song = open(id, cache, at > 0.0, &current)?;
    if current() {
        shared.secs.store(song.secs, SeqCst);
    }
    let (mut decoder, source_rate) = Sound::new(&song.params)?;

    // Frames to throw away: the decoder's warm-up, or what lies before a seek.
    let mut skip = match &decoder {
        Sound::Opus(opus) => opus.pre_skip,
        Sound::Aac(..) => 0,
    };
    let time_base = song.params.time_base;
    if at > 0.0 {
        // Land a little early, so the decoder has settled by the wanted moment.
        let to = SeekTo::Time { time: Time::from((at - 0.2).max(0.0)), track_id: Some(song.track) };
        song.format.seek(SeekMode::Accurate, to)?;
        skip = 0;
    }
    let mut aim = (at > 0.0).then_some(at);

    let limit = rate as usize * 2 * BUFFER_SECONDS;
    let mut resampler = Resampler::new(source_rate, rate);
    let mut decoded = Vec::new();
    let mut out = Vec::new();
    let mut waiting = VecDeque::new(); // compressed, so a whole song is only a few MB
    let mut ended = false;
    while current() {
        let hungry = shared.buffer.lock().unwrap().len() <= limit;
        // When saving, take the whole song from the network as fast as it comes.
        if !ended && (song.saving && !(hungry && !waiting.is_empty()) || hungry && waiting.is_empty()) {
            match next_packet(&mut song)? {
                Some(packet) => waiting.push_back(packet),
                None => ended = true,
            }
            continue;
        }
        if !hungry {
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        let Some(packet) = waiting.pop_front() else { break };
        decoder.decode(&packet, &mut decoded)?;
        if let (Some(wanted), Some(base)) = (aim, time_base) {
            let time = base.calc_time(packet.ts());
            let start = time.seconds as f64 + time.frac;
            let early = ((wanted - start) * f64::from(source_rate)).max(0.0) as usize;
            if early >= decoded.len() / 2 {
                continue;
            }
            skip = early;
            aim = None;
        }
        let dropped = skip.min(decoded.len() / 2);
        skip -= dropped;
        out.clear();
        resampler.push(&decoded[dropped * 2..], &mut out);
        {
            let mut buffer = shared.buffer.lock().unwrap();
            if !current() {
                return Ok(());
            }
            buffer.extend(out.iter().copied());
        }
        shared.got_audio.store(true, SeqCst);
    }
    let _buffer = shared.buffer.lock().unwrap(); // same lock as start()
    if current() {
        shared.got_audio.store(true, SeqCst);
        shared.decoded_all.store(true, SeqCst);
    }
    Ok(())
}

/// Saves songs in the background, independently of what is playing.
pub struct Downloader(Cache);

impl Downloader {
    pub fn fetch(&self, id: &str) -> Result<()> {
        download(id, &self.0)
    }
}

impl Player {
    pub fn new(volume: u32) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        shared.volume.store(volume, SeqCst);
        let (stream, rate) = open_output(shared.clone())?;
        let _ = stream.pause();
        Ok(Self {
            shared,
            cache: Cache::default(),
            stream,
            rate,
            current: None,
            offset: 0.0,
            paused: false,
        })
    }

    pub fn play(&mut self, id: &str) {
        self.current = Some(id.to_string());
        self.paused = false;
        self.start(0.0);
    }

    fn start(&mut self, at: f64) {
        let Some(id) = self.current.clone() else { return };
        let s = &self.shared;
        let mut buffer = s.buffer.lock().unwrap();
        let generation = s.generation.fetch_add(1, SeqCst) + 1;
        buffer.clear();
        s.recent.lock().unwrap().clear();
        s.frames_played.store(0, SeqCst);
        s.secs.store(0, SeqCst);
        for flag in [&s.decoded_all, &s.got_audio, &s.finished] {
            flag.store(false, SeqCst);
        }
        drop(buffer);
        *s.error.lock().unwrap() = None;
        self.offset = at;
        if !self.paused {
            let _ = self.stream.play();
        }
        let (shared, cache, rate) = (self.shared.clone(), self.cache.clone(), self.rate);
        thread::spawn(move || {
            if let Err(e) = decode(&id, at, rate, generation, &shared, &cache) {
                if shared.generation.load(SeqCst) == generation {
                    *shared.error.lock().unwrap() = Some(e.to_string());
                }
            }
        });
    }

    pub fn downloader(&self) -> Downloader {
        Downloader(self.cache.clone())
    }

    /// Save the next song early so it starts right away.
    pub fn prefetch(&self, id: &str) {
        let (id, cache) = (id.to_string(), self.cache.clone());
        thread::spawn(move || {
            let _ = download(&id, &cache);
        });
    }

    pub fn toggle(&mut self) {
        if self.current.is_none() {
            return;
        }
        self.paused = !self.paused;
        if self.paused {
            let _ = self.stream.pause();
        } else {
            let _ = self.stream.play();
        }
    }

    pub fn stop(&mut self) {
        self.current = None;
        self.shared.generation.fetch_add(1, SeqCst);
        self.shared.buffer.lock().unwrap().clear();
        self.shared.recent.lock().unwrap().clear();
        let _ = self.stream.pause();
    }

    pub fn seek(&mut self, secs: f64) {
        self.start(secs.max(0.0));
    }

    pub fn position(&self) -> f64 {
        self.offset + self.shared.frames_played.load(SeqCst) as f64 / self.rate as f64
    }

    pub fn active(&self) -> bool {
        self.current.is_some() && !self.paused
    }

    /// Length of the current song in seconds, 0 if not known yet.
    pub fn secs(&self) -> u32 {
        self.shared.secs.load(SeqCst)
    }

    pub fn loading(&self) -> bool {
        self.current.is_some() && !self.shared.got_audio.load(SeqCst)
    }

    pub fn volume(&self) -> u32 {
        self.shared.volume.load(SeqCst)
    }

    pub fn set_volume(&self, v: i32) {
        self.shared.volume.store(v.clamp(0, 100) as u32, SeqCst);
    }

    pub fn take_finished(&self) -> bool {
        self.shared.finished.swap(false, SeqCst)
    }

    pub fn take_error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().take()
    }

    pub fn recent_samples(&self) -> Vec<f32> {
        self.shared.recent.lock().unwrap().iter().copied().collect()
    }

    /// Reopen the output after headphones are unplugged or the device changes.
    pub fn recover_device(&mut self) {
        if !self.shared.device_lost.swap(false, SeqCst) {
            return;
        }
        let at = self.position();
        match open_output(self.shared.clone()) {
            Ok((stream, rate)) => {
                self.stream = stream;
                self.rate = rate;
                if self.paused || self.current.is_none() {
                    let _ = self.stream.pause();
                }
                self.start(at);
            }
            Err(_) => {
                self.shared.device_lost.store(true, SeqCst);
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.generation.fetch_add(1, SeqCst);
    }
}

#[cfg(test)]
mod coverage {
    /// How many of your liked songs can be played? Needs a saved sign-in and the network.
    #[test]
    #[ignore]
    fn liked_songs() {
        let yt = crate::api::Yt::new(crate::auth::saved_cookie()).unwrap();
        let songs = yt.playlist("VLLM").unwrap();
        let (mut ok, mut failed) = (0, Vec::new());
        for song in songs.iter().step_by(8) {
            match super::direct(&song.id) {
                Ok(_) => ok += 1,
                Err(e) => failed.push(format!("{} - {}: {e}", song.title, song.artist)),
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        println!("COVERAGE {ok} of {} playable ({} liked songs)", ok + failed.len(), songs.len());
        failed.iter().for_each(|f| println!("FAIL {f}"));
    }
}
