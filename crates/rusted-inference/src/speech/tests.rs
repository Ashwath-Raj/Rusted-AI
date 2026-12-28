use super::*;
use std::{env, fs, path::PathBuf, time::Instant};
type Test = std::result::Result<(), Box<dyn std::error::Error>>;

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn edits(expected: &str, transcript: &str) -> (usize, usize) {
    let a = words(expected);
    let b = words(transcript);
    let mut row: Vec<_> = (0..=b.len()).collect();
    for (i, left) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let v = row[j + 1];
            row[j + 1] = (prev + usize::from(left != right)).min(1 + v.min(row[j]));
            prev = v;
        }
    }
    (row[b.len()], a.len())
}

#[test]
fn loc_008_wav_and_text_are_bounded_before_any_loading() -> Test {
    assert_eq!(pcm(&[]), Err(INVALID));
    assert!(wave(&[f32::NAN], 16000).is_err());
    assert!(pcm(&wave(&vec![0.0; 480000], 16000)?).is_err());
    assert_eq!(pcm(&wave(&vec![0.01; 16000], 16000)?)?.len(), 16000);
    assert_eq!(edits("The TEST failed.", "The test passed"), (1, 3));
    assert!(speak(Path::new("/nonexistent"), "token=private").is_err());
    Ok(())
}

#[test]
fn loc_006_007_speech_features_require_only_their_own_complete_assets() -> Test {
    use broker::Role;
    let root = env::temp_dir()
        .canonicalize()?
        .join(format!("rusted-speech-features-{}", std::process::id()));
    fs::create_dir(&root)?;
    let populate = |name: &str| -> Test {
        let file = root.join(name);
        fs::create_dir_all(file.parent().ok_or("expected parent")?)?;
        fs::write(file, b"fixture only")?;
        Ok(())
    };
    let ready = |role| installed(&root, Whisper::Base, role);
    assert!(!ready(Role::Transcription) && !ready(Role::Speech));
    for file in ["encoder.int8.onnx", "decoder.int8.onnx", "tokens.txt"] {
        populate(&format!("sherpa-onnx-whisper-base/base-{file}"))?;
    }
    assert!(!ready(Role::Transcription));
    populate("silero_vad.onnx")?;
    assert!(ready(Role::Transcription) && !ready(Role::Speech));
    assert!(!installed(&root, Whisper::Small, Role::Transcription));
    assert!(asset(&root, "silero_vad.onnx").is_err());
    fs::remove_file(root.join("silero_vad.onnx"))?;
    for file in [
        "model.onnx",
        "voices.bin",
        "tokens.txt",
        "lexicon-us-en.txt",
    ] {
        populate(&format!("{TTS}/{file}"))?;
    }
    assert!(ready(Role::Speech) && !ready(Role::Transcription));
    assert!(asset(&root, &format!("{TTS}/model.onnx")).is_err());
    assert!(!ready(Role::Planning));
    fs::remove_dir_all(root)?;
    Ok(())
}

fn hwm() -> String {
    fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find(|l| l.starts_with("VmHWM:"))
        .unwrap_or("")
        .to_owned()
}

#[test]
#[ignore = "needs pinned local speech assets, offline only"]
fn offline_speech_probe() -> Test {
    let root = PathBuf::from(env::var_os("RUSTED_SPEECH_DIR").ok_or("Set RUSTED_SPEECH_DIR")?);
    let role = env::var("RUSTED_AUDIO_PROBE")?;
    let start = Instant::now();
    let phrase = "Verification complete. All project checks passed.";
    let generated = env::var_os("RUSTED_AUDIO_SAMPLE").map(PathBuf::from);
    match role.as_str() {
        "vad" => {
            assert!(detect(&root, &vec![0.0; 32000]).is_err());
            let noise: Vec<_> = (0..64000)
                .map(|i| ((i as f32 * 0.29).sin()) * 0.002)
                .collect();
            assert!(detect(&root, &noise).is_err());
            println!("VAD rejected silence and quiet tone.");
        }
        "tts" => {
            let audio = speak(&root, phrase)?;
            let pcm = pcm(&audio)?;
            assert!(pcm.len() > 16000 && pcm.iter().any(|s| s.abs() > 0.15));
            println!(
                "TTS generated samples={} bytes={} latency_ms={}",
                pcm.len(),
                audio.len(),
                start.elapsed().as_millis()
            );
            if let Some(file) = generated {
                fs::write(file, audio)?;
            }
        }
        "small" | "base" => {
            let size = if role == "base" {
                Whisper::Base
            } else {
                Whisper::Small
            };
            let dir = root.join("sherpa-onnx-whisper-base/test_wavs");
            let mut totals = (0, 0);
            for line in fs::read_to_string(dir.join("trans.txt"))?.lines() {
                let Some((file, reference)) = line.split_once(' ') else {
                    continue;
                };
                if !matches!(file, "0.wav" | "1.wav" | "8k.wav") {
                    continue;
                }
                let bytes = fs::read(dir.join(file))?;
                let t = Instant::now();
                let out = transcribe(&root, size, "en", &bytes)?;
                let (diff, count) = edits(reference, &out.draft);
                println!(
                    "ASR {role} {file} words={count} edits={diff} segments={} speech_ms={} elapsed_ms={}",
                    out.segments,
                    out.voiced_ms,
                    t.elapsed().as_millis()
                );
                totals.0 += diff;
                totals.1 += count;
            }
            if let Some(file) = generated.filter(|p| p.is_file()) {
                let out = transcribe(&root, size, "en", &fs::read(file)?)?;
                println!("Round-trip {role} edits={:?}", edits(phrase, &out.draft));
            }
            assert!(totals.1 > 0);
            println!(
                "ASR {role} WER={:.2}% edits={} words={}",
                100.0 * totals.0 as f64 / totals.1 as f64,
                totals.0,
                totals.1
            );
        }
        _ => return Err("Unknown speech probe".into()),
    }
    println!(
        "AUDIO role={role} elapsed_ms={} {}",
        start.elapsed().as_millis(),
        hwm()
    );
    Ok(())
}

// Score alternative spellings without storing or emitting transcripts. Use the
// first accepted spelling's word count as the denominator on lattice samples.
fn terms(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| c.is_ascii_punctuation() || c == '।')
                .to_lowercase()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn lattice_edits(reference: &[Vec<String>], actual: &str) -> (usize, usize) {
    let words = terms(actual);
    let mut row = (0..=words.len()).collect::<Vec<_>>();
    let mut count = 0;
    for cell in reference {
        let Some(first) = cell.first() else {
            continue;
        };
        count += terms(first).len();
        let mut best = vec![usize::MAX; words.len() + 1];
        for variant in cell {
            let mut branch = row.clone();
            for token in terms(variant) {
                let mut prev = branch[0];
                branch[0] += 1;
                for (j, word) in words.iter().enumerate() {
                    let old = branch[j + 1];
                    branch[j + 1] =
                        (prev + usize::from(token != *word)).min(1 + branch[j].min(old));
                    prev = old;
                }
            }
            for (to, from) in best.iter_mut().zip(branch) {
                *to = (*to).min(from);
            }
        }
        row = best;
    }
    (row[words.len()], count)
}

#[test]
fn accepted_hindi_spellings_and_multitoken_alternatives() {
    let lattice = vec![vec!["कृपया".into()], vec!["जांचें".into(), "जाँच करें".into()]];
    assert_eq!(lattice_edits(&lattice, "कृपया जाँच करें।"), (0, 2));
    assert_eq!(lattice_edits(&lattice, "कृपया"), (1, 2));
}

/// Fixed negative controls with no speech source. Synthetic controls exercise
/// the gate reproducibly, but cannot estimate a field false-positive rate.
#[test]
#[ignore = "needs pinned Silero, packaged English and regional recordings"]
fn vad_retention_and_noise_probe() -> Test {
    let root = PathBuf::from(env::var_os("RUSTED_SPEECH_DIR").ok_or("Set RUSTED_SPEECH_DIR")?);
    let dir = PathBuf::from(env::var_os("RUSTED_REGIONAL_FIXTURES").ok_or("Missing regional set")?);
    let rate = RATE as usize;
    let mut controls = vec![vec![0.0; 6 * rate]; 6];
    let mut state = 271828u32;
    let mut filtered = 0.0;
    for i in 0..controls[0].len() {
        let rad = std::f32::consts::TAU * (i as f32 / RATE as f32);
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = (state >> 8) as f32 / 8388608.0 - 1.0;
        filtered += 0.04 * (noise - filtered);
        controls[1][i] = (50.0 * rad).sin() * 0.12;
        controls[2][i] = (430.0 * rad).sin() * 0.02;
        controls[3][i] = 0.08 * noise;
        controls[4][i] = 0.22 * filtered;
        if i % 6311 < 120 {
            controls[5][i] = 0.2 * noise;
        }
    }
    for (index, clip) in controls.into_iter().enumerate() {
        assert_eq!(
            detect(&root, &clip),
            Err("No speech detected. Try a clearer recording."),
            "negative control {index}"
        );
    }
    // Multiple durations and gains catch false starts where the noise
    // arrives abruptly. Keep seeds independent of the six controls above.
    for duration in [rate / 2, rate, 8 * rate] {
        for seed in 1..=20u32 {
            let mut bits = seed.wrapping_mul(31253);
            let mut ambient = 0.0f32;
            let gain = match seed % 3 {
                0 => 0.01,
                1 => 0.08,
                _ => 0.25,
            };
            let clip = (0..duration)
                .map(|_| {
                    bits = bits.wrapping_mul(1664525).wrapping_add(1013904223);
                    let noise = (bits >> 8) as f32 / 8388608.0 - 1.0;
                    ambient += 0.05 * (noise - ambient);
                    gain * if seed.is_multiple_of(2) {
                        noise
                    } else {
                        ambient
                    }
                })
                .collect::<Vec<_>>();
            assert_eq!(
                detect(&root, &clip),
                Err("No speech detected. Try a clearer recording."),
                "noise seed {seed}, length {duration}"
            );
        }
    }
    println!("VAD rejected 6 fixed and 60 seeded negative controls");
    let mut files = ["0.wav", "1.wav", "8k.wav"]
        .map(|name| root.join("sherpa-onnx-whisper-base/test_wavs").join(name))
        .to_vec();
    for lang in ["en", "hi"] {
        files.extend((0..12).map(|i| dir.join(format!("{lang}-{i}.wav"))));
    }
    let energy = |pcm: &[f32]| pcm.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>();
    for pad in [0, rate] {
        let (mut before, mut after, mut worst) = (0.0, 0.0, 1.0f64);
        for (index, file) in files.iter().enumerate() {
            let samples = pcm(&fs::read(file)?)?;
            let mut signal = vec![0.0; pad];
            signal.extend_from_slice(&samples);
            signal.resize(signal.len() + pad, 0.0);
            let (start, end, count) = detect(&root, &signal)?;
            assert!(start < end && end <= signal.len());
            let input = energy(&samples);
            let output = energy(&signal[start..end]);
            assert!(count > 0 && input > 0.0 && output > 0.0);
            println!(
                "VAD {index} retained={:.4}% segments={count}",
                output / input * 100.0
            );
            before += input;
            after += output;
            worst = worst.min(output / input);
        }
        println!(
            "VAD detected {} clips, padding={pad} samples, aggregate energy {:.4}% lowest {:.4}%",
            files.len(),
            100.0 * after / before,
            100.0 * worst
        );
        // This is a signal-energy regression guard, not a word-boundary label.
        assert!(after / before >= 0.99 && worst >= 0.95);
    }
    Ok(())
}

#[test]
#[ignore = "regional offline evaluation needs local VoiceArena samples and pinned speech directory"]
fn regional_speech_probe() -> Test {
    let root = PathBuf::from(env::var_os("RUSTED_SPEECH_DIR").ok_or("Set RUSTED_SPEECH_DIR")?);
    let dir =
        PathBuf::from(env::var_os("RUSTED_REGIONAL_FIXTURES").ok_or("Missing test directory")?);
    let role = env::var("RUSTED_AUDIO_PROBE")?;
    let size = match role.as_str() {
        "base" => Whisper::Base,
        "small" => Whisper::Small,
        _ => return Err("Unknown model".into()),
    };
    for lang in ["en", "hi"] {
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&fs::read(dir.join(format!("{lang}.json")))?)?;
        let (mut n, mut missed, mut total, mut errors) = (0, 0, 0, 0);
        let start = Instant::now();
        let mut duration = 0f64;
        for row in rows {
            let i = row["i"].as_u64().ok_or("Missing index")?;
            let wav = fs::read(dir.join(format!("{lang}-{i}.wav")))?;
            let reference = if let Some(s) = row["t"].as_str() {
                terms(s)
                    .into_iter()
                    .map(|word| vec![word])
                    .collect::<Vec<_>>()
            } else {
                serde_json::from_value(row["t"].clone())?
            };
            duration += pcm(&wav)?.len() as f64 / f64::from(RATE);
            let t = Instant::now();
            let response = transcribe(&root, size, lang, &wav);
            let (diff, count) = lattice_edits(
                &reference,
                response.as_ref().map_or("", |v| v.draft.as_str()),
            );
            if response.is_err() {
                missed += 1;
            }
            n += 1;
            total += count;
            errors += diff;
            println!(
                "CLIP {role} {lang}-{i} success={} elapsed_ms={} edits={diff} words={count}",
                response.is_ok(),
                t.elapsed().as_millis()
            );
        }
        assert!(total > 0);
        println!(
            "REGIONAL {role} {lang}-IN samples={n} missed={missed} duration={duration:.2}s elapsed_ms={} edits={errors} words={total} WER={:.2}% {}",
            start.elapsed().as_millis(),
            100.0 * errors as f64 / total as f64,
            hwm()
        );
    }
    Ok(())
}
