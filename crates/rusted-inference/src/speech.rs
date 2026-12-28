//! Optional, local speech input and playback. These functions have no task,
//! policy, session, tool or network handles. Only the application can promote
//! an editable transcript to the same intake form as typed text.
use crate::broker;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use rusted_types::privacy::sensitive;
use sherpa_onnx::{
    GenerationConfig, LinearResampler, OfflineModelConfig, OfflineRecognizer,
    OfflineRecognizerConfig, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
    OfflineTtsModelConfig, OfflineWhisperModelConfig, SileroVadModelConfig, VadModelConfig,
    VoiceActivityDetector,
};
use std::{io::Cursor, path::Path, sync::Mutex};

#[cfg(test)]
mod tests;

const MANIFEST: &str = include_str!("../../../packaging/speech.sha256");
const RATE: i32 = 16000;
const MAX_SECONDS: usize = 28;
const WINDOW: usize = 512;
const TTS: &str = "kokoro-multi-lang-v1_0";
const INVALID: &str =
    "Use a PCM WAV recording, 16-bit mono or stereo, 8–48 kHz, up to 28 seconds and 2 MiB.";
const MISSING: &str = "Missing or mismatched offline speech file. Check the local speech manifest.";
const BUSY: &str = "Speech conversion is busy or lacks sufficient available RAM.";
static SLOT: Mutex<()> = Mutex::new(());

type Result<T> = std::result::Result<T, &'static str>;

/// The two benchmarkable multilingual Whisper candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whisper {
    /// Lower memory and latency.
    Base,
    /// Larger candidate.
    Small,
}
impl Whisper {
    fn id(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Small => "small",
        }
    }
}

/// Ephemeral speech recognition result. No dispatch or approval representation.
#[derive(Debug)]
pub struct Transcript {
    /// Plain text for a user-editable draft.
    pub draft: String,
    /// Number of segments that passed voice detection.
    pub segments: u32,
    /// Span of voiced samples with protective head and tail padding.
    pub voiced_ms: u64,
}

/// Lightweight discovery for the control room. Only report complete sets for
/// the requested capability. Each use still verifies all digests before load.
#[must_use]
pub fn installed(root: &Path, size: Whisper, role: broker::Role) -> bool {
    if !root.is_absolute() || root.to_str().is_none_or(|path| path.contains(',')) {
        return false;
    }
    let present = |name: &str| {
        let path = root.join(name);
        path.symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
            && path.canonicalize().as_ref().ok() == Some(&path)
    };
    match role {
        broker::Role::Transcription => {
            let id = size.id();
            present("silero_vad.onnx")
                && ["encoder.int8.onnx", "decoder.int8.onnx", "tokens.txt"]
                    .iter()
                    .all(|name| present(&format!("sherpa-onnx-whisper-{id}/{id}-{name}")))
        }
        broker::Role::Speech => [
            "model.onnx",
            "voices.bin",
            "tokens.txt",
            "lexicon-us-en.txt",
        ]
        .iter()
        .all(|name| present(&format!("{TTS}/{name}"))),
        _ => false,
    }
}

fn asset(root: &Path, name: &str) -> Result<Option<String>> {
    let sha = MANIFEST
        .lines()
        .filter_map(|s| s.split_once("  "))
        .find(|(_, file)| *file == name)
        .map(|(sha, _)| sha)
        .ok_or(MISSING)?;
    let path = root.join(name);
    if !root.is_absolute() || path.canonicalize().ok().as_ref() != Some(&path) {
        return Err(MISSING);
    }
    broker::verify_file(&path, sha).map_err(|_| MISSING)?;
    Ok(Some(
        path.to_str()
            .filter(|p| !p.contains(['\0', ',']))
            .ok_or(MISSING)?
            .to_owned(),
    ))
}

fn pcm(wav: &[u8]) -> Result<Vec<f32>> {
    if !(44..=2 * 1024 * 1024).contains(&wav.len())
        || wav.get(..4) != Some(b"RIFF")
        || wav.get(8..12) != Some(b"WAVE")
    {
        return Err(INVALID);
    }
    let mut reader = WavReader::new(Cursor::new(wav)).map_err(|_| INVALID)?;
    let spec = reader.spec();
    if !(1..=2).contains(&spec.channels)
        || spec.bits_per_sample != 16
        || spec.sample_format != SampleFormat::Int
        || !matches!(
            spec.sample_rate,
            8000 | 16000 | 22050 | 24000 | 32000 | 44100 | 48000
        )
        || reader.len() as usize > wav.len() / 2
        || reader.duration() as usize > spec.sample_rate as usize * MAX_SECONDS
    {
        return Err(INVALID);
    }
    let mut mono = Vec::with_capacity(reader.duration() as usize);
    let mut samples = reader.samples::<i16>();
    while let Some(first) = samples.next() {
        let mut sample = f32::from(first.map_err(|_| INVALID)?);
        if spec.channels == 2 {
            let second = samples.next().ok_or(INVALID)?.map_err(|_| INVALID)?;
            sample = (sample + f32::from(second)) * 0.5;
        }
        mono.push(sample / 32768.0);
    }
    if mono.len() < spec.sample_rate as usize / 5 {
        return Err(INVALID);
    }
    if spec.sample_rate != RATE as u32 {
        mono = LinearResampler::create(spec.sample_rate as i32, RATE)
            .ok_or(INVALID)?
            .resample(&mono, true);
    }
    if mono.len() > MAX_SECONDS * RATE as usize || mono.is_empty() {
        return Err(INVALID);
    }
    Ok(mono)
}

fn wave(samples: &[f32], rate: i32) -> Result<Vec<u8>> {
    if !(8000..=48000).contains(&rate)
        || samples.is_empty()
        || samples.len() > rate as usize * 60
        || samples.iter().any(|s| !s.is_finite())
    {
        return Err("Invalid synthesized audio.");
    }
    let mut bytes = Cursor::new(Vec::new());
    let spec = WavSpec {
        channels: 1,
        sample_rate: rate as u32,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::new(&mut bytes, spec).map_err(|_| INVALID)?;
    for s in samples {
        writer
            .write_sample((s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
            .map_err(|_| INVALID)?;
    }
    writer.finalize().map_err(|_| INVALID)?;
    Ok(bytes.into_inner())
}

fn detect(root: &Path, samples: &[f32]) -> Result<(usize, usize, u32)> {
    let config = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: asset(root, "silero_vad.onnx")?,
            threshold: 0.48,
            min_silence_duration: 0.45,
            min_speech_duration: 0.18,
            window_size: WINDOW as i32,
            max_speech_duration: MAX_SECONDS as f32,
        },
        sample_rate: RATE,
        num_threads: 1,
        provider: Some("cpu".into()),
        ..Default::default()
    };
    let vad = VoiceActivityDetector::create(&config, 32.0)
        .ok_or("Could not load offline voice detection.")?;
    // Let the detector see one quiet 32 ms window before speech at sample
    // zero. A longer pre-roll caused false activations on noise controls.
    // Only original samples, never this context, can reach the recognizer.
    vad.accept_waveform(&[0.0; WINDOW]);
    for part in samples.chunks(WINDOW) {
        let mut frame = [0f32; WINDOW];
        frame[..part.len()].copy_from_slice(part);
        vad.accept_waveform(&frame);
    }
    vad.flush();
    let (mut first, mut last, mut count) = (samples.len(), 0, 0);
    while let Some(segment) = vad.front() {
        let start = segment.start().max(0) as usize;
        let end = start.saturating_add(segment.samples().len());
        let from = start.saturating_sub(WINDOW);
        let to = end.saturating_sub(WINDOW).min(samples.len());
        if from < to {
            first = first.min(from);
            last = last.max(to);
            count += 1;
        }
        vad.pop();
        if count > 160 {
            return Err("Too many short speech segments.");
        }
    }
    if first >= last || count == 0 {
        return Err("No speech detected. Try a clearer recording.");
    }
    // Preserve short pauses and consonants instead of concatenating segments.
    Ok((
        first.saturating_sub(4000),
        last.saturating_add(5600).min(samples.len()),
        count,
    ))
}

/// Transcribe a bounded recording. Each request drops VAD before loading
/// Whisper. Never infer an approval or persist the source audio.
pub fn transcribe(root: &Path, size: Whisper, language: &str, wav: &[u8]) -> Result<Transcript> {
    let _slot = SLOT.try_lock().map_err(|_| BUSY)?;
    if !matches!(
        language,
        "auto"
            | "en"
            | "hi"
            | "kn"
            | "ta"
            | "te"
            | "ml"
            | "bn"
            | "mr"
            | "ur"
            | "gu"
            | "es"
            | "fr"
            | "de"
    ) {
        return Err("Unsupported transcription language.");
    }
    let samples = pcm(wav)?;
    let required = if size == Whisper::Base { 1100 } else { 2050 };
    if broker::available_mib().is_none_or(|n| n < required) {
        return Err(BUSY);
    }
    let (first, last, segments) = detect(root, &samples)?;
    let id = size.id();
    let path = |name: &str| asset(root, &format!("sherpa-onnx-whisper-{id}/{id}-{name}"));
    let whisper = OfflineWhisperModelConfig {
        encoder: path("encoder.int8.onnx")?,
        decoder: path("decoder.int8.onnx")?,
        language: (language != "auto").then(|| language.to_owned()),
        task: Some("transcribe".into()),
        tail_paddings: -1,
        ..Default::default()
    };
    let config = OfflineRecognizerConfig {
        model_config: OfflineModelConfig {
            whisper,
            tokens: path("tokens.txt")?,
            num_threads: 3,
            provider: Some("cpu".into()),
            model_type: Some("whisper".into()),
            ..Default::default()
        },
        decoding_method: Some("greedy_search".into()),
        ..Default::default()
    };
    let recognizer =
        OfflineRecognizer::create(&config).ok_or("Could not load offline transcription.")?;
    let stream = recognizer.create_stream();
    // Keep the bounded decoder defaults. Expanding the token cap worsened
    // repetition and latency on the fixed Hindi tests (V2_MODEL_TRIALS.md).
    stream.accept_waveform(RATE, &samples[first..last]);
    recognizer.decode(&stream);
    let result = stream.get_result().ok_or("Transcription failed.")?;
    let text = result.text.trim();
    if text.is_empty() || text.len() > 4096 || sensitive(text) || text.contains('\0') {
        return Err("No usable transcript. Enter the objective manually without credentials.");
    }
    Ok(Transcript {
        draft: text.to_owned(),
        segments,
        voiced_ms: ((last - first) * 1000 / RATE as usize) as u64,
    })
}

/// Encode a short, already displayed English result using the checked Kokoro
/// table. No reference voices or external files are accepted from a caller.
pub fn speak(root: &Path, text: &str) -> Result<Vec<u8>> {
    let _slot = SLOT.try_lock().map_err(|_| BUSY)?;
    if text.trim().is_empty()
        || text.len() > 420
        || text.chars().any(char::is_control)
        || sensitive(text)
    {
        return Err("Choose a short result without sensitive content.");
    }
    if broker::available_mib().is_none_or(|n| n < 1536) {
        return Err(BUSY);
    }
    let path = |name: &str| asset(root, &format!("{TTS}/{name}"));
    let kokoro = OfflineTtsKokoroModelConfig {
        model: path("model.onnx")?,
        voices: path("voices.bin")?,
        tokens: path("tokens.txt")?,
        lexicon: path("lexicon-us-en.txt")?,
        ..Default::default()
    };
    let config = OfflineTtsConfig {
        model: OfflineTtsModelConfig {
            kokoro,
            num_threads: 3,
            provider: Some("cpu".to_owned()),
            ..Default::default()
        },
        max_num_sentences: 1,
        silence_scale: 0.2,
        ..Default::default()
    };
    let tts = OfflineTts::create(&config).ok_or("Could not load offline playback.")?;
    let voice = GenerationConfig {
        sid: 3,
        speed: 1.0,
        ..Default::default()
    };
    if tts.num_speakers() <= voice.sid {
        return Err("Invalid speech table.");
    }
    let audio = tts
        .generate_with_config(text, &voice, None::<fn(&[f32], f32) -> bool>)
        .ok_or("Speech synthesis failed.")?;
    wave(audio.samples(), audio.sample_rate())
}
