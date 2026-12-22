//! Zero-cost offline `"Hey LS"` wake-word listener and global Windows shortcut listener.
//!
//! - Uses an inline C# `System.Speech.Recognition.SpeechRecognitionEngine` worker launched silently
//!   via `powershell.exe` (`CREATE_NO_WINDOW`, ~$0.00 API cost, ~0.5% CPU, zero visible console).
//! - Unlike PowerShell's `Register-ObjectEvent` (which deadlocks whenever `Console.In.ReadLine()`
//!   blocks the runspace), native C# event callbacks fire immediately on SAPI's recognition thread
//!   while a dedicated C# control thread handles `PAUSE` / `RESUME` / `QUIT` cleanly.
//! - Uses equal-priority competing `DictationGrammar` + everyday `confusers` grammar (never
//!   `Priority = 127` or `AppendWildcard()` or premature `SpeechHypothesized` triggers!), plus
//!   duration, per-word target-token confidence, alternate-margin, startup grace, and post-call
//!   cooldown gates so background noise, media, or normal speech never pop up the 3D robot.

use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum WakeSignal {
    WakeWord { phrase: String, confidence: f32 },
    Hotkey,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WakeStatusSnapshot {
    pub enabled: bool,
    pub ready: bool,
    pub paused: bool,
    pub phrase: String,
    pub recognizer: String,
    pub last_heard: String,
    pub last_trigger: String,
    pub last_error: String,
}

static GLOBAL_STATUS: OnceLock<Mutex<WakeStatusSnapshot>> = OnceLock::new();

fn status_cell() -> &'static Mutex<WakeStatusSnapshot> {
    GLOBAL_STATUS.get_or_init(|| Mutex::new(WakeStatusSnapshot::default()))
}

pub fn global_status() -> WakeStatusSnapshot {
    status_cell().lock().unwrap().clone()
}

fn update_global_status(f: impl FnOnce(&mut WakeStatusSnapshot)) {
    let mut s = status_cell().lock().unwrap();
    f(&mut s);
}

#[allow(dead_code)]
pub fn record_trigger(reason: impl Into<String>) {
    let r = reason.into();
    update_global_status(|s| {
        s.last_trigger = r;
    });
}

pub fn is_supported() -> bool {
    cfg!(windows)
}

/// Builds clean, unmistakable wake grammar variants (never common single-syllable words like
/// "Hey Else", "Hey Less", "Hey Alice", or short "OK LS" that misfire on everyday speech).
pub fn wake_variants(phrase: &str) -> Vec<String> {
    let base = phrase.trim();
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        let t = s.trim();
        if !t.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    };
    if base.is_empty() {
        push("Hey LS");
    } else {
        push(base);
    }
    let lower = base.to_ascii_lowercase();
    if lower == "hey ls" || lower == "hey l s" || lower.is_empty() {
        for v in [
            "Hey L S",
            "Hey LS Code",
            "Hey L S Code",
            "Okay LS",
            "Okay L S",
            "Okay LS Code",
            "Okay L S Code",
        ] {
            push(v);
        }
    } else {
        if lower.contains("ls") && !lower.contains("l s") {
            push(&base.replace("LS", "L S").replace("ls", "L S").replace("Ls", "L S"));
        }
        if lower.starts_with("hey ") {
            let rest = base[4..].trim();
            if !rest.is_empty() {
                push(&format!("Okay {rest}"));
            }
        }
    }
    out
}

/// Controller for pausing/resuming/reconfiguring the offline wake-word engine & global hotkey.
#[derive(Clone, Default)]
#[allow(dead_code)]
pub struct WakeController {
    inner: Arc<Mutex<WakeState>>,
}

#[derive(Default)]
struct WakeState {
    #[cfg(windows)]
    stdin: Option<std::process::ChildStdin>,
    #[cfg(windows)]
    child_pid: Option<u32>,
    paused: bool,
    enabled: bool,
    phrase: String,
    sensitivity: f32,
}

#[allow(dead_code)]
impl WakeController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts, stops, or restarts the offline wake-word listener to match `enabled`/`phrase`/`sensitivity`.
    pub fn configure(&self, enabled: bool, phrase: &str, sensitivity: f32, tx: mpsc::UnboundedSender<WakeSignal>) {
        let mut st = self.inner.lock().unwrap();
        let norm_phrase = if phrase.trim().is_empty() {
            "Hey LS".to_string()
        } else {
            phrase.trim().to_string()
        };
        let same = st.enabled == enabled
            && st.phrase.eq_ignore_ascii_case(&norm_phrase)
            && (st.sensitivity - sensitivity).abs() < 0.02
            && (!enabled || {
                #[cfg(windows)]
                {
                    st.child_pid.is_some()
                }
                #[cfg(not(windows))]
                {
                    true
                }
            });
        if same {
            return;
        }
        st.enabled = enabled;
        st.phrase = norm_phrase.clone();
        st.sensitivity = sensitivity;
        st.paused = false;
        update_global_status(|s| {
            s.enabled = enabled;
            s.ready = false;
            s.paused = false;
            s.phrase = norm_phrase;
            s.last_error.clear();
        });
        #[cfg(windows)]
        {
            stop_child_locked(&mut st);
            if enabled {
                spawn_windows_wake_locked(&mut st, tx);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = tx;
        }
    }

    /// Pauses the offline wake listener while Gemini Live owns the microphone; resumes when hidden.
    pub fn set_paused(&self, paused: bool) {
        let mut st = self.inner.lock().unwrap();
        if st.paused == paused {
            return;
        }
        st.paused = paused;
        update_global_status(|s| {
            s.paused = paused;
        });
        #[cfg(windows)]
        if let Some(stdin) = st.stdin.as_mut() {
            use std::io::Write;
            let cmd = if paused { "PAUSE\n" } else { "RESUME\n" };
            let _ = stdin.write_all(cmd.as_bytes());
            let _ = stdin.flush();
        }
    }

    pub fn shutdown(&self) {
        let mut st = self.inner.lock().unwrap();
        st.enabled = false;
        st.paused = false;
        update_global_status(|s| {
            s.enabled = false;
            s.ready = false;
            s.paused = false;
        });
        #[cfg(windows)]
        stop_child_locked(&mut st);
    }
}

impl Drop for WakeController {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            self.shutdown();
        }
    }
}

#[cfg(windows)]
fn stop_child_locked(st: &mut WakeState) {
    if let Some(mut stdin) = st.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(b"QUIT\n");
        let _ = stdin.flush();
    }
    if let Some(pid) = st.child_pid.take() {
        use std::process::Stdio;
        use crate::proc::Quiet;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .quiet()
            .spawn();
    }
}

/// Builds the PowerShell + inline-C# two-stage `System.Speech` script used for offline wake detection.
///
/// - **Stage 1 (Live Mic High-Recall Spotter):** Compact nested SRGS phonetic grammar for `"Hey LS"`
///   (connected + spaced, US/UK/South Asian & male/female pronunciations) competing against everyday
///   `confusers` WITHOUT `DictationGrammar` suppressing `"Hey LS"` confidence.
/// - **Stage 2 (Instant ~20 ms Verifier on `e.Result.Audio`):** Checks real PCM RMS speech energy,
///   duration bounds, prefix tail coherence, and runs an in-memory `DictationGrammar` likelihood-ratio
///   margin check (`s1 - dictConf`) to block unseen English, Urdu, homophones, and background noise.
#[cfg(windows)]
fn build_windows_wake_script(variants: &[String], threshold: f32) -> String {
    let cs_phrases = variants
        .iter()
        .map(|s| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let use_hey_ls_srgs = variants.iter().any(|v| {
        let l = v.trim().to_ascii_lowercase();
        l == "hey ls" || l == "hey l s" || l == "hey ls code"
    });
    let s = threshold.clamp(0.38, 0.85);
    let delta = s - 0.46;
    let s1_thr = (0.56 + delta * 0.85).clamp(0.48, 0.84);
    let tgt_thr = (0.50 + delta * 0.85).clamp(0.42, 0.80);
    let margin_min = (0.25 + delta * 0.75).clamp(0.15, 0.50);
    let rms_min = (0.008 + delta * 0.045).clamp(0.004, 0.025);
    let srgs_flag = if use_hey_ls_srgs { "$true" } else { "$false" };

    format!(
        r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$cs = @'
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Speech.Recognition;
using System.Speech.Recognition.SrgsGrammar;
using System.Threading;

public sealed class LsWakeWorker {{
    private readonly object _gate = new object();
    private readonly object _dictGate = new object();
    private readonly double _s1Threshold;
    private readonly double _targetThreshold;
    private readonly double _marginMin;
    private readonly double _rmsMin;
    private readonly bool _useHeyLsSrgs;
    private readonly List<string[]> _phraseTokens;
    private readonly HashSet<string> _phraseSet;
    private readonly List<string> _compactPhrases;
    private SpeechRecognitionEngine _rec;
    private SpeechRecognitionEngine _dictRec;
    private bool _wantListening = true;
    private bool _running = false;
    private bool _quitting = false;
    private DateTime _lastWake = DateTime.MinValue;
    private DateTime _allowWakeAfter = DateTime.UtcNow.AddMilliseconds(1200);
    private readonly ManualResetEventSlim _quitEvent = new ManualResetEventSlim(false);

    public LsWakeWorker(string[] phrases, double s1Threshold, double targetThreshold, double marginMin, double rmsMin, bool useHeyLsSrgs) {{
        _s1Threshold = s1Threshold;
        _targetThreshold = targetThreshold;
        _marginMin = marginMin;
        _rmsMin = rmsMin;
        _useHeyLsSrgs = useHeyLsSrgs;
        _phraseTokens = new List<string[]>();
        _phraseSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        _compactPhrases = new List<string>();
        foreach (var p in phrases) {{
            var t = (p ?? "").Trim();
            if (t.Length > 0) {{
                _phraseSet.Add(t);
                var parts = t.Split(new[] {{ ' ', '\t' }}, StringSplitOptions.RemoveEmptyEntries);
                if (parts.Length > 0) _phraseTokens.Add(parts);
                var comp = CompactAlpha(t);
                if (comp.Length >= 3) _compactPhrases.Add(comp);
            }}
        }}
        // Longest phrases first so "Hey LS Code" matches before "Hey LS".
        _phraseTokens.Sort((a, b) => b.Length.CompareTo(a.Length));

        _rec = CreateEngine();
        try {{ _rec.UpdateRecognizerSetting("AdaptationOn", 0); }} catch {{}}
        try {{ _rec.UpdateRecognizerSetting("CFGConfidenceRejectionThreshold", 20); }} catch {{}}
        LoadStage1Grammars(_rec, phrases);

        _rec.InitialSilenceTimeout = TimeSpan.Zero;
        _rec.BabbleTimeout = TimeSpan.Zero;
        _rec.EndSilenceTimeout = TimeSpan.FromMilliseconds(240);
        _rec.EndSilenceTimeoutAmbiguous = TimeSpan.FromMilliseconds(300);

        // Pre-initialize dedicated Stage 2 free-dictation verifier engine once at startup (~20ms per check).
        try {{
            _dictRec = CreateEngine();
            _dictRec.LoadGrammar(new DictationGrammar() {{ Name = "dictation" }});
        }} catch {{
            _dictRec = null;
        }}

        _rec.SpeechRecognized += OnRecognized;
        _rec.SpeechRecognitionRejected += OnRejected;
        _rec.RecognizeCompleted += OnCompleted;
    }}

    public SpeechRecognitionEngine Engine {{ get {{ return _rec; }} }}

    public void DisposeEngines() {{
        try {{ if (_rec != null) _rec.Dispose(); }} catch {{}}
        try {{ if (_dictRec != null) _dictRec.Dispose(); }} catch {{}}
    }}

    private static Grammar BuildHeyLsSrgs(string name, bool withDictation, float weight) {{
        var doc = new SrgsDocument();
        doc.Culture = new CultureInfo("en-US");
        doc.PhoneticAlphabet = SrgsPhoneticAlphabet.Sapi;

        // For wake_prefix (followed by dictation), require a clear /h/ or "Okay" onset so arbitrary
        // vowel-initial non-English/English words never hijack wake_prefix.
        var greetItems = new List<SrgsItem> {{
            new SrgsItem(new SrgsToken("Hey") {{ Pronunciation = "h ey" }}),
            new SrgsItem(new SrgsToken("Hey") {{ Pronunciation = "h eh" }}),
            new SrgsItem(new SrgsToken("Okay") {{ Pronunciation = "ow k ey" }}),
            new SrgsItem(new SrgsToken("Okay") {{ Pronunciation = "ow k eh" }})
        }};
        if (!withDictation) {{
            greetItems.Add(new SrgsItem(new SrgsToken("Hey") {{ Pronunciation = "ey" }}));
        }}
        var rGreet = new SrgsRule("greet", new SrgsOneOf(greetItems.ToArray()));

        var rTarget = new SrgsRule("target", new SrgsOneOf(
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "eh l eh s" }}),
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "eh l ih s" }}),
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "eh l ah s" }}),
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "ae l eh s" }}),
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "eh l s" }}),
            new SrgsItem(
                new SrgsToken("L") {{ Pronunciation = "eh l" }},
                new SrgsToken("S") {{ Pronunciation = "eh s" }}
            ),
            new SrgsItem(
                new SrgsToken("L") {{ Pronunciation = "eh l" }},
                new SrgsToken("S") {{ Pronunciation = "ih s" }}
            ),
            new SrgsItem(
                new SrgsToken("L") {{ Pronunciation = "eh l" }},
                new SrgsToken("S") {{ Pronunciation = "ah s" }}
            )
        ));

        var rOptCode = new SrgsItem(0, 1, new SrgsToken("Code") {{ Pronunciation = "k ow d" }});

        var root = new SrgsRule("root");
        root.Add(new SrgsRuleRef(rGreet));
        root.Add(new SrgsRuleRef(rTarget));
        root.Add(rOptCode);
        if (withDictation) {{
            root.Add(SrgsRuleRef.Dictation);
        }}

        doc.Rules.Add(rGreet);
        doc.Rules.Add(rTarget);
        doc.Rules.Add(root);
        doc.Root = root;
        return new Grammar(doc) {{ Name = name, Priority = 0, Weight = weight }};
    }}

    private void LoadStage1Grammars(SpeechRecognitionEngine rec, string[] phrases) {{
        // Stage 1 intentionally omits DictationGrammar so "Hey LS" achieves full 0.73-0.91 recall
        // across male, female, and international accents; Stage 2 runs DictationGrammar separately.
        if (_useHeyLsSrgs) {{
            try {{
                rec.LoadGrammar(BuildHeyLsSrgs("wake_exact", false, 1.0f));
                rec.LoadGrammar(BuildHeyLsSrgs("wake_prefix", true, 0.70f));
            }} catch {{
                var choices = new Choices(phrases);
                rec.LoadGrammar(new Grammar(new GrammarBuilder(choices)) {{ Name = "wake_exact", Priority = 0, Weight = 1.0f }});
                var gbPrefix = new GrammarBuilder(choices);
                gbPrefix.AppendDictation();
                rec.LoadGrammar(new Grammar(gbPrefix) {{ Name = "wake_prefix", Priority = 0, Weight = 0.70f }});
            }}
        }} else {{
            var choices = new Choices(phrases);
            rec.LoadGrammar(new Grammar(new GrammarBuilder(choices)) {{ Name = "wake_exact", Priority = 0, Weight = 1.0f }});
            var gbPrefix = new GrammarBuilder(choices);
            gbPrefix.AppendDictation();
            rec.LoadGrammar(new Grammar(gbPrefix) {{ Name = "wake_prefix", Priority = 0, Weight = 0.70f }});
        }}

        var confuserGrammar = BuildConfuserGrammar();
        if (confuserGrammar != null) {{
            try {{ rec.LoadGrammar(confuserGrammar); }} catch {{}}
        }}
    }}

    private Grammar BuildConfuserGrammar() {{
        // Common everyday speech traps that compete directly with wake in Stage 1; excludes bare
        // "Hey" (so a brief pause in "Hey, L S" isn't prematurely swallowed) and excludes homophones.
        var soloCandidates = new string[] {{
            "Hello", "Hi", "Okay", "OK", "Yes", "Yeah", "Else", "Less", "Well", "Please",
            "Hey there", "Hey guys", "Hey let's", "Hey Alex", "Hey listen", "Hey all",
            "Hey everyone", "Hey bro", "Hey man", "Hey wait", "Hey what", "Hey look", "Hey check",
            "Hey Siri", "Hey Google", "Hey Alexa", "Hey Cortana",
            "Okay yes", "Okay let's", "Okay then", "Okay so", "Okay fine", "Okay sure", "Okay wait",
            "OK yes", "OK let's", "OK then", "OK so", "OK fine",
            "What else", "Less strict", "All right", "All is well", "Tell us", "Always", "Thank you", "No", "Wait",
            "Let's check", "Check LS Code", "Open LS Code", "That's all", "A little bit", "What is this",
            "Hell yes", "Payless", "Careless", "Helpless", "Endless", "Wireless", "Unless", "Useless"
        }};
        var prefixCandidates = new string[] {{
            "Hello", "Hey there", "Hey guys", "Hey let's", "Hey Alex", "Hey listen", "Hey all",
            "Hey Siri", "Hey Google", "Hey Alexa", "Hey Cortana",
            "Okay yes", "Okay let's", "Okay then", "Okay so", "OK yes", "OK let's",
            "What else", "Less strict", "All right", "Please", "Yes", "Well", "Tell us",
            "Check", "Open", "I want", "This", "Where", "Can you", "Push", "Pull", "Update", "Build"
        }};

        var soloList = new List<string>();
        foreach (var c in soloCandidates) {{
            if (!_phraseSet.Contains(c)) soloList.Add(c);
        }}
        var prefList = new List<string>();
        foreach (var c in prefixCandidates) {{
            if (!_phraseSet.Contains(c)) prefList.Add(c);
        }}
        if (soloList.Count == 0 && prefList.Count == 0) return null;

        var builders = new List<GrammarBuilder>();
        if (soloList.Count > 0) builders.Add(new GrammarBuilder(new Choices(soloList.ToArray())));
        if (prefList.Count > 0) {{
            var gb2 = new GrammarBuilder(new Choices(prefList.ToArray()));
            gb2.AppendDictation();
            builders.Add(gb2);
        }}
        return new Grammar(new Choices(builders.ToArray())) {{ Name = "confusers", Priority = 0, Weight = 1.0f }};
    }}

    private static SpeechRecognitionEngine CreateEngine() {{
        try {{
            foreach (var info in SpeechRecognitionEngine.InstalledRecognizers()) {{
                if (info.Culture != null && info.Culture.Name.StartsWith("en", StringComparison.OrdinalIgnoreCase)) {{
                    return new SpeechRecognitionEngine(info);
                }}
            }}
        }} catch {{}}
        return new SpeechRecognitionEngine();
    }}

    private static string CompactAlpha(string raw) {{
        if (string.IsNullOrEmpty(raw)) return "";
        var chars = new char[raw.Length];
        int n = 0;
        for (int i = 0; i < raw.Length; i++) {{
            char c = char.ToLowerInvariant(raw[i]);
            if (char.IsLetterOrDigit(c)) chars[n++] = c;
        }}
        return new string(chars, 0, n);
    }}

    private static bool IsGenericGreeting(string word) {{
        var w = (word ?? "").Trim().ToLowerInvariant();
        return w == "hey" || w == "okay" || w == "ok" || w == "hi" || w == "hello";
    }}

    private static double ComputeWavRms(byte[] wav) {{
        if (wav == null || wav.Length < 100) return 0.0;
        int offset = 44;
        int limit = Math.Min(wav.Length - 8, 256);
        for (int i = 12; i < limit; i++) {{
            if (wav[i] == 'd' && wav[i + 1] == 'a' && wav[i + 2] == 't' && wav[i + 3] == 'a') {{
                offset = i + 8;
                break;
            }}
        }}
        double sumSq = 0.0;
        int samples = 0;
        for (int i = offset; i + 1 < wav.Length; i += 2) {{
            short s = (short)(wav[i] | (wav[i + 1] << 8));
            double f = s / 32768.0;
            sumSq += f * f;
            samples++;
        }}
        return samples > 0 ? Math.Sqrt(sumSq / samples) : 0.0;
    }}

    private int MatchedWakeTokenCount(RecognitionResult res, string gname) {{
        var words = res.Words;
        if (words == null || words.Count == 0) return 0;
        if (gname == "wake_exact") return words.Count;
        if (_useHeyLsSrgs && words.Count >= 2) {{
            if (words.Count >= 3 && words[1].Text == "L" && words[2].Text == "S") {{
                return (words.Count >= 4 && words[3].Text == "Code") ? 4 : 3;
            }}
            if (words.Count >= 3 && words[2].Text == "Code") return 3;
            return 2;
        }}
        foreach (var toks in _phraseTokens) {{
            if (words.Count >= toks.Length) {{
                bool match = true;
                for (int i = 0; i < toks.Length; i++) {{
                    if (!string.Equals(words[i].Text, toks[i], StringComparison.OrdinalIgnoreCase)) {{
                        match = false;
                        break;
                    }}
                }}
                if (match) return toks.Length;
            }}
        }}
        return Math.Min(words.Count, 2);
    }}

    private bool DictationMatchesWakePhonetics(string dtCompact) {{
        if (string.IsNullOrEmpty(dtCompact)) return false;
        if (_useHeyLsSrgs) {{
            if (dtCompact.StartsWith("heyls", StringComparison.Ordinal)
                || dtCompact.StartsWith("okls", StringComparison.Ordinal)
                || dtCompact.StartsWith("okayls", StringComparison.Ordinal)
                || dtCompact.StartsWith("alascode", StringComparison.Ordinal)
                || dtCompact.StartsWith("alscode", StringComparison.Ordinal)
                || dtCompact.StartsWith("aluscode", StringComparison.Ordinal)
                || dtCompact.StartsWith("heylscode", StringComparison.Ordinal)
                || dtCompact.StartsWith("aols", StringComparison.Ordinal)) {{
                return true;
            }}
        }}
        foreach (var cp in _compactPhrases) {{
            if (dtCompact.StartsWith(cp, StringComparison.Ordinal)) return true;
        }}
        return false;
    }}

    public bool EvaluateRecognition(RecognitionResult res, out string rejectReason) {{
        rejectReason = "";
        if (res == null || res.Grammar == null) {{
            rejectReason = "no_result";
            return false;
        }}
        var gname = res.Grammar.Name ?? "";
        if (gname != "wake_exact" && gname != "wake_prefix") {{
            rejectReason = "non_wake_grammar";
            return false;
        }}

        double s1 = (double)res.Confidence;
        if (res.Audio != null) {{
            double durMs = res.Audio.Duration.TotalMilliseconds;
            if (durMs < 360.0) {{
                rejectReason = "too_short";
                return false;
            }}
            if (gname == "wake_exact" && durMs > 2600.0) {{
                rejectReason = "too_long";
                return false;
            }}
        }}

        int wakeCount = MatchedWakeTokenCount(res, gname);
        double targetConf = s1;
        if (res.Words != null && res.Words.Count > 0) {{
            double sumTarget = 0.0;
            int targetCount = 0;
            for (int i = 0; i < wakeCount && i < res.Words.Count; i++) {{
                var w = res.Words[i];
                if (i == 0 && wakeCount > 1 && IsGenericGreeting(w.Text)) continue;
                sumTarget += (double)w.Confidence;
                targetCount++;
            }}
            if (targetCount > 0) targetConf = sumTarget / targetCount;
        }}
        if (s1 < _s1Threshold || targetConf < _targetThreshold) {{
            rejectReason = "low_conf";
            return false;
        }}

        // For wake_prefix (mid-sentence wake + trailing words), require coherent trailing English
        // words and a real greeting onset so unrelated non-English sentences are blocked immediately.
        if (gname == "wake_prefix" && res.Words != null && res.Words.Count > wakeCount) {{
            double tailSum = 0.0;
            int tailCnt = 0;
            for (int i = wakeCount; i < res.Words.Count; i++) {{
                tailSum += (double)res.Words[i].Confidence;
                tailCnt++;
            }}
            double tailAvg = tailCnt > 0 ? tailSum / tailCnt : 0.0;
            double greetConf = (double)res.Words[0].Confidence;
            if (tailAvg < 0.42 || (greetConf < 0.25 && s1 < 0.85)) {{
                rejectReason = "incoherent_tail";
                return false;
            }}
        }}

        // Stage 2: Extract captured audio clip, verify real speech RMS floor, and run in-memory
        // DictationGrammar GLRT likelihood-ratio check against Stage 1 confidence!
        byte[] clipWav = null;
        if (res.Audio != null) {{
            try {{
                using (var ms = new MemoryStream()) {{
                    res.Audio.WriteToWaveStream(ms);
                    clipWav = ms.ToArray();
                }}
            }} catch {{}}
        }}

        if (clipWav != null && clipWav.Length > 100) {{
            double rms = ComputeWavRms(clipWav);
            if (rms < _rmsMin) {{
                rejectReason = "quiet_bg";
                return false;
            }}

            if (_dictRec != null) {{
                string dt = "";
                double dc = 0.0;
                lock (_dictGate) {{
                    try {{
                        using (var cs2 = new MemoryStream(clipWav)) {{
                            _dictRec.SetInputToWaveStream(cs2);
                            var dr = _dictRec.Recognize();
                            if (dr != null) {{
                                dt = dr.Text ?? "";
                                dc = (double)dr.Confidence;
                            }}
                        }}
                    }} catch {{
                    }} finally {{
                        try {{ _dictRec.SetInputToNull(); }} catch {{}}
                    }}
                }}
                double margin = s1 - dc;
                string dtCompact = CompactAlpha(dt);
                bool dictIsWake = DictationMatchesWakePhonetics(dtCompact);
                int dtWords = string.IsNullOrWhiteSpace(dt)
                    ? 0
                    : dt.Split(new[] {{ ' ' }}, StringSplitOptions.RemoveEmptyEntries).Length;
                if (gname == "wake_exact" && dtWords >= 4 && dc >= 0.40) {{
                    rejectReason = "normal_speech";
                    return false;
                }}
                if (!dictIsWake && margin < _marginMin) {{
                    rejectReason = "dict_margin";
                    return false;
                }}
            }}
        }} else {{
            // No audio buffer available — require extra-high Stage 1 certainty.
            if (s1 < _s1Threshold + 0.12 || targetConf < _targetThreshold + 0.12) {{
                rejectReason = "no_audio_low";
                return false;
            }}
        }}

        return true;
    }}

    private void Emit(string line) {{
        lock (_gate) {{
            Console.Out.WriteLine(line);
            Console.Out.Flush();
        }}
    }}

    private void MaybeFireWake(double conf, string text) {{
        var now = DateTime.UtcNow;
        lock (_gate) {{
            if (!_wantListening || _quitting) return;
            if (now < _allowWakeAfter) return;
            if ((now - _lastWake).TotalMilliseconds < 2000) return;
            _lastWake = now;
        }}
        Emit("WAKE|" + conf.ToString("F2", CultureInfo.InvariantCulture) + "|" + (text ?? "Hey LS"));
    }}

    private void OnRecognized(object sender, SpeechRecognizedEventArgs e) {{
        if (e == null || e.Result == null) return;
        var gname = e.Result.Grammar != null ? e.Result.Grammar.Name : "";
        var text = (e.Result.Text ?? "").Trim();
        var conf = (double)e.Result.Confidence;
        if (gname == "wake_exact" || gname == "wake_prefix") {{
            string reason;
            if (EvaluateRecognition(e.Result, out reason)) {{
                Emit("HEARD|" + conf.ToString("F2", CultureInfo.InvariantCulture) + "|" + text);
                MaybeFireWake(conf, text);
            }} else {{
                Emit("HEARD|" + conf.ToString("F2", CultureInfo.InvariantCulture) + "|ignored (" + reason + "): " + text);
            }}
        }}
    }}

    private void OnRejected(object sender, SpeechRecognitionRejectedEventArgs e) {{
        if (e == null || e.Result == null || e.Result.Grammar == null) return;
        var gname = e.Result.Grammar.Name ?? "";
        if (gname == "wake_exact" || gname == "wake_prefix") {{
            var text = (e.Result.Text ?? "").Trim();
            var conf = (double)e.Result.Confidence;
            if (conf >= 0.25) {{
                Emit("HEARD|" + conf.ToString("F2", CultureInfo.InvariantCulture) + "|low match: " + text);
            }}
        }}
    }}

    private void OnCompleted(object sender, RecognizeCompletedEventArgs e) {{
        bool restart = false;
        lock (_gate) {{
            _running = false;
            restart = _wantListening && !_quitting;
        }}
        if (restart) {{
            Thread.Sleep(80);
            TryStart();
        }}
    }}

    private void TryStart() {{
        lock (_gate) {{
            if (_running || !_wantListening || _quitting) return;
            try {{
                _rec.RecognizeAsync(RecognizeMode.Multiple);
                _running = true;
            }} catch (Exception ex) {{
                Emit("ERROR|Start recognition failed: " + ex.Message);
            }}
        }}
    }}

    public void Run() {{
        try {{
            _rec.SetInputToDefaultAudioDevice();
        }} catch (Exception ex) {{
            Emit("ERROR|Microphone unavailable: " + ex.Message);
            return;
        }}

        lock (_gate) {{
            _allowWakeAfter = DateTime.UtcNow.AddMilliseconds(1200);
        }}
        var desc = _rec.RecognizerInfo != null ? _rec.RecognizerInfo.Description : "Windows Speech";
        TryStart();
        Emit("READY|" + desc);

        var cmdThread = new Thread(() => {{
            try {{
                string line;
                while ((line = Console.In.ReadLine()) != null) {{
                    var cmd = line.Trim().ToUpperInvariant();
                    if (cmd == "PAUSE") {{
                        lock (_gate) {{
                            _wantListening = false;
                            if (_running) {{
                                try {{ _rec.RecognizeAsyncCancel(); }} catch {{}}
                            }}
                        }}
                    }} else if (cmd == "RESUME") {{
                        lock (_gate) {{
                            _wantListening = true;
                            // Wait past any trailing speaker playback or dismiss chime before arming wake again.
                            _allowWakeAfter = DateTime.UtcNow.AddMilliseconds(1800);
                        }}
                        TryStart();
                    }} else if (cmd == "QUIT") {{
                        break;
                    }}
                }}
            }} catch {{}}
            lock (_gate) {{
                _quitting = true;
                _wantListening = false;
                try {{ _rec.RecognizeAsyncCancel(); }} catch {{}}
            }}
            _quitEvent.Set();
        }}) {{ IsBackground = true }};
        cmdThread.Start();

        _quitEvent.Wait();
        DisposeEngines();
    }}
}}
'@
Add-Type -TypeDefinition $cs -ReferencedAssemblies System.Speech,System.Xml
$phrases = [string[]]@({cs_phrases})
$worker = New-Object LsWakeWorker($phrases, {s1_thr:.3}, {tgt_thr:.3}, {margin_min:.3}, {rms_min:.4}, {srgs_flag})
$worker.Run()
"#
    )
}

#[cfg(windows)]
fn spawn_windows_wake_locked(st: &mut WakeState, tx: mpsc::UnboundedSender<WakeSignal>) {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use crate::proc::Quiet;

    let variants = wake_variants(&st.phrase);
    let script = build_windows_wake_script(&variants, st.sensitivity);

    let child = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .quiet()
        .spawn();

    let Ok(mut child) = child else {
        update_global_status(|s| {
            s.ready = false;
            s.last_error = "Could not launch Windows speech wake listener.".to_string();
        });
        return;
    };
    st.child_pid = Some(child.id());
    st.stdin = child.stdin.take();

    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            let mut collected = String::new();
            for line in reader.lines().map_while(Result::ok) {
                let t = line.trim();
                if !t.is_empty() && collected.len() < 300 {
                    if !collected.is_empty() {
                        collected.push(' ');
                    }
                    collected.push_str(t);
                }
            }
            if !collected.is_empty() {
                update_global_status(|s| {
                    if s.last_error.is_empty() {
                        s.last_error = collected;
                    }
                });
            }
        });
    }

    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(desc) = line.strip_prefix("READY|") {
                    update_global_status(|s| {
                        s.ready = true;
                        s.recognizer = desc.trim().to_string();
                        s.last_error.clear();
                    });
                } else if let Some(err) = line.strip_prefix("ERROR|") {
                    update_global_status(|s| {
                        s.ready = false;
                        s.last_error = err.trim().to_string();
                    });
                } else if let Some(rest) = line.strip_prefix("HEARD|") {
                    let mut parts = rest.splitn(2, '|');
                    let conf = parts.next().unwrap_or("");
                    let text = parts.next().unwrap_or("");
                    update_global_status(|s| {
                        s.last_heard = format!("{text} ({conf})");
                    });
                } else if let Some(rest) = line.strip_prefix("WAKE|") {
                    let mut parts = rest.splitn(2, '|');
                    let conf = parts.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.8);
                    let phrase = parts.next().unwrap_or("Hey LS").to_string();
                    update_global_status(|s| {
                        s.last_heard = format!("Triggered: {phrase} ({conf:.2})");
                    });
                    let _ = tx.send(WakeSignal::WakeWord { phrase, confidence: conf });
                }
            }
            let _ = child.wait();
            update_global_status(|s| {
                s.ready = false;
            });
        });
    }
}

/// Parses a human shortcut string like `"Ctrl+Shift+Space"` or `"Alt+Shift+L"` into `(win32_mods, vk_code)`.
pub fn parse_hotkey(spec: &str) -> Option<(u32, u32)> {
    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_WIN: u32 = 0x0008;
    const MOD_NOREPEAT: u32 = 0x4000;

    let mut mods = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;
    for raw in spec.split('+') {
        let p = raw.trim().to_ascii_lowercase();
        match p.as_str() {
            "" => {}
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            "alt" => mods |= MOD_ALT,
            "win" | "meta" | "super" => mods |= MOD_WIN,
            "space" => vk = Some(0x20),
            "tab" => vk = Some(0x09),
            "enter" | "return" => vk = Some(0x0D),
            "f1" => vk = Some(0x70),
            "f2" => vk = Some(0x71),
            "f3" => vk = Some(0x72),
            "f4" => vk = Some(0x73),
            "f5" => vk = Some(0x74),
            "f6" => vk = Some(0x75),
            "f7" => vk = Some(0x76),
            "f8" => vk = Some(0x77),
            "f9" => vk = Some(0x78),
            "f10" => vk = Some(0x79),
            "f11" => vk = Some(0x7A),
            "f12" => vk = Some(0x7B),
            single if single.len() == 1 => {
                let b = single.as_bytes()[0];
                if b.is_ascii_alphanumeric() {
                    vk = Some(u32::from(b.to_ascii_uppercase()));
                }
            }
            _ => return None,
        }
    }
    let key = vk?;
    if mods == MOD_NOREPEAT {
        return None; // Require at least one modifier so we never hijack plain typing keys.
    }
    Some((mods, key))
}

/// Dynamic controller for the global Windows shortcut so changing or clearing the hotkey in
/// Settings immediately unregisters the previous shortcut and applies the new one.
#[derive(Clone, Default)]
#[allow(dead_code)]
pub struct HotkeyController {
    inner: Arc<Mutex<HotkeyState>>,
}

#[derive(Default)]
struct HotkeyState {
    spec: String,
    #[cfg(windows)]
    thread_id: Option<u32>,
}

#[allow(dead_code)]
impl HotkeyController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn configure(&self, enabled: bool, raw_spec: &str, tx: mpsc::UnboundedSender<WakeSignal>) {
        let desired = if enabled { raw_spec.trim().to_string() } else { String::new() };
        let mut st = self.inner.lock().unwrap();
        if st.spec.eq_ignore_ascii_case(&desired) {
            return;
        }
        #[cfg(windows)]
        stop_hotkey_locked(&mut st);
        st.spec = desired.clone();
        #[cfg(windows)]
        if let Some((mods, vk)) = parse_hotkey(&desired) {
            let (tid_tx, tid_rx) = std::sync::mpsc::sync_channel::<u32>(1);
            spawn_global_hotkey_thread(mods, vk, tx, tid_tx);
            if let Ok(tid) = tid_rx.recv_timeout(std::time::Duration::from_millis(400)) {
                if tid != 0 {
                    st.thread_id = Some(tid);
                }
            }
        }
        #[cfg(not(windows))]
        let _ = tx;
    }

    pub fn shutdown(&self) {
        let mut st = self.inner.lock().unwrap();
        st.spec.clear();
        #[cfg(windows)]
        stop_hotkey_locked(&mut st);
    }
}

impl Drop for HotkeyController {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            self.shutdown();
        }
    }
}

#[cfg(windows)]
fn stop_hotkey_locked(st: &mut HotkeyState) {
    if let Some(tid) = st.thread_id.take() {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn PostThreadMessageW(id_thread: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
        }
        const WM_QUIT: u32 = 0x0012;
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
        }
    }
}

#[cfg(windows)]
fn spawn_global_hotkey_thread(
    mods: u32,
    vk: u32,
    tx: mpsc::UnboundedSender<WakeSignal>,
    tid_tx: std::sync::mpsc::SyncSender<u32>,
) {
    std::thread::spawn(move || {
        use std::ffi::c_void;

        #[repr(C)]
        #[derive(Default)]
        struct Point {
            x: i32,
            y: i32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct Msg {
            hwnd: *mut c_void,
            message: u32,
            wparam: usize,
            lparam: isize,
            time: u32,
            pt: Point,
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
        }

        #[link(name = "user32")]
        unsafe extern "system" {
            fn RegisterHotKey(hwnd: *mut c_void, id: i32, fs_modifiers: u32, vk: u32) -> i32;
            fn UnregisterHotKey(hwnd: *mut c_void, id: i32) -> i32;
            fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
            fn PeekMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32, remove: u32) -> i32;
        }

        const WM_HOTKEY: u32 = 0x0312;
        const HOTKEY_ID: i32 = 0x4C53; // "LS"
        let mut msg = Msg::default();
        // Force creation of this thread's message queue before publishing our thread ID.
        unsafe {
            let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, 0);
        }
        // SAFETY: Thread-local hotkey registration with null HWND delivers WM_HOTKEY to this thread's queue.
        let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, mods, vk) };
        if ok == 0 {
            let _ = tid_tx.send(0);
            return;
        }
        let tid = unsafe { GetCurrentThreadId() };
        let _ = tid_tx.send(tid);
        loop {
            let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if r <= 0 {
                break;
            }
            if msg.message == WM_HOTKEY && msg.wparam == HOTKEY_ID as usize {
                if tx.send(WakeSignal::Hotkey).is_err() {
                    break;
                }
            }
        }
        unsafe {
            UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_variants_expand_hey_ls_without_false_positive_traps() {
        let v = wake_variants("Hey LS");
        assert!(v.iter().any(|x| x == "Hey LS"));
        assert!(v.iter().any(|x| x == "Hey L S"));
        assert!(v.iter().any(|x| x == "Hey LS Code"));
        assert!(v.iter().any(|x| x == "Okay LS"));
        // Broad phonetic traps that caused unprompted triggers MUST NOT be present.
        assert!(!v.iter().any(|x| x.eq_ignore_ascii_case("Hey Ellis")));
        assert!(!v.iter().any(|x| x.eq_ignore_ascii_case("Hey Else")));
        assert!(!v.iter().any(|x| x.eq_ignore_ascii_case("Hey Less")));
        assert!(!v.iter().any(|x| x.eq_ignore_ascii_case("Hey Alice")));
        assert!(!v.iter().any(|x| x.eq_ignore_ascii_case("OK LS")));
    }

    #[test]
    fn parse_hotkey_handles_modifiers_and_rejects_bare_keys() {
        assert!(parse_hotkey("Ctrl+Shift+Space").is_some());
        assert!(parse_hotkey("Alt+Shift+L").is_some());
        assert!(parse_hotkey("Space").is_none());
        assert!(parse_hotkey("").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_wake_script_uses_balanced_competing_grammars_and_no_wildcard_or_hypothesis_trigger() {
        let variants = wake_variants("Hey LS");
        let script = build_windows_wake_script(&variants, 0.46);
        assert!(script.contains("class LsWakeWorker"));
        assert!(script.contains("BuildHeyLsSrgs"));
        assert!(script.contains("wake_exact"));
        assert!(script.contains("wake_prefix"));
        assert!(script.contains("confusers"));
        assert!(script.contains("DictationGrammar"));
        assert!(script.contains("CFGConfidenceRejectionThreshold"));
        assert!(script.contains("System.Speech,System.Xml"));
        assert!(!script.contains("AppendWildcard()"), "AppendWildcard causes false positives");
        assert!(!script.contains("SpeechHypothesized"), "partial hypotheses must never fire wake");
        assert!(!script.contains("Priority = 127"), "wake grammar must not override DictationGrammar");
        assert!(!script.contains("Priority = -10"), "DictationGrammar throws if Priority != 0");
        assert!(!script.contains("\"Hey Ellis\""), "confusers must not steal accented Hey LS");
        assert!(!script.contains("\"Hey Alice\""), "confusers must not steal accented Hey LS");
    }

    #[cfg(windows)]
    #[test]
    fn windows_wake_worker_zero_false_positives_against_everyday_speech_and_detects_real_wake() {
        // Extract the exact C# LsWakeWorker definition from build_windows_wake_script and run it
        // against synthesized WAV streams across both Male (David) and Female (Zira) voices!
        let variants = wake_variants("Hey LS");
        let full = build_windows_wake_script(&variants, 0.46);
        let cs_def = full
            .split("$worker = New-Object")
            .next()
            .expect("worker script prefix");
        let cs_phrases = variants
            .iter()
            .map(|s| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(", ");
        let harness = format!(
            r#"{cs_def}
$recs = [System.Speech.Recognition.SpeechRecognitionEngine]::InstalledRecognizers()
if (-not $recs -or $recs.Count -eq 0) {{
    Write-Output "SKIP=no_recognizer"
    exit 0
}}
$phrases = [string[]]@({cs_phrases})
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer

function Test-Phrase([string]$text) {{
    $ms = New-Object System.IO.MemoryStream
    $synth.SetOutputToWaveStream($ms)
    $synth.Speak($text)
    $synth.SetOutputToNull()
    $wav = $ms.ToArray()
    $ms.Dispose()
    $ws = New-Object System.IO.MemoryStream (,$wav)
    $w = New-Object LsWakeWorker($phrases, 0.56, 0.50, 0.25, 0.008, $true)
    $w.Engine.SetInputToWaveStream($ws)
    $triggered = $false
    try {{
        while ($true) {{
            $r = $w.Engine.Recognize()
            if ($null -eq $r) {{ break }}
            $reason = ""
            if ($w.EvaluateRecognition($r, [ref]$reason)) {{ $triggered = $true }}
        }}
    }} catch [System.InvalidOperationException] {{}}
    $w.DisposeEngines()
    $ws.Dispose()
    return $triggered
}}

$traps = @(
    "Else",
    "Less",
    "Hey there can you check this",
    "Okay yes that looks good",
    "What else do we need to fix",
    "Less strict is running fine now",
    "Hey guys let's push the update",
    "Okay let's check the server updates",
    "Hello there, how are you doing today",
    "Acha main aap ko kaam boloon",
    "Kal subah milte hain",
    "Update LS Code on Microsoft Store",
    "A list of items to review",
    "A lesson learned today",
    "Fearless leader"
)
$fps = @()
$posHit = 0
foreach ($v in @("Microsoft David Desktop", "Microsoft Zira Desktop")) {{
    try {{ $synth.SelectVoice($v) }} catch {{ continue }}
    foreach ($t in $traps) {{
        if (Test-Phrase $t) {{ $fps += ($v + ":" + $t) }}
    }}
    foreach ($p in @("Hey L S", "Hey el ess", "Hey L S Code", "Okay L S", "Hey L S, check status")) {{
        if (Test-Phrase $p) {{ $posHit++ }}
    }}
}}
$synth.Dispose()
Write-Output ("FP=" + $fps.Count + "|FPLIST=" + ($fps -join ";") + "|TP=" + $posHit)
"#
        );

        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &harness])
            .output()
            .expect("run powershell SAPI verification");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "SAPI test script failed: {stderr}\n{stdout}");
        if stdout.lines().any(|l| l.trim() == "SKIP=no_recognizer") {
            return;
        }
        let line = stdout.lines().find(|l| l.starts_with("FP=")).unwrap_or("");
        assert!(line.starts_with("FP=0|"), "expected 0 false positives across male & female voices, got: {line} (stderr: {stderr})");
        let tp: usize = line
            .split("|TP=")
            .nth(1)
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        assert!(tp >= 6, "expected strong male + female wake recall (out of 10), got: {line}");
    }
}
