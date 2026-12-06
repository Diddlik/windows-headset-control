# Headset Tray: design brief for a UI/UX overhaul

This brief describes what the tray app does, what every screen must show, and the rules
the design has to keep. It describes the **current** state so that a redesign can change
how things look and are arranged without losing behaviour.

## What it is

A small Windows tray app that controls one headset, the Razer BlackShark V3 Pro, without
the vendor's own software (Synapse). It replaces a 500 MB vendor app with a ~30 MB popup.

- It lives in the notification area. One click on the icon opens a **panel** directly
  above the icon. Clicking anywhere else closes it. There is no main window.
- Right-click on the icon gives a classic menu: Refresh, Exit.
- People open it for a few seconds to check the battery or change one setting, then
  close it. It is a glance-and-adjust tool, not a dashboard.
- Users are gamers on Windows 10/11, often with a second monitor, and usually in a dark
  theme.

## The core promise (do not design against this)

**Nothing on screen is a guess.** Every value comes from the headset.

- An unknown value is shown as `--`, never as 0 or as a remembered number.
- When the headset is off or out of range, values are cleared and controls are dimmed.
  Stale numbers must never stay on screen.
- After every change the app reads the value back. If the headset disagrees, the panel
  shows what the headset holds.
- While a change is being sent (about 0.25 to 1.5 s), the panel already shows the new
  value. The read-back then confirms or corrects it. The design needs no spinner for
  this, but it may show a subtle "sending" state if it wants.
- Controls that the headset does not support on this model are not shown at all.

## Platform and technical constraints

- **Panel width is fixed at 342 logical px.** Height follows the content. The panel
  sits above the tray icon and is held by its bottom edge, so a change in height
  grows the panel upwards.
- The panel is a layered window with an 8 px soft shadow and 14 px corner radius.
- It is drawn with Direct2D from a short list of primitives: rounded rectangle (fill
  and/or stroke), circle, soft radial glow, line, polyline/polygon, and text
  (Segoe UI, any size and weight, letter spacing, left/center/right). There are no
  bitmaps, gradients or animations today. A design that needs one of these is
  possible, but say so explicitly, because it means new rendering code.
- Icons are drawn from lines and paths: gear, mic, battery, swap arrows, warning
  triangle, refresh, chevron, check, back arrow.
- Three themes must work: **dark** (default), **light**, and **Windows high
  contrast**, which overrides both and uses system colours. The user picks Auto
  (follow Windows), Dark or Light.
- Scales with DPI. All sizes are in logical px.
- Hit targets are rectangles. Sliders support press-and-drag. The value is sent once,
  on release, not during the drag.
- The current tray icon is a headset glyph with a small battery bar that turns red at
  15% or below. No bar is drawn while the battery is unknown.

## Screens

There are three views inside the same panel. The panel always reopens on Main.

### 1. Main view (top to bottom today)

**Header**
- Status dot plus the device name ("BlackShark V3 Pro PS"), gear button on the right
  that opens Settings.
- Status line: `CONNECTED · 2.4 GHZ`, `CONNECTED · USB CABLE`, `DISCONNECTED`,
  `SEARCHING` (starting up) or `NOT RESPONDING` (dongle stuck).

**Status card**
- Battery percentage, large, with a battery icon. The caption reads `BATTERY`, or
  `CHARGING` while the cable is in (PC model only).
- Microphone pill on the right: `LIVE` (green) or `MUTED` (red). It shows muted if
  *either* the headset's hardware switch *or* Windows is muting. Clicking toggles the
  Windows mute only, because no software can move the hardware switch. This
  difference is not visible today and could be explained better.

**Sidetone / Game-Chat slider** (one slider, two meanings)
- A switch button (`⇄ Game / Chat` or `⇄ Sidetone`) chooses what the slider drives.
- Sidetone: 0 to 15, how much of your own voice you hear. Ends `OFF` … `MAX`. The value
  label shows `Off` or the number.
- Game/Chat balance: 0 to 20, the mix between the headset's two audio channels. Ends
  `GAME` … `BALANCED` … `CHAT`. The value shows `Balanced`, `Game +3` or `Chat +7`.
- A dotted track with a knob and a glow. Drag and release to send.
- UX weakness: two unrelated settings share one slider behind a toggle. A redesign may
  show both at once.

**Noise control**
- Caption `NOISE CONTROL`, current state on the right (`ANC 3`, `Off`, `Ambient`).
- Three segments: `OFF` · `ANC` · `AMBIENT`.
- ANC level track with 4 positions (1 to 4). It is live only in ANC mode. In the other
  modes it stays visible but dimmed, because the headset remembers the level and
  goes back to it. The ends are labelled `1` and `4`, not low/high, because which end
  is stronger is not known.

**Equalizer** (new)
- Caption `EQUALIZER`, active preset name on the right (`Standard`, `Game`, `Movie`,
  `Music`, or `Slot 4`…`Slot 8`, or `--`).
- Four segments: `STD` · `GAME` · `MOVIE` · `MUSIC`. A click makes that preset active
  with the bands it already holds.
- A graph of the active preset's **10 bands**: 31, 63, 125, 250, 500 Hz, 1k, 2k, 4k,
  8k, 16k. Each is −6 to +6 dB in whole steps. Points are joined by a line, as in
  Synapse. Drag a point up or down to change that band; it is sent on release.
- The headset has 9 slots. Slots 4 to 8 exist (Synapse shows two "Esports" presets),
  but this app may only *write* slots 0 to 3. If one of slots 4 to 8 is active, the
  graph is shown but cannot be dragged, and no segment is highlighted.
- There is no dB scale today. Hovering or dragging could show the value (`+2 dB`).
- Changes are stored on the headset itself, so they survive without the app.

**Warning banner** (only one at a time)
- `Dongle not responding. Unplug it and plug it back in.` (takes priority), or
- `Synapse is running and may override these settings.` (can be turned off in
  Settings).

**Footer**: `↻ Refresh` re-reads everything from the headset.

### 2. Settings view

A header with Back, the title `SETTINGS`, then rows. Each row is a title, a one-line
description and an on/off toggle. A row can also show a problem line in place of its
description, for example why switching the output failed.

| Row | Description | Notes |
| --- | --- | --- |
| Start on Windows startup | Launch the tray app when you sign in. | |
| Display Synapse warning | Warn when Synapse may override settings. | |
| Low battery warning | Notify once at 15% battery. | |
| Global hotkeys | Ctrl+Alt+M mic mute, +N noise, +G/+C game/chat, +P next EQ preset. | Shows a problem if another app holds the key |
| Switch output when off | Move Windows sound elsewhere, and back. | Followed by a device row **Play through ›** |
| Split game and chat | Calls use the chat channel. | When on: device rows **Game channel ›** and **Chat channel ›** |
| Headset wheel | What the wheel on the headset adjusts | Five segments: Game/Chat, BT volume, Step scaling, Mic monitor, Off. PC model through the dongle only |
| Appearance | "Following Windows — dark" / "Dark theme" / "Light theme" | Three segments `AUTO` `DARK` `LIGHT` |

UX weakness: this is a long flat list, mixing app behaviour, audio routing and a
headset setting (the wheel). Grouping would help.

### 3. Device picker view

Opened from a `›` device row. A header with Back, a caption such as `PLAY THROUGH WHEN
POWERED OFF`, `GAME CHANNEL — ORDINARY SOUND` or `CHAT CHANNEL — CALLS`, then one row
per Windows playback device with a check mark on the chosen one. Empty state: `No
playback devices found`.

## States every design must cover

1. **Connected, all values known.** The normal case.
2. **Searching.** Just started, nothing read yet: every value `--`.
3. **Disconnected.** Headset off or out of range: values cleared, controls dimmed and
   not clickable, the header says `DISCONNECTED`.
4. **Dongle not responding.** Like disconnected, plus the replug banner.
5. **Single value refused.** One value is `--` while the others are known.
6. **USB cable.** Header says `USB CABLE`, battery says `CHARGING`, no wheel setting.
7. **PS model** (`0x101B`): no charging caption and no wheel setting.
8. **Synapse running.** Warning banner, unless turned off.
9. **Mic muted** by the hardware switch, by Windows, or by both.
10. **Pending change.** The new value is shown before the read-back arrives.
11. **Light, dark and high contrast** for all of the above.

## Notifications (Windows balloons, not in the panel)

- "Headset battery low": "Battery at 15%. Charge the headset soon." Shown once per
  discharge.
- "Headset hotkeys": a combination is already taken by another program.
- "Headset audio switching": why the output could not be moved.

## What the headset can do that the app does not show yet

Synapse also offers these. They are not built because their commands have not been
captured yet, but a design may leave room for them: mic EQ (10
bands), mic enhancements (normalisation, voice clarity, noise reduction, voice gate),
low latency mode, auto power-off timer (15/30/45/60 min), dongle LED mode, call mix for
Bluetooth plus 2.4 GHz, and audio prompts.

## What not to add

- Volume and the software mic mute belong to Windows. The app only toggles the Windows
  mic mute through the pill and sets the Windows mic level through the Sound card, the
  same control the vendor software's mic volume moves.
- THX Spatial Audio, bass boost and similar effects run on the PC inside Synapse. The
  headset has nothing to send for them.

## Goals for the overhaul

- Battery, mic state and connection readable at a glance, within one second.
- Fewer hidden modes: the shared Sidetone/Game-Chat slider is the main candidate.
- The panel is getting tall with the equalizer. Consider collapsing sections, a
  second tab, or a compact EQ that opens a detail view.
- Clear difference between "off", "unknown" and "not supported".
- Keep the honest, slightly technical tone of the labels. No marketing words.

## Reference images

Render the current panel in every state with:

```powershell
F:\Coding\windows-headset-control\target\release\headset-tray.exe --render-panel C:\temp\panel
```

This writes one PNG per state: main (several slider and mute states), the three noise
modes, settings, the three device pickers, light, high contrast, disconnected, dongle
not responding, and cable with charging.
