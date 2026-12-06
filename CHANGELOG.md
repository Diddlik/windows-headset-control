# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0] - 2026-12-06

### Added

- Mic level slider in the panel and the window, 0 to 100. It moves the Windows recording
  level of the default microphone, which is what the vendor software's mic volume does.
  The control pipe takes `{"command":"micLevel","value":80}` and reports `micLevel`.

## [0.4.0] - 2026-12-05

### Added

- **Stream deck control.** The tray now answers on the local pipe
  `\\.\pipe\HeadsetTray.Control`: one JSON request per connection, the state as one JSON
  line back. Other programs on the PC can toggle the mic mute, step noise control, move the
  game/chat balance and mic monitoring, and pick the EQ preset, and read the battery and
  the values. The new OpenDeckN3 plugin "Headset" uses it for keys and dials. Remote
  clients are refused. See `docs/control-pipe.md`.
- **More hotkeys.** Ctrl+Alt+G and Ctrl+Alt+C move the game/chat balance toward game and
  toward chat, Ctrl+Alt+P selects the next EQ preset. Letters whose AltGr combination types
  a character on a German keyboard (E, Q) are left alone.

## [0.3.0] - 2026-12-05

The first stable release of this fork: everything from the 0.3.0 betas, plus the
changes below.

### Added

- **Changes on screen.** When a setting changes on the headset (the wheel, the mic switch,
  noise control, the EQ preset, the wheel function, the link), a small notice shows at the
  bottom of the screen for a moment, over every window. It takes no clicks and no focus,
  and stays away while the panel is open. Games in exclusive full screen hide it; in
  borderless full screen it shows. **Show changes on screen** turns it off.

### Fixed

- **The wheel's Off setting set step scaling instead.** A capture that changed one option
  at a time showed `0x02` is step scaling and `0x2F` is deactivated. The wheel now offers
  all five of Synapse's choices, named and ordered as Synapse has them: Game/Chat,
  BT volume, Step scaling, Mic monitor, Off.

## [0.3.0-beta.3] - 2026-12-05

### Added

- **Updates.** Once a day the app looks for a newer release, and **Check now** looks at once
  (panel settings and the window's App page, with a **Check for updates** switch). It reads
  the public release feed, not the GitHub API, so there is no rate limit to run into.
  **Install update** downloads the installer, checks it against the release's SHA-256
  checksum, runs it silently and starts the app again. Releases now carry that checksum.
- **Game profiles are set up in the window.** Pick a running game under **Add a game**,
  choose each game's EQ curve from a list, remove one with **x**, and choose what plays
  while no game runs. The panel's **Edit game profiles...** opens that page; the file is
  still there for hand edits.
- **The wheel says what each setting does**: Standard (game/chat balance), mic
  monitoring, Bluetooth volume, or deactivated.

### Changed

- The vendor EQ curves moved to the Equalizer page, next to the presets.

### Fixed

- **The Windows microphone mute is read at startup.** It was read before COM was set up on
  that thread, so the read always failed and the mute pill showed `--` until a headset
  event. Ported from m0n0rail's fork.
- **The tray tooltip is shown.** Under `NOTIFYICON_VERSION_4` the shell shows it only with
  `NIF_SHOWTIP`, which was never set. Ported from m0n0rail's fork.

## [0.3.0-beta.2] - 2026-12-05

### Added

- **Game profiles page** in the main window: switch them on or off, see every profile
  with its games and which one is in use, open the file to edit it, and apply any of the
  vendor EQ curves at once. The panel's settings gain a Game profiles switch too. Shown
  only for a headset whose EQ takes a profile's curve.
- **Supported headsets** on the window's Headset page: every model this app knows, and
  whether it is in use, plugged in, or not plugged in, with **Use** to switch. The panel's
  settings show the headset in use even when only one is plugged in.
- **Release pipeline**: the release workflow can be started by hand for an existing tag,
  takes its notes from this file, runs the tests first, and replaces the installer of a
  release that already exists.

## [0.3.0-beta.1] - 2026-12-05

First beta of this fork. Untested on V2 Pro hardware by this project.

### Added

- **BlackShark V2 Pro** (`0x0555`), from m0n0rail's captures in issue #5: battery, link,
  hardware mic mute, sidetone (shown as sent: the headset never answers a read of it), do
  not disturb, auto power off and mic EQ. Writes go out as interrupt OUT reports, and the
  dongle's opening request is sent once per session, as Synapse does. Silence means the
  headset is off, not that the dongle is stuck. Untested on hardware by this project.
- **Several headsets.** Each supported model is a profile (`headset-device::PROFILES`), and
  a driver per protocol family (`headset-driver`) owns its reads, writes and events. The
  panel and the window show only what the connected headset has, and list device-only
  settings generically. With more than one plugged in, the panel's settings and the
  window's Headset page pick one, and the choice is kept.
- **`headsetctl status`, `apply` and `--device`**: read and change any supported headset
  by name. `status --supported` lists the profiles. The parameter-id commands (`get`,
  `set`, `noise`, `eq`, `param`) speak the V3 Pro's protocol and refuse other headsets.

- **Audio equalizer** (`headsetctl eq`). The ten bands live on the headset in nine slots
  (`0x15`); `0x60` marks the active one. `eq` lists them, `eq --slot N` makes one of the
  four vendor presets active, and `--bands` replaces its gains (-6..=6 dB). A write is the
  five-frame sequence the vendor software sent for every switch and band change.
- **Equalizer in the panel**: the four presets as a segment row, and the active preset's
  bands as a graph whose points drag. A failed EQ read leaves the other readings alone.
  The sequence was captured over the cable and is sent the same way through the dongle.
- **Main window**, built with Slint: double-click the tray icon or pick *Open window* in
  its menu. Six pages after the redesign: Overview, Sound, Equalizer (presets and ten band
  sliders over the curve), Output routing (both switches with device pickers), Headset
  (wheel) and App (switches and appearance). Every control runs the same action as the
  panel, sends on release and shows the headset's read-back.
- **Game profiles** (tray menu, off by default). While a listed program runs, its EQ
  curve is on the headset; when it ends, the default comes back. Profiles live in
  `%APPDATA%\HeadsetTray\profiles.json`, which starts with Battlefield 6, Apex Legends,
  Call of Duty, Fortnite, Counter-Strike 2, Halo Infinite and Valorant bound to their
  executables, and the user's Game preset as the default. Curves go to slot 8, so the
  four vendor presets are never overwritten.
- **EQ library** (`headsetctl eq --library`, `eq --preset <key>`): the eleven vendor
  library curves whose bytes were captured, with the id the headset stores for each.

### Changed

- **Panel redesign** (`docs/design/redesign/`). New colours for dark, light and high
  contrast. Battery and microphone are two tiles; the mic tile says who is muting (the
  headset switch, Windows, or both). Game/Chat mix and sidetone are two sliders, not one
  behind a switch. ANC level is four buttons. The EQ card shows a small curve and opens a
  separate view with ten vertical band sliders. Settings are grouped.

## [0.2.0-alpha.6] - 2026-12-05

### Added

- **The PC variant of the BlackShark V3 Pro**, through its dongle (`0x0577`) and with
  the headset on its USB cable (`0x0576`). Captured on its own terms; it speaks the same
  protocol as the PS variant, except that over the cable byte 9 is `00` for every
  parameter and there is no link state to read.
- **The cable is used whenever it is present.** Plugging it into the PC drops the
  wireless link; the tray notices within a few seconds, switches, and goes back to the
  dongle when the cable comes out.
- **The panel says how the headset is connected**: `2.4 GHZ` or `USB CABLE`.
- **Charging** (`0x2A`, PC variant): the battery caption reads `CHARGING` while the cable
  is in.
- **Headset wheel** (`0x6A`, PC variant, dongle only): choose what the wheel adjusts.
  Only the four values that lined up unambiguously with a choice are offered.

## [0.2.0-alpha.5] - 2026-12-05

### Added

- **Low battery warning.** One notification when the battery reaches 15%, re-armed only
  once it is back at 20%, so a reading that wobbles around the line does not repeat it.
  On by default; a settings row turns it off.
- **Battery bar on the tray icon**, red at 15% or below. Drawn only while the level is
  known: an empty bar would read as 0%.
- **Global hotkeys**, off by default because they take the combination from every other
  program: Ctrl+Alt+M toggles the Windows mic mute, Ctrl+Alt+N steps noise control through
  off, ANC, and ambient. A combination already held elsewhere is reported, not retried.

## [0.2.0-alpha.4] - 2026-09-18

### Fixed

- **A dongle that has stopped answering now says so, instead of reading SEARCHING forever.**
  The dongle can wedge: it stays enumerated, Windows reports every interface healthy, the
  control collection still resolves and scores correctly, and it answers nothing at all.
  The tray had no way to describe that. `connected` was `Option<bool>` and `None` meant
  only "not read yet", which the panel drew as SEARCHING — the same thing it shows in the
  first second after launch — so a wedged dongle and a cold start looked identical, and
  neither the header nor the tooltip ever mentioned the one thing that clears it. This is
  not a guess about the cause: the first parameter the refresh asks for is answered by the
  dongle out of its own state rather than proxied over the wireless link, and it answers
  even with the headset powered off, so silence there is not "the headset is away" — it is
  the dongle itself having gone quiet. The header now reads NOT RESPONDING · REPLUG DONGLE
  and the tooltip says to unplug it and plug it back in.
- **Silence is no longer reported as a malformed response.** A request that went unanswered
  came back as `ProtocolMismatch`, the error that means the device replied and the reply
  was wrong. Two different conditions with different causes and different remedies shared
  one variant, and the only way to tell them apart was to match on the text of the message,
  so the tray did not try. Not answering at all is now its own error carrying the parameter,
  the wait, and how many unrelated events arrived. The wording callers see is unchanged.
- **The device thread stopped hammering a dongle that was never going to answer.** A failed
  refresh left the refresh timer untouched, so the worker re-ran the whole read sequence
  every couple of seconds — each attempt blocking for a full exchange timeout — for as long
  as the condition lasted, reporting it only at a log level nothing was listening to.
  Retries now back off, and once the dongle is judged unresponsive they drop to one attempt
  every fifteen seconds.

## [0.2.0-alpha.3] - 2026-09-04

### Fixed

- **Switch output when off stopped working, permanently and silently.** The record of where
  the sound came from doubles as the "we owe you a move back" flag, and its presence was
  read as "already switched". Endpoint ids do not live forever — a reinstalled driver or a
  re-enumerated dongle retires one — so once that record named an endpoint the machine no
  longer had, it could never be discharged and never be replaced. Every later power-off and
  power-on did nothing at all. A record now counts only while its endpoint still exists,
  and one that never reappears is given up on after about ten seconds rather than being
  kept forever.

### Added

- **The output switch says when it can't do its job.** No device chosen, the chosen device
  unplugged, Windows refusing the change, or the device you were on having disappeared: each
  raises a notification the first time and stays on the settings row until it clears.
  Previously all four were `tracing` calls at a level no subscriber was listening to.
- `headset-tray.exe --explain-output`, which reports what the switch would do for a
  powered-off and a powered-on headset, and why, without moving anything.
- **Split game and chat**, off by default. The headset presents two playback endpoints and
  Windows keeps a separate default for calls, so the two exist precisely to be pointed at
  different roles. Putting the sound *back* the way it was found cannot do that — it names
  one endpoint — and setting that one endpoint into all three of Windows' roles overwrote a
  communications default aimed at the chat channel, so the voices came out of the game
  channel. Turn the setting on, pick a **Game channel** and a **Chat channel**, and a
  headset coming back gets ordinary sound on the first and calls on the second. Left off,
  nothing about the switch changes.

## [0.1.0-alpha.2] - 2026-08-05

### Fixed

- **The game/chat slider ran backwards.** The panel labelled low values CHAT and high
  values GAME, so dragging toward GAME moved the mix toward chat. `0x00` is full game and
  `0x14` full chat — a direction the captures never established, since they record the
  range and the clamps but not which end is which.

### Added

- **Switch output when off.** Turning the headset off moves Windows' sound to a
  device you choose, and turning it back on puts it where it was. Off by default. The
  trigger is the headset's link state — no power-button event exists in the protocol — so
  an auto-sleep or going out of range counts too, debounced by two seconds. Setting the
  default output has no documented Windows API; see
  [`docs/undocumented-apis.md`](docs/undocumented-apis.md).
- A light theme. It follows your Windows setting by default, with an **Appearance** override
  in settings. High contrast still wins over both.

## [0.1.0-alpha.1] - 2026-08-02

First released build. Alpha: it speaks a protocol reconstructed by observation and has been
run against exactly one headset.

### Added

- **An installer.** A per-user setup executable with a Start menu entry, published on the
  releases page. No administrator rights, no driver, no service.
- **An application icon.** The headset the tray draws, embedded in the executable at five
  sizes, so Explorer, the Start menu, and the shortcut all show it.

- Noise control: off, ANC, or ambient, with an ANC level of 1–4. Exposed as `headsetctl
  noise` and as a segmented control in the tray panel. Parameter `0x12`, identified by
  capture — see `docs/device-research.md`.
- The tray icon can be operated from the keyboard: focus it and press Enter or Space.
- A high-contrast palette, applied when Windows high contrast is on.
- A stable notification-icon identity, so a pin-to-taskbar choice survives reinstalling.
- A Direct2D tray panel, replacing the context-menu-only interface.

### Fixed

- The tray icon no longer disappears permanently when Explorer restarts.
- The panel opens on the monitor its icon is on, rather than being clamped to the primary
  display's work area.
- The panel renders at the display's real pixel density instead of being stretched.
- The panel is placed clear of a taskbar docked to the left or right, instead of over it.
- A second launch raises the running instance instead of adding a duplicate tray icon.
- The panel holds its bottom edge when its height changes, instead of growing downward
  over the taskbar.
- Changing a noise setting updates the panel immediately rather than a beat later.

### Changed

- Dual-licensed under MIT OR Apache-2.0. Previously unlicensed and all rights reserved.
