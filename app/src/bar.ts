// Small always-on-top bar on the shared side while someone is connected:
// who it is, what they may do (switch live), disconnect.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { hydrateIcons } from "./icons";
import { barName } from "./names";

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

const PERM_NAMES: Record<string, string> = {
  control: "Fare ve klavye",
  file_transfer: "Dosya aktarımı",
  clipboard: "Kopyala / yapıştır",
  audio: "Ses",
};
type Live = "control" | "file_transfer" | "clipboard" | "audio";

const $ = (sel: string) => document.querySelector<HTMLElement>(sel)!;
hydrateIcons();

let session: SessionInfo | null = null;
let watching = false;
let local = false;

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
    el.title = !asked
      ? `${PERM_NAMES[k]}: istenmedi`
      : on
        ? `${PERM_NAMES[k]} açık. Kapatmak için tıkla.`
        : `${PERM_NAMES[k]} kapalı. Açmak için tıkla.`;
  }
  $("#hb-dot").classList.toggle("on", watching);
  $("#hb-tab-dot").classList.toggle("on", watching);
  $("#hb-state").textContent = local
    ? "fareyi sen kullanıyorsun"
    : !watching
      ? "bağlı"
      : session.granted.control
        ? "ekranını görüyor, kontrol edebilir"
        : "ekranını görüyor";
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

// Tuck the bar away to a small tab at the bottom of the screen and back.
async function collapse(on: boolean) {
  try {
    await invoke("set_bar_collapsed", { collapsed: on });
  } catch (e) {
    return console.warn(e);
  }
  $(".host-bar").hidden = on;
  $("#hb-tab").hidden = !on;
}
$("#hb-hide").onclick = () => collapse(true);
$("#hb-tab").onclick = () => collapse(false);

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

async function init() {
  session = await invoke<SessionInfo | null>("session_info");
  if (!session) return;
  const settings = await invoke<{ devices: { id: string; name: string; remote_name: string }[] }>("get_settings");
  const d = settings.devices.find((d) => d.id === session!.peer);
  const name = d?.name || session.peer_name || d?.remote_name || "";
  $("#hb-peer").textContent = name ? barName(name) : session.peer.slice(0, 5) + "…";
  $("#hb-peer").title = name ? `${name}
${session.peer}` : session.peer;
  render();
}
void init();
