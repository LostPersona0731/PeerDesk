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
  "privacy.onAs": "On, throwaway name: {name}",
  "privacy.offName": "Off, your name: {name}",
  "privacy.noName": "none",
  "privacy.incognitoHint": "Appear under a throwaway ID and name, with nothing recorded",
  "privacy.incognitoOn": "Incognito is on: you appear under a throwaway ID and name, and nothing is recorded.",
  "privacy.incognitoOff": "Incognito is off: your usual ID and name are back.",
  "privacy.busy": "Incognito can't be switched while connected. Disconnect first.",
  "privacy.banner":
    "You're incognito: you appear as {name}, under a throwaway ID. Your recent devices are hidden, and connections and transfers made now aren't recorded.",

  // ----- File transfers in the sidebar -----
  "transfers.hint": "Files sent and received",
  "transfers.title": "File transfers",
  "transfers.none": "No transfers yet",

  // ----- Connection history -----
  "hist.title": "Connection history",
  "hist.hint": "Who connected when, and what happened",
  "hist.listHint":
    "Connections and requests on this computer. The record stays on this computer only; nothing is recorded while incognito.",
  "hist.none": "Nothing recorded yet",
  "hist.empty": "No connections recorded yet.",
  "hist.last": "Last: {name} · {ago}",
  "hist.clear": "Clear history",
  "hist.clearTitle": "Clear the connection history?",
  "hist.clearText": "Every connection record on this computer is deleted. This can't be undone.",
  "hist.clearOk": "Delete",
  "hist.cleared": "Connection history cleared.",
  "hist.more": "Older entries",
  "hist.in": "Connected to you",
  "hist.out": "You connected",
  "hist.live": "connected now",
  "hist.cut": "cut short",
  "hist.youDeclined": "You declined the request",
  "hist.theyDeclined": "Your request was declined",
  "hist.missed": "Missed request",
  "hist.failed": "Couldn't connect",
  "hist.unreachable": "the device couldn't be reached",
  "hist.device": "Device",
  "hist.at": "When",
  "hist.started": "Started",
  "hist.endedAt": "Ended",
  "hist.granted": "Permissions",
  "hist.asked": "Asked for",
  "hist.view": "Seeing the screen",
  "hist.nothing": "none",
  "hist.unattended": "Connected without asking (unattended access).",
  "hist.permsChanged": "Permissions changed: {list}",
  "hist.sent": "Sent",
  "hist.received": "Received",
  "hist.moreFiles": "and {n} more",
  "hist.savedAs": "Saved as",
  "hist.folder": "Saved to: {dir}",
  "hist.fOffered": "waiting for an answer",
  "hist.fAccepted": "in progress",
  "hist.fSaved": "saved",
  "hist.fDelivered": "delivered",
  "hist.fDeclinedByYou": "you declined",
  "hist.fDeclinedByThem": "declined",
  "hist.fCancelled": "cancelled",
  "hist.fFailed": "failed",
  "hist.fInterrupted": "cut short",
  "hist.reason": "How it ended",
  "hist.endedYou": "You disconnected",
  "hist.endedPeer": "The other side disconnected",
  "hist.endedReversed": "Sides were swapped, went on the other way round",
  "hist.endedLost": "Connection lost ({reason})",
  "hist.seconds": "{n} s",
  "hist.minutes": "{n} min",
  "hist.hours": "{h} h {m} min",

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
  "home.viewingText": "The screen of {name} is open in its own window. What you do here stays on this device.",
  "home.backToScreen": "Back to the screen",
  "home.peerId": "ID of the remote device",
  "home.connect": "Connect",
  "home.waiting": "Waiting for the other side to accept…",
  "home.whatIsIt": "What does this mean?",
  "home.routeHint": "Choose the connection route",
  "home.routeDirect": "Direct P2P",
  "home.routeHidden": "IP address always hidden",
  "home.lan": "Devices on your local network",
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
  "dev.local": "On the same local network as you right now",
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
  "dev.fullOff": "Off: this device can't use PeerDesk or administrator windows here.",
  "dev.fullOn": "When it connects, it can also use PeerDesk, its settings and administrator windows such as Task Manager. Give this only to devices you trust.",
  "dev.fullMasterOff": "Full access is off in Settings > Security; until you turn it on, this has no effect.",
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
    "The connection cannot be made because the two versions do not match. Please make sure both sides use the latest version.",
  "conn.incompatibleIncoming":
    "A device tried to connect, but the two versions do not match. Please make sure both sides use the latest version.",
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
  "set.deferred": "This change applies when the session ends.",
  "set.incognitoNote":
    "Incognito is on: right now you appear as {name}, under a throwaway ID. Your usual name and ID come back when it's off.",
  // Both languages, so it can be found in either.
  "set.language": "Language / Dil",
  "set.uiLanguage": "Interface language",
  "set.uiLanguageHint": "Automatic: the language Windows is in, or English if PeerDesk does not speak it.",
  "set.langAuto": "Automatic",
  "set.appearance": "Appearance",
  "set.theme": "Theme",
  "set.themeHint": "Only the colours change; layout and sizes stay the same.",
  "set.themePurple": "Purple (default)",
  "set.themeGraphite": "Graphite",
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
  "set.fullAccess": "Full access",
  "set.fullAccessHint": "Only devices with \"Full access\" ticked (edit the device) can also use PeerDesk itself and administrator windows such as Task Manager while they have control. For everyone else they stay closed. Not Windows' permission prompt (UAC) or the lock screen.",
  "set.fullAccessConfirm": "From now on, devices with \"Full access\" ticked (edit the device) can use this computer as an administrator while they have control, and change PeerDesk's settings too. Nobody else who connects can. Windows will ask for administrator permission once.",
  "set.fullAccessLimited": "Full access is on, but this Windows account is not an administrator: the other side can use PeerDesk, not administrator windows.",
  "set.fullAccessDeclined": "The permission Windows asked for was not given; full access stays off.",
  "req.fullAccess": "Full access is on for this device: if you allow control, it can also use PeerDesk and administrator windows.",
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
  "set.lan": "Find devices on the local network",
  "set.lanHint":
    "Devices with PeerDesk open on the same network show up on the home page by themselves, and they see this device's name and ID. Connecting still needs approval. This device stays hidden in incognito mode and while your IP address is hidden. It works only on networks set to Private in Windows; devices there also see this device's local address.",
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
  "set.mediaSub": "Picture, sound and keyboard during a connection.",
  "set.whileViewing": "While you view another device",
  "set.whileShared": "While someone is connected to this device",
  "set.shareMonitor": "Monitor to share",
  "set.shareMonitorHint": "Whoever connects sees only the monitor you choose and can't switch to the others. You can change it during a connection too. While the chosen monitor isn't connected, no screen is shown.",
  "set.shareMonitorAll": "All monitors",
  "set.shareMonitorAway": "Chosen monitor (not connected)",
  "set.hideWallpaper": "Hide the wallpaper",
  "set.hideWallpaperHint":
    "Your desktop shows a plain background during the connection, and your wallpaper comes back when it ends. The other side sees a sharper picture and less data is sent. A slideshow pauses and comes back as it was; Windows Spotlight or a different wallpaper on each screen is left as it is.",
  "set.gpu": "Encode on the graphics card",
  "set.gpuHint": 
    "The other side compresses the picture on its graphics card: less CPU, smoother picture.",
  "set.audio": "Stream sound",
  "set.audioHint": "The sound of the computer you're viewing plays on yours.",
  "set.systemKeys": "Windows shortcuts",
  "set.systemKeysHint":
    "Where keys like Win, Win+arrow keys, Win+D, Alt+Tab and Ctrl+Esc act. Applies while you may use the mouse and keyboard; Ctrl+Alt+Del and Win+L always act on this computer.",
  "set.systemKeysRemote": "Always send to the other side",
  "set.systemKeysFullScreen": "Send to the other side in full screen only",
  "set.systemKeysLocal": "Keep them on this computer",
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
  "set.troubleshooting": "Troubleshooting",
  "set.logFile": "Keep a log file",
  "set.logFileHint":
    "Writes what PeerDesk does to a file you can send to the developer if something goes wrong. IP addresses are left out, and nothing is written while incognito.",
  "set.logFolder": "Log folder",
  "set.logFolderHint": "The last two files are kept, up to 5 MB each.",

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

  // ----- Swapping sides during a connection -----
  "rev.button": "Swap sides: connect to their screen",
  "rev.unsupported": "The other side's PeerDesk is too old to swap sides.",
  "rev.declined": "The other side declined the swap.",
  "rev.failed": "Couldn't swap sides: {e}",
  "rev.badge": "Wants to swap sides",
  // Follows the other side's name.
  "rev.text": "now wants to see this device's screen. If you accept, you stop seeing theirs. Choose what else to allow:",
  "rev.nowViewing": "Sides swapped: you now see {name}.",
  "rev.nowShared": "Sides swapped: {name} now sees your screen.",

  // ----- Viewing another device -----
  "sess.waiting": "Waiting for the picture…",
  "sess.noScreen": "Permission to see the screen wasn't given.",
  "sess.startFailed": "Couldn't start the picture: {e}",
  "sess.closed": "Connection closed.",
  "sess.ended": "Connection ended: {reason}",
  "sess.peerTurnedOn": "The other side turned on: {perm}",
  "sess.peerTurnedOff": "The other side turned off: {perm}",
  "sess.mainScreen": "Main monitor",
  "sess.screenN": "Monitor {i}",
  "sess.stopped": "The picture stopped: {reason}",
  // Why the picture stopped (`stop_reason` codes from the host).
  "sess.stopNotPermitted": "no permission to see the screen",
  "sess.stopStartFailed": "screen sharing didn't start on the other side",
  "sess.stopMonitorAway": "the shared monitor isn't connected right now",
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
  "sess.blockedPeerDesk": "PeerDesk's own window is in front over there and takes no keys from you. Click elsewhere on the screen first.",
  "sess.blockedElevated": "A window running as administrator is in front over there; Windows blocks your keys and clicks.",
  "sess.drag": "Drag to move the window",
  "sess.screen": "Screen",
  "sess.fit": "Picture size",
  "sess.fitFit": "Fit",
  "sess.fitStretch": "Stretch",
  "sess.fitOriginal": "Actual size",
  "sess.systemKeys": "Windows shortcuts (Win, Alt+Tab…): {mode}",
  "sess.files": "Files: drag them onto the window to send",
  "sess.ownPeerDesk": "Open the PeerDesk window",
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
  "file.clipRecycled": "The files you cut were pasted on the other side. The originals are now in the Recycle Bin.",
  "file.clipKept": "The files you cut were pasted on the other side, but not all originals could be moved to the Recycle Bin. They are still where they were.",
  "file.clipTooMany": "Too many files on the clipboard to share. You can still send them by drag and drop.",
  "file.clipPictureTooBig": "The copied picture is too big to share through the clipboard. You can still send it as a file.",
  "file.waiting": "Waiting for approval",
  "file.sending": "Sending…",
  "file.delivered": "Delivered",
  "file.cancelled": "Cancelled",
  "file.downloaded": "Downloaded",
  "file.failed": "Failed",
  "file.incoming": "Incoming files",
  "file.incomingText": (v) =>
    plural(v.n, "{name} wants to send 1 file ({size}).", "{name} wants to send {n} files ({size})."),
  "req.queued": (v) =>
    plural(
      v.n,
      "1 more connection request is waiting. It comes up once you answer this one.",
      "{n} more connection requests are waiting. The next comes up once you answer this one.",
    ),
  "file.queued": (v) =>
    plural(
      v.n,
      "1 more file offer is waiting. It comes up once you answer this one.",
      "{n} more file offers are waiting. The next comes up once you answer this one.",
    ),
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
  "bar.pinned": "Always on top. Click to let other windows cover it.",
  "bar.unpinned": "Not kept on top. Click to keep it above other windows.",
  "bar.notRequested": "{perm}: not requested",
  "bar.on": "{perm} on. Click to turn off.",
  "bar.off": "{perm} off. Click to turn on.",
  "bar.youAreUsing": "you're using the mouse or keyboard",
  // The state in the bar, as short as can be.
  "bar.sLocal": "You have control",
  "bar.sConnected": "Connected",
  "bar.sControls": "Can control",
  "bar.sSees": "Sees your screen",
  "bar.connected": "connected",
  "bar.seesAndControls": "sees your screen, can control it",
  "bar.sees": "sees your screen",

  // ----- Chat (both sides; kept only while connected) -----
  "chat.title": "Chat",
  "chat.toggle": "Chat",
  "chat.placeholder": "Write a message…",
  "chat.send": "Send (Enter). New line: Shift+Enter",
  "chat.empty": "Messages are kept only while you're connected; they're deleted when the connection ends.",
  "chat.newMessage": "New message: {text}",
  "chat.sendFailed": "Couldn't send the message: {e}",
} satisfies Record<keyof typeof tr, Entry>;
