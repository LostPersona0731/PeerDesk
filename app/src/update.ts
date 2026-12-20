// Checks for a new version at start-up, or when "Check for updates" on the
// About page is pressed, and asks to install it, listing what is new (the
// release notes, one item per line; see `noteItems`). Only with "Update
// automatically" off, or in a copy that does not update itself; otherwise
// autoupdate.rs does it in the background.

import { getVersion } from "@tauri-apps/api/app";
import { relaunch } from "@tauri-apps/plugin-process";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { lang, t } from "./i18n";

const $ = (sel: string) => document.querySelector<HTMLElement>(sel)!;

/**
 * Release notes as short bullet points. latest.json carries both languages:
 * the Turkish items as "- " lines, the English ones below them as "> " lines,
 * which versions before the languages skip. Other UI languages get the English ones, Turkish if there are none.
 */
export function noteItems(body: string | undefined): string[] {
  const lines = (body ?? "").split(/\r?\n/).map((l) => l.trim());
  const items = (mark: RegExp) => lines.filter((l) => mark.test(l)).map((l) => l.replace(mark, ""));
  const en = lang() !== "tr" ? items(/^>\s+/) : [];
  return (en.length ? en : items(/^[-*•]\s+/))
    .map((l) => l.replace(/\*\*(.+?)\*\*/g, "$1").replace(/`(.+?)`/g, "$1"))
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

/**
 * After an update: what this version brought. `auto`: PeerDesk updated
 * itself (autoupdate.rs), so say so and where to turn it off. Resolves when
 * closed.
 */
export function showWhatsNew(version: string, notes: string[], auto = false) {
  const dlg = $("#update-dlg") as HTMLDialogElement;
  $("#up-title").textContent = t("up.installed", { v: version });
  $("#up-sub").textContent = t(auto ? "up.autoBrings" : "up.brings");
  $("#up-hint").textContent = t("up.autoHint");
  $("#up-hint").hidden = !auto;
  fillNotes(notes);
  $("#up-progress").hidden = true;
  $("#up-error").hidden = true;
  $("#up-install").hidden = true;
  const ok = $("#up-later") as HTMLButtonElement;
  ok.textContent = t("common.ok");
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

/** "Check for updates" asked already; the start-up question would repeat it. */
let asked = false;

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
  const found = update;
  const current = await getVersion().catch(() => "");
  // Never on top of a question or an open connection.
  const show = () => {
    if (asked) return;
    if (busy() || document.querySelector("dialog[open]")) return setTimeout(show, 2000);
    ask(found, current, busy);
  };
  show();
}

/**
 * "Check for updates" on the About page, while this copy does not update
 * itself: asks about a newer version at once, over Settings. Resolves with
 * that version, or null when this is the latest; rejects when the release
 * server cannot be reached.
 */
export async function checkNow(busy: () => boolean): Promise<string | null> {
  // Not `check({ timeout })`: the update would keep that limit for its download.
  const update = await Promise.race([
    check(),
    new Promise<never>((_, fail) => setTimeout(() => fail(t("set.noAnswer")), 30_000)),
  ]);
  if (!update) return null;
  asked = true;
  ask(update, await getVersion().catch(() => ""), busy);
  return update.version;
}

/** Ask whether to install `update` now; `current`: this version. */
function ask(update: Update, current: string, busy: () => boolean) {
  const dlg = $("#update-dlg") as HTMLDialogElement;
  const install = $("#up-install") as HTMLButtonElement;
  const later = $("#up-later") as HTMLButtonElement;
  $("#up-title").textContent = t("up.available");
  $("#up-hint").hidden = true;
  install.hidden = false;
  later.textContent = t("up.later");
  later.className = "ghost";
  dlg.oncancel = null;
  $("#up-sub").textContent = current
    ? t("up.ready", { v: update.version, c: current })
    : t("up.readyShort", { v: update.version });

  fillNotes(noteItems(update.body));

  const err = $("#up-error");
  later.onclick = () => dlg.close();
  install.onclick = async () => {
    err.hidden = true;
    if (busy()) {
      err.textContent = t("up.closeConnectionFirst");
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
          status.textContent = total ? t("up.downloadingPct", { pct }) : t("up.downloading");
        }
        if (ev.event === "Finished") {
          bar.style.width = "100%";
          status.textContent = t("up.installing");
        }
      });
      await relaunch();
    } catch (e) {
      err.textContent = t("up.failed", { e: String(e) });
      err.hidden = false;
      $("#up-progress").hidden = true;
      install.disabled = false;
      later.disabled = false;
    }
  };
  if (!dlg.open) dlg.showModal();
}
