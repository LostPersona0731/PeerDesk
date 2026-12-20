<div align="center">

<img src="logos/peerdesk-1a.svg" width="96" height="96" alt="PeerDesk logo" />

# PeerDesk

**Serverless, end-to-end encrypted, open-source remote desktop and file transfer.**

Type the other side's ID, they approve, you're connected. No company server in between, no account, no subscription.

[**Download (Windows)**](https://github.com/shadow-lo/PeerDesk/releases/latest) · [How it works](#how-it-works) · [Security](#security-and-privacy) · [Development](#development)

<img src="docs/screenshots/home.png" alt="PeerDesk home screen" width="820" />

</div>

---

## Why PeerDesk?

- **Direct connection.** Screen, mouse, keyboard and files flow straight between the two computers (P2P). When that isn't possible, traffic goes through an encrypted relay that cannot see the content.
- **You stay in control.** Every connection opens only with your approval. Mouse and keyboard, files, clipboard and sound can be switched on and off with one click, even mid-session.
- **Your IP address stays hidden.** The app never shows an IP, only an ID. Nobody learns your IP before you approve; with "Never show my IP address" on, not even afterwards.
- **Fast and sharp.** Hardware H.264 encoding (NVIDIA, AMD, Intel), hardware decoding in the browser engine, and a bitrate that adapts to the network. About 48 fps at ~13 ms latency in a local network test.
- **Large files.** Drag and drop; every chunk is verified with BLAKE3, and interrupted transfers resume where they stopped.
- **Lightweight.** Rust + Tauri. A ~6 MB installer that keeps itself up to date.

## Screens

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/request.png" alt="Connection request" /></td>
    <td width="50%"><img src="docs/screenshots/viewer.png" alt="Viewing a remote screen" /></td>
  </tr>
  <tr>
    <td><b>Connection request.</b> The screen is always shared; you decide on everything else.</td>
    <td><b>Viewing.</b> A self-hiding toolbar: connection quality, permissions, monitor, size, files, full screen.</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/hosting.png" alt="Sharing your screen" /></td>
    <td><img src="docs/screenshots/settings.png" alt="Settings" /></td>
  </tr>
  <tr>
    <td><b>While sharing.</b> The home screen shows who is connected; permissions live on the bar at the top of the screen, and whatever you switch off there stops at once.</td>
    <td><b>Settings.</b> Device name, interface language, start with Windows, run in the background, unattended access, ID renewal, restricted request mode, IP hiding, your own relay server, video/audio and download folder.</td>
  </tr>
</table>

Once a connection is accepted, a small always-on-top bar appears at the top of the screen:

<p align="center"><img src="docs/screenshots/host-bar.png" alt="Control bar on the shared computer" width="440" /></p>

> The app speaks 14 languages: English, Turkish, Spanish, French, German, Italian, Portuguese (Brazil), Russian, Chinese (Simplified), Japanese, Korean, Arabic, Hindi and Indonesian. The desktop in the viewing screenshot is illustrative.

## Features

| | |
|---|---|
| **Remote control** | Mouse and keyboard. Keys travel by physical position, so Turkish Q/F layouts and AltGr work correctly. Clicks land in the right place across different resolutions and scaling (125%, 150%). |
| **Picture** | Fit (black bars at the edges), Stretch, Actual size. Monitor selection on multi-monitor setups. Full screen (F11). |
| **Sound** | The remote computer's speaker output (Opus, 128 kbit/s), sent with redundancy against packet loss and played through a self-tuning buffer. |
| **Files** | Drag onto the window and the other side accepts. Downloads land in `Downloads\PeerDesk`. Both directions, cancellable from either side. |
| **Clipboard** | When allowed, copied text syncs both ways. Nothing copied before the connection is sent. |
| **Devices** | Recent connections and pinned devices, with names you choose. |
| **Local network** | PeerDesk devices on the same network show up on the home page by themselves (signed multicast announcements; can be turned off, and never sent in incognito mode or while your IP is hidden). |
| **Swap sides** | While someone views your screen, ask to view theirs instead over the same connection. They approve and choose the permissions. |
| **Unattended access** | Devices you pick may connect without anyone approving, with only the permissions you allow. Off by default. |
| **Background** | Keeps running in the notification area when the window is closed; can start with Windows. |
| **Updates** | Checks for a new version on start and installs it with one click. Updates are signed. |

## How it works

1. Every installation has a permanent **ID** (a public key). You give it to the other side.
2. Whoever wants to connect types your ID. The request reaches you through an **encrypted relay**; at this stage neither side sees the other's IP.
3. An **approval dialog** appears for you: you see the requesting device's name and choose what to allow. With restricted request mode on, requests from devices you don't know are turned away without asking you.
4. Once approved, the session moves to a separate endpoint with a fresh key on every start, and a **direct P2P** connection is set up when possible (NAT hole punching). Otherwise it continues through the relay.

The network layer is [Iroh](https://iroh.computer) (QUIC + TLS 1.3). Iroh's free public relays are used by default; you can enter your own relay server in the settings.

## Security and privacy

- **No connection without approval.** Every connection asks for approval on screen. The only exception is unattended access, which you turn on yourself.
- **Unattended access.** If you choose, selected devices connect without waiting for approval, even when you're away; you pick what each device may use. Off by default. A device is recognised by the key behind its ID, so nobody else can pose as it.
- **Restricted request mode.** When on, only devices you've connected to before or added to your list can send requests; everyone else is rejected automatically.
- **ID renewal.** If your ID falls into the wrong hands, renew it in Settings. The old ID's key is deleted and requests sent to it go nowhere.
- **Device names.** Connection requests and history show device names instead of long IDs. In incognito mode your name is sent to no one.
- **You keep control during a session.** While connected, the PeerDesk window is left out of the shared picture and ignores remote clicks and keys. Only the person at the computer can change permissions or end the connection.
- **Local priority.** When the person at the shared computer uses their mouse or keyboard, remote control pauses and resumes once they stop.
- **Rate limits.** At most 5 requests per minute from the same ID, and 30 from everyone together.
- **Identity key** stored encrypted with Windows DPAPI; no other user or computer can open it.
- **Never show my IP address:** everything goes through the relay even after approval, so not even the person you approved can see your IP (latency goes up slightly).
- On a direct connection, the person you approved can see your IP with network tools; that's true of every P2P connection. Turn the setting above on if you don't want that.
- Relay servers cannot see content, only connection metadata (IP, ID, time).

**Limits:** Windows doesn't allow outside input into windows running as administrator, or into UAC prompts and the lock screen; a service mode for these is planned. Windows 10/11 (64-bit) only for now.

## Installation

1. Download and run `PeerDesk-setup.exe` from the [latest release](https://github.com/shadow-lo/PeerDesk/releases/latest).
2. Both computers need PeerDesk installed.
3. New versions are found automatically when the app starts: just click "Update".

> Windows SmartScreen may warn about the installer because it isn't code-signed yet. Click "More info", then "Run anyway". In-app updates don't show this warning.

## Development

Requirements: Rust (stable, 1.91+), Node.js 20+, and WebView2 on Windows (built into Windows 11).

```powershell
cargo test --workspace
cd app
npm install
npm run tauri dev       # run in development mode
npm run tauri build     # build the installer (NSIS)
```

| Folder | Contents |
|---|---|
| `crates/peerdesk-proto` | Protocol messages, ALPN, version |
| `crates/peerdesk-net` | Iroh network layer, identity, restricted mode, rate limits |
| `crates/peerdesk-capture` | Screen capture (Windows.Graphics.Capture) |
| `crates/peerdesk-codec` | H.264 encoders (openh264, Media Foundation hardware) |
| `crates/peerdesk-audio` | System audio capture/playback, Opus |
| `crates/peerdesk-input` | Mouse / keyboard injection, local input priority |
| `crates/peerdesk-transfer` | File transfer (iroh-blobs) |
| `crates/peerdesk-stream` | Screen and audio streaming, adaptive bitrate |
| `crates/peerdesk-cli` | Headless test tool, see [docs/CLI.md](docs/CLI.md) |
| `app/` | Tauri desktop app |

Architecture, protocol and roadmap (in Turkish): [PLAN.md](PLAN.md).

### Publishing a release

1. Bump the version in the workspace `Cargo.toml` and `app/package.json`, then add the release notes to `CHANGELOG.md` (Turkish, shown inside the app) and `CHANGELOG.en.md` (English, shown on GitHub). Commit.
2. Push a tag with the same version: `git tag v0.2.1` and `git push origin v0.2.1`.
3. GitHub Actions (`.github/workflows/release.yml`) tests, builds, signs and publishes the release in this repository (including `latest.json`, which installed apps update from). The installer is there twice: under its version, and as `PeerDesk-setup.exe`, so `releases/latest/download/PeerDesk-setup.exe` always gives the newest one.

Required repository secret: `TAURI_SIGNING_PRIVATE_KEY`. If the signing key is lost, installed apps will refuse new versions, so keep a backup.

## License

[AGPL-3.0-or-later](LICENSE). If you modify and distribute it, or offer it as a network service, you must share the source code too.
