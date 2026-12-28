use super::*;
use crate::config::SpeechConfig;

#[cfg(feature = "speech")]
use rusted_inference::{
    broker::{Role, route},
    speech::{self, Whisper},
};

#[cfg(feature = "speech")]
fn size(cfg: &SpeechConfig) -> Whisper {
    if cfg.small {
        Whisper::Small
    } else {
        Whisper::Base
    }
}

#[cfg(feature = "speech")]
fn configured(cfg: &SpeechConfig, role: Role) -> Option<&Path> {
    let dir = cfg.directory.as_deref()?;
    let capabilities = route(role, speech::installed(dir, size(cfg), role)).capabilities();
    match role {
        Role::Transcription if capabilities.audio_input => Some(dir),
        Role::Speech if capabilities.audio_output => Some(dir),
        _ => None,
    }
}

pub(super) fn name(_cfg: &SpeechConfig) -> Option<String> {
    #[cfg(feature = "speech")]
    if configured(_cfg, Role::Transcription).is_some() {
        return Some(
            if _cfg.small {
                "Whisper Small"
            } else {
                "Whisper Base"
            }
            .to_owned(),
        );
    }
    None
}

pub(super) fn playable(_cfg: &SpeechConfig) -> bool {
    #[cfg(feature = "speech")]
    {
        configured(_cfg, Role::Speech).is_some()
    }
    #[cfg(not(feature = "speech"))]
    {
        false
    }
}

pub(super) fn summary(p: &Project) -> Option<String> {
    let report = p.matching_report()?;
    let (state, _) = engine::outcome(p, report);
    summary_for(state)
}

fn summary_for(state: TaskState) -> Option<String> {
    let text = match state {
        TaskState::Completed => "Verification complete. All project checks passed.",
        TaskState::Failed => "Verification failed. Review the recorded project checks.",
        TaskState::PartiallyCompleted | TaskState::Blocked => {
            "Verification is incomplete. Review the remaining acceptance criteria."
        }
        _ => return None,
    };
    Some(text.into())
}

#[cfg(feature = "speech")]
async fn convert<T: Send + 'static>(
    cfg: &SpeechConfig,
    role: Role,
    f: impl FnOnce(&Path) -> std::result::Result<T, &'static str> + Send + 'static,
) -> Result<T> {
    let dir = configured(cfg, role).ok_or_else(unavailable)?.to_path_buf();
    tokio::time::timeout(
        Duration::from_secs(90),
        blocking(move || f(&dir).map_err(invalid)),
    )
    .await
    .map_err(|_| conflict("Local speech processing timed out."))?
}

fn unavailable() -> ApiError {
    ApiError::ServiceUnavailable {
        message: "Offline speech is disabled. Configure the speech build and pinned files.".into(),
    }
}

pub(super) async fn transcribe(
    _cfg: &SpeechConfig,
    _wav: Vec<u8>,
    _language: String,
) -> Result<String> {
    #[cfg(feature = "speech")]
    {
        let model = size(_cfg);
        convert(_cfg, Role::Transcription, move |root| {
            speech::transcribe(root, model, &_language, &_wav).map(|t| t.draft)
        })
        .await
    }
    #[cfg(not(feature = "speech"))]
    Err(unavailable())
}

pub(super) async fn speak(_cfg: &SpeechConfig, _text: String) -> Result<Vec<u8>> {
    #[cfg(feature = "speech")]
    {
        convert(_cfg, Role::Speech, move |root| {
            rusted_inference::speech::speak(root, &_text)
        })
        .await
    }
    #[cfg(not(feature = "speech"))]
    Err(unavailable())
}

#[cfg(all(test, feature = "speech"))]
#[tokio::test]
#[ignore = "needs the pinned offline speech directory"]
async fn loc_007_spoken_outcomes_round_trip() -> std::result::Result<(), Box<dyn std::error::Error>>
{
    let root = std::env::var_os("RUSTED_SPEECH_DIR").ok_or("Set RUSTED_SPEECH_DIR")?;
    let mut cfg = SpeechConfig {
        directory: Some(root.into()),
        small: false,
    };
    let words = |text: &str| {
        text.split_whitespace()
            .map(|word| {
                word.trim_matches(|ch: char| ch.is_ascii_punctuation())
                    .to_ascii_lowercase()
            })
            .collect::<Vec<_>>()
    };
    let mut generated = Vec::new();
    // Complete synthesis before loading either recognizer.
    for state in [
        TaskState::Completed,
        TaskState::Failed,
        TaskState::PartiallyCompleted,
    ] {
        let text = summary_for(state).ok_or("missing summary")?;
        let started = std::time::Instant::now();
        let audio = speak(&cfg, text.clone()).await?;
        assert!(audio.starts_with(b"RIFF") && audio.len() > 44);
        println!(
            "Playback {state:?} bytes={} elapsed_ms={}",
            audio.len(),
            started.elapsed().as_millis()
        );
        generated.push((text, audio));
    }
    assert_eq!(
        summary_for(TaskState::Blocked),
        summary_for(TaskState::PartiallyCompleted)
    );
    assert!(summary_for(TaskState::Executing).is_none());
    let mut misses = 0;
    for small in [false, true] {
        cfg.small = small;
        for (text, audio) in &generated {
            let transcript = transcribe(&cfg, audio.clone(), "en".into()).await?;
            let matched = words(text) == words(&transcript);
            println!(
                "Playback small={small} words={} matched={matched}",
                words(text).len()
            );
            misses += usize::from(!matched);
        }
    }
    assert_eq!(misses, 0, "Audio needs intelligibility review");
    Ok(())
}
