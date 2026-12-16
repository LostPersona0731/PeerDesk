// Small always-on-top bar on the shared side while someone is connected:
// who it is, what they may do (switch live), chat, disconnect.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ChatBox } from "./chat";
import { initLang, pickLang, setLang, t, type Key } from "./i18n";
import { hydrateIcons } from "./icons";
import { barName } from "./names";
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
  // Only the name is shown; the state is in the dot's tooltip.
  $("#hb-dot").title = t(
    local
      ? "bar.youAreUsing"
      : !watching
        ? "bar.connected"
        : session.granted.control
          ? "bar.seesAndControls"
          : "bar.sees",
  );
}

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
chat.onEscape = () => void showChat(false);
chat.onMessage = (m) => {
  if (!m.mine) void showChat(true);
};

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
  setLang(payload === "en" ? "en" : "tr");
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
  const name = d?.name || session.peer_name || d?.remote_name || "";
  $("#hb-peer").textContent = name ? barName(name) : session.peer.slice(0, 5) + "…";
  $("#hb-peer").title = name ? `${name}
${session.peer}` : session.peer;
  render();
  // Messages may have come before this window was listening.
  await chat.load();
}
void init();
