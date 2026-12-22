// File transfers as a list: main.ts keeps them, screen.ts shows this connection's.

import { invoke } from "@tauri-apps/api/core";
import { fmtBytes, toast } from "./common";
import { locale, t, tSaved } from "./i18n";
import { icon } from "./icons";

export interface Transfer {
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

export function transferName(x: Transfer) {
  return x.files ? t("file.count", { n: x.files }) : x.name;
}

function when(ms: number) {
  const d = new Date(ms);
  const today = new Date().toDateString() === d.toDateString();
  const time = d.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
  return today ? time : `${d.toLocaleDateString(locale(), { day: "numeric", month: "short" })} ${time}`;
}

/** `live`: may still be stopped; `nameOf`: also say who it was with, how much and when. */
export function renderTransferList(
  list: HTMLElement,
  items: Transfer[],
  live: (x: Transfer) => boolean,
  nameOf?: (id: string) => string,
) {
  list.replaceChildren();
  for (const x of [...items].reverse()) {
    const li = document.createElement("li");
    li.className = x.state;
    const pct = x.state === "done" ? 100 : x.total ? Math.floor((x.done / x.total) * 100) : 0;
    const stoppable = (x.state === "active" || x.state === "waiting") && x.id !== undefined && live(x);
    li.innerHTML = `<div class="t-top">${icon(x.dir === "in" ? "download" : "transfer", 16)}<span class="t-name"></span><span class="t-note"></span>${
      stoppable ? `<button class="icon-btn t-cancel" title="${t("file.cancel")}">${icon("x", 14)}</button>` : ""
    }</div>${
      nameOf ? '<div class="t-meta"></div>' : ""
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
    if (nameOf) {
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
