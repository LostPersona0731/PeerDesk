// Screen viewer: H.264 from the host decoded with WebCodecs, input sent back.

import { Channel, invoke } from "@tauri-apps/api/core";

type InputEvent =
  | { MouseMove: { x: number; y: number } }
  | { MouseButton: { button: MouseButtonName; down: boolean } }
  | { Wheel: { dx: number; dy: number } }
  | "ReleaseAll";
export type Fit = "fit" | "stretch" | "original";
type MouseButtonName = "Left" | "Right" | "Middle" | "Back" | "Forward";

/** `CursorShape` in crates/peerdesk-proto as CSS pointers. */
const CURSORS = {
  Arrow: "default",
  Text: "text",
  Hand: "pointer",
  Wait: "wait",
  Progress: "progress",
  Cross: "crosshair",
  NotAllowed: "not-allowed",
  Help: "help",
  Move: "move",
  ResizeNs: "ns-resize",
  ResizeWe: "ew-resize",
  ResizeNwse: "nwse-resize",
  ResizeNesw: "nesw-resize",
};
export type CursorShape = keyof typeof CURSORS;

const BUTTONS: MouseButtonName[] = ["Left", "Middle", "Right", "Back", "Forward"];
/** A decoder that keeps falling behind asks for fresh pictures no faster than this. */
const CATCH_UP_MS = 500;
/** Without a picture for this long, ask for a fresh one (slow relays need a while). */
const NO_PICTURE_MS = 4000;
const HEADER = 17; // [key u8][w u32][h u32][captured_us u64]

/**
 * Keys Windows acts on itself: the Windows key and anything pressed while it
 * is held, Alt+Tab, Alt+Esc and Ctrl+Esc. The same keys as `grab_key` in
 * crates/peerdesk-input/src/windows.rs; change both together.
 */
function systemShortcut(e: KeyboardEvent) {
  return (
    e.code === "MetaLeft" ||
    e.code === "MetaRight" ||
    e.metaKey ||
    (e.code === "Tab" && e.altKey) ||
    (e.code === "Escape" && (e.altKey || e.ctrlKey))
  );
}

const MODIFIERS = new Set(["ControlLeft", "ControlRight", "ShiftLeft", "ShiftRight", "AltLeft", "AltRight"]);

export class Viewer {
  private decoder: VideoDecoder | null = null;
  private ctx: CanvasRenderingContext2D;
  private waitingKey = true;
  private channel: Channel<ArrayBuffer> | null = null;
  private frames = 0;
  private bytes = 0;
  private fps = 0;
  private kbps = 0;
  private statsTimer = 0;
  private queue: (() => Promise<unknown>)[] = [];
  private flushing = false;
  private pendingMove: { x: number; y: number } | null = null;
  private pendingPointer: { x: number; y: number } | null = null;
  private held = new Set<string>();
  private detach: (() => void)[] = [];
  private gotFrame = false;
  private watchdog = 0;
  /** When a decoder that fell behind last asked for a fresh picture. */
  private caughtUpAt = -CATCH_UP_MS;
  /** Compressed frames came in since the watchdog last looked. */
  private received = false;
  /** The graphics card's decoder did not work out here: decode on the CPU. */
  private software = false;
  private allowed = false;
  /** Input is attached (a session is on screen). */
  private attached = false;
  /** The app takes the Windows key and other system shortcuts from this computer now. */
  private grabbed = false;
  /** The user wants system shortcuts on the other side right now (setting and full screen). */
  private shortcutsOut = true;
  /** Ctrl, Shift and Alt presses held back while shortcuts stay here, in order (see keydown). */
  private pendingMods: string[] = [];
  private fit: Fit = "fit";
  private shape: CursorShape = "Arrow";
  private busy = false;

  /** The other side lets us use its mouse and keyboard. */
  get control() {
    return this.allowed;
  }
  set control(on: boolean) {
    this.allowed = on;
    this.syncGrab();
    this.syncCursor();
  }

  /** What the other side's pointer looks like now (a hand over a link ...). */
  set hostCursor(shape: CursorShape) {
    this.shape = shape;
    this.syncCursor();
  }

  /** The person there has the mouse: the picture shows that pointer itself. */
  set hostBusy(on: boolean) {
    this.busy = on;
    this.syncCursor();
  }

  /** Our pointer stands in for the other side's while it is ours to move. */
  private syncCursor() {
    this.canvas.style.cursor = this.allowed && !this.busy ? CURSORS[this.shape] : "";
  }

  /** Whether the Windows key and other system shortcuts go to the other side; off keeps them here. */
  set systemKeys(out: boolean) {
    // From now on Windows' keys go over: the Ctrl, Shift or Alt already down
    // must be down over there before them.
    if (out) this.flushMods();
    this.shortcutsOut = out;
    this.syncGrab();
  }
  onFirstFrame: () => void = () => {};

  constructor(private canvas: HTMLCanvasElement) {
    this.ctx = canvas.getContext("2d", { alpha: false, desynchronized: true })!;
  }

  get rate() {
    return { fps: this.fps, kbps: this.kbps };
  }

  /** Start (or switch to) watching `monitor` (1-based). */
  async start(monitor: number) {
    this.gotFrame = false;
    this.resetDecoder();
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (buf) => {
      if (channel === this.channel) this.onFrame(buf);
    };
    this.channel = channel;
    this.received = false;
    clearInterval(this.watchdog);
    this.watchdog = window.setInterval(() => this.checkPicture(), NO_PICTURE_MS);
    await invoke("start_view", { monitor, channel });
    if (!this.statsTimer) {
      this.statsTimer = window.setInterval(() => {
        this.fps = this.frames;
        this.kbps = Math.round((this.bytes * 8) / 1000);
        this.frames = 0;
        this.bytes = 0;
      }, 1000);
    }
  }

  stop() {
    this.channel = null;
    this.decoder?.close();
    this.decoder = null;
    clearInterval(this.statsTimer);
    this.statsTimer = 0;
    clearInterval(this.watchdog);
    this.detachInput();
  }

  /**
   * The other side stopped the picture; it may come back by itself, and then
   * starts with a key frame. Frames still on their way are not that: they
   * would only take the message off again. Nor does the last picture stay.
   */
  pictureStopped() {
    this.gotFrame = false;
    if (!this.decoder) return;
    this.resetDecoder();
    this.ctx.clearRect(0, 0, this.canvas.width, this.canvas.height);
  }

  /** Until the first picture shows: frames that never came or never got decoded. */
  private checkPicture() {
    if (this.gotFrame || !this.channel) {
      clearInterval(this.watchdog);
      return;
    }
    // Frames came, but the decoder shows nothing: try the other kind.
    if (this.received && !this.waitingKey) {
      this.software = !this.software;
      this.resetDecoder();
    }
    this.received = false;
    this.requestKeyframe();
  }

  private requestKeyframe() {
    invoke("request_keyframe").catch(() => {});
  }

  private resetDecoder() {
    if (this.decoder && this.decoder.state !== "closed") this.decoder.close();
    this.waitingKey = true;
    this.decoder = new VideoDecoder({
      output: (frame) => this.draw(frame),
      error: (e) => {
        console.warn("decoder error", e);
        this.software = true;
        this.resetDecoder();
        this.requestKeyframe();
      },
    });
    this.decoder.configure({
      // Annex B (no description): SPS/PPS come in-band with every keyframe.
      codec: "avc1.640034",
      optimizeForLatency: true,
      hardwareAcceleration: this.software ? "prefer-software" : "no-preference",
    });
  }

  private onFrame(buf: ArrayBuffer) {
    if (buf.byteLength <= HEADER || !this.decoder) return;
    this.received = true;
    const view = new DataView(buf);
    const key = view.getUint8(0) === 1;
    const capturedUs = Number(view.getBigUint64(9, true));
    if (this.waitingKey) {
      if (!key) return;
      this.waitingKey = false;
    }
    // Drop frames if the decoder falls behind instead of building latency.
    // What follows builds on the dropped frame, so go on from a fresh one.
    if (this.decoder.decodeQueueSize > 3 && !key) {
      this.waitingKey = true;
      const wait = this.caughtUpAt + CATCH_UP_MS - performance.now();
      this.caughtUpAt = performance.now() + Math.max(0, wait);
      setTimeout(() => this.waitingKey && this.requestKeyframe(), Math.max(0, wait));
      return;
    }
    this.bytes += buf.byteLength;
    this.decoder.decode(
      new EncodedVideoChunk({
        type: key ? "key" : "delta",
        timestamp: capturedUs,
        data: new Uint8Array(buf, HEADER),
      }),
    );
  }

  private draw(frame: VideoFrame) {
    const w = frame.displayWidth;
    const h = frame.displayHeight;
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
      this.applySize();
    }
    this.ctx.drawImage(frame, 0, 0);
    frame.close();
    this.frames++;
    if (!this.gotFrame) {
      this.gotFrame = true;
      this.onFirstFrame();
    }
  }

  /** The picture on screen now at its full size, as PNG; null before the first frame. */
  async screenshot(): Promise<Uint8Array | null> {
    if (!this.gotFrame) return null;
    const blob = await new Promise<Blob | null>((done) => this.canvas.toBlob(done, "image/png"));
    return blob && new Uint8Array(await blob.arrayBuffer());
  }

  // ----- input -----

  private send(job: () => Promise<unknown>) {
    this.queue.push(job);
    if (!this.flushing) this.flush();
  }

  private async flush() {
    this.flushing = true;
    while (this.queue.length) {
      const job = this.queue.shift()!;
      try {
        await job();
      } catch (e) {
        console.warn("input", e);
      }
    }
    this.flushing = false;
  }

  private sendPointer(x: number, y: number, visible: boolean) {
    this.send(() => invoke("send_pointer", { x, y, visible }));
  }

  private sendEvents(events: InputEvent[]) {
    this.send(() => invoke("send_input", { events }));
  }

  /** How the remote screen fills the window. */
  setFit(fit: Fit) {
    this.fit = fit;
    this.applySize();
  }

  /** Real size: one remote pixel = one physical screen pixel. */
  private applySize() {
    const s = this.canvas.style;
    if (this.fit === "original") {
      s.width = `${this.canvas.width / devicePixelRatio}px`;
      s.height = `${this.canvas.height / devicePixelRatio}px`;
    } else {
      s.width = "";
      s.height = "";
    }
  }

  /** Canvas-relative 0..1 position on the remote screen. */
  private normalize(e: MouseEvent) {
    const r = this.canvas.getBoundingClientRect();
    if (this.fit !== "fit") {
      // Stretched or real size: the image covers the whole element.
      return {
        x: Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)),
        y: Math.min(1, Math.max(0, (e.clientY - r.top) / r.height)),
      };
    }
    // Fit: letterboxed inside the element (object-fit: contain).
    const cw = this.canvas.width || 1;
    const ch = this.canvas.height || 1;
    const scale = Math.min(r.width / cw, r.height / ch);
    const w = cw * scale;
    const h = ch * scale;
    const left = r.left + (r.width - w) / 2;
    const top = r.top + (r.height - h) / 2;
    return {
      x: Math.min(1, Math.max(0, (e.clientX - left) / w)),
      y: Math.min(1, Math.max(0, (e.clientY - top) / h)),
    };
  }

  attachInput() {
    this.detachInput();
    this.shape = "Arrow";
    this.busy = false;
    this.syncCursor();
    const c = this.canvas;
    const on = <K extends keyof WindowEventMap>(
      target: Window | HTMLElement,
      type: K,
      fn: (e: WindowEventMap[K]) => void,
      opts?: AddEventListenerOptions,
    ) => {
      target.addEventListener(type, fn as EventListener, opts);
      this.detach.push(() => target.removeEventListener(type, fn as EventListener, opts));
    };

    on(c, "mousemove", (e) => {
      if (!this.control) {
        // Watching only: the other side still sees where we point.
        const first = this.pendingPointer === null;
        this.pendingPointer = this.normalize(e);
        if (first) {
          requestAnimationFrame(() => {
            const p = this.pendingPointer;
            this.pendingPointer = null;
            if (p && !this.control) this.sendPointer(p.x, p.y, true);
          });
        }
        return;
      }
      const first = this.pendingMove === null;
      this.pendingMove = this.normalize(e);
      if (first) {
        requestAnimationFrame(() => {
          const p = this.pendingMove;
          this.pendingMove = null;
          if (p) this.sendEvents([{ MouseMove: p }]);
        });
      }
    });
    on(c, "mousedown", (e) => {
      c.focus();
      if (!this.control) return;
      e.preventDefault();
      const button = BUTTONS[e.button];
      if (!button) return;
      this.flushMods();
      this.pendingMove = null;
      this.sendEvents([{ MouseMove: this.normalize(e) }, { MouseButton: { button, down: true } }]);
    });
    on(window, "mouseup", (e) => {
      if (!this.control) return;
      const button = BUTTONS[e.button];
      if (button) this.sendEvents([{ MouseButton: { button, down: false } }]);
    });
    on(c, "contextmenu", (e) => e.preventDefault());
    on(c, "mouseleave", () => {
      this.pendingPointer = null;
      if (!this.control) this.sendPointer(0, 0, false);
    });
    on(
      c,
      "wheel",
      (e) => {
        if (!this.control) return;
        e.preventDefault();
        this.flushMods();
        const unit = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 800 : 1;
        const toNotch = (d: number) =>
          Math.max(-32000, Math.min(32000, Math.round((-d * unit * 120) / 100)));
        this.sendEvents([{ Wheel: { dx: -toNotch(e.deltaX), dy: toNotch(e.deltaY) } }]);
      },
      { passive: false },
    );
    on(window, "keydown", (e) => {
      if (!this.control || !this.capturesKeys()) return;
      // F11 stays local: toggles full screen.
      if (e.code === "F11") return;
      if (!this.shortcutsOut) {
        // Shortcuts kept on this computer: Windows acts on them, and nothing
        // goes out, not even the Ctrl, Shift or Alt pressed for them.
        if (systemShortcut(e)) {
          this.pendingMods = [];
          return;
        }
        // On their own, Ctrl, Shift and Alt still do something over there: a
        // lone Alt opens the menu bar, Alt+Shift and Ctrl+Shift switch the
        // keyboard language. So after Alt+Tab or Ctrl+Shift+Esc here, none of
        // them may be left over there: they wait for the key or click that
        // goes with them (or their own release), and are dropped with a
        // shortcut of this computer or when the window loses focus.
        if (MODIFIERS.has(e.code)) {
          e.preventDefault();
          // Not on repeat: a shortcut may have dropped it while it is held.
          if (!e.repeat && !this.held.has(e.code) && !this.pendingMods.includes(e.code)) {
            this.pendingMods.push(e.code);
          }
          return;
        }
      }
      e.preventDefault();
      this.flushMods();
      this.held.add(e.code);
      this.send(() => invoke("send_key", { code: e.code, down: true }));
    });
    on(window, "keyup", (e) => {
      if (this.control && this.pendingMods.includes(e.code)) {
        // Pressed and released with nothing else (Alt for the menu, Alt+Shift
        // for the language): the whole tap goes over. Not when the keys have
        // left the screen meanwhile, for a menu, a text field or a dialog.
        e.preventDefault();
        if (this.capturesKeys()) this.flushMods();
        else this.pendingMods = [];
      }
      if (!this.control || !this.held.has(e.code)) return;
      e.preventDefault();
      this.held.delete(e.code);
      this.send(() => invoke("send_key", { code: e.code, down: false }));
    });
    on(window, "blur", () => {
      this.releaseAll();
      this.syncGrab();
    });
    // Focus moving into a text field or a dialog gives the keys back; wait
    // until it has landed (focusout comes before the next focusin).
    const later = () => setTimeout(() => this.syncGrab(), 0);
    on(window, "focus", later);
    on(window, "focusin", later);
    on(window, "focusout", later);
    this.attached = true;
    this.syncGrab();
  }

  /**
   * Windows acts on some keys before the page sees them (the Windows key,
   * Win+arrows, Alt+Tab ...). While we control, the keys are ours and the
   * user wants them over there, the app takes those from this computer and
   * sends them to the other side.
   */
  private syncGrab() {
    const on =
      this.attached && this.allowed && this.shortcutsOut && document.hasFocus() && this.capturesKeys();
    if (on === this.grabbed) return;
    this.grabbed = on;
    invoke("set_key_grab", { on }).catch(() => {
      this.grabbed = false;
    });
  }

  /** Keys go to the remote side unless a text field or dialog has focus. */
  private capturesKeys() {
    const a = document.activeElement;
    if (document.querySelector("dialog[open]")) return false;
    return !(a instanceof HTMLInputElement || a instanceof HTMLSelectElement || a instanceof HTMLTextAreaElement);
  }

  /** Send the held-back Ctrl, Shift and Alt presses, in order, ahead of what goes with them. */
  private flushMods() {
    const codes = this.pendingMods;
    if (!codes.length) return;
    this.pendingMods = [];
    for (const code of codes) {
      this.held.add(code);
      this.send(() => invoke("send_key", { code, down: true }));
    }
  }

  releaseAll() {
    this.pendingMods = [];
    if (!this.control) return;
    this.held.clear();
    this.sendEvents(["ReleaseAll"]);
  }

  detachInput() {
    for (const d of this.detach) d();
    this.detach = [];
    this.attached = false;
    this.pendingMods = [];
    this.syncGrab();
  }
}
