// The viewer's mouse on the shared screen, while it may only watch.
// A click-through, always-on-top window that the Rust side moves around.

import { listen } from "@tauri-apps/api/event";

const el = document.getElementById("p")!;
// Height of the real mouse arrow in CSS pixels, from the Rust side.
const h = Number(new URLSearchParams(location.search).get("h"));
if (h > 0) el.style.height = `${h}px`;

listen<boolean>("pointer-visible", ({ payload }) => el.classList.toggle("hidden", !payload));
