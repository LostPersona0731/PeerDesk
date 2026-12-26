# Changelog

English release notes, shown on the GitHub release pages and in the app when
it speaks English; CHANGELOG.md has the Turkish ones. Keep both files in step:
same versions, same items (a test checks the count), one sentence per item,
starting with `- `.

## 0.9.4

- Copy or cut files and folders on one computer and paste them on the other: on the desktop, in folders and into programs such as browsers, in both directions; the "Copy / paste" permission is enough (both sides need 0.9.4).
- Copied pictures and screenshots can be pasted on the other side too (both sides need 0.9.4).
- Switch on your sleeping computer from afar (Wake on LAN): under Settings > Security, for devices with unattended access; off by default, and the BIOS and the network card have to allow it.
- During unattended connections the computer stays awake, and files sent by a device you gave the file permission are accepted without asking.
- When two versions do not match and cannot connect, both sides now say why.
- Devices on the local network are looked for only on networks marked "Private" in Windows; on any other network the home page says so.
- Safer and sturdier: connection requests are asked about one at a time, received files are checked against the offer, and swapping sides never allows more than you approved.

## 0.9.3

- New "Full access" option (Settings > Security, off by default): while it is on, devices with "Full access" ticked in their settings can also use PeerDesk itself and administrator windows such as Task Manager when they have control.
- When you take the mouse while sharing your screen, control no longer slips right back: you have to leave it alone for 2 seconds even if the other side clicks, or 4 seconds if it only moves the mouse.
- Your mouse and keyboard no longer go to the other computer while the viewer window is not in use, also when a game is open over it or next to it.
- The screen of the computer you connect to now opens in a window of its own, with its bar at the top; PeerDesk stays open behind it, so you can use the home page and settings during the connection.

## 0.9.2

- You can choose the monitor to share: whoever connects sees only that one and can't switch to the others (Settings > Video and audio).
- While you control the other computer, your pointer now takes the same shape as over there: a hand over links, a text cursor over text, resize arrows at window edges (both sides need 0.9.2).
- The bars at the top during a connection are plainer: no more glow, shine or coloured frame.
- Fixed several causes of the picture rarely not arriving even though the request was accepted.
- After the person sharing their screen clicks the bar at the top, the other side's Windows, Ctrl and other keys now keep working.
- When your keys do nothing on the other computer, the screen says why: a window running as administrator, or PeerDesk's own window, is in front there (both sides need 0.9.2).

## 0.9.1

- Mouse control passes properly between the two sides: when the person at the shared computer moves the mouse they get control at once, and it goes back after 2.5 seconds without a touch or when the other side clicks.
- You can swap sides: while someone is connected to you, ask from the bar at the top to connect to their screen instead; the other side approves (both sides need 0.9.1).
- 12 new languages: Spanish, French, German, Italian, Portuguese, Russian, Chinese, Japanese, Korean, Arabic, Hindi and Indonesian.
- The bars at the top during a connection are new on both sides; whoever shares their screen sees at a glance who is connected and who has control.
- Monitors are now called "Main monitor", "Monitor 2" and so on, and when the other side switches monitors the bar on your screen moves to that one too.
- PeerDesk devices on your local network are listed on the home page by themselves with a LOCAL mark; you can turn this off under Settings > Security.
- Unpin the bar shown while you share your screen and it no longer stays on top: other windows can cover it.
- The "Ready to connect", "End-to-end encrypted" and "Direct P2P" marks on the home page stand out more.

## 0.9.0

- We are sorry for the problems in 0.8.2 and 0.8.3 (including a freeze when someone connected); the changes in those versions were rolled back.
- PeerDesk is back to how it worked in 0.8.1; we will bring the rolled-back improvements back once they have been tested thoroughly.

## 0.8.1

- Hiding the wallpaper while your screen is shared is now off for everyone; if it stayed on from the previous version it is turned off, and you can turn it on under Settings > Video and audio.
- The Windows key and its shortcuts now always go to the other side by default; the previous choice is switched to this once and can be changed in Settings.

## 0.8.0

- You can pick a colour theme: Purple (default) or Graphite under Settings > Appearance.
- Both sides can send each other messages during a connection.
- PeerDesk downloads new versions in the background and updates itself at a moment you're not using it, never during a connection; you can turn this off under Settings > About.
- You can check for updates right away from Settings > About.
- Connection history: your connections, incoming requests and file transfers are listed on this computer and can be cleared at any time.
- Incognito mode now appears under a new throwaway ID and name every time and records nothing.
- You can keep a log file for troubleshooting (Settings > About, off by default); IP addresses are left out.
- A connection inside the local network shows as "local network" in the connection info.
- You can choose the port for direct connections in Settings > Security; if it is taken, PeerDesk stays offline and says why.
- You can choose where the Windows key and its shortcuts go: always to the other side, only in full screen (default) or on this computer.
- You can hide your desktop wallpaper while your screen is shared (Settings > Video and audio, off by default): the other side sees a sharper picture and less data is sent; it comes back when the connection ends, slideshows too.
- File offers that arrive one after another are asked about in turn; the first one is no longer lost.
- Closing the laptop lid or unplugging the shared screen no longer freezes the picture; the main screen is shared instead.
- Dragging the top bar in full screen leaves full screen, and the window can be snapped to the edge of the screen.

Thanks to LostPersona0731 for the chat, automatic updates, connection history, incognito mode, port choice, shortcuts and wallpaper.

## 0.7.0

- The interface can now be in English: pick Automatic, Türkçe or English under Settings > Device > Language; Automatic uses Turkish when Windows is in Turkish and English otherwise.
- The tray menu, the connection bar, the update windows and the installer speak English too.
- The Windows key and its shortcuts reach the other computer even when you use your own computer through another remote desktop tool or run key remapping software.

Thanks to LostPersona0731 for the language support.

## 0.6.2

- The Windows key and its shortcuts now work on the computer you control: Win, Win+arrow keys (including moving a window to another screen), Win+D, Alt+Tab, Ctrl+Esc and the like act over there instead of on your own computer.

## 0.6.1

- Security: the computer you connect to can no longer see your screen or control your computer, even if it runs a modified PeerDesk.
- Only one connection can be open at a time; an unattended connection that arrives while an approval dialog is open can no longer stay hidden.
- Fixed a rare freeze when a connection starts.
- Closing the window while waiting to connect also cancels the request.
- The installer now carries the PeerDesk logo.
- "Start with Windows" stays in step with the startup apps list in Task Manager, so you can switch it there too.
- The labels on the home page can be clicked: network status, what end-to-end encryption means, and the connection route setting.

Thanks to LostPersona0731 for these fixes.

## 0.6.0

- Unattended access: devices you choose can connect without waiting for approval, even when nobody is at the computer.
- Pick which device may connect unattended and what it may use from the pencil button on the device; while the master switch in Settings > Security is off, nobody gets in without approval.
- When an unattended connection opens you get a notification, and you can end it from the connection bar at any time.
- Closing the window keeps PeerDesk running in the notification area, so requests still reach you. To quit completely, right-click the icon and choose Quit.
- PeerDesk no longer opens twice; if it is already running, its window comes to the front.
- Remote control now also pauses briefly while the person at the shared computer types, not only when they move the mouse.
- Running file transfers can be cancelled from either side, and switching off file transfer stops the ones in progress.

## 0.5.6

- The bar on the shared computer is simpler: it shows only the device name.
- The bar's minimize button sends it to the taskbar; open it again from the PeerDesk connection button there.

## 0.5.5

- When you have control and the other side uses their mouse, you now see their pointer.
- Device names on the top bars show at most 5 letters; hover to see the full name.
- The top bar can be tucked away: press the arrow on the bar and reopen it from the small tab at the bottom. Works on both sides.

## 0.5.0

- New "Start with Windows" option in Settings > Device: PeerDesk starts minimized when the computer starts.
- If a connection request arrives while PeerDesk is minimized, the window comes to the front so the request isn't missed.
- Uninstalling PeerDesk also removes its startup entry.

## 0.4.0

- Devices now show by name: connection requests, history and the connection bar show the device name instead of a long ID.
- Name your device on first start; the Windows name is filled in, or type your own.
- Incognito mode now hides only the device name.
- Passwords are gone; restricted request mode replaces them: when on, only devices you know can send requests.
- You can renew your ID in Settings; the old ID stops working for good.
- Redesigned settings.
- The other side's pointer is the size of a real mouse pointer with no label, and stays visible while you use your mouse.
- After an update, what's new is shown in a window.

## 0.3.0

- While the other side only watches, their mouse shows as a separate pointer on your screen.
- With control on, moving your own mouse pauses the other side's control; it returns once your mouse has been still for 1.5 seconds.
- The connection bar is now a small window of its own, so whatever you were doing in the app isn't interrupted.
- During a connection the home screen is closed to new connections and says you already have one.
- A connection request closes by itself when the other side gives up, and you can cancel while connecting.
- Transferred files moved to the sidebar: the history is kept and can be cleared with one click.
- The update window lists what's new item by item.

## 0.2.0

- During a connection the PeerDesk window is hidden from the other side and cannot be clicked remotely.
- Giving mouse/keyboard control no longer shows two pointers.
- Sound is sent with redundancy against losses, and the buffer adapts to the network.
- Better picture quality and smoothness.
- Automatic updates.
