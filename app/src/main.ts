import { invoke } from "@tauri-apps/api/core";

interface AppInfo {
  version: string;
  protocol_version: number;
}

async function init() {
  const info = await invoke<AppInfo>("app_info");
  document.querySelector("#version")!.textContent =
    `v${info.version} · protokol v${info.protocol_version}`;

  const idEl = document.querySelector<HTMLDivElement>("#my-id")!;
  const copyBtn = document.querySelector<HTMLButtonElement>("#copy-id")!;
  try {
    const id = await invoke<string>("my_id");
    idEl.textContent = id;
    copyBtn.addEventListener("click", async () => {
      await navigator.clipboard.writeText(id);
      copyBtn.textContent = "Kopyalandı";
      setTimeout(() => (copyBtn.textContent = "Kopyala"), 1500);
    });
  } catch (e) {
    idEl.textContent = `ID oluşturulamadı: ${e}`;
    copyBtn.disabled = true;
  }
}

init().catch(console.error);
