// The other side's screen, in a window of its own while we watch it: the
// picture, our mouse and keyboard, the toolbar over it, chat. The window opens
// and closes with the connection (core.rs); the main window goes on behind it.

import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { getCurrentWindow, PhysicalPosition } from "@tauri-apps/api/window";
import { ChatBox, preview } from "./chat";
import {
  $,
  acceptDrops,
  initWindowButtons,
  type Permissions,
  shortId,
  syncWindowButtons,
  systemKeysMode,
  toast,
} from "./common";
import { initLang, type Key, type Lang, pickLang, setLang, t } from "./i18n";
import { hydrateIcons, icon } from "./icons";
import { initTheme } from "./theme";
import { renderTransferList, type Transfer } from "./transfers";
import { type CursorShape, type Fit, Viewer } from "./viewer";

initTheme();

interface SessionInfo {
  role: "viewer" | "host";
  peer: string;
  peer_name: string | null;
  granted: Permissions;
}
/** What this window needs of the settings; the rest is passed on as it is. */
interface Settings {
  audio: boolean;
  system_keys: string;
  language: string;
  devices: { id: string; name: string; remote_name: string }[];
}
/** What the other side said last, before this window was listening. */
interface ViewState {
  busy: boolean;
  blocked: BlockedBy | null;
  cursor: CursorShape | null;
  /** The same connection goes on with the sides swapped. */
  swapped: boolean;
}
interface MonitorDesc {
  index: number;
  /** "primary" for the main one; a device name otherwise, and from hosts before 0.9.1. */
  name: string;
  width: number;
  height: number;
}
interface ScreenInfo {
  width: number;
  height: number;
  encoder: string;
  audio: boolean;
  monitor: number;
  monitors: MonitorDesc[];
}
interface HostStats {
  cpu: number;
  memory_mb: number;
  target_kbps: number;
  /** "local": direct, inside the local network; "direct": over the internet. */
  path: "local" | "direct" | "relay" | "unknown";
  rtt_ms: number | null;
}

const win = getCurrentWindow();
hydrateIcons();
initLang();
initWindowButtons();

let session: SessionInfo | null = null;
let settings: Settings;
let screen: ScreenInfo | null = null;
let stats: HostStats | null = null;
const viewer = new Viewer($<HTMLCanvasElement>("#screen"));

// ----- permissions (changed live by the shared side) -----

const PERM_NAMES: Record<string, Key> = {
  control: "perm.control",
  file_transfer: "perm.files",
  clipboard: "perm.clipboard",
  audio: "perm.audio",
};
const LIVE_PERMS = ["control", "file_transfer", "clipboard", "audio"] as const;

listen<Permissions>("permissions", ({ payload }) => {
  if (!session) return;
  const before = session.granted;
  session.granted = payload;
  for (const k of LIVE_PERMS) {
    if (before[k] !== payload[k]) {
      toast(t(payload[k] ? "sess.peerTurnedOn" : "sess.peerTurnedOff", { perm: t(PERM_NAMES[k]) }));
    }
  }
  if (!payload.file_transfer) $("#float-transfers").hidden = true;
  $("#v-files").hidden = !payload.file_transfer;
  renderSwitches();
});

// ----- picture -----

listen<ScreenInfo>("screen-info", ({ payload }) => {
  screen = payload;
  fillMonitors();
  renderSwitches();
  renderStats();
});

/**
 * The other side's monitors the way people count them: the main one, then 2,
 * 3… (`place_among` in core.rs counts the same way for the bar there).
 */
function fillMonitors() {
  const sel = $<HTMLSelectElement>("#v-monitor");
  sel.replaceChildren();
  sel.hidden = !screen || screen.monitors.length < 2;
  if (!screen) return;
  const { monitor, monitors } = screen;
  const main = monitors.find((m) => m.name === "primary");
  // 0 stands for the main one, whichever that is. hosts before 0.9.1 do not
  // say, so there it has an entry of its own.
  sel.append(new Option(t("sess.mainScreen"), "0", true, monitor === 0 || monitor === main?.index));
  let n = main ? 2 : 1;
  for (const m of monitors) {
    if (m === main) continue;
    sel.append(new Option(t("sess.screenN", { i: n++ }), String(m.index), false, m.index === monitor));
  }
}

/** The host's `stop_reason` codes; older hosts send an English sentence. */
const STOP_REASONS: Record<string, Key> = {
  not_permitted: "sess.stopNotPermitted",
  start_failed: "sess.stopStartFailed",
  failed: "sess.stopFailed",
  monitor_away: "sess.stopMonitorAway",
};

listen<string>("screen-stopped", ({ payload }) => {
  const reason = Object.hasOwn(STOP_REASONS, payload) ? t(STOP_REASONS[payload]) : payload;
  $("#stage-msg").textContent = t("sess.stopped", { reason });
  $("#stage-msg").hidden = false;
  viewer.pictureStopped();
});

listen<boolean>("host-busy", ({ payload }) => {
  $("#stage-busy").hidden = !payload;
  viewer.hostBusy = payload;
  renderBlocked();
});

/** What keeps our keys out over there (`BlockedBy` in crates/peerdesk-proto). */
type BlockedBy = "PeerDesk" | "Elevated";
let blockedBy: BlockedBy | null = null;
/** Say why keys do nothing over there; the person there using the mouse says enough. */
function renderBlocked() {
  const el = $("#stage-blocked");
  el.hidden = !blockedBy || !viewer.control || !$("#stage-busy").hidden;
  el.querySelector("span")!.textContent = blockedBy
    ? t(blockedBy === "Elevated" ? "sess.blockedElevated" : "sess.blockedPeerDesk")
    : "";
}
listen<BlockedBy | null>("input-blocked", ({ payload }) => {
  blockedBy = payload;
  renderBlocked();
});

listen<CursorShape>("host-cursor", ({ payload }) => (viewer.hostCursor = payload));

listen<HostStats>("host-stats", ({ payload }) => {
  stats = payload;
  renderStats();
});

const PATH_TEXT = { local: "sess.local", direct: "sess.direct", relay: "sess.relay" } as const;

function renderStats() {
  const parts: string[] = [];
  const { fps, kbps } = viewer.rate;
  if (screen) parts.push(`${screen.width}×${screen.height}`);
  parts.push(`${fps} fps`, `${(kbps / 1000).toFixed(1)} Mbit/s`);
  if (stats) parts.push(stats.path === "unknown" ? "…" : t(PATH_TEXT[stats.path]));
  if (screen) parts.push(t(screen.encoder.includes("CPU") ? "sess.cpuEncoding" : "sess.gpuEncoding"));
  if (stats) parts.push(t("sess.remoteCpu", { n: stats.cpu.toFixed(0) }));
  $("#v-stats").textContent = parts.join(" · ");

  // Quality light: latency and frame rate together.
  const rtt = stats?.rtt_ms ?? null;
  $("#v-rtt").textContent = rtt != null ? `${Math.round(rtt)} ms` : "";
  const ring = $("#v-ring");
  ring.classList.remove("good", "fair", "poor");
  if (rtt != null && viewer.rate.fps > 0) {
    const level = rtt < 60 && fps >= 20 ? "good" : rtt < 150 && fps >= 10 ? "fair" : "poor";
    ring.classList.add(level);
  }
}
setInterval(() => session && renderStats(), 1000);

// ----- viewer toolbar -----

/** Viewer: read-only lights for what the shared side allows right now. */
function renderSwitches() {
  const g = session?.granted;
  const ctl = $("#v-control");
  ctl.classList.toggle("active", !!g?.control);
  ctl.classList.toggle("off", !g?.control);
  ctl.title = t(
    g?.control
      ? "sess.controlOn"
      : "sess.controlOff",
  );
  if (viewer.control && !g?.control) viewer.releaseAll();
  viewer.control = !!g?.control;
  renderBlocked();
  // Without the keyboard there are no shortcuts to send.
  $("#v-keys-pick").hidden = !g?.control;

  const au = $("#v-audio");
  const on = !!g?.audio && settings.audio && (screen?.audio ?? true);
  au.classList.toggle("active", on);
  au.classList.toggle("off", !on);
  au.title = t(
    !settings.audio
      ? "sess.audioOffHere"
      : g?.audio
        ? "sess.audioOn"
        : "sess.audioOff",
  );
}

function currentFit(): Fit {
  const f = localStorage.getItem("fit");
  return f === "stretch" || f === "original" ? f : "fit";
}
const fitSel = $<HTMLSelectElement>("#v-fit");
fitSel.value = currentFit();
$("#stage").dataset.fit = currentFit();
fitSel.onchange = () => {
  const f = fitSel.value as Fit;
  localStorage.setItem("fit", f);
  $("#stage").dataset.fit = f;
  viewer.setFit(f);
  $<HTMLCanvasElement>("#screen").focus();
};

const SYSTEM_KEYS_TEXT = {
  remote: "set.systemKeysRemote",
  fullscreen: "set.systemKeysFullScreen",
  local: "set.systemKeysLocal",
} as const;
/** Tell the viewer whether Windows shortcuts go to the other side right now. */
function syncSystemKeys() {
  const m = systemKeysMode(settings);
  const out = m === "remote" || (m === "fullscreen" && fullscreen);
  viewer.systemKeys = out;
  const sel = $<HTMLSelectElement>("#v-keys");
  sel.value = m;
  sel.title = t("sess.systemKeys", { mode: t(SYSTEM_KEYS_TEXT[m]) });
  $("#v-keys-pick").classList.toggle("active", out);
}
// Here too: the settings are in the other window.
$<HTMLSelectElement>("#v-keys").onchange = async () => {
  settings.system_keys = $<HTMLSelectElement>("#v-keys").value;
  syncSystemKeys();
  try {
    // With what the main window changed meanwhile.
    const now = await invoke<Settings>("get_settings");
    await invoke("save_settings", { settings: { ...now, system_keys: settings.system_keys } });
    void emitTo("main", "system-keys", settings.system_keys);
  } catch (e) {
    toast(String(e));
  }
  $<HTMLCanvasElement>("#screen").focus();
};
// Its menu closed without a change, the select keeps the focus, and the next
// key (an arrow, a letter) would quietly pick and save another mode. Such a
// key goes back to the screen instead, and on to the other side; Esc only
// goes back. Keys that open the menu, and Tab, stay with the select.
$<HTMLSelectElement>("#v-keys").addEventListener("keydown", (e) => {
  if (e.key === " " || e.key === "F4" || e.key === "Tab" || (e.altKey && /^Arrow(Up|Down)$/.test(e.key))) return;
  e.preventDefault();
  if (e.key === "Escape") e.stopPropagation();
  $<HTMLCanvasElement>("#screen").focus();
});

$<HTMLSelectElement>("#v-monitor").onchange = async (e) => {
  const m = Number((e.target as HTMLSelectElement).value);
  $("#stage-msg").textContent = t("sess.switching");
  $("#stage-msg").hidden = false;
  try {
    await viewer.start(m);
  } catch (err) {
    toast(String(err));
  }
  $<HTMLCanvasElement>("#screen").focus();
};

// The toolbar hides itself; it comes back when the mouse nears the top edge.
const pillWrap = $("#pill-wrap");
let pillTimer = 0;
function showPill(ms = 2000) {
  pillWrap.classList.add("show");
  clearTimeout(pillTimer);
  pillTimer = window.setTimeout(() => {
    // Stay while hovered or while a menu in it is in use.
    if (pillWrap.matches(":hover") || pillWrap.contains(document.activeElement)) showPill(ms);
    else pillWrap.classList.remove("show");
  }, ms);
}
window.addEventListener("mousemove", (e) => {
  if (session && !pillTucked && e.clientY < 70) showPill();
});

// Some people want the whole screen: the bar then waits as a small tab at
// the bottom until they open it again. Remembered for later sessions.
let pillTucked = localStorage.getItem("pill-tucked") === "1";
function tuckPill(on: boolean) {
  pillTucked = on;
  localStorage.setItem("pill-tucked", on ? "1" : "0");
  $("#v-tab").hidden = !on;
  if (on) {
    clearTimeout(pillTimer);
    pillWrap.classList.remove("show");
    (document.activeElement as HTMLElement | null)?.blur();
    $<HTMLCanvasElement>("#screen").focus();
  } else showPill();
}
$("#v-hide").onclick = () => tuckPill(true);
$("#v-tab").onclick = () => tuckPill(false);
$("#v-tab").hidden = !pillTucked;
pillWrap.addEventListener("mouseenter", () => showPill());
for (const sel of pillWrap.querySelectorAll("select")) {
  // Leaving a menu returns the keyboard to the remote screen.
  sel.addEventListener("blur", () => showPill(1200));
}

$("#v-disconnect").onclick = async () => {
  viewer.releaseAll();
  // The window goes with the connection.
  await invoke("disconnect").catch((e) => console.warn(e));
};
// While shortcuts go to the other side, Alt+Tab does not lead there.
$("#v-own").onclick = () => invoke("show_main");

// ----- full screen -----

let fullscreen = false;
async function setFullscreen(on: boolean) {
  if (fullscreen === on) return;
  fullscreen = on;
  syncSystemKeys();
  document.body.classList.toggle("fullscreen", on);
  // In full screen the bar's handle drags the window out of it (below);
  // Windows' own drag would leave a full-screen window that won't snap.
  $(".pill-peer").toggleAttribute("data-tauri-drag-region", !on);
  $("#v-full").innerHTML = icon("expand", 17);
  $("#v-full").title = t(on ? "sess.window" : "sess.fullScreen");
  try {
    await win.setFullscreen(on);
  } catch (e) {
    console.warn(e);
  }
}
$("#v-full").onclick = () => setFullscreen(!fullscreen);

// Dragging the bar's handle in full screen leaves full screen, as in a
// browser: the window comes back at its normal size under the pointer and
// goes on moving with it, so Windows can snap it where it is dropped.
// A click (no movement) does nothing.
$(".pill-peer").addEventListener("mousedown", (down) => {
  if (!fullscreen || down.button !== 0) return;
  down.preventDefault();
  const handle = $(".pill-peer");
  const stop = () => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", stop);
  };
  const move = async (e: MouseEvent) => {
    if (Math.hypot(e.screenX - down.screenX, e.screenY - down.screenY) < 6) return;
    stop();
    // Where the handle was grabbed, as a share of the screen's width, and
    // how far below the top: kept under the pointer once the window is small.
    const across = e.clientX / window.innerWidth;
    const below = e.clientY;
    await setFullscreen(false);
    try {
      if (await win.isMaximized()) await win.unmaximize();
      const scale = window.devicePixelRatio;
      const size = await win.outerSize();
      const x = Math.round(e.screenX * scale - across * size.width);
      const y = Math.round((e.screenY - Math.min(below, handle.getBoundingClientRect().bottom)) * scale);
      await win.setPosition(new PhysicalPosition(x, Math.max(y, 0)));
      // Still holding the button: Windows takes the move over from here.
      await win.startDragging();
    } catch (err) {
      console.warn(err);
    }
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", stop);
});

window.addEventListener("keydown", (e) => {
  if (e.code === "F11") {
    e.preventDefault();
    setFullscreen(!fullscreen);
  }
});

// ----- files -----

let transfers: Transfer[] = [];
function renderTransfers() {
  renderTransferList($("#float-list"), transfers, () => true);
}
listen<Transfer[]>("transfers", ({ payload }) => {
  // Opens for a new one; closed by the user, it stays closed until the next.
  const more = payload.length > transfers.length;
  transfers = payload;
  renderTransfers();
  if (more) $("#float-transfers").hidden = false;
});
$("#close-float").onclick = () => ($("#float-transfers").hidden = true);
$("#v-files").onclick = () => {
  $("#float-transfers").hidden = !$("#float-transfers").hidden;
  if (!transfers.length) toast(t("file.dragHint"));
};
acceptDrops(() => !!session?.granted.file_transfer);
listen<{ paths: string[]; paste?: boolean }>("file-received", ({ payload }) => {
  // A paste of the shared clipboard is not something to announce.
  if (!payload.paste) toast(t("file.saved", { n: payload.paths.length }));
});
listen("file-clip-too-many", () => toast(t("file.clipTooMany")));
listen("file-clip-not-shared", () => toast(t("file.clipNotShared"), 8000));
listen("file-clip-folders-need-update", () => toast(t("file.clipFoldersNeedUpdate"), 8000));
listen("file-clip-not-here-yet", () => toast(t("file.clipNotHereYet"), 8000));
listen("image-clip-too-big", () => toast(t("file.clipPictureTooBig")));
listen<{ ok: boolean }>("file-clip-recycled", ({ payload }) =>
  toast(t(payload.ok ? "file.clipRecycled" : "file.clipKept"), 8000),
);
listen<{ error: string }>("file-failed", ({ payload }) => toast(t("file.receiveFailed", { e: payload.error })));

// ----- screenshot and recording -----

/** When we asked for the screenshot still waiting for an answer; 0 = none. */
let shotAsked = 0;

function setShotAsking(on: boolean) {
  shotAsked = on ? Date.now() : 0;
  $("#v-shot").classList.toggle("asking", on);
  renderRecTitles();
}

$("#v-shot").onclick = async () => {
  try {
    // A double click must not take back what it asked for.
    if (!shotAsked) await invoke("ask_screenshot");
    else if (Date.now() - shotAsked > 800) await invoke("drop_screenshot");
  } catch (e) {
    toast(t("rec.shotFailed", { e: String(e) }));
  }
  $<HTMLCanvasElement>("#screen").focus();
};

// The picture is taken on the yes, never before.
listen<{ state: "asking" | "allowed" | "off"; reason?: string | null }>("screenshot", async ({ payload }) => {
  setShotAsking(payload.state === "asking");
  if (payload.state === "off") {
    if (payload.reason === "refused") toast(t("rec.shotRefused"), 5000);
    if (payload.reason === "no_answer") toast(t("rec.shotNoAnswer"), 5000);
    if (payload.reason === "too_old") toast(t("rec.tooOld"), 5000);
  }
  if (payload.state !== "allowed") return;
  try {
    const png = await viewer.screenshot();
    if (!png) return toast(t("rec.noPicture"));
    await invoke("save_screenshot", png);
    toast(t("rec.shotSaved"));
  } catch (e) {
    toast(t("rec.shotFailed", { e: String(e) }));
  }
});

/** "asking": waiting for the other side's permission; nothing is recorded yet. */
type RecState = "off" | "asking" | "on";
let recording: RecState = "off";
let recordTimer = 0;

function setRecording(state: RecState) {
  recording = state;
  const b = $("#v-record");
  b.classList.toggle("asking", state === "asking");
  b.classList.toggle("on", state === "on");
  renderRecTitles();
  const time = $("#v-record-time");
  time.hidden = state !== "on";
  clearInterval(recordTimer);
  if (state !== "on") return;
  const began = Date.now();
  const tick = () => {
    const s = Math.floor((Date.now() - began) / 1000);
    const two = (n: number) => String(n).padStart(2, "0");
    const h = Math.floor(s / 3600);
    time.textContent = (h ? `${h}:` : "") + `${two(Math.floor(s / 60) % 60)}:${two(s % 60)}`;
  };
  tick();
  recordTimer = window.setInterval(tick, 500);
}

/** The two buttons say what a click does now. */
function renderRecTitles() {
  $("#v-shot").title = t(shotAsked ? "rec.asking" : "rec.shot");
  $("#v-record").title = t(recording === "on" ? "rec.stop" : recording === "asking" ? "rec.asking" : "rec.start");
}

$("#v-record").onclick = async () => {
  try {
    await invoke(recording === "off" ? "start_recording" : "stop_recording");
  } catch (e) {
    toast(String(e));
  }
  $<HTMLCanvasElement>("#screen").focus();
};

const REC_OFF: Record<string, Key> = {
  refused: "rec.refused",
  no_answer: "rec.noAnswer",
  withdrawn: "rec.withdrawn",
  too_old: "rec.tooOld",
};
listen<{ state: RecState; reason?: string | null }>("recording", ({ payload }) => {
  setRecording(payload.state);
  const why = payload.reason && REC_OFF[payload.reason];
  if (why) toast(t(why), 5000);
});
listen<{ files: number; error: string | null }>("recording-saved", ({ payload }) => {
  if (payload.error) toast(t("rec.failed", { e: payload.error }), 6000);
  else toast(t(payload.files ? "rec.saved" : "rec.empty"));
});

// ----- chat (the shared side has it under its bar) -----

const chat = new ChatBox($("#float-chat"));
let unread = 0;
function setUnread(n: number) {
  unread = n;
  $("#v-chat-badge").hidden = n === 0;
  $("#v-chat-badge").textContent = n > 9 ? "9+" : String(n);
  $("#v-tab").classList.toggle("unread", n > 0);
}
function showChat(open: boolean) {
  $("#float-chat").hidden = !open;
  $("#v-chat").classList.toggle("active", open);
  if (open) {
    setUnread(0);
    chat.scrollToEnd();
    chat.focus();
  } else {
    // The keyboard goes back to the remote screen.
    $<HTMLCanvasElement>("#screen").focus();
  }
}
$("#v-chat").onclick = () => showChat($("#float-chat").hidden);
$("#close-chat").onclick = () => showChat(false);
chat.onEscape = () => showChat(false);
chat.onMessage = (m, fresh) => {
  if (m.mine || !fresh || !$("#float-chat").hidden) return;
  setUnread(unread + 1);
  toast(t("chat.newMessage", { text: preview(m.text) }), 6000);
  if (!pillTucked) showPill(4000);
};

// ----- start -----

function applyLang() {
  void syncWindowButtons();
  syncSystemKeys();
  fillMonitors();
  renderSwitches();
  renderTransfers();
  renderStats();
  renderRecTitles();
}

// Changed in the main window.
listen<string>("language", ({ payload }) => {
  setLang(payload as Lang);
  if (session) applyLang();
});
listen("settings-changed", async () => {
  settings = await invoke<Settings>("get_settings");
  if (!session) return;
  syncSystemKeys();
  renderSwitches();
});
// The question itself is in the main window.
listen("reverse-request", () => viewer.releaseAll());

async function init() {
  const [info, now, app] = await Promise.all([
    invoke<SessionInfo | null>("session_info"),
    invoke<Settings>("get_settings"),
    invoke<{ system_lang: string }>("app_info"),
  ]);
  if (info?.role !== "viewer") return;
  settings = now;
  session = info;
  setLang(pickLang(settings.language, app.system_lang));
  const d = settings.devices.find((d) => d.id === info.peer);
  const name = d?.name || info.peer_name || d?.remote_name || shortId(info.peer);
  $("#v-peer").textContent = name;
  $("#v-peer").title = name;
  $("#v-files").hidden = !info.granted.file_transfer;
  $("#stage-msg").textContent = t(info.granted.view ? "sess.waiting" : "sess.noScreen");
  applyLang();
  viewer.attachInput();
  viewer.setFit(currentFit());
  viewer.onFirstFrame = () => ($("#stage-msg").hidden = true);
  const state = await invoke<ViewState>("view_state");
  if (state.cursor) viewer.hostCursor = state.cursor;
  viewer.hostBusy = state.busy;
  $("#stage-busy").hidden = !state.busy;
  blockedBy = state.blocked;
  renderBlocked();
  if (state.swapped) toast(t("rev.nowViewing", { name }), 5000);
  if (!pillTucked) showPill(4000);
  $<HTMLCanvasElement>("#screen").focus();
  void chat.load();
  void emitTo("main", "transfers-wanted");
  if (!info.granted.view) return;
  try {
    await viewer.start(0);
  } catch (e) {
    toast(t("sess.startFailed", { e: String(e) }));
  }
}
init().catch((e) => toast(String(e), 10_000));
