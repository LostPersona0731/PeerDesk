// Chat with the other side: the viewer's side panel and the box under the
// host bar use the same list and input. Messages are plain text, put in with
// textContent: nothing in them becomes markup or a link.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { locale, t } from "./i18n";

export interface ChatMessage {
  /** Counts up from 0 in each session. */
  id: number;
  /** We sent it. */
  mine: boolean;
  text: string;
  /** Unix time in milliseconds. */
  at: number;
}

/** The longest message the other side shows (`MAX_CHAT` in peerdesk-proto). */
const MAX_CHAT = 2000;

/**
 * One chat box: `root` holds a `.chat-list`, a `.chat-empty` note, a
 * `textarea`, a `.chat-send` button and a `.chat-error` line.
 */
export class ChatBox {
  /** A message is on the list; `fresh` when it just came, not from loading. */
  onMessage: (m: ChatMessage, fresh: boolean) => void = () => {};
  /** Escape in the input. */
  onEscape: () => void = () => {};

  private list: HTMLElement;
  private empty: HTMLElement;
  private input: HTMLTextAreaElement;
  private error: HTMLElement;
  /** Ids on the list: a message both loaded and heard as an event shows once. */
  private shown = new Set<number>();
  private sending = false;
  private errorTimer = 0;

  constructor(root: HTMLElement) {
    this.list = root.querySelector(".chat-list")!;
    this.empty = root.querySelector(".chat-empty")!;
    this.input = root.querySelector("textarea")!;
    this.error = root.querySelector(".chat-error")!;
    this.input.maxLength = MAX_CHAT;
    this.input.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        void this.send();
      } else if (e.key === "Escape") {
        e.preventDefault();
        this.onEscape();
      }
    });
    this.input.addEventListener("input", () => this.fitInput());
    root.querySelector<HTMLButtonElement>(".chat-send")!.onclick = () => void this.send();
    void listen<ChatMessage>("chat", ({ payload }) => this.add(payload, true));
  }

  /** Empty for a new session: nothing typed, nothing shown. */
  clear() {
    this.shown.clear();
    this.list.replaceChildren();
    this.input.value = "";
    this.fitInput();
    this.showError("");
    this.empty.hidden = false;
  }

  /**
   * Show what the session has so far (a window opened during it). Messages
   * heard meanwhile stay; each goes in its place by id.
   */
  async load() {
    try {
      for (const m of await invoke<ChatMessage[]>("chat_log")) this.add(m, false);
    } catch (e) {
      console.warn("chat log", e);
    }
  }

  focus() {
    this.input.focus();
  }

  scrollToEnd() {
    this.list.scrollTop = this.list.scrollHeight;
  }

  private add(m: ChatMessage, fresh: boolean) {
    if (this.shown.has(m.id)) return;
    this.shown.add(m.id);
    // Keep the view where it is if the person scrolled up to read.
    const atEnd = this.list.scrollHeight - this.list.scrollTop - this.list.clientHeight < 40;
    const li = document.createElement("li");
    li.className = m.mine ? "chat-msg mine" : "chat-msg";
    li.dataset.id = String(m.id);
    const text = document.createElement("div");
    text.className = "chat-text";
    text.textContent = m.text;
    const time = document.createElement("time");
    time.className = "chat-time";
    const at = new Date(m.at);
    time.dateTime = at.toISOString();
    time.textContent = at.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
    li.append(text, time);
    // Loaded late: before the newer ones already shown.
    const newer = [...this.list.children].find((el) => Number((el as HTMLElement).dataset.id) > m.id);
    this.list.insertBefore(li, newer ?? null);
    this.empty.hidden = true;
    if (atEnd || m.mine) this.scrollToEnd();
    this.onMessage(m, fresh);
  }

  private async send() {
    const text = this.input.value.trim();
    if (!text || this.sending) return;
    this.sending = true;
    try {
      await invoke("send_chat", { text });
      this.input.value = "";
      this.fitInput();
      this.showError("");
    } catch (e) {
      // What was typed stays, to send again.
      this.showError(t("chat.sendFailed", { e: String(e) }));
    } finally {
      this.sending = false;
    }
  }

  private showError(text: string) {
    clearTimeout(this.errorTimer);
    this.error.textContent = text;
    this.error.hidden = !text;
    if (text) this.errorTimer = window.setTimeout(() => (this.error.hidden = true), 6000);
  }

  /** The input grows with what is typed, up to a few lines. */
  private fitInput() {
    const s = this.input.style;
    s.height = "auto";
    s.height = `${Math.min(this.input.scrollHeight + 2, 120)}px`;
  }
}

/** A message on one short line, for a notice. */
export function preview(text: string, max = 80) {
  const one = text.replace(/\s+/g, " ").trim();
  const chars = [...one];
  return chars.length > max ? `${chars.slice(0, max).join("").trimEnd()}…` : one;
}
