import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, PhysicalPosition, UserAttentionType } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { ChatBox, preview } from "./chat";
import { initLang, locale, pickLang, setLang, t, tSaved, type Key } from "./i18n";
import { initHistory, renderHistoryRow } from "./history";
import { hydrateIcons, icon } from "./icons";
import { barName } from "./names";
import { checkForUpdate, checkNow, showWhatsNew } from "./update";
import { type Fit, Viewer } from "./viewer";
import { getTheme, initTheme, setTheme, type Theme } from "./theme";

initTheme();

// ----- types (mirror the Rust side) -----

interface Permissions {
  view: boolean;
  control: boolean;
  file_transfer: boolean;
  clipboard: boolean;
  audio: boolean;
}
interface Device {
  id: string;
  /** Name given here; empty = the device's own name. */
  name: string;
  /** Name the device introduced itself with. */
  remote_name: string;
  last_seen: number;
  pinned: boolean;
  /** Unattended access: may connect without approval, with these at most. */
  unattended: Permissions | null;
}
interface Settings {
  relay_url: string;
  private_mode: boolean;
  /** UDP port for direct connections; 0 = a free one at random. */
  port: number;
  restricted: boolean;
  unattended: boolean;
  close_to_tray: boolean;
  use_system_name: boolean;
  device_name: string;
  name_set: boolean;
  seen_version: string;
  /** Download new versions in the background, install them while unused. */
  auto_update: boolean;
  prefer_gpu: boolean;
  audio: boolean;
  /** Where Windows shortcuts act when controlling: "remote", "local" or "fullscreen" (remote in full screen). */
  system_keys: string;
  /** While this screen is shared: no desktop picture. */
  hide_wallpaper: boolean;
  protect_view: boolean;
  /** Other PeerDesks on a private network see this device. */
  lan_visible: boolean;
  upload_limit_mbps: number;
  downloads_dir: string;
  recordings_dir: string;
  log_to_file: boolean;
  /** "auto" (the system's language), "tr" or "en". */
  language: string;
  devices: Device[];
}
interface NodeInfo {
  id: string;
  online: boolean;
  /** The UDP port direct connections arrive on; null in private mode. */
  port: number | null;
  /** Incognito: the made-up name we go by; the ID is a throwaway one too. */
  incognito: string | null;
}
/** Why the network did not start; it stays offline until the next start. */
type NetError = { kind: "port_busy"; port: number } | { kind: "failed"; message: string };
interface AppInfo {
  version: string;
  protocol_version: number;
  first_run: boolean;
  system_name: string;
  /** "tr" when Windows is in Turkish, otherwise "en". */
  system_lang: string;
  /** This version's notes, in the language in use. */
  notes: string[];
  /** This copy updates itself while `auto_update` is on (not a development build or test copy). */
  self_update: boolean;
  /** This start came right after it updated itself. */
  auto_updated: boolean;
}
interface SessionInfo {
  role: "viewer" | "host";
  peer: string;
  peer_name: string | null;
  granted: Permissions;
  /** What the viewer asked for: the most the host can switch on. */
  requested: Permissions;
}
interface MonitorDesc {
  index: number;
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
interface FileOffer {
  id: number;
  files: { name: string; size: number }[];
  total_bytes: number;
  /** Taken without a question (an unattended session): shown as accepted. */
  auto?: boolean;
}

// ----- helpers -----

const $ = <T extends HTMLElement = HTMLElement>(sel: string) => document.querySelector<T>(sel)!;
const input = (sel: string) => $<HTMLInputElement>(sel);
const win = getCurrentWindow();
hydrateIcons();
initLang();

function toast(text: string, ms = 3500) {
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = text;
  $("#toasts").append(el);
  setTimeout(() => el.remove(), ms);
}

function fmtBytes(n: number) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
}

/** IDs are 64 characters; show the start and end, like a fingerprint. */
function shortId(id: string) {
  return id.length > 16 ? `${id.slice(0, 6)}…${id.slice(-6)}` : id;
}

function deviceOf(id: string) {
  return settings.devices.find((d) => d.id === id);
}

/** What we call a device: our own name for it, the name it gave, or its short ID. */
function nameOf(id: string, announced?: string | null) {
  const d = deviceOf(id);
  return d?.name || announced || d?.remote_name || shortId(id);
}

/** The name this device introduces itself with (a made-up one while incognito). */
function myName() {
  if (incognito) return incognito;
  const n = (settings.use_system_name ? app.system_name : settings.device_name).trim();
  return n || null;
}

function ago(secs: number) {
  if (!secs) return t("dev.never");
  const d = Date.now() / 1000 - secs;
  if (d < 60) return t("dev.justNow");
  if (d < 3600) return t("dev.minutesAgo", { n: Math.floor(d / 60) });
  if (d < 86400) return t("dev.hoursAgo", { n: Math.floor(d / 3600) });
  if (d < 86400 * 30) return t("dev.daysAgo", { n: Math.floor(d / 86400) });
  return new Date(secs * 1000).toLocaleDateString(locale());
}

function greeting() {
  const h = new Date().getHours();
  return t(h < 5 ? "home.lateNight" : h < 12 ? "home.goodMorning" : h < 18 ? "home.goodAfternoon" : h < 23 ? "home.goodEvening" : "home.lateNight");
}

const ERRORS: Record<string, Key> = {
  declined: "conn.declined",
  rate_limited: "conn.rateLimited",
  incompatible: "conn.incompatible",
  not_allowed: "conn.notAllowed",
  "already connected": "conn.alreadyOpen",
};

/** A known error code from the Rust side, worded for people. */
function errorText(code: string): string | undefined {
  return Object.hasOwn(ERRORS, code) ? t(ERRORS[code]) : undefined;
}

// ----- version notice -----

/** The text the notice bar shows; null while it is hidden. */
let noticeKey: Key | null = null;

function renderNotice() {
  $("#version-notice").hidden = noticeKey === null;
  if (noticeKey) $("#version-notice-text").textContent = t(noticeKey);
}

function showNotice(key: Key) {
  noticeKey = key;
  renderNotice();
}

function hideNotice() {
  noticeKey = null;
  renderNotice();
}

$("#version-notice-close").onclick = hideNotice;
$("#version-notice-update").onclick = () => {
  hideNotice();
  openSettings("about");
  $("#s-check-update").scrollIntoView({ block: "center" });
  $("#s-check-update").click();
};
listen("version-mismatch", () => showNotice("conn.incompatibleIncoming"));

// ----- state -----

let settings: Settings;
let app: AppInfo;
let node: NodeInfo | null = null;
/** Set while the network is offline because it could not start. */
let netError: NetError | null = null;
/** Incognito mode's made-up name; null when it is off. */
let incognito: string | null = null;
let session: SessionInfo | null = null;
let screen: ScreenInfo | null = null;
let stats: HostStats | null = null;
const viewer = new Viewer($<HTMLCanvasElement>("#screen"));
/** Recent unpinned devices shown on the home page. */
const RECENT = 5;

// ----- window -----

/** Home: while someone is connected to us, the connect box gives way to a note. */
function renderHome() {
  const host = session?.role === "host";
  $("#connect-box").hidden = host;
  $("#busy-box").hidden = !host;
  if (host) {
    $("#busy-peer").textContent = t("home.busyText", {
      name: nameOf(session!.peer, session!.peer_name),
    });
    $("#connect-error").hidden = true;
  }
  $("#greeting").textContent = greeting();
}

for (const b of document.querySelectorAll<HTMLElement>(".wc-min")) b.onclick = () => win.minimize();
for (const b of document.querySelectorAll<HTMLElement>(".wc-max")) b.onclick = () => win.toggleMaximize();
for (const b of document.querySelectorAll<HTMLElement>(".wc-close")) b.onclick = () => win.close();

async function syncMaximized() {
  const max = await win.isMaximized().catch(() => false);
  for (const b of document.querySelectorAll<HTMLElement>(".wc-max")) {
    b.innerHTML = icon(max ? "win-restore" : "win-max", 13);
    b.title = t(max ? "win.restore" : "win.maximize");
  }
}
win.onResized(syncMaximized);
syncMaximized();

// Narrow windows: the sidebar slides in over the page.
const closeSide = () => document.body.classList.remove("side-open");
$("#toggle-side").onclick = () => document.body.classList.toggle("side-open");
$("#scrim").onclick = closeSide;

// ----- this device -----

/** Why the network did not start, to show the user. */
function netErrorText(e: NetError): string {
  return e.kind === "port_busy" ? t("net.portBusy", { port: e.port }) : t("net.startFailed", { e: e.message });
}

function renderNode() {
  const online = !!node?.online;
  // Running, or stopped by an error: no longer starting either way.
  const known = !!node || !!netError;
  const text = t(
    !known ? "net.starting" : online ? "net.ready" : netError?.kind === "port_busy" ? "net.portBusyShort" : "net.offline",
  );
  const side = $("#net-status");
  side.classList.toggle("online", online);
  side.classList.toggle("offline", known && !online);
  side.querySelector(".txt")!.textContent = text;
  const chip = $("#chip-status");
  chip.classList.toggle("ok", online);
  chip.classList.toggle("warn", known && !online);
  chip.querySelector("span")!.textContent = text;
  chip.title = !known
    ? ""
    : netError
      ? `${netErrorText(netError)}\n${t("net.clickToReconnect")}`
      : t(online ? "net.status" : "net.clickToReconnect");

  const id = node?.id ?? "…";
  $("#my-id").textContent = node ? shortId(id) : "…";
  $("#copy-id").title = node ? `${id}\n${t("id.clickToCopy")}` : "";
  $("#full-id").textContent = id;
  renderPort();
}

/** Under the port setting: the port in use, or why there is none. */
function renderPort() {
  // Before the settings arrive at start-up.
  if (!settings) return;
  const box = input("#s-port");
  // Changing it restarts the network, which would drop the connection.
  box.disabled = !!session || settings.private_mode;
  box.title = session ? t("set.closeConnectionFirst") : "";
  const busy = netError?.kind === "port_busy" ? netError.port : null;
  const status = $("#s-port-status");
  status.textContent = settings.private_mode
    ? t("set.portPrivate")
    : busy !== null
      ? t("set.portBusy", { port: busy })
      : node?.port
        ? t("set.portCurrent", { port: node.port })
        : "";
  status.classList.toggle("warn", !settings.private_mode && busy !== null);
  status.hidden = !status.textContent;
}

/** Sidebar and home chips: incognito, name, IP hiding. */
function renderPrivacy() {
  renderLan();
  const name = myName();
  const on = incognito !== null;
  input("#q-incognito").checked = on;
  $("#incognito-text").textContent = t(on ? "privacy.onAs" : "privacy.offName", { name: name ?? t("privacy.noName") });
  $("#my-name").textContent = name ?? "";
  $("#my-name").classList.toggle("off", on);
  // The usual identity's lists stay out of sight (style.css: .no-ghost).
  $("#app").classList.toggle("incognito", on);
  $("#ghost-note").hidden = !on;
  $("#ghost-note-text").textContent = on ? t("privacy.banner", { name: incognito! }) : "";
  const ip = settings.private_mode;
  $("#chip-mode").classList.toggle("private", ip);
  $("#chip-mode").querySelector("span")!.textContent = t(ip ? "home.routeHidden" : "home.routeDirect");
}

async function copyId(label?: HTMLElement) {
  if (!node) return;
  await navigator.clipboard.writeText(node.id);
  if (!label) return toast(t("id.copiedToast"), 1800);
  const card = $("#copy-id");
  card.classList.add("copied");
  label.textContent = t("id.copied");
  setTimeout(() => {
    card.classList.remove("copied");
    label.textContent = t("id.yours");
  }, 1500);
}
$("#copy-id").onclick = () => copyId($("#id-label-text"));
/** Incognito came on (with this name) or went off. */
function setIncognito(name: string | null) {
  if (name === incognito) return;
  const ended = incognito !== null && name === null;
  incognito = name;
  // Transfers of the incognito spell are kept nowhere, not even in this list.
  if (ended) for (const [k, x] of transfers) if (x.ghost) transfers.delete(k);
  renderPrivacy();
  renderTransfers();
  if (settingsDlg.open) fillSettings();
}
input("#q-incognito").onchange = async () => {
  const sw = input("#q-incognito");
  const on = sw.checked;
  if (session) {
    sw.checked = !on;
    return toast(t("privacy.busy"));
  }
  sw.disabled = true;
  try {
    node = await invoke<NodeInfo>("set_incognito", { on });
    setIncognito(node.incognito);
    renderNode();
    toast(t(on ? "privacy.incognitoOn" : "privacy.incognitoOff"), 5000);
  } catch (e) {
    toast(errorText(String(e)) ?? String(e));
  } finally {
    sw.disabled = false;
    renderPrivacy();
  }
};
// Also when the ID was renewed while incognito (a new name comes with it).
listen<string | null>("incognito", ({ payload }) => {
  setIncognito(payload);
  // The node restarts under the new ID.
  node = null;
  renderNode();
});

// ----- home chips -----

let reconnecting = false;
/** Network chip: offline, try again; online, say what "ready" means. */
$("#chip-status").onclick = async () => {
  if (!node && !netError) return toast(t("net.startingToast"));
  if (node?.online) {
    // Devices with unattended access get in without a question.
    const unasked = settings.unattended && settings.devices.some((d) => d.unattended);
    const who = settings.restricted
      ? t("net.restrictedOn") +
        (unasked ? " " + t("net.unattendedNote") : "")
      : t(
          unasked
            ? "net.anyoneMayAskExceptUnattended"
            : "net.anyoneMayAsk",
        );
    return toast(`${t("net.online")} ${who}`, 6000);
  }
  // Restarting the network would drop the open connection.
  if (session) return toast(t("net.cantRestartInSession"));
  if (reconnecting) return;
  reconnecting = true;
  $("#chip-status").querySelector("span")!.textContent = t("net.reconnecting");
  try {
    node = await invoke<NodeInfo>("start_node");
    netError = null;
    toast(t(node.online ? "net.backOnline" : "net.stillOffline"));
  } catch (e) {
    // The network stays offline (a taken port, say): say why.
    netError = await invoke<NetError | null>("node_error");
    if (netError) node = null;
    toast(netError ? netErrorText(netError) : t("net.startFailed", { e: String(e) }), 8000);
  } finally {
    reconnecting = false;
    renderNode();
  }
};

const e2eDlg = $<HTMLDialogElement>("#e2e-dlg");
$("#chip-e2e").onclick = () => e2eDlg.showModal();
$("#e2e-ok").onclick = () => e2eDlg.close();

/** IP chip: straight to the setting behind it. */
$("#chip-mode").onclick = () => {
  openSettings("security");
  const sw = input("#s-private");
  const row = sw.closest<HTMLElement>(".set-row")!;
  row.scrollIntoView({ block: "nearest" });
  row.classList.remove("flash");
  void row.offsetWidth; // restart the animation
  row.classList.add("flash");
  sw.focus();
};

// ----- devices -----

function sortedDevices() {
  return [...settings.devices].sort((a, b) => b.last_seen - a.last_seen);
}

function renderDevices() {
  // Known devices go by our name for them there too.
  renderLan();
  const all = sortedDevices();
  const pinned = all.filter((d) => d.pinned);
  const shown = [...pinned, ...all.filter((d) => !d.pinned).slice(0, RECENT)];

  const grid = $("#devices");
  grid.replaceChildren();
  $("#devices-empty").hidden = shown.length > 0;
  for (const d of shown) {
    const el = document.createElement("div");
    el.className = "device";
    el.innerHTML = `
      <div class="dev-icon">${icon("monitor", 18)}</div>
      <div class="dev-text"><strong></strong><small></small></div>
      ${d.unattended ? `<span class="ua-badge ${settings.unattended ? "" : "off"}" title="${t(settings.unattended ? "dev.unattended" : "dev.unattendedButOff")}">${icon("shield", 15)}</span>` : ""}
      <div class="dev-actions">
        <button class="icon-btn" data-act="edit" title="${t("dev.edit")}">${icon("pencil", 15)}</button>
        <button class="icon-btn" data-act="remove" title="${t("dev.remove")}">${icon("x", 15)}</button>
        <button class="icon-btn pin ${d.pinned ? "on" : ""}" data-act="pin" title="${t(d.pinned ? "dev.unpin" : "dev.pin")}">${icon("pin", 16)}</button>
      </div>`;
    const named = d.name || d.remote_name;
    el.querySelector("strong")!.textContent = named || shortId(d.id);
    el.querySelector("small")!.textContent = named ? `${shortId(d.id)} · ${ago(d.last_seen)}` : ago(d.last_seen);
    el.title = d.id;
    el.onclick = (e) => {
      const act = (e.target as HTMLElement).closest<HTMLElement>("[data-act]")?.dataset.act;
      if (act === "pin") setDevice(d.id, { pinned: !d.pinned });
      else if (act === "edit") editDevice(d);
      else if (act === "remove") removeDevice(d.id);
      else connectTo(d.id);
    };
    grid.append(el);
  }

  const side = $("#side-pinned");
  side.replaceChildren();
  $("#side-pinned-empty").hidden = pinned.length > 0;
  for (const d of pinned) {
    const li = document.createElement("li");
    const b = document.createElement("button");
    b.innerHTML = `${icon("monitor", 15)}<span></span>`;
    b.querySelector("span")!.textContent = nameOf(d.id);
    b.title = `${d.id}\n${t("dev.clickToConnect")}`;
    b.onclick = () => {
      closeSide();
      connectTo(d.id);
    };
    li.append(b);
    side.append(li);
  }
}

// ----- local network -----

interface LanInfo {
  devices: { id: string; name: string | null }[];
  private_network: boolean;
  visible: boolean;
}
let lan: LanInfo = { devices: [], private_network: false, visible: false };

/** Devices that show themselves on this network, and whether we do. */
function renderLan() {
  $("#nearby").hidden = lan.devices.length === 0;
  const grid = $("#nearby-list");
  grid.replaceChildren();
  for (const d of lan.devices) {
    const el = document.createElement("div");
    el.className = "device";
    el.innerHTML = `
      <div class="dev-icon">${icon("monitor", 18)}</div>
      <div class="dev-text"><strong></strong><small></small></div>`;
    // Our own name for it wins, but not while incognito: that list is hidden.
    const name = incognito ? d.name || shortId(d.id) : nameOf(d.id, d.name);
    el.querySelector("strong")!.textContent = name;
    el.querySelector("small")!.textContent = shortId(d.id);
    el.title = `${d.id}\n${t("dev.clickToConnect")}`;
    el.onclick = () => connectTo(d.id);
    grid.append(el);
  }

  const status = $("#s-lan-status");
  status.hidden = !settings.lan_visible;
  const why = incognito
    ? "set.lanOffIncognito"
    : settings.private_mode || (settingsDlg.open && input("#s-private").checked)
      ? "set.lanOffPrivate"
      : lan.visible
        ? "set.lanOn"
        : lan.private_network
          ? "set.lanStarting"
          : "set.lanOffNetwork";
  status.textContent = t(why);
  status.classList.toggle("warn", why !== "set.lanOn" && why !== "set.lanStarting");
}

listen<LanInfo>("lan", ({ payload }) => {
  lan = payload;
  renderLan();
});

async function setDevice(id: string, change: { name?: string; pinned?: boolean }) {
  try {
    settings.devices = await invoke<Device[]>("update_device", {
      id,
      name: change.name ?? null,
      pinned: change.pinned ?? null,
    });
    renderDevices();
  } catch (e) {
    toast(String(e));
  }
}

async function removeDevice(id: string) {
  settings.devices = await invoke<Device[]>("remove_device", { id });
  renderDevices();
}

function editDevice(d?: Device) {
  const dlg = $<HTMLDialogElement>("#device-dlg");
  $("#d-title").textContent = t(d ? "dev.settings" : "dev.add");
  input("#d-name").value = d?.name ?? "";
  // Our name for it wins; empty falls back to the name the device gave.
  input("#d-name").placeholder = d?.remote_name || t("dev.namePlaceholder");
  $("#d-remote").hidden = !d?.remote_name;
  $("#d-remote").textContent = d?.remote_name
    ? t("dev.ownName", { name: d.remote_name })
    : "";
  input("#d-id").value = d?.id ?? input("#peer-id").value.trim();
  input("#d-id").disabled = !!d;
  $("#d-error").hidden = true;
  fillUnattended(d?.unattended ?? null);
  $("#d-save").onclick = async () => {
    const id = input("#d-id").value.trim();
    if (!id) return;
    const ua = readUnattended();
    // Letting someone in unasked is a big step: say so once.
    if (ua && !d?.unattended) {
      dlg.close();
      const ok = await confirmAction(
        t("dev.confirmTitle"),
        t("dev.confirmText") +
          (settings.unattended ? "" : " " + t("dev.confirmAlsoSwitch")),
        t("dev.confirmOk"),
      );
      dlg.showModal();
      if (!ok) return;
    }
    try {
      settings.devices = await invoke<Device[]>("update_device", {
        id,
        name: input("#d-name").value,
        // New devices added by hand are pinned, otherwise they would vanish.
        pinned: d ? null : true,
      });
      if (ua || d?.unattended) {
        settings.devices = await invoke<Device[]>("set_unattended", { id, permissions: ua });
      }
      renderDevices();
      dlg.close();
    } catch {
      $("#d-error").textContent = t("dev.invalidId");
      $("#d-error").hidden = false;
    }
  };
  dlg.showModal();
  input("#d-name").focus();
}
$("#add-device").onclick = () => editDevice();

// ----- unattended access -----

const uaBoxes = () => [...document.querySelectorAll<HTMLInputElement>("[data-ua]")];
function fillUnattended(p: Permissions | null) {
  input("#d-ua").checked = !!p;
  for (const b of uaBoxes()) b.checked = p ? p[b.dataset.ua as keyof Permissions] : b.dataset.ua === "control";
  syncUnattendedBox();
}
function syncUnattendedBox() {
  const on = input("#d-ua").checked;
  $("#d-ua-perms").classList.toggle("disabled", !on);
  for (const b of uaBoxes()) b.disabled = !on;
  $("#d-ua-note").textContent = t(
    !on
      ? "dev.uaOff"
      : settings.unattended
        ? "dev.uaOn"
        : "dev.uaMasterOff",
  );
}
input("#d-ua").onchange = syncUnattendedBox;
function readUnattended(): Permissions | null {
  if (!input("#d-ua").checked) return null;
  const p: Permissions = { view: true, control: false, file_transfer: false, clipboard: false, audio: false };
  for (const b of uaBoxes()) p[b.dataset.ua as keyof Permissions] = b.checked;
  return p;
}

const PERM_SHORT: [keyof Permissions, Key][] = [
  ["control", "ua.control"],
  ["file_transfer", "ua.files"],
  ["clipboard", "ua.clipboard"],
  ["audio", "ua.audio"],
];
function renderUnattendedList() {
  const list = $("#s-ua-list");
  list.replaceChildren();
  const devices = settings.devices.filter((d) => d.unattended);
  $("#s-ua-empty").hidden = devices.length > 0;
  for (const d of devices) {
    const li = document.createElement("li");
    li.innerHTML = `${icon("monitor", 15)}<div class="ua-text"><strong></strong><small></small></div><button class="ghost small">${t("common.remove")}</button>`;
    li.querySelector("strong")!.textContent = nameOf(d.id);
    const perms = PERM_SHORT.filter(([k]) => d.unattended![k]).map(([, v]) => t(v));
    li.querySelector("small")!.textContent = [t("ua.screen"), ...perms].join(", ");
    li.title = d.id;
    li.querySelector("button")!.onclick = async () => {
      settings.devices = await invoke<Device[]>("set_unattended", { id: d.id, permissions: null });
      renderUnattendedList();
      renderDevices();
    };
    list.append(li);
  }
}

listen<string>("unattended-session", ({ payload }) => {
  toast(t("dev.connectedUnattended", { name: nameOf(payload) }), 6000);
});
$("#d-cancel").onclick = () => $<HTMLDialogElement>("#device-dlg").close();

listen<Device[]>("devices", ({ payload }) => {
  settings.devices = payload;
  renderDevices();
});

// ----- connecting -----

let connecting = false;

function connectTo(id: string) {
  if (session) return toast(t("conn.alreadyOpen"));
  input("#peer-id").value = id;
  connect(id);
}

async function connect(peer: string) {
  peer = peer.trim();
  const errEl = $("#connect-error");
  errEl.hidden = true;
  if (connecting) {
    // The button reads "Cancel" while waiting.
    invoke("cancel_connect").catch(() => {});
    return;
  }
  if (!peer) return;
  if (peer === node?.id) {
    errEl.textContent = t("conn.ownId");
    errEl.hidden = false;
    return;
  }
  connecting = true;
  const btn = $<HTMLButtonElement>("#connect");
  btn.textContent = t("common.cancel");
  btn.classList.replace("primary", "ghost");
  $("#connect-wait").hidden = false;
  try {
    await invoke<SessionInfo>("connect", { peer });
  } catch (e) {
    const code = String(e);
    if (code === "cancelled") {
      toast(t("conn.cancelled"));
    } else if (code === "incompatible") {
      showNotice("conn.incompatible");
    } else {
      errEl.textContent =
        errorText(code) ??
        (code.startsWith("could not connect")
          ? t("conn.unreachable")
          : code.startsWith("invalid PeerDesk ID")
            ? t("dev.invalidId")
            : t("conn.failed", { e: code }));
      errEl.hidden = false;
    }
  } finally {
    connecting = false;
    $("#connect-wait").hidden = true;
    btn.classList.replace("ghost", "primary");
    btn.innerHTML = `<span data-i18n="home.connect">${t("home.connect")}</span> ${icon("arrow", 16)}`;
  }
}

$("#connect").onclick = () => connect(input("#peer-id").value);
input("#peer-id").onkeydown = (e) => {
  if (e.key === "Enter") $("#connect").click();
};

// ----- settings -----

async function saveSettings(change: Partial<Settings>) {
  const next = { ...settings, ...change };
  try {
    const deferred = await invoke<boolean>("save_settings", { settings: next });
    settings = next;
    $("#s-error").hidden = true;
    renderPrivacy();
    renderPort();
    if (deferred) toast(t("set.deferred"));
  } catch (e) {
    $("#s-error").textContent = String(e);
    $("#s-error").hidden = false;
    fillSettings();
  }
}

const settingsDlg = $<HTMLDialogElement>("#settings-dlg");

function showTab(tab: string) {
  for (const t of settingsDlg.querySelectorAll<HTMLElement>(".set-tab")) {
    t.classList.toggle("active", t.dataset.tab === tab);
  }
  for (const p of settingsDlg.querySelectorAll<HTMLElement>(".set-pane")) p.hidden = p.dataset.pane !== tab;
}
for (const t of settingsDlg.querySelectorAll<HTMLElement>(".set-tab")) t.onclick = () => showTab(t.dataset.tab!);

function openSettings(tab = "device") {
  closeSide();
  fillSettings();
  showTab(tab);
  $("#s-error").hidden = true;
  // An earlier "Check for updates" answer is stale by now.
  if (lastCheck?.kind !== "checking") {
    lastCheck = null;
    renderCheck();
  }
  settingsDlg.showModal();
}
$("#open-settings").onclick = () => openSettings();
$("#s-close").onclick = () => settingsDlg.close();
// A click on the backdrop lands on the dialog element itself.
settingsDlg.addEventListener("click", (e) => {
  if (e.target === settingsDlg) settingsDlg.close();
});
$("#s-open-downloads").onclick = () => invoke("open_downloads").catch((e) => toast(String(e)));
$("#s-open-recordings").onclick = () => invoke("open_recordings").catch((e) => toast(String(e)));

function fillSettings() {
  input("#s-use-system").checked = settings.use_system_name;
  $("#s-system-name").textContent = app.system_name || t("set.unknown");
  $<HTMLSelectElement>("#s-lang").value = ["tr", "en"].includes(settings.language) ? settings.language : "auto";
  $<HTMLSelectElement>("#s-theme").value = getTheme();
  input("#s-name").value = settings.device_name;
  $("#s-name-row").hidden = settings.use_system_name;
  $("#s-incognito-note").hidden = !incognito;
  $("#s-incognito-note").textContent = incognito ? t("set.incognitoNote", { name: incognito }) : "";
  input("#s-log").checked = settings.log_to_file;
  input("#s-restricted").checked = settings.restricted;
  input("#s-unattended").checked = settings.unattended;
  input("#s-tray").checked = settings.close_to_tray;
  input("#s-auto-update").checked = settings.auto_update;
  renderUnattendedList();
  input("#s-private").checked = settings.private_mode;
  input("#s-lan").checked = settings.lan_visible;
  input("#s-relay").value = settings.relay_url;
  input("#s-port").value = settings.port ? String(settings.port) : "";
  renderPort();
  input("#s-gpu").checked = settings.prefer_gpu;
  input("#s-audio").checked = settings.audio;
  $<HTMLSelectElement>("#s-keys").value = systemKeysMode();
  input("#s-wallpaper").checked = settings.hide_wallpaper;
  input("#s-protect").checked = settings.protect_view;
  input("#s-downloads").value = settings.downloads_dir;
  input("#s-recordings").value = settings.recordings_dir;
  input("#s-upload").value = String(settings.upload_limit_mbps);
  $<HTMLButtonElement>("#s-regen").disabled = !!session;
  $("#s-regen").title = session ? t("set.closeConnectionFirst") : "";
  invoke<boolean>("get_autostart").then((on) => (input("#s-autostart").checked = on));
}

/** The language of the settings (or the system's) on every text shown. */
function applyLang() {
  setLang(pickLang(settings.language, app.system_lang));
  $("#version").textContent = t("set.version", { v: app.version, p: app.protocol_version });
  renderHome();
  renderNotice();
  renderNode();
  renderPrivacy();
  renderDevices();
  renderTransfers();
  renderUpdateReady();
  renderCheck();
  void renderHistoryRow();
  syncSystemKeys();
  void syncMaximized();
  if (settingsDlg.open) fillSettings();
}

$<HTMLSelectElement>("#s-lang").onchange = async () => {
  await saveSettings({ language: $<HTMLSelectElement>("#s-lang").value });
  // For the notes of "what's new" in the new language.
  app = await invoke<AppInfo>("app_info");
  applyLang();
};

$<HTMLSelectElement>("#s-theme").onchange = () => setTheme($<HTMLSelectElement>("#s-theme").value as Theme);

input("#s-autostart").onchange = async () => {
  const want = input("#s-autostart").checked;
  try {
    input("#s-autostart").checked = await invoke<boolean>("set_autostart", { on: want });
  } catch (e) {
    input("#s-autostart").checked = !want;
    toast(String(e));
  }
};

input("#s-unattended").onchange = async () => {
  const on = input("#s-unattended").checked;
  if (on && !settings.devices.some((d) => d.unattended)) {
    toast(t("set.unattendedTurnedOn"), 5000);
  }
  await saveSettings({ unattended: on });
  renderDevices();
};

const bindSwitch = (
  sel: string,
  key: "restricted" | "private_mode" | "prefer_gpu" | "audio" | "close_to_tray" | "auto_update" | "log_to_file" | "lan_visible",
) => {
  input(sel).onchange = () => saveSettings({ [key]: input(sel).checked });
};
bindSwitch("#s-restricted", "restricted");
bindSwitch("#s-tray", "close_to_tray");
bindSwitch("#s-auto-update", "auto_update");
bindSwitch("#s-private", "private_mode");
bindSwitch("#s-lan", "lan_visible");
bindSwitch("#s-gpu", "prefer_gpu");
bindSwitch("#s-audio", "audio");
bindSwitch("#s-log", "log_to_file");
$("#s-open-logs").onclick = () => invoke("open_logs").catch((e) => toast(String(e)));
$<HTMLSelectElement>("#s-keys").onchange = async () => {
  await saveSettings({ system_keys: $<HTMLSelectElement>("#s-keys").value });
  syncSystemKeys();
};
input("#s-protect").onchange = () => saveSettings({ protect_view: input("#s-protect").checked });
input("#s-wallpaper").onchange = () => saveSettings({ hide_wallpaper: input("#s-wallpaper").checked });
input("#s-use-system").onchange = async () => {
  const on = input("#s-use-system").checked;
  // Turning it off without a name of your own keeps the Windows name as a start.
  const name = settings.device_name.trim() || app.system_name;
  await saveSettings({ use_system_name: on, device_name: name });
  fillSettings();
  if (!on) input("#s-name").focus();
};
input("#s-name").onchange = () => {
  const name = input("#s-name").value.trim();
  if (!name) return fillSettings();
  saveSettings({ device_name: name });
};
input("#s-relay").onchange = () => saveSettings({ relay_url: input("#s-relay").value.trim() });
input("#s-port").onchange = async () => {
  const raw = input("#s-port").value.trim();
  // Empty: a free port at random, as before there was a setting.
  const port = raw === "" ? 0 : Number(raw);
  if (!Number.isInteger(port) || (port !== 0 && (port < 1024 || port > 65535))) {
    $("#s-error").textContent = t("set.portInvalid");
    $("#s-error").hidden = false;
    input("#s-port").value = settings.port ? String(settings.port) : "";
    return;
  }
  if (port === settings.port) return;
  const status = $("#s-port-status");
  status.classList.remove("warn");
  status.textContent = t("net.reconnecting");
  status.hidden = false;
  await saveSettings({ port });
  // The network started again on the new port, or could not.
  node = await invoke<NodeInfo | null>("node_info");
  netError = await invoke<NetError | null>("node_error");
  renderNode();
};
input("#s-downloads").onchange = () => saveSettings({ downloads_dir: input("#s-downloads").value.trim() });
input("#s-recordings").onchange = () => saveSettings({ recordings_dir: input("#s-recordings").value.trim() });
input("#s-upload").onchange = () =>
  saveSettings({ upload_limit_mbps: Math.max(0, Math.floor(Number(input("#s-upload").value) || 0)) });
$("#s-copy-id").onclick = () => copyId();
$("#s-whats-new").onclick = () => showWhatsNew(app.version, app.notes);

// A new version downloaded in the background (autoupdate.rs), waiting for a
// moment PeerDesk is not in use; null when there is none.
let updateReady: string | null = null;

function renderUpdateReady() {
  $("#s-update-row").hidden = !updateReady;
  if (updateReady) $("#s-update-title").textContent = t("set.updateReady", { v: updateReady });
}

/**
 * What "Check for updates" found: from autoupdate.rs while this copy updates
 * itself (latest, new, waiting), otherwise from update.ts (latest, found).
 */
type Check =
  | { kind: "checking" }
  | { kind: "latest" }
  | { kind: "new" | "waiting" | "found"; version: string }
  | { kind: "failed"; error: string };
let lastCheck: Check | null = null;

function checkText(c: Check): string {
  switch (c.kind) {
    case "checking":
      return t("set.checking");
    case "latest":
      return t("set.upToDate", { v: app.version });
    case "new":
      return t("set.updateFoundAuto", { v: c.version });
    case "waiting":
      return t("set.updateWaiting", { v: c.version });
    case "found":
      return t("set.updateFound", { v: c.version });
    case "failed":
      return t("set.checkFailed", { e: c.error });
  }
}

function renderCheck() {
  const status = $("#s-check-status");
  status.hidden = !lastCheck;
  status.textContent = lastCheck ? checkText(lastCheck) : "";
}

$("#s-check-update").onclick = async () => {
  const button = $<HTMLButtonElement>("#s-check-update");
  button.disabled = true;
  lastCheck = { kind: "checking" };
  renderCheck();
  try {
    if (settings.auto_update && app.self_update) {
      // autoupdate.rs asks, and downloads a newer version in the background.
      lastCheck = await invoke<Check>("check_update");
    } else {
      // As at start-up: the question about a newer version opens at once.
      const version = await checkNow(() => session !== null);
      lastCheck = version ? { kind: "found", version } : { kind: "latest" };
    }
  } catch (e) {
    lastCheck = { kind: "failed", error: String(e) };
  }
  renderCheck();
  button.disabled = false;
};

listen<string | null>("update-ready", ({ payload }) => {
  updateReady = payload;
  renderUpdateReady();
  if (payload) toast(t("up.readyToast", { v: payload }), 8000);
  // The download the check announced is here: the row below says so now.
  if (payload && lastCheck?.kind === "new") {
    lastCheck = null;
    renderCheck();
  }
});

$("#s-update-now").onclick = async () => {
  if (session) return toast(t("up.closeConnectionFirst"), 5000);
  const button = $<HTMLButtonElement>("#s-update-now");
  button.disabled = true;
  toast(t("up.installing"), 10_000);
  try {
    // PeerDesk closes and starts again from here.
    await invoke("install_update");
  } catch (e) {
    toast(t("up.failed", { e: String(e) }), 6000);
    button.disabled = false;
  }
};

/** Small yes/no question; resolves true on yes. */
function confirmAction(title: string, text: string, ok: string) {
  const dlg = $<HTMLDialogElement>("#confirm-dlg");
  $("#c-title").textContent = title;
  $("#c-text").textContent = text;
  $("#c-ok").textContent = ok;
  return new Promise<boolean>((resolve) => {
    const done = (v: boolean) => {
      dlg.close();
      resolve(v);
    };
    $("#c-ok").onclick = () => done(true);
    $("#c-cancel").onclick = () => done(false);
    dlg.oncancel = (e) => {
      e.preventDefault();
      done(false);
    };
    dlg.showModal();
    $("#c-cancel").focus();
  });
}

$("#s-regen").onclick = async () => {
  const yes = await confirmAction(
    t("set.renewTitle"),
    t(
      "set.renewText",
    ),
    t("set.renewId"),
  );
  if (!yes) return;
  const btn = $<HTMLButtonElement>("#s-regen");
  btn.disabled = true;
  try {
    node = await invoke<NodeInfo>("regenerate_id");
    renderNode();
    toast(t("set.renewed"));
  } catch (e) {
    const code = String(e);
    toast(errorText(code) ?? t("set.renewFailed", { e: code }));
  } finally {
    btn.disabled = !!session;
  }
};

// ----- device name (first start, and once after the update that added names) -----

function askName() {
  const dlg = $<HTMLDialogElement>("#name-dlg");
  const sys = input("#n-use-system");
  $("#n-system").textContent = app.system_name
    ? t("name.system", { name: app.system_name })
    : t("name.noSystem");
  sys.checked = settings.use_system_name && !!app.system_name;
  input("#n-name").value = settings.device_name;
  const sync = () => {
    $("#n-name-row").hidden = sys.checked;
    if (!sys.checked) input("#n-name").focus();
  };
  sys.onchange = sync;
  sync();
  return new Promise<void>((resolve) => {
    $("#n-save").onclick = async () => {
      const custom = input("#n-name").value.trim();
      if (!sys.checked && !custom) {
        $("#n-error").textContent = t("name.required");
        $("#n-error").hidden = false;
        return;
      }
      await saveSettings({
        use_system_name: sys.checked,
        device_name: sys.checked ? settings.device_name : custom,
        name_set: true,
      });
      dlg.close();
      resolve();
    };
    input("#n-name").onkeydown = (e) => {
      if (e.key === "Enter") $("#n-save").click();
    };
    // A name is needed: Esc does not skip it.
    dlg.oncancel = (e) => e.preventDefault();
    dlg.showModal();
  });
}

// ----- incoming requests -----

type Incoming = { request_id: number; peer: string; name: string | null; requested: Permissions };

// Requests are asked about one at a time: one that arrives while another is
// shown waits its turn. (It used to take the dialog over, so "Accept" could
// let in a device other than the one the person had read about.)
const requests: Incoming[] = [];
/** Set during the short pause between two requests. */
let requestGap: number | undefined;

function renderRequestQueue() {
  const n = requests.length - 1;
  const queued = $("#in-queue");
  queued.hidden = n < 1;
  queued.textContent = n < 1 ? "" : t("req.queued", { n });
}

/** Request `id` was answered or withdrawn. */
function dropRequest(id: number) {
  const i = requests.findIndex((r) => r.request_id === id);
  if (i < 0) return;
  requests.splice(i, 1);
  // One that waited behind: only the count changes.
  if (i > 0) return renderRequestQueue();
  // The one shown: the dialog closes, and the next comes after a short pause,
  // so that a click meant for this one cannot answer that one.
  $<HTMLDialogElement>("#incoming-dlg").close();
  clearTimeout(requestGap);
  requestGap = window.setTimeout(() => {
    requestGap = undefined;
    void showRequest();
  }, 400);
}

listen<number>("incoming-cancelled", ({ payload }) => {
  // Said only about the request the person is looking at. One that waited
  // behind it, or is turned down because a session began, just leaves.
  const dlg = $<HTMLDialogElement>("#incoming-dlg");
  const shown = dlg.open && dlg.dataset.id === String(payload);
  dropRequest(payload);
  if (shown) toast(t("req.withdrawn"));
});

listen<Incoming>("incoming", ({ payload }) => {
  requests.push(payload);
  if (requests.length > 1) renderRequestQueue();
  else void showRequest();
});

/** Ask about the oldest request (if any, and not during the pause). */
async function showRequest() {
  const dlg = $<HTMLDialogElement>("#incoming-dlg");
  const payload = requests[0];
  if (!payload || requestGap !== undefined) return;
  dlg.dataset.id = String(payload.request_id);
  const known = deviceOf(payload.peer);
  const named = known?.name || payload.name || known?.remote_name;
  $("#in-peer").textContent = named || t("req.unnamed");
  $("#in-id").textContent = shortId(payload.peer);
  $("#in-id").title = payload.peer;
  $("#in-known").textContent = t(
    known?.last_seen ? "req.known" : known ? "req.onList" : "req.firstTime",
  );
  $("#in-known").classList.toggle("new", !known);
  renderRequestQueue();
  const tiles = [...dlg.querySelectorAll<HTMLButtonElement>(".tile")];
  for (const t of tiles) {
    const k = t.dataset.perm as keyof Permissions;
    t.disabled = !payload.requested[k];
    t.setAttribute("aria-pressed", String(payload.requested[k]));
    t.onclick = () => t.setAttribute("aria-pressed", String(t.getAttribute("aria-pressed") !== "true"));
  }
  const answer = async (accept: boolean) => {
    // Read the tiles before the dialog goes away.
    let grant: Permissions | null = null;
    if (accept) {
      // Seeing the screen is the point of connecting: always granted.
      grant = { view: true, control: false, file_transfer: false, clipboard: false, audio: false };
      for (const t of tiles) {
        grant[t.dataset.perm as keyof Permissions] = !t.disabled && t.getAttribute("aria-pressed") === "true";
      }
    }
    dropRequest(payload.request_id);
    try {
      await invoke("respond_incoming", { requestId: payload.request_id, grant });
    } catch (e) {
      toast(errorText(String(e)) ?? t("req.failed", { e: String(e) }));
    }
  };
  $("#in-accept").onclick = () => answer(true);
  $("#in-reject").onclick = () => answer(false);
  dlg.oncancel = (e) => {
    e.preventDefault();
    answer(false);
  };
  if (!dlg.open) dlg.showModal();
  $("#in-accept").focus();
  try {
    await win.unminimize();
    await win.setFocus();
    await win.requestUserAttention(UserAttentionType.Critical);
  } catch {
    /* not fatal */
  }
}

// ----- session -----

listen<SessionInfo>("session-started", async ({ payload }) => {
  session = payload;
  hideNotice();
  run = Date.now();
  screen = null;
  stats = null;
  if (payload.role === "viewer") {
    const peerName = nameOf(payload.peer, payload.peer_name);
    $("#v-peer").textContent = barName(peerName);
    $("#v-peer").title = peerName;
    $("#v-files").hidden = !payload.granted.file_transfer;
    $("#stage-msg").textContent = t(payload.granted.view ? "sess.waiting" : "sess.noScreen");
    $("#stage-msg").hidden = false;
    resetChat();
    void chat.load();
    setRecording("off");
    setShotAsking(false);
    $("#viewer").hidden = false;
    renderSwitches();
    viewer.attachInput();
    viewer.setFit(currentFit());
    viewer.onFirstFrame = () => ($("#stage-msg").hidden = true);
    if (!pillTucked) showPill(4000);
    if (payload.granted.view) {
      try {
        await viewer.start(0);
      } catch (e) {
        toast(t("sess.startFailed", { e: String(e) }));
      }
    }
    $<HTMLCanvasElement>("#screen").focus();
  } else {
    // The small bar on top of the screen (its own window) takes over; this
    // window keeps whatever was going on in it.
    renderHome();
  }
});

listen<string>("session-ended", async ({ payload }) => {
  session = null;
  dropAllOffers();
  setRecording("off");
  setShotAsking(false);
  $<HTMLDialogElement>("#record-dlg").close();
  viewer.stop();
  setFullscreen(false);
  $("#viewer").hidden = true;
  $("#float-transfers").hidden = true;
  $("#stage-busy").hidden = true;
  resetChat();
  renderHome();
  toast(payload === "disconnected" ? t("sess.closed") : t("sess.ended", { reason: payload }));
});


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
  if (session.role === "host") return;
  // Viewer: tell what the other side changed.
  for (const k of LIVE_PERMS) {
    if (before[k] !== payload[k]) {
      toast(t(payload[k] ? "sess.peerTurnedOn" : "sess.peerTurnedOff", { perm: t(PERM_NAMES[k]) }));
    }
  }
  if (!payload.file_transfer) $("#float-transfers").hidden = true;
  $("#v-files").hidden = !payload.file_transfer;
  renderSwitches();
});


listen<ScreenInfo>("screen-info", ({ payload }) => {
  screen = payload;
  const sel = $<HTMLSelectElement>("#v-monitor");
  sel.replaceChildren();
  if (payload.monitor === 0) sel.append(new Option(t("sess.mainScreen"), "0", true, true));
  for (const m of payload.monitors) {
    const label = `${t("sess.screenN", { i: m.index })} · ${m.width}×${m.height}`;
    sel.append(new Option(label, String(m.index), false, m.index === payload.monitor));
  }
  sel.hidden = payload.monitors.length < 2;
  renderSwitches();
  renderStats();
});

/** The host's `stop_reason` codes; older hosts send an English sentence. */
const STOP_REASONS: Record<string, Key> = {
  not_permitted: "sess.stopNotPermitted",
  start_failed: "sess.stopStartFailed",
  failed: "sess.stopFailed",
};

listen<string>("screen-stopped", ({ payload }) => {
  const reason = Object.hasOwn(STOP_REASONS, payload) ? t(STOP_REASONS[payload]) : payload;
  $("#stage-msg").textContent = t("sess.stopped", { reason });
  $("#stage-msg").hidden = false;
});

listen<boolean>("host-busy", ({ payload }) => {
  $("#stage-busy").hidden = !payload;
});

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
setInterval(() => session?.role === "viewer" && renderStats(), 1000);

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

type SystemKeys = "remote" | "local" | "fullscreen";
/** Where Windows shortcuts act when controlling; anything unknown is the default. */
function systemKeysMode(): SystemKeys {
  const m = settings.system_keys;
  return m === "fullscreen" || m === "local" ? m : "remote";
}
const SYSTEM_KEYS_TEXT = {
  remote: "set.systemKeysRemote",
  fullscreen: "set.systemKeysFullScreen",
  local: "set.systemKeysLocal",
} as const;
/** Tell the viewer whether Windows shortcuts go to the other side right now. */
function syncSystemKeys() {
  const m = systemKeysMode();
  const out = m === "remote" || (m === "fullscreen" && fullscreen);
  viewer.systemKeys = out;
  const sel = $<HTMLSelectElement>("#v-keys");
  sel.value = m;
  sel.title = t("sess.systemKeys", { mode: t(SYSTEM_KEYS_TEXT[m]) });
  $("#v-keys-pick").classList.toggle("active", out);
}
// The settings can't be opened while viewing, so the bar has the choice too.
$<HTMLSelectElement>("#v-keys").onchange = async () => {
  await saveSettings({ system_keys: $<HTMLSelectElement>("#v-keys").value });
  syncSystemKeys();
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

// ----- screenshot and recording -----

/** When we asked for the screenshot still waiting for an answer; 0 = none. */
let shotAsked = 0;

function setShotAsking(on: boolean) {
  shotAsked = on ? Date.now() : 0;
  $("#v-shot").classList.toggle("asking", on);
  $("#v-shot").title = t(on ? "rec.asking" : "rec.shot");
}
setShotAsking(false);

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
  b.title = t(state === "on" ? "rec.stop" : state === "asking" ? "rec.asking" : "rec.start");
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
setRecording("off");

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

// Shared side: the viewer asks to record or for a screenshot, one question at
// a time; null = answered or taken back.
listen<{ id: number; shot: boolean } | null>("recording-asked", ({ payload }) => {
  const dlg = $<HTMLDialogElement>("#record-dlg");
  if (!payload || !session) return dlg.close();
  const { id, shot } = payload;
  $("#r-title").textContent = t(shot ? "rec.askShotTitle" : "rec.askTitle");
  $("#r-text").textContent = t(shot ? "rec.askShotText" : "rec.askText", { name: nameOf(session.peer, session.peer_name) });
  const answer = (allow: boolean) => {
    dlg.close();
    invoke(shot ? "answer_screenshot" : "answer_recording", { id, allow }).catch((e) => toast(String(e)));
  };
  $("#r-accept").onclick = () => answer(true);
  $("#r-reject").onclick = () => answer(false);
  dlg.oncancel = (e) => {
    e.preventDefault();
    answer(false);
  };
  if (!dlg.open) dlg.showModal();
  // A stray Enter must not say yes.
  $("#r-reject").focus();
});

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
  if (session?.role === "viewer" && !pillTucked && e.clientY < 70) showPill();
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

async function disconnect() {
  viewer.releaseAll();
  try {
    await invoke("disconnect");
  } catch {
    $("#viewer").hidden = true;
    renderHome();
  }
}
$("#v-disconnect").onclick = disconnect;
$("#busy-disconnect").onclick = disconnect;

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
  if (e.code === "F11" && session?.role === "viewer") {
    e.preventDefault();
    setFullscreen(!fullscreen);
  }
});

// ----- files -----

interface Transfer {
  key: string;
  dir: "in" | "out";
  /** The file's name; empty when there are more (see `files`). */
  name: string;
  /** How many files, when more than one. */
  files?: number;
  /** Who the file went to or came from. */
  peer: string;
  total: number;
  done: number;
  state: "waiting" | "active" | "done" | "failed";
  /** Saved as the Turkish text (a key of i18n.ts), shown translated. */
  note: string;
  /** Unix ms when it started. */
  at: number;
  /** Session it belongs to: offer ids restart with every connection. */
  run: number;
  /** Offer id within the session (for cancelling). */
  id?: number;
  /** Made while incognito: never saved, gone when it ends. */
  ghost?: boolean;
}

const HISTORY_KEY = "transfers";
const HISTORY_MAX = 200;
/** Newest last. Kept between starts; unfinished ones from a past run failed. */
const transfers = new Map<string, Transfer>();
let run = Date.now();

function loadHistory() {
  try {
    const list = JSON.parse(localStorage.getItem(HISTORY_KEY) ?? "[]") as Transfer[];
    for (const t of list) {
      if (t.state === "active" || t.state === "waiting") {
        t.state = "failed";
        t.note = "file.interrupted";
      }
      transfers.set(t.key, t);
    }
  } catch {
    localStorage.removeItem(HISTORY_KEY);
  }
}

function saveHistory() {
  const list = [...transfers.values()].filter((x) => !x.ghost).slice(-HISTORY_MAX);
  localStorage.setItem(HISTORY_KEY, JSON.stringify(list));
}

const keyOf = (dir: "in" | "out", id: number) => `${run}-${dir}-${id}`;

function upsert(dir: "in" | "out", id: number, t: Partial<Transfer>) {
  const key = keyOf(dir, id);
  const cur: Transfer = transfers.get(key) ?? {
    key,
    dir,
    name: "",
    peer: session?.peer ?? "",
    total: 0,
    done: 0,
    state: "waiting",
    note: "",
    at: Date.now(),
    run,
    id,
    ...(incognito ? { ghost: true } : {}),
  };
  const next = { ...cur, ...t };
  transfers.set(key, next);
  // Progress ticks are not worth a write; states are.
  if (cur.state !== next.state || !t.done) saveHistory();
  renderTransfers();
}

/** One file: its name; more: their count (worded when shown). */
function offerName(o: FileOffer): Partial<Transfer> {
  return o.files.length === 1 ? { name: o.files[0].name } : { name: "", files: o.files.length };
}

function transferName(x: Transfer) {
  return x.files ? t("file.count", { n: x.files }) : x.name;
}

function when(ms: number) {
  const d = new Date(ms);
  const today = new Date().toDateString() === d.toDateString();
  const time = d.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
  return today ? time : `${d.toLocaleDateString(locale(), { day: "numeric", month: "short" })} ${time}`;
}

function renderTransferList(list: HTMLElement, items: Transfer[], detail: boolean) {
  list.replaceChildren();
  for (const x of [...items].reverse()) {
    const li = document.createElement("li");
    li.className = x.state;
    const pct = x.state === "done" ? 100 : x.total ? Math.floor((x.done / x.total) * 100) : 0;
    // Running ones of this connection can be stopped from either side.
    const stoppable = (x.state === "active" || x.state === "waiting") && x.run === run && x.id !== undefined && !!session;
    li.innerHTML = `<div class="t-top">${icon(x.dir === "in" ? "download" : "transfer", 16)}<span class="t-name"></span><span class="t-note"></span>${
      stoppable ? `<button class="icon-btn t-cancel" title="${t("file.cancel")}">${icon("x", 14)}</button>` : ""
    }</div>${
      detail ? '<div class="t-meta"></div>' : ""
    }<div class="bar"><div style="width:${pct}%"></div></div>`;
    li.querySelector(".t-name")!.textContent = transferName(x);
    const cancel = li.querySelector<HTMLButtonElement>(".t-cancel");
    if (cancel)
      cancel.onclick = async () => {
        cancel.disabled = true;
        try {
          await invoke("cancel_file", { id: x.id, dir: x.dir });
        } catch (e) {
          toast(String(e));
        }
      };
    const note = x.note && tSaved(x.note);
    li.querySelector(".t-note")!.textContent =
      x.state === "active" && x.total && x.dir === "in" ? `${pct}% · ${fmtBytes(x.total)}` : note || fmtBytes(x.total);
    if (detail) {
      const who = x.peer ? nameOf(x.peer) : "";
      li.querySelector(".t-meta")!.textContent = [
        x.dir === "in"
          ? who
            ? t("file.from", { name: who })
            : t("file.received")
          : who
            ? t("file.to", { name: who })
            : t("file.sent"),
        fmtBytes(x.total),
        when(x.at),
      ].join(" · ");
    }
    list.append(li);
  }
}

function renderTransfers() {
  // Incognito shows only its own; the usual list waits until it ends.
  const all = [...transfers.values()].filter((x) => !!x.ghost === (incognito !== null));
  const current = all.filter((t) => t.run === run);
  renderTransferList($("#float-list"), current, false);
  renderTransferList($("#td-list"), all, true);
  $("#td-empty").hidden = all.length > 0;
  $<HTMLButtonElement>("#td-clear").disabled = !all.some((t) => t.state === "done" || t.state === "failed");

  const active = all.filter((t) => t.state === "active" || t.state === "waiting").length;
  $("#transfers-text").textContent = active
    ? t("file.inProgress", { n: active })
    : all.length
      ? t("file.last", { name: transferName(all[all.length - 1]) })
      : t("transfers.none");
  $("#transfers-badge").hidden = !active;
  $("#transfers-badge").textContent = String(active);
  if (current.length && session?.role === "viewer") $("#float-transfers").hidden = false;
}

const transfersDlg = $<HTMLDialogElement>("#transfers-dlg");
$("#open-transfers").onclick = () => {
  closeSide();
  renderTransfers();
  transfersDlg.showModal();
};
$("#td-close").onclick = () => transfersDlg.close();
transfersDlg.addEventListener("click", (e) => {
  if (e.target === transfersDlg) transfersDlg.close();
});
$("#td-clear").onclick = () => {
  // Running transfers stay; only finished history goes.
  for (const [k, t] of transfers) if (t.state === "done" || t.state === "failed") transfers.delete(k);
  saveHistory();
  renderTransfers();
  toast(t("file.historyCleared"));
};
$("#td-open").onclick = () => invoke("open_downloads").catch((e) => toast(String(e)));

$("#close-float").onclick = () => ($("#float-transfers").hidden = true);
$("#v-files").onclick = () => {
  $("#float-transfers").hidden = !$("#float-transfers").hidden;
  if (![...transfers.values()].some((x) => x.run === run)) toast(t("file.dragHint"));
};

// ----- chat (viewer; the shared side has it under its bar) -----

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
  if (m.mine || !fresh || session?.role !== "viewer" || !$("#float-chat").hidden) return;
  setUnread(unread + 1);
  toast(t("chat.newMessage", { text: preview(m.text) }), 6000);
  if (!pillTucked) showPill(4000);
};
/** A new session starts with an empty, closed chat. */
function resetChat() {
  $("#float-chat").hidden = true;
  $("#v-chat").classList.remove("active");
  setUnread(0);
  chat.clear();
}

getCurrentWebview().onDragDropEvent(async (e) => {
  const canSend = !!session?.granted.file_transfer;
  if (e.payload.type === "enter" || e.payload.type === "over") {
    $("#drop-hint").hidden = !canSend;
  } else if (e.payload.type === "leave") {
    $("#drop-hint").hidden = true;
  } else if (e.payload.type === "drop") {
    $("#drop-hint").hidden = true;
    if (!canSend || !e.payload.paths.length) return;
    try {
      await invoke<number>("send_files", { paths: e.payload.paths });
    } catch (err) {
      toast(t("file.sendFailed", { e: String(err) }));
    }
  }
});

listen<FileOffer>("file-sending", ({ payload }) => {
  upsert("out", payload.id, { ...offerName(payload), total: payload.total_bytes, note: "file.waiting" });
});
listen("file-clip-too-many", () => toast(t("file.clipTooMany")));
listen("image-clip-too-big", () => toast(t("file.clipPictureTooBig")));
listen<{ ok: boolean }>("file-clip-recycled", ({ payload }) =>
  toast(t(payload.ok ? "file.clipRecycled" : "file.clipKept"), 8000),
);
listen<number>("file-accepted", ({ payload }) => {
  upsert("out", payload, { state: "active", note: "file.sending" });
});
listen<number>("file-delivered", ({ payload }) => {
  upsert("out", payload, { state: "done", note: "file.delivered" });
});
listen<{ id: number; dir: "in" | "out" }>("file-cancelled", ({ payload: { id, dir } }) => {
  const t = transfers.get(keyOf(dir, id));
  if (t && t.state !== "done") upsert(dir, id, { state: "failed", note: "file.cancelled" });
  // An offer still waiting for an answer goes too.
  if (dir === "in") dropOffer(id);
});

// Incoming offers are asked about one at a time: one that arrives while
// another is shown waits its turn. (It used to take the dialog over, and the
// first offer could then never be answered.)
const offers: FileOffer[] = [];
/** Set during the short pause between two offers. */
let offerGap: number | undefined;

function renderQueued() {
  const n = offers.length - 1;
  const queued = $("#f-queue");
  queued.hidden = n < 1;
  queued.textContent = n < 1 ? "" : t("file.queued", { n });
}

/** Ask about the oldest offer (if any, and not during the pause). */
function showOffer() {
  const dlg = $<HTMLDialogElement>("#file-dlg");
  const o = offers[0];
  if (!o || offerGap !== undefined) return;
  dlg.dataset.id = String(o.id);
  $("#f-summary").textContent = t("file.incomingText", {
    name: nameOf(session?.peer ?? "", session?.peer_name),
    n: o.files.length,
    size: fmtBytes(o.total_bytes),
  });
  const names = $("#f-names");
  names.replaceChildren();
  for (const f of o.files.slice(0, 50)) {
    const li = document.createElement("li");
    li.textContent = `${f.name} — ${fmtBytes(f.size)}`;
    names.append(li);
  }
  renderQueued();
  const answer = async (accept: boolean) => {
    dropOffer(o.id);
    if (accept) upsert("in", o.id, { ...offerName(o), total: o.total_bytes, state: "active" });
    try {
      await invoke("answer_files", { id: o.id, accept });
    } catch (e) {
      toast(String(e));
    }
  };
  $("#f-accept").onclick = () => answer(true);
  $("#f-reject").onclick = () => answer(false);
  dlg.oncancel = (e) => {
    e.preventDefault();
    answer(false);
  };
  if (!dlg.open) dlg.showModal();
}

/** Offer `id` was answered or withdrawn. */
function dropOffer(id: number) {
  const i = offers.findIndex((o) => o.id === id);
  if (i < 0) return;
  offers.splice(i, 1);
  // One that waited behind: only the count changes.
  if (i > 0) return renderQueued();
  // The one shown: the dialog closes, and the next comes after a short pause,
  // so that a click meant for this one cannot answer that one.
  $<HTMLDialogElement>("#file-dlg").close();
  clearTimeout(offerGap);
  offerGap = window.setTimeout(() => {
    offerGap = undefined;
    showOffer();
  }, 400);
}

/** The session ended: its offers can no longer be answered. */
function dropAllOffers() {
  offers.length = 0;
  clearTimeout(offerGap);
  offerGap = undefined;
  $<HTMLDialogElement>("#file-dlg").close();
}

listen<FileOffer>("file-offer", ({ payload }) => {
  if (payload.auto) {
    upsert("in", payload.id, { ...offerName(payload), total: payload.total_bytes, state: "active" });
    return;
  }
  offers.push(payload);
  if (offers.length > 1) renderQueued();
  else showOffer();
});
listen<{ id: number; done: number; total: number }>("file-progress", ({ payload }) => {
  const t = transfers.get(keyOf("in", payload.id));
  if (t && t.state === "active") upsert("in", payload.id, { done: payload.done });
});
listen<{ id: number; paths: string[]; paste?: boolean }>("file-received", ({ payload }) => {
  upsert("in", payload.id, { state: "done", note: "file.downloaded" });
  // A paste of the shared clipboard is not something to announce.
  if (!payload.paste) toast(t("file.saved", { n: payload.paths.length }));
});
listen<{ id: number; error: string }>("file-failed", ({ payload }) => {
  upsert("in", payload.id, { state: "failed", note: "file.failed" });
  toast(t("file.receiveFailed", { e: payload.error }));
});

// ----- start -----

listen<NodeInfo>("node", ({ payload }) => {
  node = payload;
  netError = null;
  setIncognito(payload.incognito);
  renderNode();
});

// The network could not start (a taken port, say) and stays offline.
listen<NetError>("node-error", ({ payload }) => {
  netError = payload;
  node = null;
  renderNode();
});

async function init() {
  $("#greeting").textContent = greeting();
  app = await invoke<AppInfo>("app_info");
  settings = await invoke<Settings>("get_settings");
  loadHistory();
  initHistory({
    nameOf,
    fmtBytes,
    ago,
    toast,
    confirm: confirmAction,
    errorText,
    closeSide,
    current: () => session,
  });
  lan = await invoke<LanInfo>("lan_info");
  // Renders the home page and the lists too.
  applyLang();
  node = await invoke<NodeInfo | null>("node_info");
  // The network may have failed to start before this page was there.
  netError = await invoke<NetError | null>("node_error");
  renderNode();
  // Re-check reachability now and then (Wi-Fi changes, sleep), refresh "x minutes ago".
  setInterval(async () => {
    const n = await invoke<NodeInfo | null>("node_info");
    if (n) {
      node = n;
      netError = null;
      renderNode();
    }
    renderDevices();
  }, 30_000);
  // After the page was reloaded: what the background found meanwhile.
  updateReady = await invoke<string | null>("update_ready");
  renderUpdateReady();
  await welcome();
  // Otherwise autoupdate.rs looks in the background.
  if (!(settings.auto_update && app.self_update)) void checkForUpdate(() => session !== null);
}

/**
 * Name screen when no name was chosen yet, then "what's new" once per update.
 * After an update in the background the window may still be closed; the
 * dialog waits in it for the next time it opens.
 */
async function welcome() {
  if (!settings.name_set) await askName();
  if (settings.seen_version === app.version) return;
  if (!app.first_run && app.notes.length) await showWhatsNew(app.version, app.notes, app.auto_updated);
  await saveSettings({ seen_version: app.version });
}

init().catch((e) => toast(String(e), 10_000));
