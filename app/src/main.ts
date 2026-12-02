import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, UserAttentionType } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { Viewer } from "./viewer";

// ----- types (mirror the Rust side) -----

interface Permissions {
  view: boolean;
  control: boolean;
  file_transfer: boolean;
  clipboard: boolean;
}
interface Contact {
  id: string;
  name: string;
}
interface Settings {
  relay_url: string;
  private_mode: boolean;
  require_password: boolean;
  prefer_gpu: boolean;
  audio: boolean;
  upload_limit_mbps: number;
  downloads_dir: string;
  contacts: Contact[];
}
interface NodeInfo {
  id: string;
  online: boolean;
  require_password: boolean;
  one_time_password: string | null;
  has_permanent_password: boolean;
}
interface SessionInfo {
  role: "viewer" | "host";
  peer: string;
  granted: Permissions;
}
interface MonitorDesc {
  index: number;
  name: string;
  width: number;
  height: number;
}
interface ScreenInfo {
  width: number;
  height: number;
  source_width: number;
  source_height: number;
  max_fps: number;
  bitrate_kbps: number;
  encoder: string;
  audio: boolean;
  monitor: number;
  monitors: MonitorDesc[];
}
interface HostStats {
  cpu: number;
  memory_mb: number;
  target_kbps: number;
  path: "direct" | "relay" | "unknown";
  rtt_ms: number | null;
}
interface FileOffer {
  id: number;
  root: number[];
  files: { name: string; size: number }[];
  total_bytes: number;
}

// ----- helpers -----

const $ = <T extends HTMLElement = HTMLElement>(sel: string) => document.querySelector<T>(sel)!;
const win = getCurrentWindow();

function toast(text: string, ms = 3500) {
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = text;
  $("#toasts").append(el);
  setTimeout(() => el.remove(), ms);
}

function fmtBytes(n: number) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
}

function shortId(id: string) {
  return id.length > 16 ? `${id.slice(0, 8)}…${id.slice(-6)}` : id;
}

function nameOf(id: string) {
  return settings.contacts.find((c) => c.id === id)?.name ?? shortId(id);
}

function showView(name: "home" | "viewer" | "hosting") {
  for (const v of ["home", "viewer", "hosting"]) $(`#${v}`).hidden = v !== name;
}

const PERM_LABELS: [keyof Permissions, string][] = [
  ["view", "Ekranı görme"],
  ["control", "Fare ve klavye"],
  ["file_transfer", "Dosya aktarımı"],
  ["clipboard", "Pano"],
];

const ERRORS: Record<string, string> = {
  declined: "Karşı taraf isteği reddetti.",
  rate_limited: "Çok fazla deneme. Biraz sonra tekrar dene.",
  incompatible: "Karşı tarafın PeerDesk sürümü uyumsuz. İkiniz de güncelleyin.",
  "already connected": "Zaten bir bağlantı açık.",
};

// ----- state -----

let settings: Settings;
let node: NodeInfo | null = null;
let session: SessionInfo | null = null;
let screen: ScreenInfo | null = null;
let stats: HostStats | null = null;
const viewer = new Viewer($<HTMLCanvasElement>("#screen"));

// ----- home -----

function renderNode() {
  const status = $("#net-status");
  const text = status.querySelector("span:last-child")!;
  status.classList.toggle("online", !!node?.online);
  status.classList.toggle("offline", !!node && !node.online);
  text.textContent = !node ? "Ağ başlatılıyor…" : node.online ? "Bağlantıya hazır" : "Çevrimdışı — internet bağlantını kontrol et";
  $("#my-id").textContent = node?.id ?? "…";
  $("#otp-row").hidden = !node?.require_password;
  $("#otp").textContent = node?.one_time_password ?? "——";
  $("#host-note").textContent = node?.require_password
    ? node.has_permanent_password
      ? "Bağlanan kişi tek kullanımlık ya da kalıcı parolayı girer, sonra senin onayın sorulur."
      : "Bağlanan kişi bu parolayı girer, sonra senin onayın sorulur."
    : "Biri bağlanmak istediğinde onay sorulur.";
}

function renderContacts() {
  const list = $("#contacts");
  list.replaceChildren();
  $("#contacts-empty").hidden = settings.contacts.length > 0;
  for (const c of settings.contacts) {
    const li = document.createElement("li");
    const who = document.createElement("div");
    who.className = "who";
    const strong = document.createElement("strong");
    strong.textContent = c.name;
    const span = document.createElement("span");
    span.textContent = c.id;
    who.append(strong, span);
    const go = document.createElement("button");
    go.className = "small";
    go.textContent = "Bağlan";
    go.onclick = () => {
      $<HTMLInputElement>("#peer-id").value = c.id;
      connect(c.id);
    };
    const del = document.createElement("button");
    del.className = "icon small";
    del.title = "Sil";
    del.textContent = "✕";
    del.onclick = async () => {
      settings.contacts = settings.contacts.filter((x) => x !== c);
      await saveSettings();
      renderContacts();
    };
    li.append(who, go, del);
    list.append(li);
  }
}

async function saveSettings() {
  await invoke("save_settings", { settings });
}

$("#copy-id").onclick = async () => {
  if (!node) return;
  await navigator.clipboard.writeText(node.id);
  const b = $("#copy-id");
  b.textContent = "Kopyalandı";
  setTimeout(() => (b.textContent = "Kopyala"), 1500);
};

// ----- connecting -----

let connecting = false;

async function connect(peer: string, password?: string) {
  peer = peer.trim();
  const errEl = $("#connect-error");
  errEl.hidden = true;
  if (!peer || connecting) return;
  if (peer === node?.id) {
    errEl.textContent = "Bu senin kendi ID'n.";
    errEl.hidden = false;
    return;
  }
  connecting = true;
  const btn = $<HTMLButtonElement>("#connect");
  btn.disabled = true;
  btn.textContent = "Onay bekleniyor…";
  try {
    await invoke<SessionInfo>("connect", { peer, password: password ?? null });
  } catch (e) {
    const code = String(e);
    if (code === "password_required" || code === "wrong_password") {
      askPassword(peer, code === "wrong_password");
    } else {
      errEl.textContent = ERRORS[code] ?? `Bağlanılamadı: ${code}`;
      errEl.hidden = false;
    }
  } finally {
    connecting = false;
    btn.disabled = false;
    btn.textContent = "Bağlan";
  }
}

function askPassword(peer: string, wrong: boolean) {
  const dlg = $<HTMLDialogElement>("#password-dlg");
  const input = $<HTMLInputElement>("#pw-input");
  $("#pw-msg").textContent = wrong ? "Parola yanlış. Tekrar dene." : "Karşı taraf parola istiyor.";
  input.value = "";
  $("#pw-ok").onclick = () => {
    const pw = input.value;
    dlg.close();
    if (pw) connect(peer, pw);
  };
  $("#pw-cancel").onclick = () => dlg.close();
  input.onkeydown = (e) => {
    if (e.key === "Enter") $("#pw-ok").click();
  };
  dlg.showModal();
  input.focus();
}

$("#connect").onclick = () => connect($<HTMLInputElement>("#peer-id").value);
$<HTMLInputElement>("#peer-id").onkeydown = (e) => {
  if (e.key === "Enter") $("#connect").click();
};

// ----- address book -----

$("#add-contact").onclick = () => {
  const dlg = $<HTMLDialogElement>("#contact-dlg");
  $<HTMLInputElement>("#c-name").value = "";
  $<HTMLInputElement>("#c-id").value = $<HTMLInputElement>("#peer-id").value.trim();
  dlg.showModal();
};
$("#c-cancel").onclick = () => $<HTMLDialogElement>("#contact-dlg").close();
$("#c-save").onclick = async () => {
  const name = $<HTMLInputElement>("#c-name").value.trim();
  const id = $<HTMLInputElement>("#c-id").value.trim();
  if (!name || !id) return;
  settings.contacts = settings.contacts.filter((c) => c.id !== id);
  settings.contacts.push({ id, name });
  settings.contacts.sort((a, b) => a.name.localeCompare(b.name, "tr"));
  await saveSettings();
  renderContacts();
  $<HTMLDialogElement>("#contact-dlg").close();
};

// ----- settings -----

$("#open-settings").onclick = () => {
  $<HTMLInputElement>("#s-require-password").checked = settings.require_password;
  $<HTMLInputElement>("#s-private").checked = settings.private_mode;
  $<HTMLInputElement>("#s-relay").value = settings.relay_url;
  $<HTMLInputElement>("#s-gpu").checked = settings.prefer_gpu;
  $<HTMLInputElement>("#s-audio").checked = settings.audio;
  $<HTMLInputElement>("#s-downloads").value = settings.downloads_dir;
  $<HTMLInputElement>("#s-upload").value = String(settings.upload_limit_mbps);
  $<HTMLInputElement>("#s-perm-password").value = "";
  $("#s-password-state").textContent = node?.has_permanent_password
    ? "Kalıcı parola ayarlı."
    : "Kalıcı parola yok.";
  $("#s-error").hidden = true;
  $<HTMLDialogElement>("#settings-dlg").showModal();
};
$("#s-cancel").onclick = () => $<HTMLDialogElement>("#settings-dlg").close();
$("#s-save").onclick = async () => {
  const next: Settings = {
    ...settings,
    require_password: $<HTMLInputElement>("#s-require-password").checked,
    private_mode: $<HTMLInputElement>("#s-private").checked,
    relay_url: $<HTMLInputElement>("#s-relay").value.trim(),
    prefer_gpu: $<HTMLInputElement>("#s-gpu").checked,
    audio: $<HTMLInputElement>("#s-audio").checked,
    downloads_dir: $<HTMLInputElement>("#s-downloads").value.trim(),
    upload_limit_mbps: Math.max(0, Math.floor(Number($<HTMLInputElement>("#s-upload").value) || 0)),
  };
  try {
    await invoke("save_settings", { settings: next });
    settings = next;
    $<HTMLDialogElement>("#settings-dlg").close();
  } catch (e) {
    $("#s-error").textContent = String(e);
    $("#s-error").hidden = false;
  }
};
$("#s-set-password").onclick = async () => {
  const pw = $<HTMLInputElement>("#s-perm-password").value;
  try {
    await invoke("set_password", { password: pw });
    $<HTMLInputElement>("#s-perm-password").value = "";
    $("#s-password-state").textContent = "Kalıcı parola kaydedildi.";
    $("#s-error").hidden = true;
  } catch (e) {
    $("#s-error").textContent = String(e);
    $("#s-error").hidden = false;
  }
};
$("#s-clear-password").onclick = async () => {
  await invoke("set_password", { password: null });
  $("#s-password-state").textContent = "Kalıcı parola silindi.";
};

// ----- incoming requests -----

listen<{ request_id: number; peer: string; app_version: string; requested: Permissions }>(
  "incoming",
  async ({ payload }) => {
    const dlg = $<HTMLDialogElement>("#incoming-dlg");
    $("#in-peer").textContent = nameOf(payload.peer);
    $("#in-id").textContent = payload.peer;
    for (const box of dlg.querySelectorAll<HTMLInputElement>("input[data-perm]")) {
      const k = box.dataset.perm as keyof Permissions;
      box.checked = payload.requested[k];
      box.disabled = !payload.requested[k];
    }
    const answer = async (accept: boolean) => {
      dlg.close();
      let grant: Permissions | null = null;
      if (accept) {
        grant = { view: false, control: false, file_transfer: false, clipboard: false };
        for (const box of dlg.querySelectorAll<HTMLInputElement>("input[data-perm]")) {
          grant[box.dataset.perm as keyof Permissions] = box.checked;
        }
      }
      try {
        await invoke("respond_incoming", { requestId: payload.request_id, grant });
      } catch (e) {
        toast(`Bağlantı kurulamadı: ${e}`);
      }
    };
    $("#in-accept").onclick = () => answer(true);
    $("#in-reject").onclick = () => answer(false);
    dlg.oncancel = (e) => {
      e.preventDefault();
      answer(false);
    };
    dlg.showModal();
    try {
      await win.unminimize();
      await win.setFocus();
      await win.requestUserAttention(UserAttentionType.Critical);
    } catch {
      /* not fatal */
    }
  },
);

// ----- session -----

listen<SessionInfo>("session-started", async ({ payload }) => {
  session = payload;
  screen = null;
  stats = null;
  transfers.clear();
  renderTransfers();
  if (payload.role === "viewer") {
    $("#v-peer").textContent = nameOf(payload.peer);
    $("#v-files").hidden = !payload.granted.file_transfer;
    $("#stage-msg").textContent = payload.granted.view ? "Görüntü bekleniyor…" : "Ekran izni verilmedi.";
    $("#stage-msg").hidden = false;
    showView("viewer");
    viewer.control = payload.granted.control;
    viewer.attachInput();
    viewer.onFirstFrame = () => ($("#stage-msg").hidden = true);
    if (payload.granted.view) {
      try {
        await viewer.start(0);
      } catch (e) {
        toast(`Görüntü başlatılamadı: ${e}`);
      }
    }
    $<HTMLCanvasElement>("#screen").focus();
  } else {
    $("#h-peer").textContent = nameOf(payload.peer);
    const perms = $("#h-perms");
    perms.replaceChildren();
    for (const [k, label] of PERM_LABELS) {
      if (!payload.granted[k]) continue;
      const li = document.createElement("li");
      li.textContent = label;
      perms.append(li);
    }
    $("#h-watch").textContent = "Ekran şu an paylaşılmıyor.";
    showView("hosting");
  }
});

listen<string>("session-ended", ({ payload }) => {
  const wasViewer = session?.role === "viewer";
  session = null;
  viewer.stop();
  setFullscreen(false);
  showView("home");
  $("#transfers").hidden = true;
  toast(payload === "disconnected" ? "Bağlantı kapatıldı." : `Bağlantı bitti: ${payload}`);
  if (wasViewer) $<HTMLInputElement>("#peer-id").focus();
});

listen<boolean>("host-watching", ({ payload }) => {
  $("#h-watch").textContent = payload ? "Ekranın şu an paylaşılıyor." : "Ekran şu an paylaşılmıyor.";
});

listen<ScreenInfo>("screen-info", ({ payload }) => {
  screen = payload;
  const sel = $<HTMLSelectElement>("#v-monitor");
  sel.replaceChildren();
  if (payload.monitor === 0) {
    const o = document.createElement("option");
    o.value = "0";
    o.textContent = "Ana ekran";
    o.selected = true;
    sel.append(o);
  }
  for (const m of payload.monitors) {
    const o = document.createElement("option");
    o.value = String(m.index);
    o.textContent = `Ekran ${m.index} (${m.width}×${m.height})`;
    o.selected = m.index === payload.monitor;
    sel.append(o);
  }
  sel.hidden = payload.monitors.length < 2;
  renderStats();
});

listen<string>("screen-stopped", ({ payload }) => {
  $("#stage-msg").textContent = `Görüntü durdu: ${payload}`;
  $("#stage-msg").hidden = false;
});

listen<HostStats>("host-stats", ({ payload }) => {
  stats = payload;
  renderStats();
});

function renderStats() {
  const parts: string[] = [];
  const { fps, kbps } = viewer.rate;
  if (screen) parts.push(`${screen.width}×${screen.height}`);
  parts.push(`${fps} fps`, `${(kbps / 1000).toFixed(1)} Mbit/s`);
  if (stats) {
    parts.push(stats.path === "direct" ? "doğrudan" : stats.path === "relay" ? "röle" : "…");
    if (stats.rtt_ms != null) parts.push(`${Math.round(stats.rtt_ms)} ms`);
  }
  if (screen) parts.push(screen.encoder.includes("CPU") ? "CPU" : "GPU");
  $("#v-stats").textContent = parts.join(" · ");
  $("#v-stats").title = stats
    ? `Karşı taraf: işlemci %${stats.cpu.toFixed(0)}, bellek ${stats.memory_mb} MB, hedef ${(stats.target_kbps / 1000).toFixed(1)} Mbit/s\nKodlayıcı: ${screen?.encoder ?? "?"}`
    : "";
}
setInterval(() => session?.role === "viewer" && renderStats(), 1000);

$<HTMLSelectElement>("#v-monitor").onchange = async (e) => {
  const m = Number((e.target as HTMLSelectElement).value);
  $("#stage-msg").textContent = "Ekran değiştiriliyor…";
  $("#stage-msg").hidden = false;
  try {
    await viewer.start(m);
  } catch (err) {
    toast(String(err));
  }
  $<HTMLCanvasElement>("#screen").focus();
};

async function disconnect() {
  viewer.releaseAll();
  try {
    await invoke("disconnect");
  } catch {
    showView("home");
  }
}
$("#v-disconnect").onclick = disconnect;
$("#h-disconnect").onclick = disconnect;

// ----- full screen -----

let fullscreen = false;
async function setFullscreen(on: boolean) {
  if (fullscreen === on) return;
  fullscreen = on;
  document.body.classList.toggle("fullscreen", on);
  $("#v-full").textContent = on ? "Pencere" : "Tam ekran";
  try {
    await win.setFullscreen(on);
  } catch (e) {
    console.warn(e);
  }
}
$("#v-full").onclick = () => setFullscreen(!fullscreen);
window.addEventListener("keydown", (e) => {
  if (e.code === "F11" && session?.role === "viewer") {
    e.preventDefault();
    setFullscreen(!fullscreen);
  }
});
// Reveal the hidden toolbar when the mouse touches the top edge.
window.addEventListener("mousemove", (e) => {
  if (fullscreen) document.querySelector(".toolbar")!.classList.toggle("peek", e.clientY < 4);
});

// ----- files -----

interface Transfer {
  id: string;
  name: string;
  total: number;
  done: number;
  state: "waiting" | "active" | "done" | "failed";
  note: string;
}
const transfers = new Map<string, Transfer>();

function upsert(key: string, t: Partial<Transfer>) {
  const cur = transfers.get(key) ?? { id: key, name: "", total: 0, done: 0, state: "waiting", note: "" };
  transfers.set(key, { ...cur, ...t });
  renderTransfers();
}

function offerName(o: FileOffer) {
  return o.files.length === 1 ? o.files[0].name : `${o.files.length} dosya`;
}

function renderTransfers() {
  const list = $("#transfer-list");
  list.replaceChildren();
  for (const t of [...transfers.values()].reverse()) {
    const li = document.createElement("li");
    li.className = t.state;
    const name = document.createElement("div");
    name.className = "name";
    const a = document.createElement("span");
    a.textContent = t.name;
    const b = document.createElement("span");
    b.textContent =
      t.state === "active" && t.total
        ? `${Math.floor((t.done / t.total) * 100)}%`
        : t.note || fmtBytes(t.total);
    name.append(a, b);
    const bar = document.createElement("div");
    bar.className = "bar";
    const fill = document.createElement("div");
    fill.style.width = `${t.state === "done" ? 100 : t.total ? (t.done / t.total) * 100 : 0}%`;
    bar.append(fill);
    li.append(name, bar);
    list.append(li);
  }
  if (transfers.size) $("#transfers").hidden = false;
}

$("#close-transfers").onclick = () => ($("#transfers").hidden = true);
$("#v-files").onclick = () => {
  $("#transfers").hidden = !$("#transfers").hidden;
  if (!transfers.size) toast("Göndermek istediğin dosyaları pencereye sürükle.");
};
$("#open-downloads").onclick = () => invoke("open_downloads").catch((e) => toast(String(e)));

getCurrentWebview().onDragDropEvent(async (e) => {
  const canSend = !!session?.granted.file_transfer;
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
      toast(`Gönderilemedi: ${err}`);
    }
  }
});

listen<FileOffer>("file-sending", ({ payload }) => {
  upsert(`out-${payload.id}`, {
    name: `↑ ${offerName(payload)}`,
    total: payload.total_bytes,
    note: "Karşı tarafın onayı bekleniyor",
  });
});
listen<number>("file-accepted", ({ payload }) => {
  upsert(`out-${payload}`, { state: "active", note: "Gönderiliyor" });
});
listen<number>("file-delivered", ({ payload }) => {
  upsert(`out-${payload}`, { state: "done", note: "Teslim edildi" });
});
listen<number>("file-cancelled", ({ payload }) => {
  for (const k of [`out-${payload}`, `in-${payload}`]) {
    if (transfers.has(k)) upsert(k, { state: "failed", note: "İptal edildi" });
  }
  const dlg = $<HTMLDialogElement>("#file-dlg");
  if (dlg.open && dlg.dataset.id === String(payload)) dlg.close();
});

listen<FileOffer>("file-offer", ({ payload }) => {
  const dlg = $<HTMLDialogElement>("#file-dlg");
  dlg.dataset.id = String(payload.id);
  $("#f-summary").textContent = `${nameOf(session?.peer ?? "")} ${payload.files.length} dosya göndermek istiyor (${fmtBytes(payload.total_bytes)}).`;
  const names = $("#f-names");
  names.replaceChildren();
  for (const f of payload.files.slice(0, 50)) {
    const li = document.createElement("li");
    li.textContent = `${f.name} — ${fmtBytes(f.size)}`;
    names.append(li);
  }
  const answer = async (accept: boolean) => {
    dlg.close();
    if (accept) upsert(`in-${payload.id}`, { name: `↓ ${offerName(payload)}`, total: payload.total_bytes, state: "active" });
    try {
      await invoke("answer_files", { id: payload.id, accept });
    } catch (e) {
      toast(String(e));
    }
  };
  $("#f-accept").onclick = () => answer(true);
  $("#f-reject").onclick = () => answer(false);
  dlg.oncancel = (e) => {
    e.preventDefault();
    answer(false);
  };
  dlg.showModal();
});
listen<{ id: number; done: number; total: number }>("file-progress", ({ payload }) => {
  const t = transfers.get(`in-${payload.id}`);
  if (t && t.state === "active") upsert(t.id, { done: payload.done });
});
listen<{ id: number; paths: string[] }>("file-received", ({ payload }) => {
  upsert(`in-${payload.id}`, { state: "done", note: "İndirildi" });
  toast(`${payload.paths.length} dosya indirildi.`);
});
listen<{ id: number; error: string }>("file-failed", ({ payload }) => {
  upsert(`in-${payload.id}`, { state: "failed", note: "Başarısız" });
  toast(`Dosya alınamadı: ${payload.error}`);
});

// ----- start -----

listen<NodeInfo>("node", ({ payload }) => {
  node = payload;
  renderNode();
});

async function init() {
  const info = await invoke<{ version: string; protocol_version: number }>("app_info");
  $("#version").textContent = `v${info.version} · protokol v${info.protocol_version}`;
  settings = await invoke<Settings>("get_settings");
  renderContacts();
  node = await invoke<NodeInfo | null>("node_info");
  renderNode();
  // Re-check reachability now and then (Wi-Fi changes, sleep).
  setInterval(async () => {
    const n = await invoke<NodeInfo | null>("node_info");
    if (n) {
      node = n;
      renderNode();
    }
  }, 10_000);
}

init().catch((e) => toast(String(e), 10_000));
