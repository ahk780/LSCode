//! WhatsApp channel:
//! 1. **Multi-Device QR Scan & 8-Digit Pairing Code** (managed local `@whiskeysockets/baileys` v7 Node ESM bridge,
//!    auto-installed into `~/.lscode/whatsapp/`, zero console windows).
//! 2. **WhatsApp Business Cloud API** fallback (Meta Graph API v21.0 — zero Node.js dependency).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc, oneshot};

use super::media::{
    self, InboundAttachment, MAX_MEDIA_BYTES, MultipartBody, classify_path,
    compose_prompt_with_attachments, ext_for_mime, guess_mime, markdown_to_whatsapp, media_dir,
    prune_old_media, safe_filename,
};
use super::session_bridge::{OutMsg, PeerBridge, chunks, format_text_prompt};
use super::{
    ChannelRuntime, Config, InboundDecision, WhatsAppConfig, WhatsAppMode, check_inbound,
    delete_secret, is_dm_owner, load_secret, normalize_phone, record_log, save_secret, set_runtime,
    update_runtime,
};
use crate::daemon::Sessions;
use crate::proc::Quiet;
use crate::settings::{Settings, home_dir};

const WA_CHUNK: usize = 3500;
const BRIDGE_VER: &str = "// lscode-wa-bridge v5";

const BRIDGE_MJS: &str = r#"// lscode-wa-bridge v5
import makeWASocketPkg, {
  useMultiFileAuthState,
  DisconnectReason,
  fetchLatestBaileysVersion,
  Browsers,
  jidNormalizedUser,
  downloadMediaMessage,
} from '@whiskeysockets/baileys';
import pino from 'pino';
import readline from 'node:readline';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const makeWASocket = typeof makeWASocketPkg === 'function' ? makeWASocketPkg : makeWASocketPkg?.default;
const MAX_MEDIA_BYTES = 15 * 1024 * 1024;
const silentLogger = pino({ level: 'silent' });

// Keep stdout strictly reserved for NDJSON protocol frames.
const stdoutWrite = process.stdout.write.bind(process.stdout);
console.log = (...args) => process.stderr.write(args.map(String).join(' ') + '\n');
console.info = console.log;
console.warn = console.log;
console.debug = () => {};

function emit(obj) {
  try {
    stdoutWrite(JSON.stringify(obj) + '\n');
  } catch {}
}

const authDir = process.argv[2] || './auth';
const sentIds = new Set();
const recentSentBodies = new Map(); // `${jid}|${text}` -> timestamp ms
const recentMediaMsgs = new Map(); // msgId -> { msg, ts }
const progressKeys = new Map(); // targetJid -> WAMessageKey

function cacheMediaMsg(id, msg) {
  if (!id || !msg) return;
  recentMediaMsgs.set(id, { msg, ts: Date.now() });
  if (recentMediaMsgs.size > 40) {
    const cutoff = Date.now() - 5 * 60 * 1000;
    for (const [k, v] of recentMediaMsgs) {
      if (v.ts < cutoff || recentMediaMsgs.size > 40) recentMediaMsgs.delete(k);
    }
  }
}

function rememberSent(id, jid, text) {
  if (id) {
    sentIds.add(id);
    if (sentIds.size > 600) {
      const first = sentIds.values().next().value;
      if (first) sentIds.delete(first);
    }
  }
  if (jid && text) {
    const key = `${stripDevice(jid)}|${text.trim()}`;
    recentSentBodies.set(key, Date.now());
    if (recentSentBodies.size > 120) {
      const cutoff = Date.now() - 15000;
      for (const [k, ts] of recentSentBodies) {
        if (ts < cutoff) recentSentBodies.delete(k);
      }
    }
  }
}

function wasRecentlySentBody(jid, text) {
  const key = `${stripDevice(jid)}|${String(text || '').trim()}`;
  const ts = recentSentBodies.get(key);
  if (!ts) return false;
  if (Date.now() - ts < 12000) {
    recentSentBodies.delete(key);
    return true;
  }
  recentSentBodies.delete(key);
  return false;
}

let sock = null;
let stopped = false;
let socketReadyForPair = false;
let isRegistered = false;
let pendingPairPhone = null;
let ownPhone = '';
let ownLid = '';
let reconnectTimer = null;
let cachedVersion = null;

function stripDevice(jid) {
  if (!jid) return '';
  return String(jid).split('@')[0].split(':')[0];
}

function isPhoneJid(jid) {
  return typeof jid === 'string' && (jid.endsWith('@s.whatsapp.net') || jid.endsWith('@c.us'));
}

function isLidJid(jid) {
  return typeof jid === 'string' && jid.endsWith('@lid');
}

// Baileys v7 sets remoteJidAlt/participantAlt bidirectionally (PN <-> LID).
// Always prefer the real phone-number JID (@s.whatsapp.net) when available!
async function pickPhoneJid(primary, alt) {
  if (isPhoneJid(primary)) return jidNormalizedUser(primary);
  if (isPhoneJid(alt)) return jidNormalizedUser(alt);
  const lid = isLidJid(primary) ? primary : isLidJid(alt) ? alt : '';
  if (lid && sock?.signalRepository?.lidMapping?.getPNForLID) {
    try {
      const pn = await sock.signalRepository.lidMapping.getPNForLID(lid);
      if (pn) return isPhoneJid(pn) ? jidNormalizedUser(pn) : `${stripDevice(pn)}@s.whatsapp.net`;
    } catch {}
  }
  return primary || alt || '';
}

function normalizeTargetJid(raw) {
  const s = String(raw || '').trim();
  if (!s) return '';
  if (s.includes('@')) return s;
  const digits = s.replace(/\D+/g, '');
  return digits ? `${digits}@s.whatsapp.net` : s;
}

function unwrapMessage(message) {
  if (!message) return null;
  if (message.ephemeralMessage?.message) return unwrapMessage(message.ephemeralMessage.message);
  if (message.viewOnceMessage?.message) return unwrapMessage(message.viewOnceMessage.message);
  if (message.viewOnceMessageV2?.message) return unwrapMessage(message.viewOnceMessageV2.message);
  if (message.viewOnceMessageV2Extension?.message) return unwrapMessage(message.viewOnceMessageV2Extension.message);
  if (message.documentWithCaptionMessage?.message) return unwrapMessage(message.documentWithCaptionMessage.message);
  return message;
}

function extractText(message) {
  const m = unwrapMessage(message);
  if (!m) return '';
  return (
    m.conversation ||
    m.extendedTextMessage?.text ||
    m.imageMessage?.caption ||
    m.videoMessage?.caption ||
    m.documentMessage?.caption ||
    m.buttonsResponseMessage?.selectedDisplayText ||
    m.listResponseMessage?.title ||
    ''
  );
}

function detectMedia(message) {
  const m = unwrapMessage(message);
  if (!m) return null;
  if (m.imageMessage) {
    const mime = m.imageMessage.mimetype || 'image/jpeg';
    return { kind: 'image', mime, filename: 'photo.jpg', size: Number(m.imageMessage.fileLength || 0) };
  }
  if (m.audioMessage) {
    const mime = m.audioMessage.mimetype || 'audio/ogg';
    const fn = m.audioMessage.ptt ? 'voice.ogg' : 'audio.ogg';
    return { kind: 'audio', mime, filename: fn, size: Number(m.audioMessage.fileLength || 0) };
  }
  if (m.videoMessage) {
    const mime = m.videoMessage.mimetype || 'video/mp4';
    return { kind: 'video', mime, filename: 'video.mp4', size: Number(m.videoMessage.fileLength || 0) };
  }
  if (m.documentMessage) {
    const mime = m.documentMessage.mimetype || 'application/octet-stream';
    const filename = m.documentMessage.fileName || 'document.bin';
    const kind = mime.startsWith('image/') ? 'image' : mime.startsWith('audio/') ? 'audio' : mime.startsWith('video/') ? 'video' : 'document';
    return { kind, mime, filename, size: Number(m.documentMessage.fileLength || 0) };
  }
  return null;
}

function getContextInfo(message) {
  const m = unwrapMessage(message);
  if (!m) return null;
  return (
    m.extendedTextMessage?.contextInfo ||
    m.imageMessage?.contextInfo ||
    m.videoMessage?.contextInfo ||
    m.documentMessage?.contextInfo ||
    m.audioMessage?.contextInfo ||
    null
  );
}

function extractMentions(message) {
  const ctx = getContextInfo(message);
  return Array.isArray(ctx?.mentionedJid) ? ctx.mentionedJid : [];
}

function extractQuoted(message) {
  const ctx = getContextInfo(message);
  if (!ctx?.quotedMessage) return null;
  let qtext = extractText(ctx.quotedMessage).trim();
  if (!qtext) {
    const qmedia = detectMedia(ctx.quotedMessage);
    if (qmedia) {
      qtext = qmedia.kind === 'image' ? '[Photo]' : qmedia.kind === 'audio' ? '[Voice note]' : qmedia.kind === 'video' ? '[Video]' : `[File: ${qmedia.filename}]`;
    }
  }
  if (!qtext) return null;
  const rawSender = ctx.participant ? stripDevice(ctx.participant) : '';
  const sender = rawSender && (rawSender === ownPhone || rawSender === ownLid) ? 'LS Code' : rawSender;
  return { text: qtext.slice(0, 600), sender };
}

async function fetchGroups() {
  if (!sock) return;
  try {
    const map = await sock.groupFetchAllParticipating();
    const list = Object.values(map || {})
      .map((g) => ({ id: g.id, name: g.subject || g.id }))
      .sort((a, b) => a.name.localeCompare(b.name))
      .slice(0, 100);
    emit({ type: 'groups', list });
  } catch (err) {
    emit({ type: 'debug', message: `group list failed: ${err?.message || err}` });
  }
}

async function tryPairCode(phone) {
  if (!phone) return;
  const digits = String(phone).replace(/\D+/g, '');
  if (digits.length < 7) {
    pendingPairPhone = null;
    emit({ type: 'pair_code_error', error: 'Enter full phone number with country code (digits only, e.g. 15551234567).' });
    return;
  }
  if (isRegistered) {
    pendingPairPhone = null;
    emit({ type: 'pair_code_error', error: 'Already linked. Unlink first to pair a different phone.' });
    return;
  }
  if (!sock || !socketReadyForPair) {
    // Queue until Baileys opens WebSocket handshake / emits initial QR.
    pendingPairPhone = digits;
    return;
  }
  try {
    const raw = await sock.requestPairingCode(digits);
    const formatted = raw && raw.length === 8 ? `${raw.slice(0, 4)}-${raw.slice(4)}` : String(raw || '');
    pendingPairPhone = null;
    emit({ type: 'pair_code', code: formatted });
  } catch (err) {
    pendingPairPhone = null;
    emit({ type: 'pair_code_error', error: String(err?.message || err) });
  }
}

function cleanupSocket() {
  if (!sock) return;
  try {
    sock.ev.removeAllListeners();
  } catch {}
  try {
    sock.end(undefined);
  } catch {}
  sock = null;
  socketReadyForPair = false;
}

async function connect() {
  if (stopped) return;
  clearTimeout(reconnectTimer);
  cleanupSocket();
  try {
    const { state, saveCreds } = await useMultiFileAuthState(authDir);
    isRegistered = Boolean(state.creds?.registered);
    if (!cachedVersion) {
      try {
        const latest = await fetchLatestBaileysVersion();
        cachedVersion = latest?.version || null;
      } catch {
        cachedVersion = null;
      }
    }
    const opts = {
      auth: state,
      logger: pino({ level: 'silent' }),
      browser: Browsers.macOS('Chrome'),
      markOnlineOnConnect: false,
      syncFullHistory: false,
      generateHighQualityLinkPreview: false,
    };
    if (cachedVersion) opts.version = cachedVersion;

    sock = makeWASocket(opts);

    sock.ev.on('creds.update', saveCreds);

    sock.ev.on('connection.update', async (update) => {
      const { connection, lastDisconnect, qr } = update;
      if (qr) {
        socketReadyForPair = true;
        emit({ type: 'qr', code: qr });
        if (pendingPairPhone && !isRegistered) {
          await tryPairCode(pendingPairPhone);
        }
      }
      if (connection === 'connecting') {
        emit({ type: 'connecting' });
      }
      if (connection === 'open') {
        isRegistered = true;
        socketReadyForPair = false;
        const user = sock.user || {};
        ownPhone = stripDevice(user.id || '');
        ownLid = stripDevice(user.lid || '');
        emit({
          type: 'connected',
          jid: user.id ? jidNormalizedUser(user.id) : '',
          phone: ownPhone,
          name: user.name || '',
        });
        setTimeout(fetchGroups, 1500);
      }
      if (connection === 'close') {
        socketReadyForPair = false;
        const statusCode = lastDisconnect?.error?.output?.statusCode || 0;
        const reason = lastDisconnect?.error?.message || `status ${statusCode}`;
        const loggedOut = statusCode === DisconnectReason.loggedOut || statusCode === 401;
        const replaced = statusCode === DisconnectReason.connectionReplaced || statusCode === 440;
        if (statusCode === 405) cachedVersion = null;
        emit({ type: 'disconnected', status: statusCode, logged_out: loggedOut, replaced, reason });
        if (loggedOut || replaced) {
          stopped = true;
          process.exit(0);
        } else if (!stopped) {
          const delay = statusCode === DisconnectReason.restartRequired || statusCode === 515 ? 800 : 3500;
          reconnectTimer = setTimeout(connect, delay);
        }
      }
    });

    sock.ev.on('messages.upsert', async ({ messages, type }) => {
      if (type !== 'notify' || !Array.isArray(messages)) return;
      for (const msg of messages) {
        if (!msg?.key || !msg.message) continue;
        const remoteJid = msg.key.remoteJid || '';
        const remoteAlt = msg.key.remoteJidAlt || '';
        if (!remoteJid || remoteJid === 'status@broadcast' || remoteJid.endsWith('@newsletter')) continue;
        const msgId = msg.key.id || '';
        if (msgId && sentIds.has(msgId)) continue;

        const text = extractText(msg.message).trim();
        const media = detectMedia(msg.message);
        if (!text && !media) continue;

        const isGroup = remoteJid.endsWith('@g.us');
        const fromMe = Boolean(msg.key.fromMe);
        const candidates = [stripDevice(remoteJid), stripDevice(remoteAlt)].filter(Boolean);
        const isSelfChat =
          !isGroup &&
          fromMe &&
          candidates.some((c) => (ownPhone && c === ownPhone) || (ownLid && c === ownLid));

        // Ignore outbound messages we typed to OTHER people from our phone.
        if (fromMe && !isSelfChat) continue;
        // Double guard against race where self-chat echo arrives before sendMessage resolves.
        if (isSelfChat && text && wasRecentlySentBody(remoteJid, text)) continue;

        let senderJid;
        if (isGroup) {
          senderJid = await pickPhoneJid(msg.key.participant || remoteJid, msg.key.participantAlt || '');
        } else if (isSelfChat && ownPhone) {
          senderJid = `${ownPhone}@s.whatsapp.net`;
        } else {
          senderJid = await pickPhoneJid(remoteJid, remoteAlt);
        }
        const senderId = isLidJid(senderJid) ? senderJid : stripDevice(senderJid);
        const chatJid = isGroup ? remoteJid : isPhoneJid(senderJid) ? senderJid : remoteJid;

        const mentions = extractMentions(msg.message).map(stripDevice);
        const mentionsMe = Boolean(
          (ownPhone && mentions.includes(ownPhone)) || (ownLid && mentions.includes(ownLid))
        );

        if (media && msgId) {
          cacheMediaMsg(msgId, msg);
        }

        const replyTo = extractQuoted(msg.message);

        emit({
          type: 'message',
          id: msgId,
          chat_jid: chatJid,
          participant: isGroup ? (msg.key.participant || undefined) : undefined,
          sender_jid: senderJid,
          sender_phone: senderId,
          sender_name: msg.pushName || (isSelfChat ? 'You (self-chat)' : senderId),
          is_group: isGroup,
          from_me: fromMe,
          is_self_chat: isSelfChat,
          mentions_me: mentionsMe,
          text,
          media: media || undefined,
          reply_to: replyTo || undefined,
        });
      }
    });
  } catch (err) {
    emit({ type: 'error', message: String(err?.message || err) });
    if (!stopped) reconnectTimer = setTimeout(connect, 5000);
  }
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', async (line) => {
  if (!line.trim()) return;
  let cmd;
  try {
    cmd = JSON.parse(line);
  } catch {
    return;
  }
  if (cmd.op === 'pair_code') {
    await tryPairCode(cmd.phone || '');
  } else if (cmd.op === 'send') {
    const reqId = cmd.req_id || '';
    if (!sock) {
      emit({ type: 'send_result', req_id: reqId, ok: false, error: 'WhatsApp is not connected.' });
      return;
    }
    try {
      const target = normalizeTargetJid(cmd.jid);
      const body = String(cmd.text || '');
      const preId = `3EB0${crypto.randomBytes(10).toString('hex').toUpperCase()}`;
      // Remember BEFORE sending to eliminate self-chat echo race!
      rememberSent(preId, target, body);
      const sent = await sock.sendMessage(target, { text: body }, { messageId: preId });
      if (sent?.key?.id) rememberSent(sent.key.id, target, body);
      emit({ type: 'send_result', req_id: reqId, ok: true });
    } catch (err) {
      emit({ type: 'send_result', req_id: reqId, ok: false, error: String(err?.message || err) });
    }
  } else if (cmd.op === 'send_file') {
    const reqId = cmd.req_id || '';
    if (!sock) {
      emit({ type: 'send_result', req_id: reqId, ok: false, error: 'WhatsApp is not connected.' });
      return;
    }
    try {
      const target = normalizeTargetJid(cmd.jid);
      const filePath = String(cmd.path || '');
      const st = fs.statSync(filePath);
      if (st.size > MAX_MEDIA_BYTES) {
        emit({ type: 'send_result', req_id: reqId, ok: false, error: 'File exceeds 15 MB limit.' });
        return;
      }
      const buf = fs.readFileSync(filePath);
      const caption = String(cmd.caption || '');
      const mime = String(cmd.mime || 'application/octet-stream');
      const fileName = String(cmd.filename || path.basename(filePath));
      const kind = String(cmd.kind || 'document');
      const preId = `3EB0${crypto.randomBytes(10).toString('hex').toUpperCase()}`;
      rememberSent(preId, target, caption);
      let payload;
      if (kind === 'image') {
        payload = { image: buf, mimetype: mime, caption: caption || undefined };
      } else if (kind === 'video') {
        payload = { video: buf, mimetype: mime, caption: caption || undefined };
      } else if (kind === 'audio') {
        payload = { audio: buf, mimetype: mime };
      } else {
        payload = { document: buf, mimetype: mime, fileName, caption: caption || undefined };
      }
      const sent = await sock.sendMessage(target, payload, { messageId: preId });
      if (sent?.key?.id) rememberSent(sent.key.id, target, caption);
      emit({ type: 'send_result', req_id: reqId, ok: true });
    } catch (err) {
      emit({ type: 'send_result', req_id: reqId, ok: false, error: String(err?.message || err) });
    }
  } else if (cmd.op === 'download_media') {
    const reqId = cmd.req_id || '';
    const entry = recentMediaMsgs.get(cmd.msg_id);
    if (!entry || !sock) {
      emit({ type: 'media_result', req_id: reqId, ok: false, error: 'Media message is no longer cached.' });
      return;
    }
    try {
      const buf = await downloadMediaMessage(
        entry.msg,
        'buffer',
        {},
        { logger: silentLogger, reuploadRequest: sock.updateMediaMessage }
      );
      if (!Buffer.isBuffer(buf) || buf.length === 0) {
        emit({ type: 'media_result', req_id: reqId, ok: false, error: 'Downloaded media was empty.' });
        return;
      }
      if (buf.length > MAX_MEDIA_BYTES) {
        emit({ type: 'media_result', req_id: reqId, ok: false, error: 'Attachment exceeds 15 MB limit.' });
        return;
      }
      fs.mkdirSync(path.dirname(cmd.dest_path), { recursive: true });
      fs.writeFileSync(cmd.dest_path, buf);
      recentMediaMsgs.delete(cmd.msg_id);
      emit({ type: 'media_result', req_id: reqId, ok: true, size: buf.length });
    } catch (err) {
      emit({ type: 'media_result', req_id: reqId, ok: false, error: String(err?.message || err) });
    }
  } else if (cmd.op === 'progress_upsert') {
    if (!sock || !cmd.jid) return;
    const target = normalizeTargetJid(cmd.jid);
    const body = String(cmd.text || '');
    if (!body) return;
    try {
      const existing = progressKeys.get(target);
      if (existing) {
        await sock.sendMessage(target, { text: body, edit: existing });
      } else {
        const preId = `3EB0${crypto.randomBytes(10).toString('hex').toUpperCase()}`;
        rememberSent(preId, target, body);
        const sent = await sock.sendMessage(target, { text: body }, { messageId: preId });
        if (sent?.key) {
          if (sent.key.id) rememberSent(sent.key.id, target, body);
          progressKeys.set(target, sent.key);
        }
      }
    } catch {}
  } else if (cmd.op === 'progress_clear') {
    if (!sock || !cmd.jid) return;
    const target = normalizeTargetJid(cmd.jid);
    const existing = progressKeys.get(target);
    if (existing) {
      progressKeys.delete(target);
      try {
        await sock.sendMessage(target, { delete: existing });
      } catch {}
    }
  } else if (cmd.op === 'typing') {
    if (sock && cmd.jid) {
      try {
        await sock.sendPresenceUpdate(cmd.on ? 'composing' : 'paused', normalizeTargetJid(cmd.jid));
      } catch {}
    }
  } else if (cmd.op === 'read') {
    if (sock && cmd.jid && cmd.id) {
      try {
        await sock.readMessages([{ remoteJid: cmd.jid, id: cmd.id, participant: cmd.participant || undefined }]);
      } catch {}
    }
  } else if (cmd.op === 'react') {
    if (sock && cmd.jid && cmd.id) {
      try {
        await sock.sendMessage(normalizeTargetJid(cmd.jid), {
          react: {
            text: String(cmd.emoji || ''),
            key: {
              remoteJid: normalizeTargetJid(cmd.jid),
              id: cmd.id,
              fromMe: Boolean(cmd.from_me),
              participant: cmd.participant || undefined,
            },
          },
        });
      } catch {}
    }
  } else if (cmd.op === 'list_groups') {
    await fetchGroups();
  } else if (cmd.op === 'logout') {
    stopped = true;
    try {
      if (sock) await sock.logout();
    } catch {}
    process.exit(0);
  } else if (cmd.op === 'stop') {
    stopped = true;
    cleanupSocket();
    process.exit(0);
  }
});

rl.on('close', () => {
  stopped = true;
  cleanupSocket();
  process.exit(0);
});

emit({ type: 'boot' });
connect();
"#;

pub fn wa_dir() -> PathBuf {
    home_dir().join("whatsapp")
}

pub fn wa_auth_dir() -> PathBuf {
    wa_dir().join("auth")
}

pub fn has_saved_auth() -> bool {
    wa_auth_dir().join("creds.json").is_file()
}

/// Cached `(node_path, version_string)` so periodic UI polls never spawn `node -v` every 1.5s.
static NODE_CACHE: OnceLock<Option<(PathBuf, String)>> = OnceLock::new();

fn parse_node_semver(ver: &str) -> (u32, u32, u32) {
    let mut parts = ver
        .trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|s| {
            s.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u32>()
                .unwrap_or(0)
        });
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn probe_node(bin: &Path) -> Option<(PathBuf, String)> {
    if bin.is_absolute() && !bin.is_file() {
        return None;
    }
    let out = std::process::Command::new(bin)
        .arg("-v")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .quiet()
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!ver.is_empty()).then(|| (bin.to_path_buf(), ver))
}

fn collect_versioned_nodes(base: &Path, sub: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(base) else { return };
    for entry in rd.flatten() {
        let mut p = entry.path();
        for s in sub {
            p.push(s);
        }
        if p.is_file() {
            out.push(p);
        }
    }
}

fn extra_node_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        out.push(PathBuf::from(r"C:\Program Files\nodejs\node.exe"));
        out.push(PathBuf::from(r"C:\Program Files (x86)\nodejs\node.exe"));
        if let Ok(nvm_home) = std::env::var("NVM_HOME") {
            collect_versioned_nodes(Path::new(&nvm_home), &["node.exe"], &mut out);
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            collect_versioned_nodes(&PathBuf::from(&appdata).join("nvm"), &["node.exe"], &mut out);
            collect_versioned_nodes(
                &PathBuf::from(&appdata).join("fnm").join("node-versions"),
                &["installation", "node.exe"],
                &mut out,
            );
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            out.push(PathBuf::from(&local).join("Volta").join("bin").join("node.exe"));
            collect_versioned_nodes(&PathBuf::from(&local).join("fnm_multishells"), &["node.exe"], &mut out);
            collect_versioned_nodes(
                &PathBuf::from(&local).join("fnm").join("node-versions"),
                &["installation", "node.exe"],
                &mut out,
            );
        }
        if let Ok(home) = std::env::var("USERPROFILE") {
            out.push(PathBuf::from(&home).join("scoop").join("shims").join("node.exe"));
            out.push(PathBuf::from(&home).join("scoop").join("apps").join("nodejs").join("current").join("node.exe"));
            out.push(PathBuf::from(&home).join("scoop").join("apps").join("nodejs-lts").join("current").join("node.exe"));
            out.push(PathBuf::from(&home).join(".volta").join("bin").join("node.exe"));
        }
    }
    #[cfg(not(windows))]
    {
        out.push(PathBuf::from("/usr/local/bin/node"));
        out.push(PathBuf::from("/opt/homebrew/bin/node"));
        out.push(PathBuf::from("/usr/bin/node"));
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(&home);
            out.push(h.join(".volta/bin/node"));
            collect_versioned_nodes(&h.join(".nvm/versions/node"), &["bin", "node"], &mut out);
            collect_versioned_nodes(&h.join(".local/share/fnm/node-versions"), &["installation", "bin", "node"], &mut out);
            collect_versioned_nodes(&h.join(".fnm/node-versions"), &["installation", "bin", "node"], &mut out);
            collect_versioned_nodes(&h.join(".asdf/installs/nodejs"), &["bin", "node"], &mut out);
            collect_versioned_nodes(&h.join(".local/share/mise/installs/node"), &["bin", "node"], &mut out);
        }
    }
    out
}

fn detect_node_once() -> Option<(PathBuf, String)> {
    let mut best: Option<(PathBuf, String)> = None;
    let path_bin = PathBuf::from(if cfg!(windows) { "node.exe" } else { "node" });
    if let Some((bin, ver)) = probe_node(&path_bin) {
        // Fast path: if PATH already resolves to Node 20+, return immediately without extra disk scans.
        if node_major(&ver) >= 20 {
            return Some((bin, ver));
        }
        best = Some((bin, ver));
    }
    // Scan standard installers + NVM / fnm / Volta / Scoop / asdf / mise and pick the highest Node version.
    let mut seen = std::collections::HashSet::new();
    for c in extra_node_candidates() {
        if !seen.insert(c.clone()) {
            continue;
        }
        if let Some((bin, ver)) = probe_node(&c) {
            let better = best
                .as_ref()
                .map(|(_, cur)| parse_node_semver(&ver) > parse_node_semver(cur))
                .unwrap_or(true);
            if better {
                best = Some((bin, ver));
            }
        }
    }
    best
}

pub fn node_version() -> Option<String> {
    NODE_CACHE.get_or_init(detect_node_once).as_ref().map(|(_, v)| v.clone())
}

fn node_major(ver: &str) -> u32 {
    ver.trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0)
}

fn find_npm(node: &Path) -> PathBuf {
    if let Some(dir) = node.parent() {
        let sibling = dir.join(if cfg!(windows) { "npm.cmd" } else { "npm" });
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from(if cfg!(windows) { "npm.cmd" } else { "npm" })
}

/// Ensures `~/.lscode/whatsapp/bridge.mjs` and `@whiskeysockets/baileys` are installed.
async fn ensure_bridge_installed() -> Result<(PathBuf, PathBuf), String> {
    let found = tokio::task::spawn_blocking(|| NODE_CACHE.get_or_init(detect_node_once).clone())
        .await
        .ok()
        .flatten();
    let Some((node, ver)) = found else {
        return Err("Node.js 20+ is required for WhatsApp QR Scan. Install Node.js from nodejs.org, or use WhatsApp Business Cloud API mode instead.".to_string());
    };
    if node_major(&ver) < 20 {
        return Err(format!("WhatsApp QR engine requires Node.js 20+ (found {ver}). Upgrade Node.js or use WhatsApp Business Cloud API mode."));
    }

    let dir = wa_dir();
    let _ = std::fs::create_dir_all(wa_auth_dir());
    let pkg = dir.join("package.json");
    if !pkg.is_file() {
        let _ = std::fs::write(
            &pkg,
            "{\n  \"name\": \"lscode-wa-bridge\",\n  \"private\": true,\n  \"type\": \"module\"\n}\n",
        );
    }
    let bridge = dir.join("bridge.mjs");
    let current = std::fs::read_to_string(&bridge).unwrap_or_default();
    if !current.starts_with(BRIDGE_VER) || current != BRIDGE_MJS {
        std::fs::write(&bridge, BRIDGE_MJS).map_err(|e| format!("Could not write WhatsApp bridge: {e}"))?;
    }

    let baileys_pkg = dir.join("node_modules").join("@whiskeysockets").join("baileys").join("package.json");
    let pino_pkg = dir.join("node_modules").join("pino").join("package.json");
    if !baileys_pkg.is_file() || !pino_pkg.is_file() {
        update_runtime("whatsapp", |rt| {
            rt.state = "installing".to_string();
            rt.detail = "Installing WhatsApp Web engine (@whiskeysockets/baileys)... one-time setup (~15s)".to_string();
            rt.qr_svg = None;
            rt.qr_raw = None;
        });
        let npm = find_npm(&node);
        let out = tokio::process::Command::new(&npm)
            .args(["install", "--no-audit", "--no-fund", "--silent", "@whiskeysockets/baileys@^7", "pino@^9"])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .quiet()
            .output()
            .await
            .map_err(|e| format!("Could not run npm to install WhatsApp engine: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!(
                "WhatsApp engine install failed: {}",
                crate::tools::clip(if err.is_empty() { "npm returned an error" } else { &err }, 280)
            ));
        }
    }
    Ok((node, bridge))
}

/// Live handle to the running WhatsApp Baileys child process (inside daemon).
#[derive(Clone)]
pub struct WaLive {
    cmd_tx: mpsc::UnboundedSender<Value>,
    pending_sends: Arc<Mutex<HashMap<String, oneshot::Sender<Result<(), String>>>>>,
    pending_media: Arc<Mutex<HashMap<String, oneshot::Sender<Result<u64, String>>>>>,
}

impl WaLive {
    pub fn request_pair_code(&self, phone: &str) -> Result<(), String> {
        let digits = normalize_phone(phone);
        if digits.len() < 7 {
            return Err("Enter your full phone number including country code (e.g. 15551234567).".to_string());
        }
        self.cmd_tx
            .send(json!({ "op": "pair_code", "phone": digits }))
            .map_err(|_| "WhatsApp bridge is not running yet. Click Link WhatsApp first.".to_string())
    }

    pub fn list_groups(&self) {
        let _ = self.cmd_tx.send(json!({ "op": "list_groups" }));
    }

    pub fn typing(&self, jid: &str, on: bool) {
        let _ = self.cmd_tx.send(json!({ "op": "typing", "jid": jid, "on": on }));
    }

    pub fn progress_upsert(&self, jid: &str, text: &str) {
        let _ = self.cmd_tx.send(json!({ "op": "progress_upsert", "jid": jid, "text": text }));
    }

    pub fn progress_clear(&self, jid: &str) {
        let _ = self.cmd_tx.send(json!({ "op": "progress_clear", "jid": jid }));
    }

    pub fn mark_read(&self, jid: &str, id: &str, participant: Option<&str>) {
        let _ = self.cmd_tx.send(json!({ "op": "read", "jid": jid, "id": id, "participant": participant }));
    }

    pub fn logout(&self) {
        let _ = self.cmd_tx.send(json!({ "op": "logout" }));
    }

    pub fn stop(&self) {
        let _ = self.cmd_tx.send(json!({ "op": "stop" }));
    }

    pub async fn send_text(&self, jid_or_phone: &str, text: &str) -> Result<(), String> {
        for part in chunks(text, WA_CHUNK) {
            let req_id = uuid::Uuid::new_v4().simple().to_string();
            let (tx, rx) = oneshot::channel();
            self.pending_sends.lock().await.insert(req_id.clone(), tx);
            if self.cmd_tx.send(json!({ "op": "send", "req_id": req_id, "jid": jid_or_phone, "text": part })).is_err() {
                self.pending_sends.lock().await.remove(&req_id);
                return Err("WhatsApp is not connected.".to_string());
            }
            match tokio::time::timeout(Duration::from_secs(20), rx).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(e))) => return Err(e),
                Ok(Err(_)) => return Err("WhatsApp disconnected while sending.".to_string()),
                Err(_) => {
                    self.pending_sends.lock().await.remove(&req_id);
                    return Err("Timed out waiting for WhatsApp send confirmation.".to_string());
                }
            }
        }
        Ok(())
    }

    pub async fn send_file(&self, jid_or_phone: &str, path: &Path, caption: &str) -> Result<(), String> {
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|_| format!("File not found: {}", path.display()))?;
        if meta.len() == 0 {
            return Err("File is empty.".to_string());
        }
        if meta.len() as usize > MAX_MEDIA_BYTES {
            return Err(format!(
                "File is too large ({}, max {}).",
                media::format_size(meta.len()),
                media::format_size(MAX_MEDIA_BYTES as u64)
            ));
        }
        let kind = classify_path(path);
        let mime = guess_mime(path);
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file.bin")
            .to_string();
        let req_id = uuid::Uuid::new_v4().simple().to_string();
        let (tx, rx) = oneshot::channel();
        self.pending_sends.lock().await.insert(req_id.clone(), tx);
        if self
            .cmd_tx
            .send(json!({
                "op": "send_file",
                "req_id": req_id,
                "jid": jid_or_phone,
                "path": path.display().to_string(),
                "caption": caption.trim(),
                "mime": mime,
                "filename": filename,
                "kind": kind,
            }))
            .is_err()
        {
            self.pending_sends.lock().await.remove(&req_id);
            return Err("WhatsApp is not connected.".to_string());
        }
        match tokio::time::timeout(Duration::from_secs(40), rx).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(_)) => Err("WhatsApp disconnected while uploading file.".to_string()),
            Err(_) => {
                self.pending_sends.lock().await.remove(&req_id);
                Err("Timed out waiting for WhatsApp file upload confirmation.".to_string())
            }
        }
    }

    async fn download_media(
        &self,
        msg_id: &str,
        orig_name: &str,
        mime: &str,
        kind: &str,
    ) -> Result<InboundAttachment, String> {
        let dir = media_dir();
        let _ = std::fs::create_dir_all(&dir);
        prune_old_media();
        let clean = safe_filename(orig_name, ext_for_mime(mime));
        let uid = &uuid::Uuid::new_v4().simple().to_string()[..10];
        let dest = dir.join(format!("whatsapp_{uid}_{clean}"));

        let req_id = uuid::Uuid::new_v4().simple().to_string();
        let (tx, rx) = oneshot::channel();
        self.pending_media.lock().await.insert(req_id.clone(), tx);
        if self
            .cmd_tx
            .send(json!({
                "op": "download_media",
                "req_id": req_id,
                "msg_id": msg_id,
                "dest_path": dest.display().to_string(),
            }))
            .is_err()
        {
            self.pending_media.lock().await.remove(&req_id);
            return Err("WhatsApp bridge is not connected.".to_string());
        }
        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(Ok(size))) => Ok(InboundAttachment {
                kind: kind.to_string(),
                path: dest,
                filename: clean,
                mime: mime.to_string(),
                size,
            }),
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(_)) => Err("WhatsApp disconnected while downloading media.".to_string()),
            Err(_) => {
                self.pending_media.lock().await.remove(&req_id);
                Err("Timed out downloading WhatsApp attachment.".to_string())
            }
        }
    }

    fn react(&self, jid: &str, msg_id: &str, from_me: bool, participant: Option<&str>, emoji: &str) {
        let _ = self.cmd_tx.send(json!({
            "op": "react",
            "jid": jid,
            "id": msg_id,
            "from_me": from_me,
            "participant": participant,
            "emoji": emoji,
        }));
    }
}

/// Saves WhatsApp Cloud API credentials (alternative mode that doesn't require Node.js).
pub fn save_cloud_api(phone_id: &str, token: &str, folder: &Path) -> Result<(), String> {
    let phone_id = phone_id.trim();
    let token = token.trim();
    if phone_id.is_empty() || !phone_id.chars().all(|c| c.is_ascii_digit()) {
        return Err("Enter the numeric Phone Number ID from Meta for Developers → WhatsApp → API Setup.".to_string());
    }
    if token.len() < 20 {
        return Err("Paste the WhatsApp Cloud API permanent access token.".to_string());
    }
    save_secret("whatsapp:cloud_token", token)?;
    let mut cfg = Config::load();
    let mut wa = cfg.whatsapp.unwrap_or_else(|| WhatsAppConfig::default_with_folder(folder));
    wa.enabled = true;
    wa.mode = WhatsAppMode::CloudApi;
    wa.cloud_phone_id = phone_id.to_string();
    // Clear stale QR-linked identity when switching to Cloud API mode.
    wa.linked_phone = None;
    wa.linked_name = None;
    if wa.policy.folder.is_empty() {
        wa.policy.folder = folder.display().to_string();
    }
    cfg.whatsapp = Some(wa);
    cfg.save()?;
    Ok(())
}

/// Sends an outbound message via Meta WhatsApp Business Cloud API v21.0.
pub async fn cloud_send(phone_id: &str, to_phone: &str, text: &str) -> Result<(), String> {
    if to_phone.contains("@g.us") {
        return Err("WhatsApp Business Cloud API only supports individual phone numbers, not @g.us group JIDs.".to_string());
    }
    let token = tokio::task::spawn_blocking(|| load_secret("whatsapp:cloud_token"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "WhatsApp Cloud API token is missing from keychain.".to_string())?;
    let to = normalize_phone(to_phone);
    if to.len() < 7 {
        return Err("Invalid recipient phone number (include country code).".to_string());
    }
    let http = crate::settings::http_client_cached(Settings::load().proxy_mode, 15, None, Some(25))
        .map_err(|e| e.to_string())?;
    let url = format!("https://graph.facebook.com/v21.0/{phone_id}/messages");
    for part in chunks(text, WA_CHUNK) {
        let res = http
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({
                "messaging_product": "whatsapp",
                "to": to,
                "type": "text",
                "text": { "body": part }
            }))
            .send()
            .await
            .map_err(|_| "Could not reach graph.facebook.com".to_string())?;
        if !res.status().is_success() {
            let status = res.status().as_u16();
            let body: Value = res.json().await.unwrap_or(Value::Null);
            let msg = body.pointer("/error/message").and_then(Value::as_str).unwrap_or("request refused");
            return Err(format!("WhatsApp Cloud API ({status}): {msg}"));
        }
    }
    Ok(())
}

/// Uploads a local file (image, audio, video, or document up to 15 MB) via Meta's WhatsApp
/// Business Cloud API (`POST /{phone_id}/media` -> `POST /{phone_id}/messages`).
pub async fn cloud_send_file(phone_id: &str, target: &str, path: &Path, caption: &str) -> Result<(), String> {
    let token = tokio::task::spawn_blocking(|| load_secret("whatsapp:cloud_token"))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "WhatsApp Cloud API access token not found in keychain.".to_string())?;
    let to = normalize_phone(target);
    if to.len() < 7 {
        return Err("Invalid recipient phone number (include country code).".to_string());
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| format!("Could not read attachment {}: {e}", path.display()))?;
    if bytes.is_empty() {
        return Err("Attachment file is empty.".to_string());
    }
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(format!(
            "File is too large ({}, max {}).",
            media::format_size(bytes.len() as u64),
            media::format_size(MAX_MEDIA_BYTES as u64)
        ));
    }
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin")
        .to_string();
    let mime = guess_mime(path);
    let kind = classify_path(path);
    let http = crate::settings::http_client_cached(Settings::load().proxy_mode, 20, None, Some(45))
        .map_err(|e| e.to_string())?;

    // Step 1: Upload media to Meta Graph API.
    let mut mp = MultipartBody::new();
    mp.add_text("messaging_product", "whatsapp");
    mp.add_text("type", mime);
    mp.add_file("file", &filename, mime, &bytes);
    let (ct, body) = mp.finish();
    let up = http
        .post(format!("https://graph.facebook.com/v21.0/{phone_id}/media"))
        .bearer_auth(&token)
        .header("Content-Type", ct)
        .body(body)
        .send()
        .await
        .map_err(|_| "Could not reach graph.facebook.com".to_string())?;
    if !up.status().is_success() {
        let status = up.status().as_u16();
        let v: Value = up.json().await.unwrap_or(Value::Null);
        let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("media upload refused");
        return Err(format!("WhatsApp Cloud API media upload ({status}): {msg}"));
    }
    let up_v: Value = up.json().await.map_err(|_| "Unreadable WhatsApp Cloud media upload response.".to_string())?;
    let media_id = up_v
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "WhatsApp Cloud API did not return a media id.".to_string())?;

    // Step 2: Send media message referencing the uploaded media id.
    let cap = caption.trim();
    let inline_cap = cap.chars().count() <= 1000 && kind != "audio";
    let mut media_obj = json!({ "id": media_id });
    if kind == "document" {
        media_obj["filename"] = json!(filename);
    }
    if inline_cap && !cap.is_empty() {
        media_obj["caption"] = json!(markdown_to_whatsapp(cap));
    }
    let payload = json!({
        "messaging_product": "whatsapp",
        "to": to,
        "type": kind,
        kind: media_obj,
    });
    let res = http
        .post(format!("https://graph.facebook.com/v21.0/{phone_id}/messages"))
        .bearer_auth(&token)
        .json(&payload)
        .send()
        .await
        .map_err(|_| "Could not reach graph.facebook.com".to_string())?;
    if !res.status().is_success() {
        let status = res.status().as_u16();
        let v: Value = res.json().await.unwrap_or(Value::Null);
        let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("request refused");
        return Err(format!("WhatsApp Cloud API ({status}): {msg}"));
    }
    if !cap.is_empty() && !inline_cap {
        cloud_send(phone_id, target, &markdown_to_whatsapp(cap)).await?;
    }
    Ok(())
}

/// Wipes saved WhatsApp Web auth and disables WhatsApp.
pub fn wipe_and_disable() -> Result<(), String> {
    let _ = std::fs::remove_dir_all(wa_auth_dir());
    delete_secret("whatsapp:cloud_token");
    let mut cfg = Config::load();
    if let Some(wa) = cfg.whatsapp.as_mut() {
        wa.enabled = false;
        wa.linked_phone = None;
        wa.linked_name = None;
    }
    cfg.save()?;
    Ok(())
}

/// Daemon supervisor loop for WhatsApp QR/Baileys mode.
pub async fn run(
    sessions: Sessions,
    live_slot: Arc<Mutex<Option<WaLive>>>,
    wake: Arc<tokio::sync::Notify>,
) {
    loop {
        let cfg = Config::load();
        let wa = cfg.whatsapp.clone();
        let should_run = wa
            .as_ref()
            .is_some_and(|w| w.enabled && w.mode == WhatsAppMode::Qr);
        if !should_run {
            if let Some(w) = wa.as_ref().filter(|w| w.enabled && w.mode == WhatsAppMode::CloudApi) {
                set_runtime("whatsapp", ChannelRuntime {
                    state: "connected".to_string(),
                    detail: format!("WhatsApp Business Cloud API (Phone ID {})", w.cloud_phone_id),
                    linked_as: Some(format!("Cloud API #{}", w.cloud_phone_id)),
                    ..Default::default()
                });
            } else {
                set_runtime("whatsapp", ChannelRuntime::off());
            }
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            continue;
        }

        update_runtime("whatsapp", |rt| {
            if rt.state == "off" || rt.state == "error" {
                rt.state = "starting".to_string();
                rt.detail = "Starting WhatsApp bridge...".to_string();
            }
        });

        let (node, bridge) = match ensure_bridge_installed().await {
            Ok(pair) => pair,
            Err(e) => {
                set_runtime("whatsapp", ChannelRuntime::error(e));
                tokio::select! {
                    _ = wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                }
                continue;
            }
        };

        run_bridge_process(&sessions, &node, &bridge, &live_slot, &wake).await;

        *live_slot.lock().await = None;
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(3)) => {}
        }
    }
}

async fn run_bridge_process(
    sessions: &Sessions,
    node: &Path,
    bridge: &Path,
    live_slot: &Arc<Mutex<Option<WaLive>>>,
    wake: &Arc<tokio::sync::Notify>,
) {
    let auth = wa_auth_dir();
    let _ = std::fs::create_dir_all(&auth);

    let mut child = match tokio::process::Command::new(node)
        .arg(bridge)
        .arg(&auth)
        .current_dir(wa_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .quiet()
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            set_runtime("whatsapp", ChannelRuntime::error(format!("Could not start Node.js bridge: {e}")));
            return;
        }
    };

    let Some(mut stdin) = child.stdin.take() else { return };
    let Some(stdout) = child.stdout.take() else { return };
    let stderr = child.stderr.take();

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Value>();
    let pending_sends: Arc<Mutex<HashMap<String, oneshot::Sender<Result<(), String>>>>> = Arc::new(Mutex::new(HashMap::new()));
    let pending_media: Arc<Mutex<HashMap<String, oneshot::Sender<Result<u64, String>>>>> = Arc::new(Mutex::new(HashMap::new()));
    let live = WaLive { cmd_tx: cmd_tx.clone(), pending_sends: pending_sends.clone(), pending_media: pending_media.clone() };
    *live_slot.lock().await = Some(live.clone());

    // Dedicated stdin writer
    let writer = tokio::spawn(async move {
        while let Some(v) = cmd_rx.recv().await {
            let mut line = v.to_string();
            line.push('\n');
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = stdin.flush().await;
        }
    });

    // Dedicated stderr tail collector so crashes are surfaced clearly instead of silent respawn loops.
    let stderr_tail: Arc<std::sync::Mutex<String>> = Arc::new(std::sync::Mutex::new(String::new()));
    let stderr_task = stderr.map(|se| {
        let tail = stderr_tail.clone();
        tokio::spawn(async move {
            let mut r = BufReader::new(se).lines();
            while let Ok(Some(l)) = r.next_line().await {
                let l = l.trim();
                if l.is_empty() {
                    continue;
                }
                let mut t = tail.lock().unwrap();
                if !t.is_empty() {
                    t.push('\n');
                }
                t.push_str(l);
                if t.len() > 800 {
                    let cut = t.len() - 600;
                    let start = t.ceil_char_boundary(cut);
                    t.drain(..start);
                }
            }
        })
    });

    // CRITICAL: Dedicated stdout reader task resolves `send_result` oneshots IMMEDIATELY so
    // awaiting `live.send_text(...)` can NEVER deadlock the stdout reader!
    let (ev_in_tx, mut ev_in_rx) = mpsc::unbounded_channel::<Value>();
    let reader = {
        let pending = pending_sends.clone();
        let pending_m = pending_media.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(raw)) = lines.next_line().await {
                let Ok(ev) = serde_json::from_str::<Value>(&raw) else { continue };
                let ev_type = ev.get("type").and_then(Value::as_str);
                if ev_type == Some("send_result") {
                    if let Some(req_id) = ev.get("req_id").and_then(Value::as_str) {
                        if let Some(tx) = pending.lock().await.remove(req_id) {
                            let ok = ev.get("ok").and_then(Value::as_bool).unwrap_or(false);
                            let res = if ok {
                                Ok(())
                            } else {
                                Err(ev.get("error").and_then(Value::as_str).unwrap_or("send failed").to_string())
                            };
                            let _ = tx.send(res);
                        }
                    }
                    continue;
                }
                if ev_type == Some("media_result") {
                    if let Some(req_id) = ev.get("req_id").and_then(Value::as_str) {
                        if let Some(tx) = pending_m.lock().await.remove(req_id) {
                            let ok = ev.get("ok").and_then(Value::as_bool).unwrap_or(false);
                            let res = if ok {
                                Ok(ev.get("size").and_then(Value::as_u64).unwrap_or(0))
                            } else {
                                Err(ev.get("error").and_then(Value::as_str).unwrap_or("media download failed").to_string())
                            };
                            let _ = tx.send(res);
                        }
                    }
                    continue;
                }
                if ev_in_tx.send(ev).is_err() {
                    break;
                }
            }
        })
    };

    // Dedicated ordered outbound delivery queue so slow WhatsApp acks never stall inbound event handling.
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(Vec<OutMsg>, bool)>();
    let sender_task = {
        let live_s = live.clone();
        tokio::spawn(async move {
            while let Some((outs, typing_on)) = out_rx.recv().await {
                dispatch_wa_outs(&live_s, typing_on, outs).await;
            }
        })
    };

    let mut bridge_state = PeerBridge::for_channel("whatsapp");
    let mut tick = tokio::time::interval(Duration::from_secs(4));
    let mut tick_count = 0u32;
    let mut unexpected_exit = false;

    loop {
        tokio::select! {
            _ = wake.notified() => {
                let cfg = Config::load();
                let still_on = cfg.whatsapp.as_ref().is_some_and(|w| w.enabled && w.mode == WhatsAppMode::Qr);
                if !still_on {
                    live.stop();
                    break;
                }
            }
            _ = tick.tick() => {
                tick_count = tick_count.wrapping_add(1);
                let cfg = Config::load();
                let Some(wa) = cfg.whatsapp.filter(|w| w.enabled && w.mode == WhatsAppMode::Qr) else {
                    live.stop();
                    break;
                };
                if wa.typing_indicator {
                    for peer in bridge_state.busy_peers_needing_typing() {
                        live.typing(&peer, true);
                    }
                }
                if tick_count % 15 == 0 {
                    bridge_state.prune_idle(sessions);
                }
            }
            ev_opt = ev_in_rx.recv() => {
                let Some(ev) = ev_opt else {
                    unexpected_exit = true;
                    break;
                };
                let kind = ev.get("type").and_then(Value::as_str).unwrap_or("");
                match kind {
                    "boot" | "connecting" => {
                        update_runtime("whatsapp", |rt| {
                            if rt.state != "qr_ready" && rt.state != "pair_code_ready" {
                                rt.state = "connecting".to_string();
                                rt.detail = "Connecting to WhatsApp...".to_string();
                            }
                        });
                    }
                    "qr" => {
                        if let Some(code) = ev.get("code").and_then(Value::as_str) {
                            let svg = crate::qr::encode(code).ok().map(|m| m.to_svg(4));
                            update_runtime("whatsapp", |rt| {
                                rt.qr_svg = svg;
                                rt.qr_raw = Some(code.to_string());
                                rt.qr_expires_at = crate::history::now() + 60;
                                // Preserve pair_code_ready state if the user is actively entering an 8-digit pairing code.
                                if rt.state != "pair_code_ready" {
                                    rt.state = "qr_ready".to_string();
                                    rt.detail = "Open WhatsApp on your phone → Linked Devices → Link a Device and scan this QR code.".to_string();
                                }
                            });
                        }
                    }
                    "pair_code" => {
                        if let Some(code) = ev.get("code").and_then(Value::as_str) {
                            update_runtime("whatsapp", |rt| {
                                rt.state = "pair_code_ready".to_string();
                                rt.detail = "On your phone: WhatsApp → Linked Devices → Link with phone number instead → enter this code.".to_string();
                                rt.pair_code = Some(code.to_string());
                            });
                        }
                    }
                    "pair_code_error" => {
                        let msg = ev.get("error").and_then(Value::as_str).unwrap_or("Pairing code failed");
                        update_runtime("whatsapp", |rt| {
                            rt.detail = format!("Pairing code error: {msg}");
                        });
                    }
                    "connected" => {
                        let phone = ev.get("phone").and_then(Value::as_str).unwrap_or("").to_string();
                        let name = ev.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                        let mut cfg = Config::load();
                        if let Some(wa) = cfg.whatsapp.as_mut() {
                            if !phone.is_empty() {
                                wa.linked_phone = Some(phone.clone());
                            }
                            if !name.is_empty() {
                                wa.linked_name = Some(name.clone());
                            }
                            let _ = cfg.save();
                        }
                        let linked_as = match (name.is_empty(), phone.is_empty()) {
                            (false, false) => format!("{name} (+{phone})"),
                            (true, false) => format!("+{phone}"),
                            (false, true) => name.clone(),
                            (true, true) => "Linked device".to_string(),
                        };
                        update_runtime("whatsapp", |rt| {
                            rt.state = "connected".to_string();
                            rt.detail = format!("Connected as {linked_as}");
                            rt.linked_as = Some(linked_as);
                            rt.qr_svg = None;
                            rt.qr_raw = None;
                            rt.pair_code = None;
                        });
                        record_log("whatsapp", "system", &phone, &name, "WhatsApp linked and connected", true);
                    }
                    "groups" => {
                        let groups: Vec<(String, String)> = ev
                            .get("list")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|g| {
                                        Some((
                                            g.get("id")?.as_str()?.to_string(),
                                            g.get("name")?.as_str()?.to_string(),
                                        ))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        update_runtime("whatsapp", |rt| {
                            rt.recent_groups = groups;
                        });
                    }
                    "disconnected" => {
                        let logged_out = ev.get("logged_out").and_then(Value::as_bool).unwrap_or(false);
                        let replaced = ev.get("replaced").and_then(Value::as_bool).unwrap_or(false);
                        let reason = ev.get("reason").and_then(Value::as_str).unwrap_or("disconnected");
                        if logged_out {
                            let _ = std::fs::remove_dir_all(wa_auth_dir());
                            let mut cfg = Config::load();
                            if let Some(wa) = cfg.whatsapp.as_mut() {
                                wa.enabled = false;
                                wa.linked_phone = None;
                                wa.linked_name = None;
                                let _ = cfg.save();
                            }
                            set_runtime("whatsapp", ChannelRuntime {
                                state: "off".to_string(),
                                detail: "Logged out from phone. Click Link WhatsApp to pair again.".to_string(),
                                ..Default::default()
                            });
                            break;
                        } else if replaced {
                            let mut cfg = Config::load();
                            if let Some(wa) = cfg.whatsapp.as_mut() {
                                wa.enabled = false;
                                let _ = cfg.save();
                            }
                            set_runtime("whatsapp", ChannelRuntime::error("WhatsApp session was opened in another LS Code instance. Click Reconnect to take over here."));
                            break;
                        } else {
                            update_runtime("whatsapp", |rt| {
                                rt.state = "connecting".to_string();
                                rt.detail = format!("Reconnecting to WhatsApp ({reason})...");
                            });
                        }
                    }
                    "error" => {
                        let msg = ev.get("message").and_then(Value::as_str).unwrap_or("WhatsApp bridge error");
                        update_runtime("whatsapp", |rt| {
                            rt.state = "error".to_string();
                            rt.detail = msg.to_string();
                        });
                    }
                    "message" => {
                        let chat_jid = ev.get("chat_jid").and_then(Value::as_str).unwrap_or("").to_string();
                        let msg_id = ev.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                        let participant = ev.get("participant").and_then(Value::as_str).map(str::to_string);
                        let sender_phone = ev.get("sender_phone").and_then(Value::as_str).unwrap_or("").to_string();
                        let sender_name = ev.get("sender_name").and_then(Value::as_str).unwrap_or(&sender_phone).to_string();
                        let is_group = ev.get("is_group").and_then(Value::as_bool).unwrap_or(false);
                        let from_me = ev.get("from_me").and_then(Value::as_bool).unwrap_or(false);
                        let is_self = ev.get("is_self_chat").and_then(Value::as_bool).unwrap_or(false);
                        let mentions_me = ev.get("mentions_me").and_then(Value::as_bool).unwrap_or(false);
                        let raw_text = ev.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
                        let reply_to = ev.get("reply_to").and_then(|r| {
                            let q = r.get("text")?.as_str()?.trim();
                            if q.is_empty() {
                                return None;
                            }
                            let s = r.get("sender").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                            Some((s, q.to_string()))
                        });
                        let media_meta = ev.get("media").and_then(|m| {
                            let kind = m.get("kind")?.as_str()?.to_string();
                            let mime = m.get("mime").and_then(Value::as_str).unwrap_or("application/octet-stream").to_string();
                            let filename = m.get("filename").and_then(Value::as_str).unwrap_or("attachment.bin").to_string();
                            Some((kind, mime, filename))
                        });
                        let text = if raw_text.is_empty() {
                            match media_meta.as_ref().map(|(k, _, _)| k.as_str()) {
                                Some("image") => "[Photo]".to_string(),
                                Some("audio") => "[Voice note]".to_string(),
                                Some("video") => "[Video]".to_string(),
                                Some(_) => "[File]".to_string(),
                                None => String::new(),
                            }
                        } else {
                            raw_text.clone()
                        };

                        let cfg = Config::load();
                        let Some(wa) = cfg.whatsapp else { continue };
                        let has_prompt = bridge_state.has_pending_prompt(&chat_jid);
                        let decision = check_inbound(
                            "whatsapp",
                            &wa.policy,
                            is_group,
                            is_self,
                            mentions_me,
                            &sender_phone,
                            &sender_name,
                            if is_group { Some(chat_jid.as_str()) } else { None },
                            &chat_jid,
                            &text,
                            wa.self_chat,
                            has_prompt,
                        );
                        match decision {
                            InboundDecision::Allow { stripped_text } => {
                                if wa.read_receipts && !is_self && !msg_id.is_empty() {
                                    live.mark_read(&chat_jid, &msg_id, participant.as_deref());
                                }
                                if !msg_id.is_empty() {
                                    live.react(&chat_jid, &msg_id, from_me, participant.as_deref(), "👀");
                                }
                                // Only download inbound media AFTER sender passed inbound policy checks!
                                let mut attachments = Vec::new();
                                let mut transcript = None;
                                if let Some((kind, mime, filename)) = media_meta {
                                    if !msg_id.is_empty() {
                                        if wa.typing_indicator {
                                            live.typing(&chat_jid, true);
                                        }
                                        match live.download_media(&msg_id, &filename, &mime, &kind).await {
                                            Ok(att) => {
                                                if att.kind == "audio" {
                                                    transcript = media::transcribe_audio(&att.path).await;
                                                }
                                                attachments.push(att);
                                            }
                                            Err(e) => {
                                                let _ = out_tx.send((
                                                    vec![OutMsg::Text { peer: chat_jid.clone(), text: format!("Could not download attachment: {e}") }],
                                                    false,
                                                ));
                                                if raw_text.is_empty() {
                                                    continue;
                                                }
                                            }
                                        }
                                    }
                                }
                                let base_prompt = if attachments.is_empty() {
                                    stripped_text
                                } else {
                                    let caption = if raw_text.is_empty() { "" } else { stripped_text.as_str() };
                                    compose_prompt_with_attachments(caption, &attachments, transcript.as_deref())
                                };
                                let final_prompt = match reply_to {
                                    Some((ref who, ref quoted)) => media::prepend_quoted_reply(&base_prompt, who.as_deref(), quoted),
                                    None => base_prompt,
                                };
                                record_log("whatsapp", "in", &sender_phone, &sender_name, &final_prompt, true);
                                let is_owner = is_dm_owner("whatsapp", &wa.policy, is_group, is_self, &sender_phone);
                                let outs = bridge_state
                                    .handle_message(sessions, &chat_jid, &final_prompt, &wa.policy, None, is_owner)
                                    .await;
                                let _ = out_tx.send((outs, wa.typing_indicator));
                            }
                            InboundDecision::PairRequired { code, send_notice, .. } => {
                                record_log("whatsapp", "blocked", &sender_phone, &sender_name, &format!("Pairing required ({code}): {text}"), false);
                                if send_notice {
                                    let _ = out_tx.send((
                                        vec![OutMsg::Text {
                                            peer: chat_jid,
                                            text: format!(
                                                "This LS Code assistant requires approval before chatting.\nYour pairing code: {code}\n\nAsk the owner to approve your number in LS Code → Channels → WhatsApp."
                                            ),
                                        }],
                                        false,
                                    ));
                                }
                            }
                            InboundDecision::Drop(why) => {
                                if !is_group || mentions_me {
                                    record_log("whatsapp", "blocked", &sender_phone, &sender_name, &format!("{why}: {text}"), false);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            ev = bridge_state.ev_rx.recv() => {
                let Some((peer, sid, event)) = ev else { break };
                let typing_on = Config::load().whatsapp.map(|w| w.typing_indicator).unwrap_or(true);
                let outs = bridge_state.handle_event(&peer, &sid, event);
                let _ = out_tx.send((outs, typing_on));
            }
        }
    }

    writer.abort();
    reader.abort();
    sender_task.abort();
    if let Some(st) = stderr_task {
        st.abort();
    }
    let _ = child.kill().await;
    let _ = child.wait().await;

    if unexpected_exit {
        let err_snip = stderr_tail.lock().unwrap().trim().to_string();
        if !err_snip.is_empty() {
            set_runtime("whatsapp", ChannelRuntime::error(format!("WhatsApp bridge stopped: {}", crate::tools::clip(&err_snip, 260))));
        }
    }
}

async fn dispatch_wa_outs(live: &WaLive, typing_enabled: bool, outs: Vec<OutMsg>) {
    for msg in outs {
        match &msg {
            OutMsg::Typing { peer, on } => {
                if !*on {
                    live.progress_clear(peer);
                }
                if typing_enabled {
                    live.typing(peer, *on);
                }
            }
            OutMsg::Progress { peer, text } => {
                live.progress_upsert(peer, text);
            }
            _ => {
                let peer = msg.peer().to_string();
                live.progress_clear(&peer);
                if let Some(body) = format_text_prompt(&msg) {
                    let formatted = markdown_to_whatsapp(&body);
                    let ok = live.send_text(&peer, &formatted).await.is_ok();
                    record_log("whatsapp", "out", &peer, &peer, &body, ok);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_wa_bridge_mjs_passes_node_syntax_check() {
        let Some((node, _)) = detect_node_once() else { return };
        let tmp = std::env::temp_dir().join(format!("lscode-wa-bridge-check-{}.mjs", std::process::id()));
        std::fs::write(&tmp, BRIDGE_MJS).unwrap();
        let out = std::process::Command::new(node).arg("--check").arg(&tmp).quiet().output().unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert!(
            out.status.success(),
            "bridge.mjs syntax error: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn parses_node_semver_for_highest_version_selection() {
        assert_eq!(parse_node_semver("v22.14.0"), (22, 14, 0));
        assert_eq!(parse_node_semver("v20.11.1-rc1"), (20, 11, 1));
        assert!(parse_node_semver("v22.2.0") > parse_node_semver("v20.19.0"));
        assert!(parse_node_semver("v20.19.0") > parse_node_semver("v18.20.4"));
    }
}
