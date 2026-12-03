// The viewer's mouse on the shared screen, while it may only watch.
// A click-through, always-on-top window that the Rust side moves around.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const el = document.getElementById("p")!;
const tag = document.getElementById("tag")!;

async function label() {
  const s = await invoke<{ peer: string } | null>("session_info");
  if (!s) return;
  const settings = await invoke<{ devices: { id: string; name: string }[] }>("get_settings");
  const name = settings.devices.find((d) => d.id === s.peer)?.name;
  tag.textContent = name || `${s.peer.slice(0, 6)}…`;
}

listen<boolean>("pointer-visible", ({ payload }) => el.classList.toggle("hidden", !payload));
void label();
