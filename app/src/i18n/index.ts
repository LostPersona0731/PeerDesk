// The UI speaks Turkish or English. The texts live in tr.ts and en.ts under
// keys: the code asks for one with `t("home.connect")`, the HTML marks where
// one goes with `data-i18n="home.connect"` (see `applyI18n`). Another
// language is another file like en.ts, plus an arm in the Rust side's i18n.rs.

import { en } from "./en";
import { tr } from "./tr";

export type Vars = Record<string, string | number>;
export type Entry = string | ((v: Vars) => string);
export type Key = keyof typeof tr;
export type Lang = "tr" | "en";

const TEXTS: Record<Lang, Record<Key, Entry>> = { tr, en };

let current: Lang = "tr";

export const lang = (): Lang => current;

/** Locale for dates and times. */
export const locale = () => (current === "en" ? "en-GB" : "tr-TR");

export const isKey = (s: string): s is Key => Object.hasOwn(tr, s);

/** The text of `key` in the language in use, its `{name}` places filled from `vars`. */
export function t(key: Key, vars: Vars = {}): string {
  const entry = TEXTS[current][key];
  const s = typeof entry === "function" ? entry(vars) : entry;
  return s.replace(/\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m));
}

/**
 * A text saved earlier, like a transfer's note: a key, or the Turkish text
 * itself from the versions before languages.
 */
export function tSaved(s: string): string {
  if (isKey(s)) return t(s);
  const key = (Object.keys(tr) as Key[]).find((k) => tr[k] === s);
  return key ? t(key) : s;
}

/** The language for the setting ("auto", "tr" or "en"), given the system's. */
export function pickLang(setting: string, system: string): Lang {
  const l = setting === "tr" || setting === "en" ? setting : system;
  return l === "en" ? "en" : "tr";
}

const STORE = "lang";

/** Switch the language: the page's texts change, and the next start begins in it. */
export function setLang(l: Lang) {
  current = l;
  localStorage.setItem(STORE, l);
  document.documentElement.lang = l;
  applyI18n();
}

/** Start in the language of the last run, until the settings tell. */
export function initLang() {
  setLang(localStorage.getItem(STORE) === "en" ? "en" : "tr");
}

/**
 * Put the fixed texts into the page: `data-i18n="key"` is an element's text,
 * `data-i18n-title` and `data-i18n-placeholder` are those attributes.
 */
export function applyI18n(root: ParentNode = document) {
  for (const el of root.querySelectorAll<HTMLElement>("[data-i18n]")) {
    el.textContent = text(el.dataset.i18n!);
  }
  for (const a of ["title", "placeholder"]) {
    for (const el of root.querySelectorAll(`[data-i18n-${a}]`)) {
      el.setAttribute(a, text(el.getAttribute(`data-i18n-${a}`)!));
    }
  }
}

function text(key: string): string {
  if (isKey(key)) return t(key);
  console.warn(`i18n: unknown key "${key}"`);
  return key;
}
