// Small bar on the shared side while someone is connected: who it is, what they
// may do (switch live), chat, disconnect. Above all windows while pinned.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ChatBox } from "./chat";
import { initLang, pickLang, setLang, t, type Key, type Lang } from "./i18n";
import { hydrateIcons } from "./icons";
import { initTheme } from "./theme";

initTheme();

interface Permissions {
  view: boolean;
  control: boolean;
  file_transfer: boolean;
  clipboard: boolean;
  audio: boolean;
}
interface SessionInfo {
  role: "viewer" | "host";
  peer: string;
  peer_name: string | null;
  granted: Permissions;
  requested: Permissions;
  /** The viewer's PeerDesk knows how to swap sides. */
  can_reverse: boolean;
  monitor: MonitorPlace | null;
}
/** The monitor being watched; number 1 is the main one. */
interface MonitorPlace {
  number: number;
  count: number;
}

const PERM_NAMES: Record<string, Key> = {
  control: "perm.control",
  file_transfer: "perm.files",
  clipboard: "perm.clipboard",
  audio: "perm.audio",
};
type Live = "control" | "file_transfer" | "clipboard" | "audio";

const $ = (sel: string) => document.querySelector<HTMLElement>(sel)!;
hydrateIcons();
initLang();

let session: SessionInfo | null = null;
let watching = false;
let local = false;
/** Stays above other windows. Every connection starts that way (core.rs), so
 * nobody is watched without seeing it. */
let pinned = true;
/** Waiting for the other side to agree to swap sides. */
let asking = false;
/** Shown in place of the state for a few seconds. */
let notice = "";
let noticeTimer = 0;
function say(text: string) {
  notice = text;
  clearTimeout(noticeTimer);
  noticeTimer = window.setTimeout(() => {
    notice = "";
    render();
  }, 6000);
  render();
}
let recorded = false;
let shot = false;

function render() {
  if (!session) return;
  for (const el of document.querySelectorAll<HTMLButtonElement>("[data-hperm]")) {
    const k = el.dataset.hperm as Live;
    const asked = session.requested[k];
    const on = session.granted[k];
    el.disabled = !asked;
    el.setAttribute("aria-pressed", String(on));
    el.classList.toggle("active", on);
    el.classList.toggle("off", asked && !on);
    const perm = t(PERM_NAMES[k]);
    el.title = !asked
      ? t("bar.notRequested", { perm })
      : on
        ? t("bar.on", { perm })
        : t("bar.off", { perm });
  }
  $("#hb-dot").classList.toggle("on", watching);
  // One place for both: the screenshot shows for a few seconds.
  $("#hb-shot").hidden = !shot;
  $("#hb-rec").hidden = !recorded || shot;
  // One short line for the state, the whole of it in the tooltip.
  const controls = session.granted.control;
  const status = t(
    local ? "bar.sLocal" : !watching ? "bar.sConnected" : controls ? "bar.sControls" : "bar.sSees",
  );
  $("#hb-status").textContent = notice || (asking ? t("home.waiting") : status);
  $(".host-bar").dataset.state = local ? "local" : watching ? "watching" : "idle";
  const full = t(
    local ? "bar.youAreUsing" : !watching ? "bar.connected" : controls ? "bar.seesAndControls" : "bar.sees",
  );
  $("#hb-handle").title = [`${name || t("req.unnamed")}: ${full}`, notice, session.peer, t("bar.drag")]
    .filter(Boolean)
    .join("\n");
  // Which monitor only matters when there is more than one.
  const m = session.monitor;
  const mon = $("#hb-monitor");
  mon.hidden = !m || m.count < 2 || !!notice || asking;
  mon.textContent = !m ? "" : m.number === 1 ? t("sess.mainScreen") : t("sess.screenN", { i: m.number });

  const pin = $("#hb-pin");
  pin.classList.toggle("active", pinned);
  pin.setAttribute("aria-pressed", String(pinned));
  pin.title = t(pinned ? "bar.pinned" : "bar.unpinned");

  const rev = $("#hb-reverse") as HTMLButtonElement;
  rev.classList.toggle("waiting", asking);
  rev.classList.toggle("dim", !session.can_reverse);
  rev.title = t(asking ? "home.waiting" : session.can_reverse ? "rev.button" : "rev.unsupported");
}
let name = "";

$("#hb-reverse").onclick = async () => {
  if (!session || asking) return;
  if (!session.can_reverse) return say(t("rev.unsupported"));
  asking = true;
  render();
  try {
    await invoke("request_reverse");
  } catch (e) {
    asking = false;
    say(t("rev.failed", { e: String(e) }));
  }
};
listen("reverse-declined", () => {
  asking = false;
  say(t("rev.declined"));
});
listen<MonitorPlace>("host-monitor", ({ payload }) => {
  if (session) session.monitor = payload;
  render();
});

for (const el of document.querySelectorAll<HTMLButtonElement>("[data-hperm]")) {
  el.onclick = async () => {
    if (!session) return;
    const k = el.dataset.hperm as Live;
    const want = { ...session.granted, [k]: !session.granted[k] };
    try {
      session.granted = await invoke<Permissions>("set_permissions", { permissions: want });
    } catch (e) {
      console.warn(e);
    }
    render();
  };
}
$("#hb-disconnect").onclick = () => invoke("disconnect").catch(() => {});

// Unpinned, other windows can cover the bar like any other one.
$("#hb-pin").onclick = async () => {
  const want = !pinned;
  try {
    await getCurrentWindow().setAlwaysOnTop(want);
    pinned = want;
  } catch (e) {
    console.warn(e);
  }
  render();
};

// Like any app: down to its own taskbar button, back with a click there.
$("#hb-hide").onclick = () => getCurrentWindow().minimize().catch((e) => console.warn(e));

// Chat: the window grows to show it under the bar. A message from the other
// side opens it, without taking the keyboard from what the person is doing.
const chat = new ChatBox($("#bar-chat"));
let chatOpen = false;
async function showChat(open: boolean) {
  if (open === chatOpen) return;
  chatOpen = open;
  $("#hb-chat").classList.toggle("active", open);
  if (open) {
    await invoke("bar_chat", { open }).catch((e) => console.warn(e));
    // Closed again meanwhile.
    if (!chatOpen) return;
    $("#bar-chat").hidden = false;
    chat.scrollToEnd();
  } else {
    $("#bar-chat").hidden = true;
    await invoke("bar_chat", { open }).catch((e) => console.warn(e));
  }
}
$("#hb-chat").onclick = async () => {
  await showChat(!chatOpen);
  if (chatOpen) chat.focus();
};
chat.onEscape = async () => {
  await showChat(false);
  await invoke("bar_give_focus_back").catch((e) => console.warn(e));
};
chat.onMessage = (m) => {
  if (!m.mine) void showChat(true);
};

// A click on the bar, or dragging it, must not keep the keyboard: while one of
// PeerDesk's windows has it, the viewer's keys are dropped. The window before
// gets it back, unless the chat is being typed in. Using the bar with the
// keyboard is left alone.
const chatHasKeys = () => chatOpen && $("#bar-chat").contains(document.activeElement);
window.addEventListener(
  "pointerdown",
  async (e) => {
    if ($("#bar-chat").contains(e.target as Node)) return;
    try {
      await invoke("bar_mouse_up");
      // The click itself comes first; one that opens the chat focuses it.
      await new Promise((r) => setTimeout(r, 150));
      if (!chatHasKeys()) await invoke("bar_give_focus_back");
    } catch (err) {
      console.warn(err);
    }
  },
  { capture: true },
);

listen<Permissions>("permissions", ({ payload }) => {
  if (session) session.granted = payload;
  render();
});
listen<boolean>("host-watching", ({ payload }) => {
  watching = payload;
  render();
});
listen<boolean>("local-priority", ({ payload }) => {
  local = payload;
  render();
});
// The viewer records this screen: the sign stays as long as it does, and a
// click on it takes the permission back.
listen<boolean>("peer-recording", ({ payload }) => {
  recorded = payload;
  render();
});
listen<boolean>("peer-screenshot", ({ payload }) => {
  shot = payload;
  render();
});
$("#hb-rec").onclick = () => invoke("stop_peer_recording").catch((e) => console.warn(e));
// Chosen in the main window's settings.
listen<string>("language", ({ payload }) => {
  setLang(payload as Lang);
  render();
});

async function init() {
  session = await invoke<SessionInfo | null>("session_info");
  if (!session) return;
  // It may have begun before this window was listening.
  recorded = await invoke<boolean>("peer_recording");
  const [settings, app] = await Promise.all([
    invoke<{ language: string; devices: { id: string; name: string; remote_name: string }[] }>("get_settings"),
    invoke<{ system_lang: string }>("app_info"),
  ]);
  setLang(pickLang(settings.language, app.system_lang));
  const d = settings.devices.find((d) => d.id === session!.peer);
  name = d?.name || session.peer_name || d?.remote_name || "";
  $("#hb-peer").textContent = name || session.peer.slice(0, 8) + "…";
  render();
  // Messages may have come before this window was listening.
  await chat.load();
}
void init();
