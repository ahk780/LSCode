//! LS Code's own sounds: a short chime when the AI asks something, needs a yes, or has finished.
//!
//! The sounds are made here, from a few bell-like notes, so they belong to LS Code alone and no
//! sound files travel with the program. Each is under a second, and each says one thing:
//!
//!   - a question rises and is left open, like a voice asking;
//!   - "needs you" taps twice on one note and steps up, harder to miss;
//!   - "done" climbs three notes of a bright chord and rings out;
//!   - "failed" steps down three notes, quietly.
//!
//! Playing never blocks and never fails loudly: with no way to play, the screen rings the
//! terminal's bell instead.

use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Restore the original start of an in-progress turn after attaching to a session.
pub fn turn_start(since_ms: u64) -> Option<Instant> {
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    Instant::now().checked_sub(Duration::from_millis(now_ms.saturating_sub(since_ms)))
}

/// What a sound is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Cue {
    /// The AI asked the user something and waits for the answer.
    Question,
    /// Something needs the user: a yes for a step, a goal to approve, a browser to switch on.
    Attention,
    /// The work is finished.
    Done,
    /// The work stopped without finishing.
    Failed,
}

impl Cue {
    pub const ALL: [Cue; 4] = [Cue::Question, Cue::Attention, Cue::Done, Cue::Failed];

    /// A quick reply or a task the user stopped should finish quietly on every screen.
    pub fn turn_end(end: crate::agent::TurnEnd, elapsed: Duration) -> Option<Self> {
        use crate::agent::TurnEnd;
        match end {
            TurnEnd::Done if elapsed >= Duration::from_secs(5) => Some(Self::Done),
            TurnEnd::Failed => Some(Self::Failed),
            TurnEnd::BudgetReached => Some(Self::Attention),
            TurnEnd::Done | TurnEnd::Cancelled => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Cue::Question => "question",
            Cue::Attention => "attention",
            Cue::Done => "done",
            Cue::Failed => "failed",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Cue::Question => "the AI asks you something",
            Cue::Attention => "the AI needs a yes from you, or needs you to switch something on",
            Cue::Done => "the work is finished",
            Cue::Failed => "the work stopped without finishing",
        }
    }
}

const RATE: u32 = 44_100;

/// One bell-like note: when it starts (seconds), its pitch (Hz), how long it rings, how loud, how
/// much its pitch rises while it sounds (0.03 = three percent), and how bright it is (0 to 1).
struct Note {
    at: f32,
    hz: f32,
    secs: f32,
    gain: f32,
    rise: f32,
    bright: f32,
}

const fn note(at: f32, hz: f32, secs: f32, gain: f32) -> Note {
    Note { at, hz, secs, gain, rise: 0.0, bright: 0.35 }
}

fn notes(cue: Cue) -> Vec<Note> {
    match cue {
        // G5 up to D6, the second note bending upward: left hanging, like a question.
        Cue::Question => vec![note(0.0, 783.99, 0.34, 0.55), Note { rise: 0.035, ..note(0.15, 1174.66, 0.55, 0.6) }],
        // A5 twice, quickly, then E6: a knock, and brighter than the rest.
        Cue::Attention => vec![
            Note { bright: 0.6, ..note(0.0, 880.0, 0.16, 0.6) },
            Note { bright: 0.6, ..note(0.12, 880.0, 0.16, 0.6) },
            Note { bright: 0.6, ..note(0.25, 1318.51, 0.5, 0.62) },
        ],
        // E5, B5, G#6: an open E major chord climbing, each note ringing into the next.
        Cue::Done => vec![note(0.0, 659.25, 0.7, 0.5), note(0.1, 987.77, 0.7, 0.5), note(0.2, 1661.22, 0.9, 0.42)],
        // E5, C5, A4 downward, soft and a little dull.
        Cue::Failed => vec![
            Note { bright: 0.2, ..note(0.0, 659.25, 0.3, 0.45) },
            Note { bright: 0.2, ..note(0.15, 523.25, 0.3, 0.45) },
            Note { bright: 0.2, ..note(0.3, 440.0, 0.6, 0.5) },
        ],
    }
}

/// The sound as samples between -1 and 1.
fn samples(cue: Cue) -> Vec<f32> {
    let notes = notes(cue);
    let total = notes.iter().map(|n| n.at + n.secs).fold(0.0f32, f32::max) + 0.05;
    let mut out = vec![0.0f32; (total * RATE as f32) as usize];
    for n in &notes {
        let (start, len) = ((n.at * RATE as f32) as usize, (n.secs * RATE as f32) as usize);
        let mut phase = 0.0f32;
        for i in 0..len {
            let t = i as f32 / RATE as f32;
            let hz = n.hz * (1.0 + n.rise * (t / n.secs));
            phase += std::f32::consts::TAU * hz / RATE as f32;
            // A bell: the note itself, with quieter octaves above it that die away sooner.
            let wave = phase.sin() + n.bright * (2.0 * phase).sin() * (-t * 9.0).exp() + n.bright * 0.4 * (3.0 * phase).sin() * (-t * 14.0).exp();
            // Struck, not switched on: a few milliseconds in, then ringing down to nothing by its end.
            let attack = (t / 0.006).min(1.0);
            let ring = (-t * 5.5 / n.secs).exp() * (1.0 - (t / n.secs)).max(0.0).powf(0.6);
            if let Some(s) = out.get_mut(start + i) {
                *s += wave * attack * ring * n.gain * 0.5;
            }
        }
    }
    // Notes that overlap must not clip: anything near the top is rounded off.
    for s in out.iter_mut() {
        *s = s.clamp(-1.5, 1.5);
        *s = *s - (*s * *s * *s) / 6.75;
    }
    out
}

/// The sound as a WAV file (16-bit, one channel), for any player.
pub fn wav(cue: Cue) -> Vec<u8> {
    let pcm = samples(cue);
    let bytes = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // one channel
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&bytes.to_le_bytes());
    for s in pcm {
        out.extend_from_slice(&((s * 32_000.0) as i16).to_le_bytes());
    }
    out
}

/// Each sound is made once and kept: the Windows player reads it from memory while it plays.
fn cached(cue: Cue) -> &'static [u8] {
    static ALL: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    let all = ALL.get_or_init(|| Cue::ALL.iter().map(|c| wav(*c)).collect());
    &all[Cue::ALL.iter().position(|c| *c == cue).unwrap_or(0)]
}

/// Whether sounds are silenced from outside (tests, scripts that drive the screen).
fn muted() -> bool {
    cfg!(test) || std::env::var_os("LSCODE_NO_SOUND").is_some()
}

/// Plays a sound without waiting for it. False when there was no way to play it here, so the
/// caller can ring the terminal's bell instead.
pub fn play(cue: Cue) -> bool {
    if muted() {
        return true;
    }
    play_now(cue)
}

#[cfg(windows)]
fn play_now(cue: Cue) -> bool {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(sound: *const u16, module: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_MEMORY: u32 = 0x0004;
    let data = cached(cue);
    // SAFETY: with SND_MEMORY the pointer is read as the bytes of a WAV file. They live in a static
    // for as long as the program runs, which SND_ASYNC needs, and nothing writes to them.
    unsafe { PlaySoundW(data.as_ptr() as *const u16, std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT) != 0 }
}

#[cfg(not(windows))]
fn play_now(cue: Cue) -> bool {
    use std::process::{Command, Stdio};
    // Over SSH the sound would play on the far machine, where nobody hears it.
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return false;
    }
    let path = std::env::temp_dir().join(format!("lscode-{}-{}.wav", cue.name(), env!("CARGO_PKG_VERSION")));
    if !path.exists() && std::fs::write(&path, cached(cue)).is_err() {
        return false;
    }
    let players: &[(&str, &[&str])] = if cfg!(target_os = "macos") { &[("afplay", &[])] } else { &[("pw-play", &[]), ("paplay", &[]), ("aplay", &["-q"])] };
    for (program, args) in players {
        if Command::new(program).args(*args).arg(&path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_is_a_short_valid_wav_that_does_not_clip() {
        for cue in Cue::ALL {
            let w = wav(cue);
            assert_eq!((&w[0..4], &w[8..12], &w[36..40]), (&b"RIFF"[..], &b"WAVE"[..], &b"data"[..]), "{}", cue.name());
            let data = u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize;
            assert_eq!(w.len(), 44 + data, "the header tells the truth about the length");
            assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
            let secs = data as f32 / 2.0 / RATE as f32;
            assert!((0.4..1.3).contains(&secs), "{} lasts {secs} s", cue.name());
            let pcm: Vec<i16> = w[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let peak = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!(peak > 6_000, "{} can be heard (peak {peak})", cue.name());
            assert!(peak < 32_700, "{} does not clip (peak {peak})", cue.name());
            // It starts and ends in silence, so there is no click.
            assert!(pcm[0].abs() < 300 && pcm[pcm.len() - 1].abs() < 300, "{}", cue.name());
        }
    }

    #[test]
    fn no_two_sounds_are_the_same() {
        let all: Vec<Vec<u8>> = Cue::ALL.iter().map(|c| wav(*c)).collect();
        for a in 0..all.len() {
            for b in a + 1..all.len() {
                assert_ne!(all[a], all[b]);
            }
        }
        // And each is the same every time it is made.
        assert_eq!(wav(Cue::Done), wav(Cue::Done));
    }

    #[test]
    fn a_question_goes_up_and_a_failure_goes_down() {
        let (q, f) = (notes(Cue::Question), notes(Cue::Failed));
        assert!(q.last().unwrap().hz > q[0].hz && q.last().unwrap().rise > 0.0);
        assert!(f.windows(2).all(|w| w[1].hz < w[0].hz));
    }
}
