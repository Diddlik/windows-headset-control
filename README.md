# windows-headset-control

Control your Razer BlackShark V3 Pro or V2 Pro headset from the Windows tray, without running Synapse.

> This is a fork of [cunningorb/windows-headset-control](https://github.com/cunningorb/windows-headset-control),
> developed further here: main window, equalizer, game profiles, output routing, and support
> for more than one headset model, starting with the BlackShark V2 Pro.

<img src="docs/images/panel.png" alt="The tray panel on the V3 Pro: battery, microphone, game/chat balance, sidetone, noise control and equalizer" width="300"> <img src="docs/images/panel-v2-pro.png" alt="The tray panel on the V2 Pro: battery, microphone, sidetone, do not disturb, auto power off and mic EQ" width="300">

Battery, microphone mute, sidetone, game/chat balance, noise cancellation and the
equalizer, in a panel that opens from the notification area and closes when you click
away. The panel shows only what your headset has: the V3 Pro on the left, the V2 Pro on
the right. A main window has room for the rest. It uses around 30 MB
of memory and starts with Windows if you let it.

- Runs as a normal user. No administrator rights.
- Installs no driver and no service.
- Never touches firmware.
- No network access and no telemetry, ever.

## Will it work with my headset?

**These headsets, and only these:**

| Headset | Connection | USB product id |
| --- | --- | --- |
| BlackShark V3 Pro, PlayStation (PS) | USB dongle | `0x101B` |
| BlackShark V3 Pro, PC | USB dongle | `0x0577` |
| BlackShark V3 Pro, PC | headset on its USB cable | `0x0576` |
| BlackShark V2 Pro | USB dongle | `0x0555` |

All USB vendor id `0x1532`. Other products **are not supported**, including other
BlackShark models. The V2 Pro has battery, mic mute, sidetone, do not disturb, auto power
off and mic EQ; it has no game/chat balance, noise control or equalizer the app can set. Its
protocol was captured by m0n0rail ([issue #5](https://github.com/cunningorb/windows-headset-control/issues/5)),
and the app shows only what that work established. With more than one headset plugged in,
pick one in the panel's settings or with `headsetctl --device`. This talks to the
headset in a language worked out by watching it, not from documentation, so a different
product id is a different device until somebody does that work again.

Not sure what you have? Install it and run `headsetctl status`, or
`headsetctl list --vendor-id 0x1532`. If that
prints nothing, this can't talk to your headset.

## Install

**[Download the latest release](https://github.com/Diddlik/windows-headset-control/releases/latest)**
and run the setup executable. It installs for you only, adds a Start menu entry, and offers
to start with Windows.

**Windows will warn you.** The installer isn't code-signed, so SmartScreen shows "Windows
protected your PC". Choose **More info**, then **Run anyway**.

To remove it: Settings → Installed apps → Headset Tray → Uninstall.

**Updates.** The app looks for a newer release once a day (**Check for updates** in the
settings and on the App page; **Check now** looks at once). It reads the repository's
public release feed, not the GitHub API, so it never runs into the API's rate limit. Nothing
is installed until you choose **Install update**; the installer is checked against the
release's SHA-256 checksum first, then runs, and the app starts again. A stable version is
offered stable releases only; a beta is offered betas too.

## Using it

Click the tray icon to open the panel.

**Battery and microphone** are shown at the top. The mic reads `MUTED` if *either* the
headset's own switch or Windows is muting you, because either one silences you — clicking
it toggles the Windows side, since no software can move a physical switch.

**Sidetone** (0–15) is how much of your own voice you hear. **Game/chat balance** (0–20)
mixes the two audio channels the headset presents. The button switches which one the slider
drives; drag it and let go, and the change is sent once. **Mic level** (0–100) is the
Windows recording level of the default microphone, the same control Synapse's mic volume
moves. Mic enhancements such as noise reduction or voice clarity run inside Synapse on the
PC, not in the headset, so this app has none.

**Noise control** is off, ANC, or ambient.

**Equalizer** switches between the headset's four presets (Standard, Game, Movie,
Music) and shows the active one's ten bands. Drag a point up or down to change that
band, -6 to +6 dB; it is written when you let go and stored on the headset, where
Synapse sees it too.

The header says how the headset is reached: `2.4 GHZ` through the dongle, `USB CABLE`
when it is plugged into the PC. Plugging the cable in drops the wireless link, so the
tray switches to the cable by itself and back to the dongle when you unplug it. On the
PC variant the battery reads `CHARGING` while the cable is in, and settings offer
**Changes on screen**: turn the wheel or flip the mic switch and a small notice shows the
new value for a moment, over every window, without taking the focus. Off with **Show
changes on screen**.

**Headset wheel**: what the wheel on the headset adjusts, with Synapse's choices: Standard
(game/chat balance), the audio functions Bluetooth volume, step scaling and mic
monitoring, or deactivated. That setting is only offered through the dongle, the one path where it
was observed.

<img src="docs/images/panel-noise.png" alt="Ambient mode selected, with the ANC level retained" width="300">

ANC has four levels. Ambient has none — so the level track goes quiet in that mode, but
keeps showing where ANC will land when you switch back, because the headset remembers.

**Nothing on screen is a guess.** A value the headset refuses shows as `--`, never as a
number. Losing the wireless link clears the readings rather than leaving stale ones up. And
after every change, the tray asks the headset what it actually holds — so if it disagrees
with what you asked for, you see the truth.

The tray icon carries a small **battery bar**, red at 15% or below, and you get one
notification when it gets there (turn that off under **Low battery warning**). Nothing is
drawn while the level is unknown.

**Global hotkeys** are off until you turn them on in settings:

| Keys | Does |
| --- | --- |
| Ctrl+Alt+M | Toggles the Windows mic mute |
| Ctrl+Alt+N | Steps noise control through off, ANC, and ambient |
| Ctrl+Alt+G / Ctrl+Alt+C | Moves the game/chat balance toward game / toward chat |
| Ctrl+Alt+P | Next EQ preset |

If another program already holds a combination, you're told which one.

**Stream deck.** The [OpenDeckN3](https://github.com/Diddlik/OpenDeckN3) plugin "Headset"
puts the same controls on keys and dials, and shows the battery, the mute, and the values
on the deck. It talks to this app over a local pipe; see
[docs/control-pipe.md](docs/control-pipe.md).

Right-click the icon for Refresh and Exit. The gear opens settings: start with Windows, and
whether to warn you when Synapse is running (it can fight this app for the same settings).

**Switch output when off** moves Windows' sound to another device when the
headset goes quiet, and puts it back when the headset returns. Turn it on in settings and
pick the device under **Play through** — your speakers, usually. It's off until you do
both.

Holding the power button is what turns the headset off, and that's what this reacts to.
The headset reports that its link dropped, not *why*, so an auto-sleep or walking out of
range looks the same and will also move your sound. Brief dropouts won't: nothing moves
until the link has held its new state for a couple of seconds.

It puts you back exactly where you were, not on a guess — the dongle presents two
playback devices (Game and Chat) and only you know which one you were using. If the tray
is closed or restarted while your headset is off, it still remembers what it owes you.

Windows offers no supported way for a program to change the default playback device, so
this uses the same undocumented interface every audio switcher uses. If it ever stops
working, nothing moves and you're left where you were.
[`docs/undocumented-apis.md`](docs/undocumented-apis.md) is the full record.

**When it doesn't move your sound, it says so.** You get a notification the first time,
and the reason stays on the **Switch output when off** row in settings until it works
again. For the full picture — which device is chosen, which one you're owed a move back to,
and what would happen right now — run:

```powershell
headset-tray.exe --explain-output
```

It only reads; it won't move anything.

**Split game and chat** is a separate switch, off by default. The headset shows up in
Windows as two playback devices — a game channel and a chat channel — and Windows keeps a
separate default for calls, so the two are there to be used for different things. Turn it
on, pick a **Game channel** and a **Chat channel**, and whenever the headset powers on your
ordinary sound goes to the first and your calls to the second. Leave it off and the tray
won't touch which device your calls use.

**Game profiles** switch the equalizer when a game starts, and back when it ends. Set
them up on the main window's **Game profiles** page:

1. Turn **Game profiles** on.
2. Start the game, then pick it under **Add a game**. It gets its own row.
3. Pick the row's EQ curve. **x** removes a row.
4. **No game running** picks the curve for the rest of the time, or leaves the EQ alone.

The list starts with seven games already bound to their executables and the vendor's
curve for each. It lives in a file you can also edit by hand, for your own curves or
several programs in one profile (**Edit the file instead** on the page):

```json
{
  "default": "Game",
  "profiles": [
    { "name": "Battlefield 6", "preset": "battlefield6", "processes": ["bf6.exe"] },
    { "name": "My CS2", "preset": "cs2", "bands": [-2, -1, -1, -2, 3, 4, 1, 1, 2, 1],
      "processes": ["cs2.exe"] },
    { "name": "Game", "preset": "game" }
  ]
}
```

`preset` is a curve from `headsetctl eq --library`; `bands` (ten values, -6 to 6 dB,
31 Hz to 16 kHz) replaces it with your own. The first profile whose program is running
wins; with none running, `default` comes back. A default of `standard`, `game`, `movie`
or `music` makes that preset active as you have set it rather than copying a curve.
Game curves go into the headset's ninth EQ slot, so your four presets are never
overwritten. Synapse has game profiles of its own; with both running, they will fight.

The panel **follows your Windows light or dark setting** by default. **Appearance** in
settings overrides that — auto, dark, or light. If you use Windows high contrast, it wins
over all three.

### The main window

Double-click the tray icon, or pick **Open window** in its menu. It has six pages:
Overview, Sound, Equalizer, Output routing, Headset and App. Every control does the
same thing as in the panel: it sends when you let go, and shows what the headset reads
back.

<img src="docs/images/window-overview.png" alt="Main window, Overview page" width="440"> <img src="docs/images/window-eq.png" alt="Main window, Equalizer page with ten band sliders over the curve" width="440">

The **Equalizer** page has a slider for each of the ten bands over the curve. The
**Headset** page lists what only your headset has: the wheel function on the V3 Pro's PC
dongle, or do not disturb, auto power off and mic EQ on the V2 Pro.

<img src="docs/images/window-v2-headset.png" alt="Main window, Headset page on the V2 Pro" width="440">

The **Game profiles** page lists every game with its EQ curve and shows the one in use.
Add a running game, change its curve, or remove it, right there. The Equalizer page's
**Vendor curves** list applies any of the vendor's curves at once.

<img src="docs/images/window-profiles.png" alt="Main window, Game profiles page" width="440"> <img src="docs/images/window-headset.png" alt="Main window, Headset page with the supported headsets" width="440">

### More than one headset

The window's Headset page lists every supported headset and whether it is in use,
plugged in, or not plugged in. With two plugged in, **Use** switches, as does **Headset
in use** in the panel's settings. Your choice is kept. A headset on its USB cable and through
its own dongle counts once, and the cable wins.

### The BlackShark V2 Pro

The V2 Pro's sidetone level is never read back by the headset, so the app shows the
value it sent, marked `(sent)`. The same goes for mic EQ. When the V2 Pro dongle gets no
answer, the app shows the headset as off; it does not ask you to replug the dongle.

## Good to know

It works on the author's V3 Pro and is covered by a few hundred tests,
but it speaks a reconstructed protocol. **V2 Pro support has not been tested on hardware
by this project**; it is built from m0n0rail's captures and needs confirming on a real
headset. Reports are welcome in the issues.

It sends vendor-specific commands to hardware. It performs no firmware access of any kind,
and every command it can send was observed being sent by Razer's own software — but no
warranty is offered. Running it may void your hardware warranty.

Some things you might expect are **not** here, because they aren't the headset's to
control: volume and software mic mute are handled by Windows, and Synapse's audio
enhancements (bass boost, voice clarity, and so on) are processed on your PC by THX rather
than on the headset. There is nothing for this app to send. The 10-band **equalizer** is
different: it lives on the headset, and `headsetctl eq` reads and switches it.

## Command line

`headsetctl` ships alongside the tray. Every command takes `--json`, and
`--include-sensitive` to reveal device paths (redacted by default).

`status` and `apply` work on every supported headset. `--device <key>` picks one when
several are plugged in:

```
> headsetctl status --supported      # the supported headsets and their keys
> headsetctl status
BlackShark V2 Pro (razer-blackshark-v2-pro)
  link       connected (2.4 GHZ)
  battery    55%
  ...
> headsetctl apply sidetone 8
> headsetctl apply do-not-disturb 1
> headsetctl --device razer-blackshark-v3-pro status
```

The commands below speak the V3 Pro's protocol by parameter and refuse other headsets:

```
> headsetctl get battery
battery: 49
> headsetctl set sidetone 7
sidetone: 7
> headsetctl noise
noise-cancellation: anc level 4
> headsetctl noise --level 2        # keeps the current mode
noise-cancellation: anc level 2
> headsetctl noise --mode ambient   # ambient has no level; the ANC level is retained
> headsetctl eq --library            # the captured vendor curves; never writes
> headsetctl eq --preset apex        # writes it into slot 8 and makes it active
> headsetctl eq --slot 2                         # make the movie preset active
> headsetctl eq --slot 1 --bands 2,2,0,0,1,1,2,3,3,3   # game preset, new bands (dB)
noise-cancellation: ambient (anc level 2)
```

| Command | Writes to the device |
| --- | --- |
| `list`, `inspect`, `probe`, `watch`, `status` | no (`status` sends read requests) |
| `apply <name> <value>` | yes, then reads back where the headset allows |
| `get <name>` | sends a read request |
| `set <name> <value>` | yes |
| `noise` | reads; writes only when given `--mode` or `--level` |
| `eq` | reads; writes only when given `--slot` (presets 0-3: standard, game, movie, music) |
| `param get/set <id>` | yes, allowlisted identifiers only |

`get` reports `unavailable` rather than a number when the headset refuses a read — which is
what happens when it's switched off. `set` re-reads afterwards and tells you what the device
actually holds, because a write being acknowledged is not evidence it took effect.

`list` enumerates every HID collection on the machine and names the best control candidate.
`inspect` opens one with no I/O rights and prints its report descriptor. `probe` listens for
an unsolicited report without sending anything; silence is a normal result, since the device
only speaks when something changes.

```
> headsetctl param get 0x2c        # observed but unidentified; no meaning is claimed
0x2c: 0f
```

## How it works

The headset speaks a proprietary HID protocol with no public documentation. This project
worked it out by capturing Razer's own software driving the hardware, and
[`docs/device-research.md`](docs/device-research.md) records the evidence for every byte:
what was sent, what came back, under what conditions.

**The project can only send identifiers it has actually seen on the wire.** They live in
allowlists in `headset-protocol`, which cannot encode anything else — so a guessed or
brute-forced command has no path to your device from anywhere in the codebase. Nine observed
parameters whose meaning was never established stay deliberately unnamed rather than being
given plausible-sounding labels.

No code, comments, or command tables were taken from any other project.
[`docs/clean-room-notes.md`](docs/clean-room-notes.md) records what was consulted and on
what terms, including a hypothesis that turned out to be wrong.

Further reading: [`docs/architecture.md`](docs/architecture.md) for how the crates fit
together, [`docs/threat-model.md`](docs/threat-model.md) for the security posture, and
[`docs/history/`](docs/history/) for the design record.

## Building from source

Windows only, and the toolchain requirements are more specific than usual — see
[`CONTRIBUTING.md`](CONTRIBUTING.md) before you start.

```powershell
.\build-installer.ps1        # produces dist\HeadsetTray-<version>-setup.exe
```

Or put a build in place without packaging it:

```powershell
cargo build --release
.\target\release\headset-tray.exe --install
```

Contributions are welcome; [`CONTRIBUTING.md`](CONTRIBUTING.md) explains the rules that
keep the protocol work honest, and there are a few of them.

## Non-affiliation

This is an unofficial community interoperability utility. It is not affiliated with,
authorized by, endorsed by, or sponsored by Razer Inc. or any other manufacturer. Product
names are used only to describe hardware compatibility.

Razer, BlackShark, Synapse, and THX are trademarks of their respective owners. They are used
here only to identify the hardware this utility interoperates with. This project's licence
grants no rights in any trademark.

## Licence

Licensed under either of

- Apache License, Version 2.0 ([`LICENSE-APACHE`](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT licence ([`LICENSE-MIT`](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 licence, shall be dual licensed
as above, without any additional terms or conditions.
