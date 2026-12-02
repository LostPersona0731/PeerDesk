import { invoke } from "@tauri-apps/api/core";

interface AppInfo {
  version: string;
  protocol_version: number;
}

async function init() {
  const info = await invoke<AppInfo>("app_info");
  document.querySelector("#version")!.textContent =
    `v${info.version} · protokol v${info.protocol_version}`;
}

init().catch(console.error);
