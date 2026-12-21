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

/// Builds the PowerShell + inline-C# `System.Speech` script used for offline wake detection.
///
/// Uses a compact nested SRGS phonetic grammar for `"Hey LS"` (covering US, UK, South Asian, and
/// male/female pronunciations, both connected `"Hey LS"` and spaced `"Hey L S"`) competing at equal
/// priority against both everyday non-wake `confusers` and Windows `DictationGrammar` (which MUST
/// keep its default `Priority = 0` because setting `DictationGrammar.Priority` throws `NotSupportedException`).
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
    let thresh = threshold.clamp(0.38, 0.85);
    let word_thresh = (thresh - 0.04).clamp(0.36, 0.80);
    let srgs_flag = if use_hey_ls_srgs { "$true" } else { "$false" };

    format!(
        r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$cs = @'
using System;
using System.Collections.Generic;
using System.Globalization;
using System.Speech.Recognition;
using System.Speech.Recognition.SrgsGrammar;
using System.Threading;

public sealed class LsWakeWorker {{
    private readonly object _gate = new object();
    private readonly double _threshold;
    private readonly double _wordThreshold;
    private readonly bool _useHeyLsSrgs;
    private readonly List<string[]> _phraseTokens;
    private readonly HashSet<string> _phraseSet;
    private SpeechRecognitionEngine _rec;
    private bool _wantListening = true;
    private bool _running = false;
    private bool _quitting = false;
    private DateTime _lastWake = DateTime.MinValue;
    private DateTime _allowWakeAfter = DateTime.UtcNow.AddMilliseconds(1500);
    private readonly ManualResetEventSlim _quitEvent = new ManualResetEventSlim(false);

    public LsWakeWorker(string[] phrases, double threshold, double wordThreshold, bool useHeyLsSrgs) {{
        _threshold = threshold;
        _wordThreshold = wordThreshold;
        _useHeyLsSrgs = useHeyLsSrgs;
        _phraseTokens = new List<string[]>();
        _phraseSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var p in phrases) {{
            var t = (p ?? "").Trim();
            if (t.Length > 0) {{
                _phraseSet.Add(t);
                var parts = t.Split(new[] {{ ' ', '\t' }}, StringSplitOptions.RemoveEmptyEntries);
                if (parts.Length > 0) _phraseTokens.Add(parts);
            }}
        }}
        // Longest phrases first so "Hey LS Code" matches before "Hey LS".
        _phraseTokens.Sort((a, b) => b.Length.CompareTo(a.Length));

        _rec = CreateEngine();
        // Lower SAPI's internal CFG rejection floor so valid male/accented wake matches (0.40-0.58)
        // reach EvaluateRecognition instead of being silently dropped before our own checks run.
        try {{ _rec.UpdateRecognizerSetting("CFGConfidenceRejectionThreshold", 15); }} catch {{}}
        LoadGrammars(_rec, phrases);

        _rec.InitialSilenceTimeout = TimeSpan.Zero;
        _rec.BabbleTimeout = TimeSpan.Zero;
        _rec.EndSilenceTimeout = TimeSpan.FromMilliseconds(280);
        _rec.EndSilenceTimeoutAmbiguous = TimeSpan.FromMilliseconds(360);

        _rec.SpeechRecognized += OnRecognized;
        _rec.SpeechRecognitionRejected += OnRejected;
        _rec.RecognizeCompleted += OnCompleted;
    }}

    public SpeechRecognitionEngine Engine {{ get {{ return _rec; }} }}

    private static Grammar BuildHeyLsSrgs(string name, bool withDictation, float weight) {{
        var doc = new SrgsDocument();
        doc.Culture = new CultureInfo("en-US");
        doc.PhoneticAlphabet = SrgsPhoneticAlphabet.Sapi;

        // Compact nested SRGS avoids flat combinatorial prior dilution while covering US, UK,
        // South Asian, and fast/relaxed pronunciations of both connected "Hey LS" & spaced "Hey L S".
        var rGreet = new SrgsRule("greet", new SrgsOneOf(
            new SrgsItem(new SrgsToken("Hey") {{ Pronunciation = "h ey" }}),
            new SrgsItem(new SrgsToken("Hey") {{ Pronunciation = "h eh" }}),
            new SrgsItem(new SrgsToken("Okay") {{ Pronunciation = "ow k ey" }}),
            new SrgsItem(new SrgsToken("Okay") {{ Pronunciation = "ow k eh" }})
        ));

        var rTarget = new SrgsRule("target", new SrgsOneOf(
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "eh l eh s" }}),
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "eh l ih s" }}),
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "eh l ah s" }}),
            new SrgsItem(new SrgsToken("LS") {{ Pronunciation = "ae l eh s" }}),
            new SrgsItem(
                new SrgsToken("L") {{ Pronunciation = "eh l" }},
                new SrgsToken("S") {{ Pronunciation = "eh s" }}
            ),
            new SrgsItem(
                new SrgsToken("L") {{ Pronunciation = "eh l" }},
                new SrgsToken("S") {{ Pronunciation = "ih s" }}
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

    private void LoadGrammars(SpeechRecognitionEngine rec, string[] phrases) {{
        // Equal priority (0) across wake, confusers, and dictation so SAPI's competing
        // models genuinely reject everyday speech, media audio, and room noise.
        if (_useHeyLsSrgs) {{
            try {{
                rec.LoadGrammar(BuildHeyLsSrgs("wake_exact", false, 1.0f));
                rec.LoadGrammar(BuildHeyLsSrgs("wake_prefix", true, 0.85f));
            }} catch {{
                var choices = new Choices(phrases);
                rec.LoadGrammar(new Grammar(new GrammarBuilder(choices)) {{ Name = "wake_exact", Priority = 0, Weight = 1.0f }});
                var gbPrefix = new GrammarBuilder(choices);
                gbPrefix.AppendDictation();
                rec.LoadGrammar(new Grammar(gbPrefix) {{ Name = "wake_prefix", Priority = 0, Weight = 0.80f }});
            }}
        }} else {{
            var choices = new Choices(phrases);
            rec.LoadGrammar(new Grammar(new GrammarBuilder(choices)) {{ Name = "wake_exact", Priority = 0, Weight = 1.0f }});
            var gbPrefix = new GrammarBuilder(choices);
            gbPrefix.AppendDictation();
            rec.LoadGrammar(new Grammar(gbPrefix) {{ Name = "wake_prefix", Priority = 0, Weight = 0.80f }});
        }}

        var confuserGrammar = BuildConfuserGrammar();
        if (confuserGrammar != null) {{
            try {{ rec.LoadGrammar(confuserGrammar); }} catch {{}}
        }}

        try {{
            // Note: NEVER set DictationGrammar.Priority != 0 (SAPI throws NotSupportedException!).
            var dict = new DictationGrammar() {{ Name = "dictation", Weight = 1.0f }};
            rec.LoadGrammar(dict);
        }} catch {{}}
    }}

    private Grammar BuildConfuserGrammar() {{
        // Common everyday speech traps that must beat wake; excludes near-homophones of Hey LS
        // so accented pronunciations are never stolen away from the wake grammar.
        var soloCandidates = new string[] {{
            "Hey", "Hello", "Hi", "Okay", "OK", "Yes", "Yeah", "Else", "Less", "Well", "Please",
            "Hey there", "Hey guys", "Hey let's", "Hey Alex", "Hey listen", "Hey all",
            "Hey everyone", "Hey bro", "Hey man", "Hey wait", "Hey what", "Hey look", "Hey check",
            "Okay yes", "Okay let's", "Okay then", "Okay so", "Okay fine", "Okay sure", "Okay wait",
            "OK yes", "OK let's", "OK then", "OK so", "OK fine",
            "What else", "Less strict", "All right", "All is well", "Tell us", "Always", "Thank you", "No", "Wait"
        }};
        var prefixCandidates = new string[] {{
            "Hello", "Hey there", "Hey guys", "Hey let's", "Hey Alex", "Hey listen", "Hey all",
            "Okay yes", "Okay let's", "Okay then", "Okay so", "OK yes", "OK let's",
            "What else", "Less strict", "All right", "Please", "Yes", "Well", "Tell us"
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

    private static bool IsGenericGreeting(string word) {{
        var w = (word ?? "").Trim().ToLowerInvariant();
        return w == "hey" || w == "okay" || w == "ok" || w == "hi" || w == "hello";
    }}

    private static string NormalizeWords(string raw) {{
        if (string.IsNullOrEmpty(raw)) return "";
        var chars = new char[raw.Length];
        int n = 0;
        bool prevSpace = true;
        for (int i = 0; i < raw.Length; i++) {{
            char c = char.ToLowerInvariant(raw[i]);
            if (char.IsLetterOrDigit(c)) {{
                chars[n++] = c;
                prevSpace = false;
            }} else if (!prevSpace) {{
                chars[n++] = ' ';
                prevSpace = true;
            }}
        }}
        return new string(chars, 0, n).Trim();
    }}

    private bool DictationStartsWithExactWake(string text) {{
        var norm = NormalizeWords(text);
        if (norm.Length == 0) return false;
        foreach (var p in _phraseSet) {{
            var np = NormalizeWords(p);
            if (np.Length == 0) continue;
            if (norm == np || norm.StartsWith(np + " ", StringComparison.Ordinal)) {{
                return true;
            }}
        }}
        return false;
    }}

    private int MatchedWakeTokenCount(RecognitionResult res, string gname) {{
        var words = res.Words;
        if (words == null || words.Count == 0) return 0;
        if (gname == "wake_exact") return words.Count;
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

    public bool EvaluateRecognition(RecognitionResult res, out string rejectReason) {{
        rejectReason = "";
        if (res == null || res.Grammar == null) {{
            rejectReason = "no_result";
            return false;
        }}
        var gname = res.Grammar.Name ?? "";
        double conf = (double)res.Confidence;
        if (gname == "dictation") {{
            if (conf >= _threshold && DictationStartsWithExactWake(res.Text ?? "")) {{
                if (res.Audio == null || res.Audio.Duration.TotalMilliseconds >= 340.0) {{
                    return true;
                }}
            }}
            rejectReason = "non_wake_grammar";
            return false;
        }}
        if (gname != "wake_exact" && gname != "wake_prefix") {{
            rejectReason = "non_wake_grammar";
            return false;
        }}
        if (conf < _threshold) {{
            rejectReason = "low_conf";
            return false;
        }}
        if (res.Audio != null) {{
            double durMs = res.Audio.Duration.TotalMilliseconds;
            if (durMs < 340.0) {{
                rejectReason = "too_short";
                return false;
            }}
            if (gname == "wake_exact" && durMs > 3400.0) {{
                rejectReason = "too_long";
                return false;
            }}
        }}

        // Require solid acoustic confidence specifically on the distinctive wake target token(s)
        // (e.g., "LS" / "L S" / "Code"), not just on a generic greeting like "Hey" or "Okay".
        if (res.Words != null && res.Words.Count > 0) {{
            int wakeCount = MatchedWakeTokenCount(res, gname);
            double sumTarget = 0.0;
            int targetCount = 0;
            double maxTarget = 0.0;
            for (int i = 0; i < wakeCount && i < res.Words.Count; i++) {{
                var w = res.Words[i];
                if (i == 0 && wakeCount > 1 && IsGenericGreeting(w.Text)) continue;
                double wc = (double)w.Confidence;
                sumTarget += wc;
                targetCount++;
                if (wc > maxTarget) maxTarget = wc;
            }}
            if (targetCount > 0) {{
                double avgTarget = sumTarget / targetCount;
                if (avgTarget < _wordThreshold || maxTarget < _wordThreshold) {{
                    rejectReason = "weak_target";
                    return false;
                }}
            }}
        }}

        // Reject if a competing non-wake alternate scored nearly as high.
        if (res.Alternates != null) {{
            foreach (var alt in res.Alternates) {{
                if (alt == null || alt.Grammar == null) continue;
                var ag = alt.Grammar.Name ?? "";
                if (ag != "wake_exact" && ag != "wake_prefix" && (double)alt.Confidence >= conf - 0.06) {{
                    rejectReason = "ambiguous_alt";
                    return false;
                }}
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
            if ((now - _lastWake).TotalMilliseconds < 2500) return;
            _lastWake = now;
        }}
        Emit("WAKE|" + conf.ToString("F2", CultureInfo.InvariantCulture) + "|" + (text ?? "Hey LS"));
    }}

    private void OnRecognized(object sender, SpeechRecognizedEventArgs e) {{
        if (e == null || e.Result == null) return;
        var gname = e.Result.Grammar != null ? e.Result.Grammar.Name : "";
        var text = (e.Result.Text ?? "").Trim();
        var conf = (double)e.Result.Confidence;
        string reason;
        if (EvaluateRecognition(e.Result, out reason)) {{
            Emit("HEARD|" + conf.ToString("F2", CultureInfo.InvariantCulture) + "|" + text);
            MaybeFireWake(conf, text);
        }} else if (gname == "wake_exact" || gname == "wake_prefix") {{
            Emit("HEARD|" + conf.ToString("F2", CultureInfo.InvariantCulture) + "|ignored (" + reason + "): " + text);
        }}
    }}

    private void OnRejected(object sender, SpeechRecognitionRejectedEventArgs e) {{
        if (e == null || e.Result == null || e.Result.Grammar == null) return;
        var gname = e.Result.Grammar.Name ?? "";
        if (gname == "wake_exact" || gname == "wake_prefix") {{
            var text = (e.Result.Text ?? "").Trim();
            var conf = (double)e.Result.Confidence;
            if (conf >= 0.20) {{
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
            _allowWakeAfter = DateTime.UtcNow.AddMilliseconds(1500);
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
                            _allowWakeAfter = DateTime.UtcNow.AddMilliseconds(2200);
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
        try {{ _rec.Dispose(); }} catch {{}}
    }}
}}
'@
Add-Type -TypeDefinition $cs -ReferencedAssemblies System.Speech,System.Xml
$phrases = [string[]]@({cs_phrases})
$worker = New-Object LsWakeWorker($phrases, {thresh:.2}, {word_thresh:.2}, {srgs_flag})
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
    $w = New-Object LsWakeWorker($phrases, 0.46, 0.42, $true)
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
    $w.Engine.Dispose()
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
    "I want you to improve LS Code",
    "This icon appears on screen"
)
$fps = @()
$posHit = 0
foreach ($v in @("Microsoft David Desktop", "Microsoft Zira Desktop")) {{
    try {{ $synth.SelectVoice($v) }} catch {{ continue }}
    foreach ($t in $traps) {{
        if (Test-Phrase $t) {{ $fps += ($v + ":" + $t) }}
    }}
    foreach ($p in @("Hey L S", "Hey, L. S.", "Hey L S Code", "Okay L S", "Hey L S, check status")) {{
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
        assert!(tp >= 6, "expected genuine wake phrases (including connected, spaced & male) to trigger reliably, got: {line}");
    }
}
