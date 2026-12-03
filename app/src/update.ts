// Checks for a new version at start-up and asks to install it, listing
// what is new (the release notes, one item per "- " line).

import { getVersion } from "@tauri-apps/api/app";
import { relaunch } from "@tauri-apps/plugin-process";
import { check, type Update } from "@tauri-apps/plugin-updater";

const $ = (sel: string) => document.querySelector<HTMLElement>(sel)!;

/** Release notes as short bullet points; headings and blank lines dropped. */
export function noteItems(body: string | undefined): string[] {
  return (body ?? "")
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => /^[-*•]\s+/.test(l))
    .map((l) => l.replace(/^[-*•]\s+/, "").replace(/\*\*(.+?)\*\*/g, "$1").replace(/`(.+?)`/g, "$1"))
    .slice(0, 12);
}

function fillNotes(items: string[]) {
  const list = $("#up-notes");
  list.replaceChildren();
  for (const text of items) {
    const li = document.createElement("li");
    li.textContent = text;
    list.append(li);
  }
  $("#up-notes-head").hidden = items.length === 0;
  list.hidden = items.length === 0;
}

/** After an update: what this version brought. Resolves when closed. */
export function showWhatsNew(version: string, notes: string[]) {
  const dlg = $("#update-dlg") as HTMLDialogElement;
  $("#up-title").textContent = `PeerDesk ${version} kuruldu`;
  $("#up-sub").textContent = "Bu güncellemeyle gelenler:";
  fillNotes(notes);
  $("#up-progress").hidden = true;
  $("#up-error").hidden = true;
  $("#up-install").hidden = true;
  const ok = $("#up-later") as HTMLButtonElement;
  ok.textContent = "Tamam";
  ok.className = "primary";
  return new Promise<void>((resolve) => {
    const done = () => {
      dlg.close();
      resolve();
    };
    ok.onclick = done;
    dlg.oncancel = (e) => {
      e.preventDefault();
      done();
    };
    dlg.showModal();
  });
}

/** `busy`: true while a connection is open; installing waits until it ends. */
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

  const dlg = $("#update-dlg") as HTMLDialogElement;
  const install = $("#up-install") as HTMLButtonElement;
  const later = $("#up-later") as HTMLButtonElement;
  const current = await getVersion().catch(() => "");
  $("#up-title").textContent = "Güncelleme geldi";
  install.hidden = false;
  later.textContent = "Sonra";
  later.className = "ghost";
  dlg.oncancel = null;
  $("#up-sub").textContent = current
    ? `PeerDesk ${update.version} hazır. Şu an ${current} kullanıyorsun.`
    : `PeerDesk ${update.version} hazır.`;

  fillNotes(noteItems(update.body));

  const err = $("#up-error");
  later.onclick = () => dlg.close();
  install.onclick = async () => {
    err.hidden = true;
    if (busy()) {
      err.textContent = "Önce bağlantıyı kapat, sonra güncelle.";
      err.hidden = false;
      return;
    }
    install.disabled = true;
    later.disabled = true;
    $("#up-progress").hidden = false;
    const status = $("#up-status");
    const bar = $("#up-bar");
    let total = 0;
    let done = 0;
    try {
      await update.downloadAndInstall((ev) => {
        if (ev.event === "Started") total = ev.data.contentLength ?? 0;
        if (ev.event === "Progress") {
          done += ev.data.chunkLength;
          const pct = total ? Math.floor((done / total) * 100) : 0;
          bar.style.width = `${pct}%`;
          status.textContent = total ? `İndiriliyor… %${pct}` : "İndiriliyor…";
        }
        if (ev.event === "Finished") {
          bar.style.width = "100%";
          status.textContent = "Kuruluyor, uygulama yeniden açılacak…";
        }
      });
      await relaunch();
    } catch (e) {
      err.textContent = `Güncellenemedi: ${e}`;
      err.hidden = false;
      $("#up-progress").hidden = true;
      install.disabled = false;
      later.disabled = false;
    }
  };
  // Never on top of a question or an open connection.
  const show = () => {
    if (busy() || document.querySelector("dialog[open]")) return setTimeout(show, 2000);
    dlg.showModal();
  };
  show();
}
