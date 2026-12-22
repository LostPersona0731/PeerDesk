import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";

const page = (name: string) => fileURLToPath(new URL(name, import.meta.url));

export default defineConfig({
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: {
    target: "chrome120",
    minify: !process.env.TAURI_ENV_DEBUG,
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
    rollupOptions: {
      // The main window, the other side's screen, the host bar and the viewer's pointer.
      input: {
        main: page("index.html"),
        screen: page("screen.html"),
        bar: page("bar.html"),
        pointer: page("pointer.html"),
      },
    },
  },
});
