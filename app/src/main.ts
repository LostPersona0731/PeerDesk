import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { getCurrentWindow, UserAttentionType } from "@tauri-apps/api/window";
import {
  $,
  acceptDrops,
  fmtBytes,
  initWindowButtons,
  type Permissions,
  shortId,
  syncWindowButtons,
  systemKeysMode,
  toast,
} from "./common";
import { initLang, isLang, LANGS, locale, pickLang, setLang, t, tSaved, type Key } from "./i18n";
import { initHistory, renderHistoryRow } from "./history";
import { hydrateIcons, icon } from "./icons";
import { checkForUpdate, checkNow, showWhatsNew } from "./update";
import { getTheme, initTheme, setTheme, type Theme } from "./theme";
import { renderTransferList, type Transfer, transferName } from "./transfers";

initTheme();

// ----- types (mirror the Rust side) -----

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
  /** May use PeerDesk and administrators' windows here too, while `Settings.full_access` is on. */
  full_access: boolean;
}
interface Settings {
  relay_url: string;
  private_mode: boolean;
  /** UDP port for direct connections; 0 = a free one at random. */
  port: number;
  /** Find devices on the local network and be found there. */
  lan_discovery: boolean;
  restricted: boolean;
  unattended: boolean;
  /** Master switch for `Device.full_access`. */
  full_access: boolean;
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
  /** The one monitor others may see (`ShareMonitor.id`); empty = all. */
  share_monitor: string;
  /** Devices with unattended access may switch this computer on. */
  allow_wake: boolean;
  protect_view: boolean;
  upload_limit_mbps: number;
  downloads_dir: string;
  recordings_dir: string;
  log_to_file: boolean;
  /** "auto" (the system's language) or a code of `LANGS`. */
  language: string;
  devices: Device[];
}
/** A monitor of this computer; number 1 is the main one. */
interface ShareMonitor {
  id: string;
  number: number;
  name: string;
  width: number;
  height: number;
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
  /** The language Windows is in, "en" if PeerDesk does not speak it. */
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
/** A PeerDesk device on the local network. */
interface LanDevice {
  id: string;
  name: string | null;
}
interface FileOffer {
  id: number;
  files: { name: string; size: number }[];
  total_bytes: number;
  /** Taken without a question (an unattended session): shown as accepted. */
  auto?: boolean;
}

// ----- helpers -----

const input = (sel: string) => $<HTMLInputElement>(sel);
const win = getCurrentWindow();
hydrateIcons();
initLang();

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
let lan: LanDevice[] = [];
/** Discovery is on, but no network here is marked as private in Windows. */
let lanBlocked = false;
/** Recent unpinned devices shown on the home page. */
const RECENT = 5;

// ----- window -----

/** Home: during a connection the connect box gives way to a note about it. */
function renderHome() {
  $("#connect-box").hidden = !!session;
  $("#busy-box").hidden = !session;
  if (session) {
    const viewing = session.role === "viewer";
    $("#busy-peer").textContent = t(viewing ? "home.viewingText" : "home.busyText", {
      name: nameOf(session.peer, session.peer_name),
    });
    $("#busy-back").hidden = !viewing;
    $("#connect-error").hidden = true;
    $("#connect-wake").hidden = true;
  }
  $("#greeting").textContent = greeting();
}

initWindowButtons();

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
  // Lit like the two next to it once others can reach us.
  chip.classList.toggle("trust", online);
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

// ----- wake on LAN -----

/** Computers that allowed this one to switch them on. */
let wakeable: string[] = [];
listen<string[]>("wakeable", ({ payload }) => {
  wakeable = payload;
  // Before the settings arrive at start-up: `init` draws them.
  if (settings) renderDevices();
});

async function wakeDevice(id: string) {
  try {
    await invoke("wake_device", { id });
    toast(t("wake.sent", { name: nameOf(id) }), 8000);
  } catch (e) {
    // How the back end's errors begin (see `wake.rs`).
    const why = String(e);
    const key = why.startsWith("wake-up address")
      ? "wake.outsideFailed"
      : why.startsWith("no private network")
        ? "wake.notPrivate"
        : "wake.failed";
    toast(t(key), 10000);
  }
}

// ----- devices -----

function sortedDevices() {
  return [...settings.devices].sort((a, b) => b.last_seen - a.last_seen);
}

/** A device card; `local`: on the local network right now. */
function deviceCard(d: Device, local: boolean, saved = true) {
  const el = document.createElement("div");
  el.className = local ? "device local" : "device";
  // "LOCAL" is a mark like a logo: the same in every language.
  el.innerHTML = `
    <div class="dev-icon">${icon("monitor", 18)}</div>
    <div class="dev-text"><strong></strong><small></small></div>
    ${d.unattended ? `<span class="ua-badge ${settings.unattended ? "" : "off"}" title="${t(settings.unattended ? "dev.unattended" : "dev.unattendedButOff")}">${icon("shield", 15)}</span>` : ""}
    ${saved ? `<div class="dev-actions">
      ${wakeable.includes(d.id) ? `<button class="icon-btn" data-act="wake" title="${t("wake.turnOn")}">${icon("power", 15)}</button>` : ""}
      <button class="icon-btn" data-act="edit" title="${t("dev.edit")}">${icon("pencil", 15)}</button>
      <button class="icon-btn" data-act="remove" title="${t("dev.remove")}">${icon("x", 15)}</button>
      <button class="icon-btn pin ${d.pinned ? "on" : ""}" data-act="pin" title="${t(d.pinned ? "dev.unpin" : "dev.pin")}">${icon("pin", 16)}</button>
    </div>` : ""}
    ${local ? `<span class="local-badge" title="${t("dev.local")}">LOCAL</span>` : ""}`;
  const named = d.name || d.remote_name;
  el.querySelector("strong")!.textContent = named || shortId(d.id);
  const seen = saved && !local ? ago(d.last_seen) : "";
  el.querySelector("small")!.textContent = [named && shortId(d.id), seen].filter(Boolean).join(" · ") || t("dev.clickToConnect");
  el.title = `${d.id}\n${t("dev.clickToConnect")}`;
  el.onclick = (e) => {
    const act = (e.target as HTMLElement).closest<HTMLElement>("[data-act]")?.dataset.act;
    if (act === "pin") setDevice(d.id, { pinned: !d.pinned });
    else if (act === "wake") void wakeDevice(d.id);
    else if (act === "edit") editDevice(d);
    else if (act === "remove") removeDevice(d.id);
    else connectTo(d.id);
  };
  return el;
}

function renderDevices() {
  // On the local network: these stand on their own, above the others.
  $("#lan-section").hidden = lan.length === 0 && !lanBlocked;
  $("#lan-blocked").hidden = !lanBlocked;
  $("#lan-devices").replaceChildren(
    ...lan.map((l) => {
      const known = deviceOf(l.id);
      if (known) return deviceCard({ ...known, remote_name: l.name ?? known.remote_name }, true);
      const found = { id: l.id, name: "", remote_name: l.name ?? "", last_seen: 0, pinned: false, unattended: null, full_access: false };
      return deviceCard(found, true, false);
    }),
  );
  const all = sortedDevices().filter((d) => !lan.some((l) => l.id === d.id));
  const pinned = all.filter((d) => d.pinned);
  const shown = [...pinned, ...all.filter((d) => !d.pinned).slice(0, RECENT)];

  $("#devices").replaceChildren(...shown.map((d) => deviceCard(d, false)));
  $("#devices-empty").hidden = shown.length > 0;

  const side = $("#side-pinned");
  side.replaceChildren();
  const sidePinned = sortedDevices().filter((d) => d.pinned);
  $("#side-pinned-empty").hidden = sidePinned.length > 0;
  for (const d of sidePinned) {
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

listen<boolean>("lan-blocked", ({ payload }) => {
  lanBlocked = payload;
  if (settings) renderDevices();
});
$("#lan-settings").onclick = () => void invoke("open_network_settings").catch((e) => toast(String(e)));

listen<LanDevice[]>("lan-devices", ({ payload }) => {
  lan = payload;
  // Before the settings arrive at start-up: `init` draws them.
  if (settings) renderDevices();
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
  input("#d-full").checked = !!d?.full_access;
  syncFullBox();
  const canWake = !!d && wakeable.includes(d.id);
  $("#d-wake").hidden = !canWake;
  input("#d-wake-address").value = "";
  let address = "";
  if (canWake)
    void invoke<string>("wake_address", { id: d.id }).then((a) => (input("#d-wake-address").value = address = a));
  $("#d-save").onclick = async () => {
    const id = input("#d-id").value.trim();
    if (!id) return;
    const newAddress = input("#d-wake-address").value.trim();
    if (canWake && newAddress !== address) {
      try {
        await invoke("set_wake_address", { id, address: newAddress });
        address = newAddress;
      } catch {
        $("#d-error").textContent = t("wake.badAddress");
        $("#d-error").hidden = false;
        return;
      }
    }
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
      const full = input("#d-full").checked;
      if (full !== !!d?.full_access) {
        settings.devices = await invoke<Device[]>("set_device_full_access", { id, on: full });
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

/** Ticked when access without a question is switched on. Copy and paste is one
 * of them: without it, nothing copied (text or files) reaches the other side. */
const UA_START = ["control", "clipboard"];
const uaBoxes = () => [...document.querySelectorAll<HTMLInputElement>("[data-ua]")];
function fillUnattended(p: Permissions | null) {
  input("#d-ua").checked = !!p;
  for (const b of uaBoxes()) b.checked = p ? p[b.dataset.ua as keyof Permissions] : UA_START.includes(b.dataset.ua!);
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
function syncFullBox() {
  $("#d-full-note").textContent = t(
    !input("#d-full").checked ? "dev.fullOff" : settings.full_access ? "dev.fullOn" : "dev.fullMasterOff",
  );
}
input("#d-full").onchange = syncFullBox;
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
  $("#connect-wake").hidden = true;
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
      // Perhaps it is just switched off.
      $("#connect-wake").hidden = !(code.startsWith("could not connect") && !incognito && wakeable.includes(peer));
      $("#connect-wake").onclick = () => void wakeDevice(peer);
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

// Chosen on the toolbar over the other side's screen.
listen<string>("system-keys", ({ payload }) => {
  settings.system_keys = payload;
  if (settingsDlg.open) fillSettings();
});

async function saveSettings(change: Partial<Settings>) {
  // At once: another change may come before this one is through, and must not
  // bring the old value back.
  const next = (settings = { ...settings, ...change });
  try {
    const deferred = await invoke<boolean>("save_settings", { settings: next });
    void emitTo("screen", "settings-changed");
    $("#s-error").hidden = true;
    renderPrivacy();
    renderPort();
    if (deferred) toast(t("set.deferred"));
  } catch (e) {
    $("#s-error").textContent = String(e);
    $("#s-error").hidden = false;
    settings = await invoke<Settings>("get_settings");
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
  $<HTMLSelectElement>("#s-lang").value = isLang(settings.language) ? settings.language : "auto";
  $<HTMLSelectElement>("#s-theme").value = getTheme();
  input("#s-name").value = settings.device_name;
  $("#s-name-row").hidden = settings.use_system_name;
  $("#s-incognito-note").hidden = !incognito;
  $("#s-incognito-note").textContent = incognito ? t("set.incognitoNote", { name: incognito }) : "";
  input("#s-log").checked = settings.log_to_file;
  input("#s-restricted").checked = settings.restricted;
  input("#s-unattended").checked = settings.unattended;
  input("#s-wake").checked = settings.allow_wake;
  void renderWakeProblem();
  input("#s-full").checked = settings.full_access;
  input("#s-tray").checked = settings.close_to_tray;
  input("#s-auto-update").checked = settings.auto_update;
  renderUnattendedList();
  input("#s-private").checked = settings.private_mode;
  input("#s-lan").checked = settings.lan_discovery;
  input("#s-relay").value = settings.relay_url;
  input("#s-port").value = settings.port ? String(settings.port) : "";
  renderPort();
  input("#s-gpu").checked = settings.prefer_gpu;
  input("#s-audio").checked = settings.audio;
  $<HTMLSelectElement>("#s-keys").value = systemKeysMode(settings);
  input("#s-wallpaper").checked = settings.hide_wallpaper;
  void fillShareMonitors();
  input("#s-protect").checked = settings.protect_view;
  input("#s-downloads").value = settings.downloads_dir;
  input("#s-recordings").value = settings.recordings_dir;
  input("#s-upload").value = String(settings.upload_limit_mbps);
  $<HTMLButtonElement>("#s-regen").disabled = !!session;
  $("#s-regen").title = session ? t("set.closeConnectionFirst") : "";
  invoke<boolean>("get_autostart").then((on) => (input("#s-autostart").checked = on));
}

/** The monitors to choose the shared one from. */
async function fillShareMonitors() {
  const list = await invoke<ShareMonitor[]>("list_monitors");
  const chosen = settings.share_monitor;
  const options = [new Option(t("set.shareMonitorAll"), "")];
  for (const m of list) {
    const place = m.number === 1 ? t("sess.mainScreen") : t("sess.screenN", { i: m.number });
    // Built-in screens often have no name.
    const name = [place, m.name].filter(Boolean).join(" · ");
    options.push(new Option(`${name} (${m.width}×${m.height})`, m.id));
  }
  // Not connected now: still the only one others may see.
  if (chosen && !list.some((m) => m.id === chosen)) options.push(new Option(t("set.shareMonitorAway"), chosen));
  const sel = $<HTMLSelectElement>("#s-monitor");
  sel.replaceChildren(...options);
  sel.value = chosen;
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
  syncWindowButtons();
  if (settingsDlg.open) fillSettings();
}

// Language names stay in their own language.
for (const [code, l] of Object.entries(LANGS)) $("#s-lang").append(new Option(l.name, code));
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

input("#s-full").onchange = async () => {
  const box = input("#s-full");
  const on = box.checked;
  // Stays as it was until the answer is in (Windows may ask as well).
  box.checked = !on;
  if (on && !(await confirmAction(t("set.fullAccess"), t("set.fullAccessConfirm"), t("common.continue")))) return;
  box.disabled = true;
  try {
    const answer = await invoke<"on" | "limited" | "declined" | "connected" | "off">("set_full_access", { on });
    settings.full_access = answer === "on" || answer === "limited";
    if (answer === "limited") toast(t("set.fullAccessLimited"), 8000);
    if (answer === "declined") toast(t("set.fullAccessDeclined"), 6000);
    if (answer === "connected") toast(t("set.closeConnectionFirst"));
  } catch (e) {
    toast(String(e));
  }
  box.checked = settings.full_access;
  box.disabled = false;
};

const WAKE_PROBLEMS = {
  none: "wake.problem.none",
  wifi: "wake.problem.wifi",
  card: "wake.problem.card",
  standby: "wake.problem.standby",
} as const;

/** Says why this computer would probably not wake, once waking it is allowed. */
async function renderWakeProblem() {
  const el = $("#s-wake-problem");
  const problem = settings.allow_wake
    ? await invoke<keyof typeof WAKE_PROBLEMS | null>("wake_problem").catch(() => null)
    : null;
  // Switched off again while Windows was asked.
  el.hidden = !problem || !settings.allow_wake;
  el.textContent = problem ? t(WAKE_PROBLEMS[problem]) : "";
}

const bindSwitch = (
  sel: string,
  key: "lan_discovery" | "restricted" | "private_mode" | "prefer_gpu" | "audio" | "close_to_tray" | "auto_update" | "log_to_file",
) => {
  input(sel).onchange = () => saveSettings({ [key]: input(sel).checked });
};
bindSwitch("#s-restricted", "restricted");
input("#s-wake").onchange = async () => {
  await saveSettings({ allow_wake: input("#s-wake").checked });
  void renderWakeProblem();
};
bindSwitch("#s-lan", "lan_discovery");
bindSwitch("#s-tray", "close_to_tray");
bindSwitch("#s-auto-update", "auto_update");
bindSwitch("#s-private", "private_mode");
bindSwitch("#s-gpu", "prefer_gpu");
bindSwitch("#s-audio", "audio");
bindSwitch("#s-log", "log_to_file");
$("#s-open-logs").onclick = () => invoke("open_logs").catch((e) => toast(String(e)));
$<HTMLSelectElement>("#s-keys").onchange = async () => {
  await saveSettings({ system_keys: $<HTMLSelectElement>("#s-keys").value });
};
input("#s-protect").onchange = () => saveSettings({ protect_view: input("#s-protect").checked });
input("#s-wallpaper").onchange = () => saveSettings({ hide_wallpaper: input("#s-wallpaper").checked });
$<HTMLSelectElement>("#s-monitor").onchange = () =>
  saveSettings({ share_monitor: $<HTMLSelectElement>("#s-monitor").value });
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

interface Request {
  peer: string;
  name: string | null;
  requested: Permissions;
}

/**
 * For this long after a question came up nothing answers it with a yes: it
 * may appear under a key or a click meant for something else (while typing
 * into the other side's screen, say).
 */
const ASK_SETTLE_MS = 1000;

/** A question waiting for the person's answer. */
interface Pending {
  id: string;
  payload: Request;
  respond: (grant: Permissions | null) => Promise<unknown>;
  reverse: boolean;
}

// Requests are asked about one at a time: one that arrives while another is
// shown waits its turn. (It used to take the dialog over, so "Accept" could
// let in a device other than the one the person had read about.)
const requests: Pending[] = [];
/** Set during the short pause between two requests. */
let requestGap: number | undefined;

function renderRequestQueue() {
  const n = requests.length - 1;
  const queued = $("#in-queue");
  queued.hidden = n < 1;
  queued.textContent = n < 1 ? "" : t("req.queued", { n });
}

/** Request `id` was answered or withdrawn. */
function dropRequest(id: string) {
  const i = requests.findIndex((r) => r.id === id);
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
  dropRequest(String(payload));
  if (shown) toast(t("req.withdrawn"));
});

/**
 * Ask whether `payload.peer` may see this screen and what else it may do;
 * `respond` gets the answer, null for no. `id` marks the question;
 * `reverse`: it comes from the device being viewed, to swap sides.
 * It waits its turn when another question is open.
 */
function askAccess(
  id: string,
  payload: Request,
  respond: (grant: Permissions | null) => Promise<unknown>,
  reverse = false,
) {
  // The same question again changes nothing.
  if (requests.some((r) => r.id === id)) return;
  requests.push({ id, payload, respond, reverse });
  if (requests.length > 1) renderRequestQueue();
  else void showRequest();
}

/** Ask about the oldest request (if any, and not during the pause). */
async function showRequest() {
  const dlg = $<HTMLDialogElement>("#incoming-dlg");
  const request = requests[0];
  if (!request || requestGap !== undefined) return;
  const { id, payload, respond, reverse } = request;
  dlg.dataset.id = id;
  $("#in-text").textContent = t(reverse ? "rev.text" : "req.text");
  const known = deviceOf(payload.peer);
  const named = known?.name || payload.name || known?.remote_name;
  $("#in-peer").textContent = named || t("req.unnamed");
  $("#in-id").textContent = shortId(payload.peer);
  $("#in-id").title = payload.peer;
  $("#in-known").textContent = t(
    reverse ? "rev.badge" : known?.last_seen ? "req.known" : known ? "req.onList" : "req.firstTime",
  );
  $("#in-known").classList.toggle("new", !known && !reverse);
  $("#in-full").hidden = !!incognito || !settings.full_access || !known?.full_access;
  renderRequestQueue();
  const tiles = [...dlg.querySelectorAll<HTMLButtonElement>(".tile")];
  const opened = performance.now();
  const settled = () => performance.now() - opened >= ASK_SETTLE_MS;
  for (const t of tiles) {
    const k = t.dataset.perm as keyof Permissions;
    t.disabled = !payload.requested[k];
    // A swap asks for everything by itself. Using this computer is for the
    // person here to switch on.
    t.setAttribute("aria-pressed", String(payload.requested[k] && !(reverse && k === "control")));
    t.onclick = () => {
      if (settled()) t.setAttribute("aria-pressed", String(t.getAttribute("aria-pressed") !== "true"));
    };
  }
  const answer = async (accept: boolean) => {
    if (accept && !settled()) return;
    // Read the tiles before the dialog goes away.
    let grant: Permissions | null = null;
    if (accept) {
      // Seeing the screen is the point of connecting: always granted.
      grant = { view: true, control: false, file_transfer: false, clipboard: false, audio: false };
      for (const t of tiles) {
        grant[t.dataset.perm as keyof Permissions] = !t.disabled && t.getAttribute("aria-pressed") === "true";
      }
    }
    dropRequest(id);
    try {
      await respond(grant);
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
  // No key counts at first, and never one that is being held down.
  dlg.onkeydown = dlg.onkeyup = (e) => {
    if (e.repeat || !settled()) e.preventDefault();
  };
  const accept = $<HTMLButtonElement>("#in-accept");
  accept.disabled = true;
  if (!dlg.open) dlg.showModal();
  $("#in-reject").focus();
  window.setTimeout(() => {
    if (requests[0] !== request) return;
    accept.disabled = false;
    // A swap has no default answer: Enter keeps meaning no.
    if (!reverse) accept.focus();
  }, ASK_SETTLE_MS);
  try {
    await win.unminimize();
    await win.setFocus();
    await win.requestUserAttention(UserAttentionType.Critical);
  } catch {
    /* not fatal */
  }
}

listen<Request & { request_id: number }>("incoming", ({ payload }) =>
  askAccess(String(payload.request_id), payload, (grant) =>
    invoke("respond_incoming", { requestId: payload.request_id, grant }),
  ),
);

// The device being viewed wants to swap sides and see this screen instead.
const REVERSE = "reverse";
listen("reverse-request", () => {
  if (session?.role !== "viewer") return;
  const all = { view: true, control: true, file_transfer: true, clipboard: true, audio: true };
  const { peer, peer_name } = session;
  askAccess(REVERSE, { peer, name: peer_name, requested: all }, async (grant) => {
    await invoke("answer_reverse", { grant });
    if (!grant) backToView();
  }, true);
});
// Nobody answered: the other side was told no.
listen("reverse-expired", () => dropRequest(REVERSE));

// ----- session -----

/** The next `session-started` is the same connection with the sides swapped. */
let reversed = false;

// The connection itself is in a window of its own: the other side's screen
// (screen.ts), or the small bar over this one (bar.ts). This window stays as
// it is.
listen<SessionInfo>("session-started", ({ payload }) => {
  session = payload;
  hideNotice();
  if (reversed && payload.role === "host") {
    toast(t("rev.nowShared", { name: nameOf(payload.peer, payload.peer_name) }), 5000);
  }
  reversed = false;
  run = Date.now();
  renderHome();
});

function leaveSession() {
  session = null;
  dropRequest(REVERSE);
  dropAllOffers();
  $<HTMLDialogElement>("#record-dlg").close();
  renderHome();
}

// The same connection goes on with the sides swapped: no goodbye.
listen("session-reversed", () => {
  reversed = true;
  leaveSession();
});

listen<string>("session-ended", ({ payload }) => {
  reversed = false;
  leaveSession();
  toast(payload === "disconnected" ? t("sess.closed") : t("sess.ended", { reason: payload }));
});

listen<Permissions>("permissions", ({ payload }) => {
  if (session) session.granted = payload;
});

/** A question was asked and answered here: back to the screen it took the person from. */
const backToView = () => void invoke("show_view", { afterQuestion: true }).catch(() => {});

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

$("#busy-disconnect").onclick = async () => {
  try {
    await invoke("disconnect");
  } catch {
    // Gone already.
    leaveSession();
  }
};
$("#busy-back").onclick = () => invoke("show_view", { afterQuestion: false });

// ----- files -----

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

function renderTransfers() {
  // Incognito shows only its own; the usual list waits until it ends.
  const all = [...transfers.values()].filter((x) => !!x.ghost === (incognito !== null));
  const current = all.filter((t) => t.run === run);
  // The other side's screen shows this connection's.
  if (session?.role === "viewer") void emitTo("screen", "transfers", current);
  // Running ones of this connection can be stopped from either side.
  renderTransferList($("#td-list"), all, (x) => x.run === run && !!session, nameOf);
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
}
listen("transfers-wanted", renderTransfers);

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

acceptDrops(() => !!session?.granted.file_transfer);

listen<FileOffer>("file-sending", ({ payload }) => {
  upsert("out", payload.id, { ...offerName(payload), total: payload.total_bytes, note: "file.waiting" });
});
listen<string>("file-clip-bad-name", ({ payload }) => toast(t("file.badName", { name: payload }), 8000));
listen("file-clip-too-many", () => toast(t("file.clipTooMany")));
listen("file-clip-not-shared", () => toast(t("file.clipNotShared"), 8000));
listen("file-clip-folders-need-update", () => toast(t("file.clipFoldersNeedUpdate"), 8000));
listen("file-clip-not-here-yet", () => toast(t("file.clipNotHereYet"), 8000));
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
    if (!offers.length) backToView();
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
  lan = await invoke<LanDevice[]>("lan_devices");
  lanBlocked = await invoke<boolean>("lan_blocked");
  wakeable = await invoke<string[]>("wakeable");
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
