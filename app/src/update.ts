// Checks for a new version at start-up and installs it on request.

import { relaunch } from "@tauri-apps/plugin-process";
import { check, type Update } from "@tauri-apps/plugin-updater";

const $ = (sel: string) => document.querySelector<HTMLElement>(sel)!;

/** `busy`: true while a connection is open; the update waits until it ends. */
export async function checkForUpdate(busy: () => boolean) {
  let update: Update | null;
  try {
    update = await check();
  } catch (e) {
    // Offline or the release server is unreachable: try again next start.
    console.warn("update check", e);
    return;
  }
  if (!update) return;

  const bar = $("#update-bar");
  const text = $("#ub-text");
  const install = $("#ub-install") as HTMLButtonElement;
  text.textContent = `Yeni sürüm var: ${update.version}`;
  bar.hidden = false;
  $("#ub-later").onclick = () => (bar.hidden = true);

  install.onclick = async () => {
    if (busy()) {
      text.textContent = "Önce bağlantıyı kapat, sonra güncelle.";
      return;
    }
    install.disabled = true;
    let total = 0;
    let done = 0;
    try {
      await update.downloadAndInstall((ev) => {
        if (ev.event === "Started") total = ev.data.contentLength ?? 0;
        if (ev.event === "Progress") {
          done += ev.data.chunkLength;
          text.textContent = total ? `İndiriliyor… %${Math.floor((done / total) * 100)}` : "İndiriliyor…";
        }
        if (ev.event === "Finished") text.textContent = "Kuruluyor…";
      });
      await relaunch();
    } catch (e) {
      text.textContent = `Güncellenemedi: ${e}`;
      install.disabled = false;
    }
  };
}
