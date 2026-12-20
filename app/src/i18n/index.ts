// The texts of the UI live in one file per language under keys: the code asks
// for one with `t("home.connect")`, the HTML marks where one goes with
// `data-i18n="home.connect"` (see `applyI18n`). Another language is another
// file like en.ts and a line in `LANGS`, plus a row in the Rust side's i18n.rs.

import { ar } from "./ar";
import { de } from "./de";
import { en } from "./en";
import { es } from "./es";
import { fr } from "./fr";
import { hi } from "./hi";
import { id } from "./id";
import { it } from "./it";
import { ja } from "./ja";
import { ko } from "./ko";
import { pt } from "./pt";
import { ru } from "./ru";
import { tr } from "./tr";
import { zh } from "./zh";

export type Vars = Record<string, string | number>;
export type Entry = string | ((v: Vars) => string);
export type Key = keyof typeof tr;
/** Every key with its text. */
export type Texts = Record<Key, Entry>;

/** The languages: own name, locale for dates and times, texts. */
export const LANGS = {
  tr: { name: "Türkçe", locale: "tr-TR", texts: tr },
  en: { name: "English", locale: "en-GB", texts: en },
  es: { name: "Español", locale: "es-ES", texts: es },
  fr: { name: "Français", locale: "fr-FR", texts: fr },
  de: { name: "Deutsch", locale: "de-DE", texts: de },
  it: { name: "Italiano", locale: "it-IT", texts: it },
  pt: { name: "Português (Brasil)", locale: "pt-BR", texts: pt },
  ru: { name: "Русский", locale: "ru-RU", texts: ru },
  zh: { name: "简体中文", locale: "zh-CN", texts: zh },
  ja: { name: "日本語", locale: "ja-JP", texts: ja },
  ko: { name: "한국어", locale: "ko-KR", texts: ko },
  // Latin digits, like the ones in the texts around them.
  ar: { name: "العربية", locale: "ar-u-nu-latn", texts: ar },
  hi: { name: "हिन्दी", locale: "hi-IN", texts: hi },
  id: { name: "Bahasa Indonesia", locale: "id-ID", texts: id },
} satisfies Record<string, { name: string; locale: string; texts: Texts }>;

export type Lang = keyof typeof LANGS;

/** Written from right to left. */
const RTL: Lang[] = ["ar"];

let current: Lang = "tr";

export const lang = (): Lang => current;

/** Locale for dates and times. */
export const locale = () => LANGS[current].locale;

export const isLang = (s: string | null): s is Lang => s !== null && Object.hasOwn(LANGS, s);

export const isKey = (s: string): s is Key => Object.hasOwn(tr, s);

/** The text of `key` in the language in use, its `{name}` places filled from `vars`. */
export function t(key: Key, vars: Vars = {}): string {
  const entry: Entry = LANGS[current].texts[key];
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

/** The language for the setting ("auto" or a code), given the system's. */
export function pickLang(setting: string, system: string): Lang {
  return isLang(setting) ? setting : isLang(system) ? system : "en";
}

const STORE = "lang";

/** Switch the language: the page's texts change, and the next start begins in it. */
export function setLang(l: Lang) {
  current = l;
  localStorage.setItem(STORE, l);
  document.documentElement.lang = l;
  document.documentElement.dir = RTL.includes(l) ? "rtl" : "ltr";
  applyI18n();
}

/** Start in the language of the last run, until the settings tell. */
export function initLang() {
  const last = localStorage.getItem(STORE);
  setLang(isLang(last) ? last : "tr");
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
