// English texts of the UI, one for each key of tr.ts: a missing or unknown
// key does not compile.

import type { Entry, Vars } from ".";
import type { tr } from "./tr";

/** English counts: "1 file", "2 files". */
const plural = (n: Vars[string] | undefined, one: string, many: string) => (Number(n) === 1 ? one : many);

export const en = {
  // ----- Words used in many places -----
  "common.close": "Close",
  "common.disconnect": "Disconnect",
  "common.cancel": "Cancel",
  "common.save": "Save",
  "common.remove": "Remove",
  "common.copy": "Copy",
  "common.open": "Open",
  "common.whatsNew": "What's new",
  "common.show": "Show",
  "common.continue": "Continue",
  "common.ok": "OK",
  "common.decline": "Decline",
  "common.accept": "Accept",

  // ----- Network status (sidebar, home chip, toasts) -----
  "net.starting": "Starting the network…",
  "net.ready": "Ready to connect",
  "net.offline": "Offline",
  "net.status": "Network status",
  "net.clickToReconnect": "Click to reconnect",
  "net.startingToast": "The network is starting and will be ready in a moment.",
  "net.online": "You're online.",
  "net.restrictedOn": 
    "Restricted mode is on: only devices on your list can send requests.",
  "net.unattendedNote": "Devices you gave unattended access can connect without asking.",
  "net.anyoneMayAsk": 
    "Anyone who knows your ID can send you a request; you approve every one.",
  "net.anyoneMayAskExceptUnattended": 
    "Anyone who knows your ID can send you a request; you approve every one, except from devices you gave unattended access.",
  "net.cantRestartInSession": "The network can't be restarted while a connection is open.",
  "net.reconnecting": "Reconnecting…",
  "net.backOnline": "You're back online.",
  "net.stillOffline": "Still offline. Check your internet connection.",
  "net.startFailed": "Couldn't start the network: {e}",
  "net.portBusyShort": "Port in use",
  "net.portBusy":
    "Port {port} can't be used: another program may be using it, so PeerDesk can't take connections. Choose another port in Settings > Security, or set it back to automatic.",

  // ----- Own ID -----
  "id.copy": "Copy ID",
  "id.clickToCopy": "Click to copy",
  "id.yours": "Your ID",
  "id.copied": "Copied",
  "id.copiedToast": "ID copied.",

  // ----- Incognito mode -----
  "privacy.title": "Privacy",
  "privacy.incognito": "Incognito mode",
  "privacy.off": "Off",
  "privacy.onNameHidden": "On, your name is hidden",
  "privacy.offName": "Off, your name: {name}",
  "privacy.noName": "none",
  "privacy.hidden": "hidden",
  "privacy.incognitoHint": "Don't show your device name to anyone",
  "privacy.incognitoOn": "Incognito mode is on: your device name won't be shown to anyone.",
  "privacy.incognitoOff": "Incognito mode is off: your device name is visible.",

  // ----- File transfers in the sidebar -----
  "transfers.hint": "Files sent and received",
  "transfers.title": "File transfers",
  "transfers.none": "No transfers yet",

  // ----- Sidebar -----
  "side.pinned": "Pinned",
  "side.pinnedEmpty": "Devices you pin show up here.",
  "side.settings": "Settings",

  // ----- Window buttons -----
  "win.menu": "Menu",
  "win.minimize": "Minimize",
  "win.maximize": "Maximize",
  "win.restore": "Restore down",

  // ----- Home page -----
  "home.hello": "Hello",
  "home.goodMorning": "Good morning",
  "home.goodAfternoon": "Good afternoon",
  "home.goodEvening": "Good evening",
  // A greeting late at night; "good night" would be a goodbye.
  "home.lateNight": "Hello",
  "home.whereTo": "where shall we connect?",
  "home.intro": 
    "Enter the other device's ID. The connection is end-to-end encrypted and goes from device to device; no server gets in between.",
  "home.busyTitle": "You're connected right now",
  "home.busyText": 
    "{name} is connected to this device. You can manage permissions from the bar at the top of the screen.",
  "home.peerId": "ID of the remote device",
  "home.connect": "Connect",
  "home.waiting": "Waiting for the other side to accept…",
  "home.whatIsIt": "What does this mean?",
  "home.routeHint": "Choose the connection route",
  "home.routeDirect": "Direct P2P",
  "home.routeHidden": "IP address always hidden",
  "home.recent": "Recent connections",
  "home.recentEmpty": 
    "No connections yet. Devices you connect to, or that connect to you, show up here.",

  // ----- Devices (recent, pinned, device dialog) -----
  "dev.add": "Add device",
  "dev.never": "Never connected",
  "dev.justNow": "Just now",
  "dev.minutesAgo": (v) => plural(v.n, "1 minute ago", "{n} minutes ago"),
  "dev.hoursAgo": (v) => plural(v.n, "1 hour ago", "{n} hours ago"),
  "dev.daysAgo": (v) => plural(v.n, "1 day ago", "{n} days ago"),
  "dev.unattended": "Can connect without approval",
  "dev.unattendedButOff": 
    "Has unattended access, but unattended access is off in Settings",
  "dev.edit": "Name and unattended access",
  "dev.remove": "Remove from the list",
  "dev.unpin": "Unpin",
  "dev.pin": "Pin",
  "dev.clickToConnect": "Click to connect",
  "dev.settings": "Device settings",
  "dev.name": "Name",
  "dev.namePlaceholder": "E.g. Mum's computer",
  "dev.ownName": "The device's own name: {name}. Leave this empty to show that name.",
  "dev.mayConnectUnattended": "May connect without approval",
  "dev.unattendedAccess": "(unattended access)",
  "dev.confirmTitle": "Give unattended access?",
  "dev.confirmText": 
    "This device will be able to connect without asking, even when you're not at the computer. Only turn this on for your own devices that you trust.",
  "dev.confirmAlsoSwitch": 
    "For it to work, you also need to turn on unattended access in Settings > Security.",
  "dev.confirmOk": "Give unattended access",
  "dev.invalidId": "This isn't a valid PeerDesk ID.",
  "dev.uaOff": "Off: this device needs approval every time.",
  "dev.uaOn": 
    "It can always see your screen, and uses what you ticked without approval.",
  "dev.uaMasterOff": 
    "Unattended access is off in Settings > Security; until you turn it on, this device needs approval too.",
  "dev.connectedUnattended": "{name} connected without approval (unattended access).",

  // ----- What an unattended device may use, as a short list -----
  "ua.screen": "screen",
  "ua.control": "control",
  "ua.files": "files",
  "ua.clipboard": "clipboard",
  "ua.audio": "sound",

  // ----- Connecting -----
  "conn.alreadyOpen": "A connection is already open.",
  "conn.ownId": "That's your own ID.",
  "conn.cancelled": "Connection request cancelled.",
  "conn.unreachable": 
    "Couldn't reach the device. Check the ID; PeerDesk has to be running on the other side.",
  "conn.failed": "Couldn't connect: {e}",
  "conn.declined": "The other side declined the request.",
  "conn.rateLimited": "Too many attempts. Try again a bit later.",
  "conn.incompatible": 
    "The other side's PeerDesk version doesn't match. Both of you should update.",
  "conn.notAllowed": "The other side only accepts requests from devices it knows.",

  // ----- Settings -----
  "set.device": "Device",
  "set.security": "Security",
  "set.media": "Video and audio",
  "set.files": "Files",
  "set.about": "About",
  "set.deviceSub": 
    "People you connect with see this device by its name, not the long ID.",
  "set.deviceName": "Device name",
  "set.useSystemName": "Use the Windows device name",
  "set.currently": "Currently:",
  "set.unknown": "unknown",
  "set.ownName": "A name of your own",
  "set.ownNameHint": "E.g. Office computer. At most 40 characters.",
  "set.ownNamePlaceholder": "Your device's name",
  "set.incognitoNote": "Incognito mode is on: your name isn't shown to anyone right now.",
  // Both languages, so it can be found in either.
  "set.language": "Language / Dil",
  "set.uiLanguage": "Interface language",
  "set.uiLanguageHint": "Automatic: Turkish if Windows is in Turkish, English otherwise.",
  "set.langAuto": "Automatic",
  // Language names stay in their own language.
  "set.langTr": "Türkçe",
  "set.langEn": "English",
  "set.startup": "Startup",
  "set.autostart": "Start with Windows",
  "set.autostartHint": 
    "PeerDesk starts in the background when the computer starts, so people who want to connect to you don't have to wait. You can also switch it on or off in Task Manager's list of startup apps.",
  "set.tray": "Keep running when closed",
  "set.trayHint": 
    "When you close the window, PeerDesk waits among the icons next to the clock, so requests still reach you. To quit completely, right-click the icon and choose Quit.",
  "set.identity": "Identity",
  "set.idHint": "People who want to connect to you enter this.",
  "set.renewId": "Renew ID",
  "set.renewIdHint": 
    "Use this if your ID got into the wrong hands. The old ID stops working completely; requests sent to it go nowhere.",
  "set.renew": "Renew",
  "set.closeConnectionFirst": "Close the connection first.",
  "set.renewTitle": "Renew your ID?",
  "set.renewText": 
    "You get a new ID and the old one stops working for good. You'll need to give your new ID to the people who connect to you. In restricted request mode, devices on your list can still send you requests, but your new ID isn't on their lists.",
  "set.renewed": "Your new ID is ready. The old ID no longer works.",
  "set.renewFailed": "Couldn't renew the ID: {e}",
  "set.securitySub": 
    "Who may send requests, who may get in without approval, and which way the connection goes.",
  "set.incoming": "Incoming requests",
  "set.restricted": "Restricted request mode",
  "set.restrictedHint": 
    "Only devices you've connected with before or added to your list can send requests. Everyone else's request is declined without asking you.",
  "set.unattended": "Unattended access",
  "set.unattendedSwitch": "Let devices I choose connect without approval",
  "set.unattendedHint": 
    "So you can connect even when nobody is at the computer. Only the devices below get in, and only with what you allowed; everyone else still needs approval. To add a device, press its pencil button on the home page.",
  "set.unattendedEmpty": "No device can connect without approval yet.",
  "set.unattendedTurnedOn": 
    "Turned on. Pick a device that may connect without approval by pressing its pencil button on the home page.",
  "set.network": "Network",
  "set.private": "Never show my IP address",
  "set.privateHint": 
    "Not even someone you accept can see your IP address; the connection always goes through a server. The picture may be a little slower. Even when this is off, your IP address goes to no one until you accept.",
  "set.relay": "Your own server",
  "set.relayHint": "If left empty, free public servers are used.",
  "set.relayPlaceholder": "https://relay.example.com",
  "set.port": "Connection port",
  "set.portHint":
    "The UDP port direct connections arrive on. If left empty, a free one is picked on every start. To forward it on your router or allow it in a firewall, enter a fixed port between 1024 and 65535.",
  "set.portAuto": "Automatic",
  "set.portCurrent": "Port in use now: {port}",
  "set.portPrivate": "Not used while your IP address is hidden: the connection always goes through a server.",
  "set.portBusy":
    "Port {port} can't be used: another program may be using it, so PeerDesk can't take connections right now. Choose another port or empty the box.",
  "set.portInvalid": "The port must be between 1024 and 65535. Leave the box empty for automatic.",
  "set.mediaSub": "Applies while you're viewing another device.",
  "set.gpu": "Encode on the graphics card",
  "set.gpuHint": 
    "The other side compresses the picture on its graphics card: less CPU, smoother picture.",
  "set.audio": "Stream sound",
  "set.audioHint": "The sound of the computer you're viewing plays on yours.",
  "set.filesSub": "Incoming and outgoing file transfers.",
  "set.downloads": "Download folder",
  "set.downloadsHint": "If left empty: Downloads\\PeerDesk.",
  "set.uploadLimit": "Upload limit",
  "set.uploadLimitHint": "Mbit/s. 0 = unlimited.",
  "set.version": "Version {v} · protocol v{p}",
  "set.aboutText": 
    "Open-source remote desktop and file transfer. Connections are end-to-end encrypted. Licensed under AGPL-3.0.",
  "set.whatsNewHint": "What changed in this version.",
  "set.autoUpdate": "Update automatically",
  "set.autoUpdateHint":
    "New versions download in the background and install at a moment you're not using PeerDesk; never during a connection. When off, you're asked when a new version comes out.",
  "set.updateReady": "PeerDesk {v} downloaded",
  "set.updateReadyHint": "It installs by itself at a moment you're not using PeerDesk.",
  "set.updateNow": "Install now",
  "set.checkUpdates": "Check for updates",
  "set.checkUpdatesHint": "See right away whether a new version is out.",
  "set.checkNow": "Check",
  "set.checking": "Checking…",
  "set.upToDate": "PeerDesk is up to date: {v} is the latest version.",
  "set.updateFound": "PeerDesk {v} is out.",
  "set.updateFoundAuto":
    "PeerDesk {v} is out. It downloads in the background and installs at a moment you're not using PeerDesk.",
  "set.updateWaiting": "PeerDesk {v} is already downloaded. Press Install now to install it right away.",
  "set.checkFailed": "Couldn't check: {e}",
  "set.noAnswer": "the server didn't answer",

  // ----- Device name dialog -----
  "name.title": "Give this device a name",
  "name.text": 
    "People you connect with see this name instead of the long ID, in connection requests and in their history. You can change it later in Settings.",
  "name.placeholder": "E.g. Office computer",
  "name.system": "This device's name: {name}",
  "name.noSystem": "Couldn't find the Windows name.",
  "name.required": "Type a name or use the Windows name.",

  // ----- End-to-end encryption -----
  "e2e.title": "End-to-end encrypted",
  "e2e.text": 
    "Picture, sound, mouse and keyboard, files and clipboard travel encrypted between the two devices. Even when the connection passes through a server, the server can't see what's inside.",
  "e2e.idText": 
    "Your ID is tied to your device's encryption key. When you connect to an ID, you really reach that device; no one can get in between.",

  // ----- Permissions -----
  "perm.control": "Mouse and keyboard",
  "perm.files": "File transfer",
  "perm.clipboard": "Copy / paste",
  "perm.audio": "Sound",

  // ----- Connection request -----
  "req.unnamed": "Unnamed device",
  "req.known": "You've connected before",
  "req.onList": "On your list",
  "req.firstTime": "Connecting for the first time",
  // Follows the requester's name.
  "req.text": 
    "wants to connect to this device and see your screen. Choose what else to allow:",
  "req.controlHint": "Can control your computer",
  "req.filesHint": "Can send and receive files",
  "req.clipboardHint": "Copied text is shared",
  "req.audioHint": "Hears your computer's sound",
  "req.withdrawn": "The other side withdrew the connection request.",
  "req.failed": "Couldn't set up the connection: {e}",

  // ----- Viewing another device -----
  "sess.waiting": "Waiting for the picture…",
  "sess.noScreen": "Permission to see the screen wasn't given.",
  "sess.startFailed": "Couldn't start the picture: {e}",
  "sess.closed": "Connection closed.",
  "sess.ended": "Connection ended: {reason}",
  "sess.peerTurnedOn": "The other side turned on: {perm}",
  "sess.peerTurnedOff": "The other side turned off: {perm}",
  "sess.mainScreen": "Main screen",
  "sess.screenN": "Screen {i}",
  "sess.stopped": "The picture stopped: {reason}",
  // Why the picture stopped (`stop_reason` codes from the host).
  "sess.stopNotPermitted": "no permission to see the screen",
  "sess.stopStartFailed": "screen sharing didn't start on the other side",
  "sess.stopFailed": "screen sharing broke off on the other side",
  "sess.local": "local network",
  "sess.direct": "direct",
  "sess.relay": "relay",
  "sess.cpuEncoding": "CPU encoding",
  "sess.gpuEncoding": "GPU encoding",
  "sess.remoteCpu": "remote CPU {n}%",
  "sess.controlOn": "Mouse and keyboard: allowed by the other side",
  "sess.controlOff": 
    "Mouse and keyboard off: the other side didn't allow it, you're only watching",
  "sess.audioOffHere": "Sound streaming is off in your settings",
  "sess.audioOn": "Sound: allowed by the other side",
  "sess.audioOff": "Sound off: the other side didn't allow it",
  "sess.switching": "Switching screens…",
  "sess.peerBusy": "The other side is using the mouse or keyboard; control is paused…",
  "sess.drag": "Drag to move the window",
  "sess.screen": "Screen",
  "sess.fit": "Picture size",
  "sess.fitFit": "Fit",
  "sess.fitStretch": "Stretch",
  "sess.fitOriginal": "Actual size",
  "sess.files": "Files: drag them onto the window to send",
  "sess.fullScreen": "Full screen (F11)",
  "sess.window": "Back to the window (F11)",
  "sess.hideBar": "Hide the bar",
  "sess.showBar": "Show the bar again",

  // ----- Files -----
  "file.drop": "Drop to send",
  "file.interrupted": "Interrupted",
  "file.count": (v) => plural(v.n, "1 file", "{n} files"),
  "file.cancel": "Cancel",
  "file.from": "From {name}",
  "file.received": "Received",
  "file.to": "To {name}",
  "file.sent": "Sent",
  "file.inProgress": (v) => plural(v.n, "1 transfer in progress", "{n} transfers in progress"),
  "file.last": "Last: {name}",
  "file.historyCleared": "Transfer history cleared.",
  "file.dragHint": "Drag the files you want to send onto the window.",
  "file.sendFailed": "Couldn't send: {e}",
  "file.waiting": "Waiting for approval",
  "file.sending": "Sending…",
  "file.delivered": "Delivered",
  "file.cancelled": "Cancelled",
  "file.downloaded": "Downloaded",
  "file.failed": "Failed",
  "file.incoming": "Incoming files",
  "file.incomingText": (v) =>
    plural(v.n, "{name} wants to send 1 file ({size}).", "{name} wants to send {n} files ({size})."),
  "file.saved": (v) =>
    plural(v.n, "1 file saved to the Downloads folder.", "{n} files saved to the Downloads folder."),
  "file.receiveFailed": "Couldn't receive the file: {e}",
  "file.listHint": 
    "Files you sent and received. Received files are saved to the download folder.",
  "file.listEmpty": 
    "No file transfers yet. During a connection, you can send files by dragging them onto the window.",
  "file.clearHistory": "Clear history",

  // ----- Updates -----
  "up.installed": "PeerDesk {v} installed",
  "up.brings": "What this update brings:",
  "up.available": "Update available",
  "up.later": "Later",
  "up.now": "Update now",
  "up.ready": "PeerDesk {v} is ready. You're using {c} now.",
  "up.readyShort": "PeerDesk {v} is ready.",
  "up.closeConnectionFirst": "Close the connection first, then update.",
  "up.downloadingPct": "Downloading… {pct}%",
  "up.downloading": "Downloading…",
  "up.installing": "Installing; the app will restart…",
  "up.failed": "Couldn't update: {e}",
  "up.readyToast": "PeerDesk {v} is downloaded. It will update itself when you're not using it.",
  "up.autoBrings": "PeerDesk updated itself. What this update brings:",
  "up.autoHint": "You can turn automatic updates off in Settings > About.",

  // ----- Bar on the shared side -----
  "bar.drag": "Drag to move",
  "bar.minimize": "Minimize to the taskbar",
  "bar.notRequested": "{perm}: not requested",
  "bar.on": "{perm} on. Click to turn off.",
  "bar.off": "{perm} off. Click to turn on.",
  "bar.youAreUsing": "you're using the mouse or keyboard",
  "bar.connected": "connected",
  "bar.seesAndControls": "sees your screen, can control it",
  "bar.sees": "sees your screen",
} satisfies Record<keyof typeof tr, Entry>;
