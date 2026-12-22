// The connection history page: every session and connection request, newest
// first, each opening up to what happened in it. The Rust side keeps it
// (history.rs); nothing is recorded while incognito.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { locale, t, type Key } from "./i18n";
import { icon } from "./icons";

interface Perms {
  view: boolean;
  control: boolean;
  file_transfer: boolean;
  clipboard: boolean;
  audio: boolean;
}
interface HFile {
  name: string;
  size: number;
  /** Received: where it was saved. */
  path?: string;
}
type FileState = "offered" | "accepted" | "done" | "declined" | "cancelled" | "failed" | "interrupted";
type HEvent = { at: number } & (
  | { kind: "permissions"; granted: Perms }
  | { kind: "screenshot" }
  | { kind: "recording" }
  | {
      kind: "files";
      dir: "in" | "out";
      files: HFile[];
      more: number;
      total: number;
      state: FileState;
      folder?: string;
    }
);
interface Entry {
  id: number;
  role: "host" | "viewer";
  peer: string;
  peer_name: string;
  outcome: "session" | "declined" | "missed" | "failed";
  started: number;
  /** 0 while it runs, or when PeerDesk stopped first. */
  ended: number;
  reason: string;
  requested: Perms;
  granted: Perms;
  unattended: boolean;
  events: HEvent[];
}
interface Page {
  entries: Entry[];
  more: boolean;
}

/** What main.ts lends this page. */
export interface Helpers {
  nameOf(id: string, announced?: string | null): string;
  fmtBytes(n: number): string;
  ago(secs: number): string;
  toast(text: string, ms?: number): void;
  confirm(title: string, text: string, ok: string): Promise<boolean>;
  errorText(code: string): string | undefined;
  closeSide(): void;
  /** The session running now, if any. */
  current(): { peer: string; role: string } | null;
}

const $ = <T extends HTMLElement = HTMLElement>(sel: string) => document.querySelector<T>(sel)!;
const PAGE = 100;
const PERMS: [keyof Perms, Key][] = [
  ["view", "hist.view"],
  ["control", "perm.control"],
  ["file_transfer", "perm.files"],
  ["clipboard", "perm.clipboard"],
  ["audio", "perm.audio"],
];

let h: Helpers;
let shown = PAGE;

const dlg = () => $<HTMLDialogElement>("#history-dlg");

function permList(p: Perms) {
  const on = PERMS.filter(([k]) => p[k]).map(([, key]) => t(key));
  return on.length ? on.join(", ") : t("hist.nothing");
}

/** "14:05" today, "3 Dec 14:05" this year, with the year before that. */
function stamp(secs: number) {
  const d = new Date(secs * 1000);
  const now = new Date();
  const time = d.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
  if (d.toDateString() === now.toDateString()) return time;
  const date = d.toLocaleDateString(locale(), {
    day: "numeric",
    month: "short",
    ...(d.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  });
  return `${date} ${time}`;
}

function duration(secs: number) {
  if (secs < 60) return t("hist.seconds", { n: Math.max(0, secs) });
  const m = Math.round(secs / 60);
  return m < 60 ? t("hist.minutes", { n: m }) : t("hist.hours", { h: Math.floor(m / 60), m: m % 60 });
}

const isLive = (e: Entry) => {
  const c = h.current();
  return e.ended === 0 && !!c && c.peer === e.peer && c.role === e.role;
};

/** The line under the name: what happened, briefly. */
function summary(e: Entry) {
  switch (e.outcome) {
    case "declined":
      return t(e.role === "host" ? "hist.youDeclined" : "hist.theyDeclined");
    case "missed":
      return t("hist.missed");
    case "failed":
      return `${t("hist.failed")}: ${h.errorText(e.reason) ?? t("hist.unreachable")}`;
  }
  const who = t(e.role === "host" ? "hist.in" : "hist.out");
  if (isLive(e)) return `${who} · ${t("hist.live")}`;
  if (!e.ended) return `${who} · ${t("hist.cut")}`;
  return `${who} · ${duration(e.ended - e.started)}`;
}

function endReason(e: Entry) {
  if (e.reason === "disconnected") return t("hist.endedYou");
  if (e.reason === "peer disconnected") return t("hist.endedPeer");
  if (e.reason === "reversed") return t("hist.endedReversed");
  return t("hist.endedLost", { reason: e.reason });
}

const FILE_STATE: Record<FileState, Key | [Key, Key]> = {
  offered: "hist.fOffered",
  accepted: "hist.fAccepted",
  // [received, sent]
  done: ["hist.fSaved", "hist.fDelivered"],
  declined: ["hist.fDeclinedByYou", "hist.fDeclinedByThem"],
  cancelled: "hist.fCancelled",
  failed: "hist.fFailed",
  interrupted: "hist.fInterrupted",
};

function fileState(state: FileState, dir: "in" | "out") {
  const k = FILE_STATE[state];
  return t(Array.isArray(k) ? k[dir === "in" ? 0 : 1] : k);
}

function line(label: string, value: string, cls = "") {
  const div = document.createElement("div");
  div.className = `h-line ${cls}`;
  const b = document.createElement("b");
  b.textContent = label;
  div.append(b, document.createTextNode(" " + value));
  return div;
}

function filesBlock(ev: Extract<HEvent, { kind: "files" }>) {
  const wrap = document.createElement("div");
  wrap.className = "h-line";
  const count = ev.files.length + ev.more;
  const what = count === 1 && ev.files[0] ? ev.files[0].name : t("file.count", { n: count });
  const head = document.createElement("div");
  const b = document.createElement("b");
  b.textContent = `${stamp(ev.at)} · ${t(ev.dir === "in" ? "hist.received" : "hist.sent")}:`;
  head.append(b, document.createTextNode(` ${what} (${h.fmtBytes(ev.total)}), ${fileState(ev.state, ev.dir)}`));
  wrap.append(head);
  // Each file with its size, and where a received one was saved.
  const list = document.createElement("ul");
  list.className = "h-files";
  for (const f of ev.files) {
    if (count === 1 && !f.path) break;
    const li = document.createElement("li");
    li.textContent = count === 1 ? "" : `${f.name} (${h.fmtBytes(f.size)})`;
    if (f.path) {
      const p = document.createElement("div");
      p.className = "h-path";
      p.textContent = `${t("hist.savedAs")}: ${f.path}`;
      li.append(p);
    }
    list.append(li);
  }
  if (ev.more) {
    const li = document.createElement("li");
    li.textContent = t("hist.moreFiles", { n: ev.more });
    list.append(li);
  }
  if (list.childElementCount) wrap.append(list);
  // The folder only when something went (or is going) there.
  const landed = ev.state === "accepted" || ev.state === "done";
  if (ev.dir === "in" && ev.folder && landed && !ev.files.some((f) => f.path)) {
    const p = document.createElement("div");
    p.className = "h-path";
    p.textContent = t("hist.folder", { dir: ev.folder });
    wrap.append(p);
  }
  return wrap;
}

function details(e: Entry) {
  const box = document.createElement("div");
  box.className = "h-detail";
  const name = h.nameOf(e.peer, e.peer_name || null);
  box.append(line(`${t("hist.device")}:`, name));
  const id = document.createElement("code");
  id.textContent = e.peer;
  box.append(id);
  if (e.outcome !== "session") {
    box.append(line(`${t("hist.at")}:`, stamp(e.started)));
    if (e.role === "host") box.append(line(`${t("hist.asked")}:`, permList(e.requested)));
    return box;
  }
  box.append(line(`${t("hist.started")}:`, stamp(e.started)));
  if (e.ended) box.append(line(`${t("hist.endedAt")}:`, `${stamp(e.ended)} (${duration(e.ended - e.started)})`));
  box.append(line(`${t("hist.granted")}:`, permList(e.granted)));
  if (e.unattended) box.append(line("", t("hist.unattended"), "note"));
  for (const ev of e.events) {
    if (ev.kind === "permissions") {
      box.append(line(`${stamp(ev.at)} ·`, t("hist.permsChanged", { list: permList(ev.granted) })));
    } else if (ev.kind === "screenshot" || ev.kind === "recording") {
      box.append(line(`${stamp(ev.at)} ·`, t(ev.kind === "screenshot" ? "hist.screenshot" : "hist.recording")));
    } else {
      box.append(filesBlock(ev));
    }
  }
  if (e.ended) box.append(line(`${t("hist.reason")}:`, endReason(e)));
  return box;
}

function item(e: Entry, open: boolean) {
  const li = document.createElement("li");
  li.className = `${e.role === "host" ? "in" : "out"} ${e.outcome === "session" ? "" : "off"}`;
  li.dataset.id = String(e.id);
  const d = document.createElement("details");
  d.open = open;
  const s = document.createElement("summary");
  s.innerHTML = `<span class="h-ic">${icon(e.outcome === "session" ? "arrow" : "x", 16)}</span><span class="h-main"><strong></strong><small></small></span><span class="h-when"></span>`;
  s.querySelector("strong")!.textContent = h.nameOf(e.peer, e.peer_name || null);
  s.querySelector("small")!.textContent = summary(e);
  s.querySelector(".h-when")!.textContent = stamp(e.started);
  d.append(s);
  // Built when first opened: a long history stays quick.
  const fill = () => {
    if (!d.querySelector(".h-detail")) d.append(details(e));
  };
  if (open) fill();
  d.addEventListener("toggle", fill);
  li.append(d);
  return li;
}

async function load(limit: number) {
  const page = await invoke<Page>("get_history", { limit, before: null });
  const list = $("#hd-list");
  const open = new Set([...list.querySelectorAll<HTMLElement>("li[data-id]")].filter((li) => li.querySelector("details")?.open).map((li) => li.dataset.id));
  list.replaceChildren(...page.entries.map((e) => item(e, open.has(String(e.id)))));
  $("#hd-empty").hidden = page.entries.length > 0;
  $("#hd-more").hidden = !page.more;
  $<HTMLButtonElement>("#hd-clear").disabled = page.entries.length === 0;
}

/** The sidebar row: the last entry, briefly. */
export async function renderHistoryRow() {
  const page = await invoke<Page>("get_history", { limit: 1, before: null }).catch(() => null);
  const last = page?.entries[0];
  $("#history-text").textContent = last
    ? t("hist.last", { name: h.nameOf(last.peer, last.peer_name || null), ago: h.ago(last.started) })
    : t("hist.none");
}

export function initHistory(helpers: Helpers) {
  h = helpers;
  $("#open-history").onclick = async () => {
    h.closeSide();
    shown = PAGE;
    await load(shown);
    dlg().showModal();
  };
  $("#hd-close").onclick = () => dlg().close();
  dlg().addEventListener("click", (e) => {
    if (e.target === dlg()) dlg().close();
  });
  $("#hd-more").onclick = () => {
    shown += PAGE;
    void load(shown);
  };
  $("#hd-clear").onclick = async () => {
    dlg().close();
    const ok = await h.confirm(t("hist.clearTitle"), t("hist.clearText"), t("hist.clearOk"));
    if (ok) {
      await invoke("clear_history");
      h.toast(t("hist.cleared"));
    } else {
      dlg().showModal();
    }
  };
  listen("history-changed", () => {
    void renderHistoryRow();
    if (dlg().open) void load(shown);
  });
  void renderHistoryRow();
}
