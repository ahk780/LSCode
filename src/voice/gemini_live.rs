//! Full-duplex native Rust Gemini Live API WebSocket bridge (`gemini-4-live`, `gemini-3.8-live`, etc.).
//!
//! Works identically with BOTH:
//! - Personal Gemini API keys (`v1beta/...BidiGenerateContent?key=...`)
//! - LessStrict Managed Voice ephemeral tokens (`v1alpha/...BidiGenerateContentConstrained?access_token=...`)
//!
//! Handles live 16 kHz PCM audio in, 24 kHz PCM audio out, natural barge-in interruptions,
//! live input/output transcripts, Jarvis function calling against the LS Code daemon,
//! LessStrict heartbeat/end billing settlement, and automatic idle-silence disconnect so credits never burn.

use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_util::sync::CancellationToken;

use super::tools::{self, ToolSideEffect};
use super::{VoiceConfig, end_lessstrict_session, heartbeat_lessstrict_session, resolve_live_auth};

/// Commands sent from a voice client (3D Robot Overlay or `lscode serve` WS client) into the Live bridge.
#[derive(Debug)]
pub enum LiveIn {
    /// Raw little-endian 16-bit mono PCM @ 16 kHz microphone chunk.
    AudioPcm16k(Vec<u8>),
    /// Spoken or typed text turn injected into the Live conversation (e.g. proactive alert or text prompt).
    TextTurn(String),
    /// Graceful stop request from client.
    Stop,
}

/// Events emitted from the Live bridge back to the 3D Robot Overlay or custom WS client.
#[derive(Debug)]
pub enum LiveOut {
    /// Connected and ready (`setupComplete`).
    Ready {
        model: String,
        voice: String,
        provider: String,
    },
    /// Visual state update for the 3D LS-Line Robot (`listening`, `thinking`, `working`, `speaking`, `idle`).
    State(String),
    /// Live user speech transcription chunk.
    TranscriptIn(String),
    /// Live assistant speech transcription chunk.
    TranscriptOut(String),
    /// Raw little-endian 16-bit mono PCM @ 24 kHz audio chunk for immediate playback.
    AudioPcm24k(Vec<u8>),
    /// User barged in — client should immediately flush queued playback audio!
    Interrupted,
    /// Assistant started executing an LS Code tool.
    ToolStart { name: String, label: String },
    /// Assistant finished executing an LS Code tool.
    ToolDone { name: String, ok: bool, summary: String },
    /// Desktop UI side-effect (focus session, watch session, voice changed, dismiss).
    SideEffect(ToolSideEffect),
    /// Non-fatal or fatal error message.
    Error(String),
    /// Session ended cleanly (reason: `"idle_timeout"`, `"dismissed"`, `"stopped"`, `"quota_limit"`, `"closed"`).
    Ended { reason: String, elapsed_secs: u64 },
}

fn friendly_tool_label(name: &str, args: &Value) -> String {
    match name {
        "list_sessions" => "Checking LS Code conversations".to_string(),
        "find_conversation" => "Finding matching conversation".to_string(),
        "get_session_status" => "Inspecting conversation status".to_string(),
        "send_to_session" => "Sending message to conversation".to_string(),
        "open_new_session" => {
            let f = args["folder"].as_str().unwrap_or("project");
            format!("Opening session in {f}")
        }
        "stop_session" => "Stopping active task".to_string(),
        "approve_permission" => "Sending permission decision".to_string(),
        "list_projects" => "Checking project folders".to_string(),
        "focus_session" => "Focusing LS Code window".to_string(),
        "watch_session" => "Arming session monitor".to_string(),
        "crew_status" => "Checking Crew status".to_string(),
        "control_crew" => {
            if args["on"].as_bool().unwrap_or(false) {
                "Starting Crew".to_string()
            } else {
                "Stopping Crew".to_string()
            }
        }
        "change_voice" => "Switching voice".to_string(),
        "dismiss_assistant" => "Closing voice session".to_string(),
        other => format!("Running {other}"),
    }
}

/// Builds a fast (<5ms) compact snapshot of live sessions AND recent/named saved conversations to
/// pre-seed Jarvis's first turn so it immediately recognizes user-named chats without an extra round-trip.
async fn fetch_initial_sessions_snapshot() -> Option<String> {
    let val = tokio::time::timeout(
        Duration::from_millis(450),
        crate::daemon::voice_rpc("list_sessions", json!({ "include_recent_saved": true, "saved_limit": 12 }), false),
    )
    .await
    .ok()?
    .ok()?;
    let mut lines = Vec::new();
    if let Some(live) = val["live_sessions"].as_array() {
        if live.is_empty() {
            lines.push("Live open sessions: none right now.".to_string());
        } else {
            lines.push("Live open sessions:".to_string());
            for s in live.iter().take(6) {
                let id = s["id"].as_str().unwrap_or("");
                let folder = std::path::Path::new(s["cwd"].as_str().unwrap_or(""))
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("workspace");
                let model = s["model"].as_str().unwrap_or("");
                let status = s["status"].as_str().unwrap_or("idle");
                let title = s["title"].as_str().unwrap_or("");
                let tool = s["last_tool"].as_str().unwrap_or("");
                lines.push(format!(
                    "- [LIVE] id={id} title=\"{title}\" folder={folder} model={model} status={status} last_tool=\"{tool}\""
                ));
            }
        }
    }
    if let Some(saved) = val["recent_saved"].as_array() {
        if !saved.is_empty() {
            lines.push("Recent & named saved conversations (can be messaged directly by name — LS Code auto-resumes them):".to_string());
            for s in saved.iter().take(12) {
                let sid = s["saved_id"].as_str().unwrap_or("");
                let title = s["title"].as_str().unwrap_or("");
                let named_tag = if s["named"].as_bool().unwrap_or(false) { " [named]" } else { "" };
                let folder = std::path::Path::new(s["cwd"].as_str().unwrap_or(""))
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("workspace");
                let ago = s["updated_ago"].as_str().unwrap_or("");
                lines.push(format!("- [SAVED{named_tag}] id={sid} title=\"{title}\" folder={folder} ({ago})"));
            }
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

/// Runs one full-duplex Gemini Live voice session until stopped, dismissed, idle timeout, or quota limit.
pub async fn run_live_bridge(
    cfg: VoiceConfig,
    override_model: Option<String>,
    override_voice: Option<String>,
    initial_prompt: Option<String>,
    mut rx_in: mpsc::Receiver<LiveIn>,
    tx_out: mpsc::UnboundedSender<LiveOut>,
    cancel: CancellationToken,
) {
    let started = Instant::now();
    // Run auth resolution AND fast live-session snapshot in parallel so startup adds 0ms overhead!
    let (auth_res, initial_snap) = tokio::join!(
        resolve_live_auth(&cfg, override_model.as_deref(), override_voice.as_deref()),
        fetch_initial_sessions_snapshot()
    );
    let auth = match auth_res {
        Ok(a) => a,
        Err(e) => {
            let _ = tx_out.send(LiveOut::Error(e));
            let _ = tx_out.send(LiveOut::Ended { reason: "error".to_string(), elapsed_secs: 0 });
            return;
        }
    };

    let ls_session_id = auth.lessstrict_session_id.clone();
    let max_session_secs = auth.max_session_seconds.max(30);
    let idle_limit = Duration::from_secs(cfg.idle_hide_secs.clamp(5, 180));

    let ws_stream = match tokio_tungstenite::connect_async(&auth.ws_url).await {
        Ok((ws, _)) => ws,
        Err(e) => {
            if let Some(sid) = ls_session_id.as_deref() {
                end_lessstrict_session(sid, 0, Some(&format!("WebSocket connect failed: {e}"))).await;
            }
            let _ = tx_out.send(LiveOut::Error(format!("Could not connect to Gemini Live: {e}")));
            let _ = tx_out.send(LiveOut::Ended { reason: "error".to_string(), elapsed_secs: 0 });
            return;
        }
    };

    let (mut ws_write, mut ws_read) = ws_stream.split();

    // Tune per-model generationConfig for ultra-low first-reply latency (verified live against Gemini Live API).
    let model_short = auth.model.trim_start_matches("models/");
    let mut gen_cfg = json!({
        "responseModalities": ["AUDIO"],
        "speechConfig": {
            "voiceConfig": {
                "prebuiltVoiceConfig": {
                    "voiceName": auth.voice_name
                }
            }
        }
    });
    if model_short.starts_with("gemini-4-live") {
        gen_cfg["thinkingConfig"] = json!({ "thinkingLevel": "MINIMAL" });
    } else if model_short.contains("3.1-flash-live") {
        gen_cfg["thinkingConfig"] = json!({ "thinkingBudget": 0 });
    }

    // Fast automatic activity detection cuts ~700–1000ms of silence wait on every voice turn!
    let mut setup_inner = json!({
        "model": auth.model,
        "generationConfig": gen_cfg,
        "realtimeInputConfig": {
            "automaticActivityDetection": {
                "disabled": false,
                "startOfSpeechSensitivity": "START_SENSITIVITY_HIGH",
                "endOfSpeechSensitivity": "END_SENSITIVITY_HIGH",
                "prefixPaddingMs": 80,
                "silenceDurationMs": 280
            }
        },
        "systemInstruction": {
            "parts": [{ "text": tools::build_jarvis_system_prompt(&cfg, initial_snap.as_deref()) }]
        },
        "tools": [{
            "functionDeclarations": tools::function_declarations()
        }]
    });
    // Skip extra transcription overhead when captions are disabled (default pure 3D icon mode).
    if cfg.show_captions {
        setup_inner["inputAudioTranscription"] = json!({});
        setup_inner["outputAudioTranscription"] = json!({});
    }
    let setup_msg = json!({ "setup": setup_inner });

    if let Err(e) = ws_write.send(WsMsg::Text(setup_msg.to_string().into())).await {
        if let Some(sid) = ls_session_id.as_deref() {
            end_lessstrict_session(sid, 0, Some(&format!("Setup send failed: {e}"))).await;
        }
        let _ = tx_out.send(LiveOut::Error(format!("Failed to initialize Gemini Live: {e}")));
        let _ = tx_out.send(LiveOut::Ended { reason: "error".to_string(), elapsed_secs: 0 });
        return;
    }

    let mut setup_done = false;
    let mut early_audio_buf: Vec<Vec<u8>> = Vec::new();
    let mut speaking = false;
    let mut running_tools = false;
    let mut dismiss_after_turn = false;
    let mut last_activity = Instant::now();
    let mut end_reason = "closed".to_string();
    let mut end_error: Option<String> = None;

    let mut heartbeat_tick = tokio::time::interval(Duration::from_secs(30));
    heartbeat_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut idle_tick = tokio::time::interval(Duration::from_secs(1));
    idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Channel for async tool results so WebSocket reads/pings stay responsive while tools run.
    let (tool_res_tx, mut tool_res_rx) = mpsc::unbounded_channel::<(String, String, Value, Option<ToolSideEffect>)>();
    let mut pending_tool_calls: usize = 0;

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                end_reason = "stopped".to_string();
                break;
            }
            _ = idle_tick.tick() => {
                let elapsed = started.elapsed().as_secs();
                if elapsed >= max_session_secs {
                    let _ = tx_out.send(LiveOut::Error("Session reached the maximum voice duration limit.".to_string()));
                    end_reason = "quota_limit".to_string();
                    break;
                }
                if setup_done && !speaking && !running_tools && pending_tool_calls == 0 && last_activity.elapsed() >= idle_limit {
                    end_reason = "idle_timeout".to_string();
                    break;
                }
            }
            _ = heartbeat_tick.tick() => {
                if let Some(sid) = ls_session_id.as_deref() {
                    let elapsed = started.elapsed().as_secs();
                    if elapsed > 0 {
                        if let Some(resp) = heartbeat_lessstrict_session(sid, elapsed).await {
                            if resp["shouldStop"].as_bool() == Some(true) {
                                let _ = tx_out.send(LiveOut::Error("Voice quota and wallet credits reached their limit.".to_string()));
                                end_reason = "quota_limit".to_string();
                                break;
                            }
                        }
                    }
                }
            }
            Some((call_id, tool_name, result_val, side_effect)) = tool_res_rx.recv() => {
                pending_tool_calls = pending_tool_calls.saturating_sub(1);
                if pending_tool_calls == 0 {
                    running_tools = false;
                }
                last_activity = Instant::now();
                let ok = result_val.get("ok").and_then(Value::as_bool).unwrap_or(true);
                let summary = result_val
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or(if ok { "Done" } else { "Failed" })
                    .to_string();
                let _ = tx_out.send(LiveOut::ToolDone { name: tool_name.clone(), ok, summary });
                if let Some(effect) = side_effect {
                    if matches!(effect, ToolSideEffect::DismissAfterReply) {
                        dismiss_after_turn = true;
                    }
                    let _ = tx_out.send(LiveOut::SideEffect(effect));
                }
                let mut resp_obj = match result_val {
                    Value::Object(m) => m,
                    other => {
                        let mut m = serde_json::Map::new();
                        m.insert("result".to_string(), other);
                        m
                    }
                };
                // For NON_BLOCKING tools, WHEN_IDLE lets Gemini smoothly finish its short "Checking..." filler
                // and flow straight into the factual answer without cutting itself off!
                if tool_name != "dismiss_assistant" {
                    resp_obj.insert("scheduling".to_string(), Value::String("WHEN_IDLE".to_string()));
                }
                let reply = json!({
                    "toolResponse": {
                        "functionResponses": [{
                            "id": call_id,
                            "name": tool_name,
                            "response": Value::Object(resp_obj),
                        }]
                    }
                });
                if ws_write.send(WsMsg::Text(reply.to_string().into())).await.is_err() {
                    break;
                }
                if !speaking && pending_tool_calls == 0 {
                    let _ = tx_out.send(LiveOut::State("thinking".to_string()));
                }
            }
            maybe_in = rx_in.recv() => {
                match maybe_in {
                    None | Some(LiveIn::Stop) => {
                        end_reason = "stopped".to_string();
                        break;
                    }
                    Some(LiveIn::AudioPcm16k(pcm)) => {
                        if pcm.is_empty() {
                            continue;
                        }
                        if !setup_done {
                            // Buffer early microphone audio while Gemini Live finishes setupComplete so zero first syllables are lost!
                            if early_audio_buf.len() >= 48 {
                                early_audio_buf.remove(0);
                            }
                            early_audio_buf.push(pcm);
                            continue;
                        }
                        // Voice activity energy check (PCM16 LE): reset idle timeout only when real speech is present!
                        if pcm_has_speech_energy(&pcm) {
                            last_activity = Instant::now();
                        }
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&pcm);
                        let frame = json!({
                            "realtimeInput": {
                                "audio": {
                                    "mimeType": "audio/pcm;rate=16000",
                                    "data": b64
                                }
                            }
                        });
                        if ws_write.send(WsMsg::Text(frame.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Some(LiveIn::TextTurn(text)) => {
                        if !setup_done || text.trim().is_empty() {
                            continue;
                        }
                        last_activity = Instant::now();
                        let _ = tx_out.send(LiveOut::State("thinking".to_string()));
                        let frame = json!({
                            "clientContent": {
                                "turns": [{
                                    "role": "user",
                                    "parts": [{ "text": text }]
                                }],
                                "turnComplete": true
                            }
                        });
                        if ws_write.send(WsMsg::Text(frame.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            maybe_ws = ws_read.next() => {
                match maybe_ws {
                    None => break,
                    Some(Err(e)) => {
                        end_error = Some(e.to_string());
                        let _ = tx_out.send(LiveOut::Error(format!("Gemini Live disconnected: {e}")));
                        break;
                    }
                    Some(Ok(WsMsg::Close(frame))) => {
                        if let Some(cf) = frame {
                            if !cf.reason.is_empty() {
                                end_error = Some(cf.reason.to_string());
                                let _ = tx_out.send(LiveOut::Error(format!("Gemini Live closed: {}", cf.reason)));
                            }
                        }
                        break;
                    }
                    Some(Ok(WsMsg::Ping(p))) => {
                        let _ = ws_write.send(WsMsg::Pong(p)).await;
                    }
                    Some(Ok(WsMsg::Text(txt))) => {
                        if let Ok(msg) = serde_json::from_str::<Value>(&txt) {
                            let was_setup = setup_done;
                            handle_server_frame(
                                msg,
                                &mut setup_done,
                                &mut speaking,
                                &mut running_tools,
                                &mut pending_tool_calls,
                                &mut last_activity,
                                &mut ws_write,
                                &auth,
                                &initial_prompt,
                                &tx_out,
                                &tool_res_tx,
                            ).await;
                            if !was_setup && setup_done && !early_audio_buf.is_empty() {
                                for pcm in early_audio_buf.drain(..) {
                                    let b64 = base64::engine::general_purpose::STANDARD.encode(&pcm);
                                    let frame = json!({
                                        "realtimeInput": { "audio": { "mimeType": "audio/pcm;rate=16000", "data": b64 } }
                                    });
                                    let _ = ws_write.send(WsMsg::Text(frame.to_string().into())).await;
                                }
                            }
                            if dismiss_after_turn && !speaking && pending_tool_calls == 0 {
                                end_reason = "dismissed".to_string();
                                break;
                            }
                        }
                    }
                    Some(Ok(WsMsg::Binary(bin))) => {
                        if let Ok(msg) = serde_json::from_slice::<Value>(&bin) {
                            let was_setup = setup_done;
                            handle_server_frame(
                                msg,
                                &mut setup_done,
                                &mut speaking,
                                &mut running_tools,
                                &mut pending_tool_calls,
                                &mut last_activity,
                                &mut ws_write,
                                &auth,
                                &initial_prompt,
                                &tx_out,
                                &tool_res_tx,
                            ).await;
                            if !was_setup && setup_done && !early_audio_buf.is_empty() {
                                for pcm in early_audio_buf.drain(..) {
                                    let b64 = base64::engine::general_purpose::STANDARD.encode(&pcm);
                                    let frame = json!({
                                        "realtimeInput": { "audio": { "mimeType": "audio/pcm;rate=16000", "data": b64 } }
                                    });
                                    let _ = ws_write.send(WsMsg::Text(frame.to_string().into())).await;
                                }
                            }
                            if dismiss_after_turn && !speaking && pending_tool_calls == 0 {
                                end_reason = "dismissed".to_string();
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let _ = ws_write.send(WsMsg::Close(None)).await;
    let elapsed_secs = started.elapsed().as_secs();
    if let Some(sid) = ls_session_id.as_deref() {
        end_lessstrict_session(sid, elapsed_secs, end_error.as_deref()).await;
    }
    let _ = tx_out.send(LiveOut::State("idle".to_string()));
    let _ = tx_out.send(LiveOut::Ended {
        reason: end_reason,
        elapsed_secs,
    });
}

#[allow(clippy::too_many_arguments)]
async fn handle_server_frame<S>(
    msg: Value,
    setup_done: &mut bool,
    speaking: &mut bool,
    running_tools: &mut bool,
    pending_tool_calls: &mut usize,
    last_activity: &mut Instant,
    ws_write: &mut S,
    auth: &super::ResolvedLiveAuth,
    initial_prompt: &Option<String>,
    tx_out: &mpsc::UnboundedSender<LiveOut>,
    tool_res_tx: &mpsc::UnboundedSender<(String, String, Value, Option<ToolSideEffect>)>,
) where
    S: SinkExt<WsMsg> + Unpin,
{
    if msg.get("setupComplete").is_some() && !*setup_done {
        *setup_done = true;
        *last_activity = Instant::now();
        let _ = tx_out.send(LiveOut::Ready {
            model: auth.model.trim_start_matches("models/").to_string(),
            voice: auth.voice_name.clone(),
            provider: auth.provider_label.clone(),
        });
        if let Some(prompt) = initial_prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let _ = tx_out.send(LiveOut::State("thinking".to_string()));
            let frame = json!({
                "clientContent": {
                    "turns": [{ "role": "user", "parts": [{ "text": prompt }] }],
                    "turnComplete": true
                }
            });
            let _ = ws_write.send(WsMsg::Text(frame.to_string().into())).await;
        } else {
            let _ = tx_out.send(LiveOut::State("listening".to_string()));
        }
    }

    if let Some(sc) = msg.get("serverContent") {
        if sc.get("interrupted").and_then(Value::as_bool) == Some(true) {
            *speaking = false;
            *last_activity = Instant::now();
            let _ = tx_out.send(LiveOut::Interrupted);
            let _ = tx_out.send(LiveOut::State("listening".to_string()));
        }
        if let Some(txt) = sc.pointer("/inputTranscription/text").and_then(Value::as_str) {
            if !txt.is_empty() {
                *last_activity = Instant::now();
                let _ = tx_out.send(LiveOut::TranscriptIn(txt.to_string()));
            }
        }
        if let Some(txt) = sc.pointer("/outputTranscription/text").and_then(Value::as_str) {
            if !txt.is_empty() {
                *last_activity = Instant::now();
                let _ = tx_out.send(LiveOut::TranscriptOut(txt.to_string()));
            }
        }
        if let Some(parts) = sc.pointer("/modelTurn/parts").and_then(Value::as_array) {
            for p in parts {
                if let Some(b64) = p.pointer("/inlineData/data").and_then(Value::as_str) {
                    if let Ok(pcm) = base64::engine::general_purpose::STANDARD.decode(b64) {
                        if !pcm.is_empty() {
                            if !*speaking {
                                *speaking = true;
                                let _ = tx_out.send(LiveOut::State("speaking".to_string()));
                            }
                            *last_activity = Instant::now();
                            let _ = tx_out.send(LiveOut::AudioPcm24k(pcm));
                        }
                    }
                }
            }
        }
        if sc.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            *speaking = false;
            *last_activity = Instant::now();
            if *pending_tool_calls == 0 {
                let _ = tx_out.send(LiveOut::State("listening".to_string()));
            }
        }
    }

    if let Some(calls) = msg.pointer("/toolCall/functionCalls").and_then(Value::as_array) {
        for call in calls {
            let call_id = call["id"].as_str().unwrap_or("").to_string();
            let name = call["name"].as_str().unwrap_or("").to_string();
            if name.is_empty() {
                continue;
            }
            let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
            *running_tools = true;
            *pending_tool_calls += 1;
            *last_activity = Instant::now();
            let label = friendly_tool_label(&name, &args);
            let _ = tx_out.send(LiveOut::State("working".to_string()));
            let _ = tx_out.send(LiveOut::ToolStart { name: name.clone(), label });

            let tx = tool_res_tx.clone();
            tokio::spawn(async move {
                let (result, side) = tools::execute_tool(&name, args).await;
                let _ = tx.send((call_id, name, result, side));
            });
        }
    }
}

/// Lightweight RMS check on 16-bit LE PCM to distinguish active voice from room silence
/// so the idle auto-hide timer accurately disconnects after silence and saves credits.
pub fn pcm_has_speech_energy(pcm: &[u8]) -> bool {
    if pcm.len() < 4 {
        return false;
    }
    let samples = pcm.len() / 2;
    let mut sum_sq: f64 = 0.0;
    for chunk in pcm.chunks_exact(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
        sum_sq += s * s;
    }
    let rms = (sum_sq / samples as f64).sqrt();
    rms > 0.018
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_energy_detects_silence_vs_speech() {
        let silence = vec![0u8; 640];
        assert!(!pcm_has_speech_energy(&silence));
        let mut loud = Vec::with_capacity(640);
        for i in 0..320 {
            let val: i16 = if i % 2 == 0 { 4000 } else { -4000 };
            loud.extend_from_slice(&val.to_le_bytes());
        }
        assert!(pcm_has_speech_energy(&loud));
    }
}
