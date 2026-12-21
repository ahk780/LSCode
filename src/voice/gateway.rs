#![allow(dead_code)]
//! Local loopback WebSocket gateway (`127.0.0.1:0` with random per-run auth token) bridging
//! the transparent 3D LS-Line Robot Overlay WebView2 (and proactive session alerts) to `gemini_live`.
//!
//! Binary frames carry raw PCM16 audio (16 kHz mic IN, 24 kHz Gemini voice OUT) with sub-millisecond
//! latency, while text frames carry JSON state, transcripts, tool events, and auto-show/auto-hide signals.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_util::sync::CancellationToken;

use super::gemini_live::{LiveIn, LiveOut, run_live_bridge};
use super::tools::ToolSideEffect;
use super::wake::WakeController;
use super::VoiceConfig;

/// Callbacks sent from the Voice Gateway to the Desktop main window / overlay controller.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum OverlayEvent {
    Show { reason: String },
    Hide,
    FocusSession(String),
    VoiceChanged(String),
    ProactiveWake { prompt: String },
}

#[derive(Clone)]
pub struct LocalVoiceGateway {
    pub ws_url: String,
    #[allow(dead_code)]
    pub token: String,
    watched: Arc<Mutex<HashSet<String>>>,
}

impl LocalVoiceGateway {
    #[allow(dead_code)]
    pub fn watch_session(&self, id: String) {
        if !id.trim().is_empty() {
            self.watched.lock().unwrap().insert(id);
        }
    }

    pub async fn start(
        wake: WakeController,
        overlay_tx: mpsc::UnboundedSender<OverlayEvent>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("Could not bind local voice gateway: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = format!("v_{}", uuid::Uuid::new_v4().simple());
        let ws_url = format!("ws://127.0.0.1:{port}/?token={token}");
        let watched: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));

        let accept_token = token.clone();
        let accept_watched = watched.clone();
        let accept_overlay = overlay_tx.clone();
        let accept_wake = wake.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { continue };
                let tok = accept_token.clone();
                let w = accept_watched.clone();
                let ov = accept_overlay.clone();
                let wk = accept_wake.clone();
                tokio::spawn(async move {
                    handle_overlay_socket(stream, tok, w, ov, wk).await;
                });
            }
        });

        // Background proactive watcher: checks watched sessions every 2.5s; pops up the 3D robot when done/waiting.
        let watch_set = watched.clone();
        let watch_overlay = overlay_tx;
        tokio::spawn(async move {
            let mut prev_state: std::collections::HashMap<String, (bool, bool)> = std::collections::HashMap::new();
            let mut tick = tokio::time::interval(Duration::from_millis(2500));
            loop {
                tick.tick().await;
                let ids: Vec<String> = watch_set.lock().unwrap().iter().cloned().collect();
                if ids.is_empty() {
                    continue;
                }
                let cfg = VoiceConfig::load();
                if !cfg.proactive_alerts {
                    continue;
                }
                let Ok(sessions) = crate::daemon::list().await else { continue };
                for id in ids {
                    let Some(info) = sessions.iter().find(|s| s.id == id) else {
                        watch_set.lock().unwrap().remove(&id);
                        prev_state.remove(&id);
                        continue;
                    };
                    let prev = prev_state.insert(id.clone(), (info.busy, info.waiting));
                    if let Some((was_busy, was_waiting)) = prev {
                        if !was_waiting && info.waiting {
                            let label = if info.title.is_empty() { info.cwd.clone() } else { info.title.clone() };
                            let _ = watch_overlay.send(OverlayEvent::ProactiveWake {
                                prompt: format!(
                                    "Proactive update: LS Code session '{label}' (id: {}) is now waiting for the user's permission approval. Briefly inform the user in their language and ask if they want you to approve or inspect it.",
                                    info.id
                                ),
                            });
                        } else if was_busy && !info.busy && !info.waiting {
                            watch_set.lock().unwrap().remove(&id);
                            prev_state.remove(&id);
                            let label = if info.title.is_empty() { info.cwd.clone() } else { info.title.clone() };
                            let _ = watch_overlay.send(OverlayEvent::ProactiveWake {
                                prompt: format!(
                                    "Proactive update: LS Code session '{label}' (id: {}) just finished its work. Call get_session_status on it first, then give the user a short, crisp spoken summary in their language.",
                                    info.id
                                ),
                            });
                        }
                    }
                }
            }
        });

        Ok(Self { ws_url, token, watched })
    }
}

async fn handle_overlay_socket(
    stream: TcpStream,
    expected_token: String,
    watched: Arc<Mutex<HashSet<String>>>,
    overlay_tx: mpsc::UnboundedSender<OverlayEvent>,
    wake: WakeController,
) {
    let mut authed = false;
    let ws = tokio_tungstenite::accept_hdr_async(stream, |req: &tokio_tungstenite::tungstenite::handshake::server::Request, resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
        if let Some(q) = req.uri().query() {
            for kv in q.split('&') {
                if let Some(t) = kv.strip_prefix("token=") {
                    if t == expected_token {
                        authed = true;
                    }
                }
            }
        }
        Ok(resp)
    })
    .await;

    let Ok(ws) = ws else { return };
    if !authed {
        return;
    }

    let (mut ws_write, mut ws_read) = ws.split();
    let mut active_in: Option<mpsc::Sender<LiveIn>> = None;
    let mut active_cancel: Option<CancellationToken> = None;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<LiveOut>();

    loop {
        tokio::select! {
            Some(ev) = out_rx.recv() => {
                match ev {
                    LiveOut::AudioPcm24k(pcm) => {
                        if ws_write.send(WsMsg::Binary(pcm.into())).await.is_err() {
                            break;
                        }
                    }
                    LiveOut::Ready { model, voice, provider } => {
                        let _ = ws_write.send(WsMsg::Text(json!({
                            "type": "ready", "model": model, "voice": voice, "provider": provider
                        }).to_string().into())).await;
                    }
                    LiveOut::State(state) => {
                        let _ = ws_write.send(WsMsg::Text(json!({ "type": "state", "state": state }).to_string().into())).await;
                    }
                    LiveOut::TranscriptIn(text) => {
                        let _ = ws_write.send(WsMsg::Text(json!({ "type": "transcript_in", "text": text }).to_string().into())).await;
                    }
                    LiveOut::TranscriptOut(text) => {
                        let _ = ws_write.send(WsMsg::Text(json!({ "type": "transcript_out", "text": text }).to_string().into())).await;
                    }
                    LiveOut::Interrupted => {
                        let _ = ws_write.send(WsMsg::Text(json!({ "type": "interrupted" }).to_string().into())).await;
                    }
                    LiveOut::ToolStart { name, label } => {
                        let _ = ws_write.send(WsMsg::Text(json!({ "type": "tool_start", "name": name, "label": label }).to_string().into())).await;
                    }
                    LiveOut::ToolDone { name, ok, summary } => {
                        let _ = ws_write.send(WsMsg::Text(json!({ "type": "tool_done", "name": name, "ok": ok, "summary": summary }).to_string().into())).await;
                    }
                    LiveOut::SideEffect(effect) => {
                        match effect {
                            ToolSideEffect::FocusSession(id) => {
                                let _ = overlay_tx.send(OverlayEvent::FocusSession(id));
                            }
                            ToolSideEffect::WatchSession(id) => {
                                watched.lock().unwrap().insert(id);
                            }
                            ToolSideEffect::VoiceChanged(v) => {
                                let _ = overlay_tx.send(OverlayEvent::VoiceChanged(v.clone()));
                                let _ = ws_write.send(WsMsg::Text(json!({ "type": "voice_changed", "voice": v }).to_string().into())).await;
                            }
                            ToolSideEffect::DismissAfterReply => {}
                        }
                    }
                    LiveOut::Error(message) => {
                        let _ = ws_write.send(WsMsg::Text(json!({ "type": "error", "message": message }).to_string().into())).await;
                    }
                    LiveOut::Ended { reason, elapsed_secs } => {
                        active_in = None;
                        active_cancel = None;
                        wake.set_paused(false);
                        let _ = ws_write.send(WsMsg::Text(json!({
                            "type": "ended", "reason": reason, "elapsed_secs": elapsed_secs
                        }).to_string().into())).await;
                        let _ = overlay_tx.send(OverlayEvent::Hide);
                    }
                }
            }
            maybe_msg = ws_read.next() => {
                match maybe_msg {
                    None | Some(Err(_)) | Some(Ok(WsMsg::Close(_))) => break,
                    Some(Ok(WsMsg::Binary(pcm))) => {
                        if let Some(tx) = &active_in {
                            let _ = tx.try_send(LiveIn::AudioPcm16k(pcm.to_vec()));
                        }
                    }
                    Some(Ok(WsMsg::Text(txt))) => {
                        let Ok(cmd) = serde_json::from_str::<Value>(&txt) else { continue };
                        match cmd["type"].as_str() {
                            Some("start") => {
                                if let Some(prev) = active_cancel.take() {
                                    prev.cancel();
                                }
                                wake.set_paused(true);
                                let _ = overlay_tx.send(OverlayEvent::Show {
                                    reason: cmd["reason"].as_str().unwrap_or("call").to_string(),
                                });
                                let cfg = VoiceConfig::load();
                                let override_model = cmd["model"].as_str().map(str::to_string);
                                let override_voice = cmd["voice"].as_str().map(str::to_string);
                                let initial_prompt = cmd["prompt"].as_str().map(str::to_string);
                                let (in_tx, in_rx) = mpsc::channel::<LiveIn>(96);
                                let cancel = CancellationToken::new();
                                active_in = Some(in_tx);
                                active_cancel = Some(cancel.clone());
                                let bridge_out = out_tx.clone();
                                tokio::spawn(run_live_bridge(
                                    cfg,
                                    override_model,
                                    override_voice,
                                    initial_prompt,
                                    in_rx,
                                    bridge_out,
                                    cancel,
                                ));
                            }
                            Some("text") => {
                                if let (Some(tx), Some(text)) = (&active_in, cmd["text"].as_str()) {
                                    let _ = tx.send(LiveIn::TextTurn(text.to_string())).await;
                                }
                            }
                            Some("stop") | Some("dismiss") => {
                                if let Some(tx) = active_in.take() {
                                    let _ = tx.send(LiveIn::Stop).await;
                                }
                                if let Some(c) = active_cancel.take() {
                                    c.cancel();
                                }
                                wake.set_paused(false);
                                let _ = overlay_tx.send(OverlayEvent::Hide);
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(c) = active_cancel.take() {
        c.cancel();
    }
    wake.set_paused(false);
}
