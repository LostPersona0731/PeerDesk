// Shared by the main window (main.ts) and the other side's screen (screen.ts).

import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { t } from "./i18n";
import { icon } from "./icons";

const win = getCurrentWindow();

export interface Permissions {
  view: boolean;
  control: boolean;
  file_transfer: boolean;
  clipboard: boolean;
  audio: boolean;
}

export const $ = <T extends HTMLElement = HTMLElement>(sel: string) => document.querySelector<T>(sel)!;

export function toast(text: string, ms = 3500) {
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = text;
  $("#toasts").append(el);
  setTimeout(() => el.remove(), ms);
}

export function fmtBytes(n: number) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
}

/** IDs are 64 characters; show the start and end, like a fingerprint. */
export function shortId(id: string) {
  return id.length > 16 ? `${id.slice(0, 6)}…${id.slice(-6)}` : id;
}

export type SystemKeys = "remote" | "local" | "fullscreen";
/** Where Windows shortcuts act when controlling; anything unknown is the default. */
export function systemKeysMode(settings: { system_keys: string }): SystemKeys {
  const m = settings.system_keys;
  return m === "fullscreen" || m === "local" ? m : "remote";
}

// ----- minimize, maximize, close -----

/** Which of maximize and restore the button does now, and its text. */
export async function syncWindowButtons() {
  const max = await win.isMaximized().catch(() => false);
  for (const b of document.querySelectorAll<HTMLElement>(".wc-max")) {
    b.innerHTML = icon(max ? "win-restore" : "win-max", 13);
    b.title = t(max ? "win.restore" : "win.maximize");
  }
}

export function initWindowButtons() {
  for (const b of document.querySelectorAll<HTMLElement>(".wc-min")) b.onclick = () => win.minimize();
  for (const b of document.querySelectorAll<HTMLElement>(".wc-max")) b.onclick = () => win.toggleMaximize();
  for (const b of document.querySelectorAll<HTMLElement>(".wc-close")) b.onclick = () => win.close();
  void win.onResized(syncWindowButtons);
  void syncWindowButtons();
}

// ----- files dropped on the window go to the other side -----

export function acceptDrops(allowed: () => boolean) {
  void getCurrentWebview().onDragDropEvent(async (e) => {
    const canSend = allowed();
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
        // How `BadName` in names.rs reads.
        const bad = String(err).match(/^bad file name: (.*)$/s);
        if (bad) toast(t("file.badName", { name: bad[1] }), 8000);
        else toast(t("file.sendFailed", { e: String(err) }));
      }
    }
  });
}
