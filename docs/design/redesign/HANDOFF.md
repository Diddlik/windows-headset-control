# Redesign handoff: tray panel and main window

Canvas: https://claude.ai/artifact/XSzcTHK39Qv7uFCyivdGNJ (2026-12-05).
The `.dc.html` files here are the design source. They are HTML mockups, not code to ship.
Read colours, sizes and copy from them. The rules in [design-brief.md](../../design-brief.md)
still apply in full: `--` for unknown values, read-back after every change, send on release,
hide controls the model does not support.

## Files

| File | What it is |
| --- | --- |
| `Main.dc.html` | Tray panel, main view. Props switch theme, connection, mic and battery. |
| `Equalizer.dc.html` | Panel EQ detail view (10 bands). |
| `Settings.dc.html` | Panel settings, grouped. |
| `DevicePicker.dc.html` | Panel device picker. |
| `Window.dc.html` | New main window, 900×640, six pages. |
| `States.dc.html` | `Main` in 8 states from the brief. |
| `canvas.json` | Canvas layout and notes. Not needed for the implementation. |

## Split of roles

- **Panel** (click the tray icon): check and adjust quickly. Battery, mic, Game/Chat mix,
  sidetone, noise control, EQ preset. Footer: Refresh, then `Open window · all settings ›`.
- **Window** (double-click the tray icon, or the panel link): change things at leisure.
  Pages: Overview, Sound, Equalizer, Output routing, Headset, App. Fixed size, not resizable.
  Closing it keeps the tray icon running. Panel and window read from the same worker state.
- Open question: once the window exists, the panel's Equalizer, Settings and Device picker
  views could go away and link to the window instead.

## Panel changes against today

1. Battery and mic are two tiles side by side. The mic tile names the source:
   `Click to mute in Windows`, `In Windows · click to unmute`, `By the headset switch`,
   `Headset switch and Windows`. When the switch mutes, a line below explains that only
   the switch can unmute.
2. Game/Chat mix and sidetone are two separate sliders. The switch button is gone.
3. Sections are cards: caption left, current value right (`SOUND`, `NOISE CONTROL`, `EQUALIZER`).
4. The ANC level is 4 buttons. Outside ANC they are dimmed and show
   `Kept by the headset for when ANC is on again.`
5. EQ in the panel: preset segments, a 56 px mini curve, a link `Edit the 10 bands ›`.
6. Settings groups: HEADSET (wheel) · SOUND OUTPUT · NOTIFICATIONS & SHORTCUTS · APP · APPEARANCE.
   A problem replaces the row description in the danger colour.
7. Footer note: `All values come from the headset. -- means not read yet.`

## Tokens

| Token | Dark | Light | High contrast* |
| --- | --- | --- | --- |
| bg | `#16171A` | `#F4F5F7` | `#000000` |
| card | `#1F2125` | `#FFFFFF` | `#000000` |
| line | `#2E3137` | `#DADDE2` | `#FFFFFF` |
| seg (track, button bg) | `#2A2D33` | `#E9EBEF` | `#000000` |
| text | `#ECEDEF` | `#16171A` | `#FFFFFF` |
| muted | `#A3A7AF` | `#555A62` | `#FFFFFF` |
| accent | `#5AA9FF` | `#1A64C8` | `#FFFF00` |
| on accent | `#0B1A2B` | `#FFFFFF` | `#000000` |
| live | `#3DDC97` | `#13804F` | `#3FF23F` |
| danger | `#FF7A7A` | `#C0362F` | `#FF8080` |
| danger bg | `#2E1A1C` | `#FCECEA` | `#000000` |
| warn | `#F5B841` | `#8A5A00` | `#FFFF00` |
| warn bg | `#33290F` | `#FFF3D9` | `#000000` |

\* In the real app high contrast uses the Windows system colours. The values above only
stand in for them.

Disabled or unknown content: opacity 0.45. Status dot: live = connected, accent = searching,
warn = dongle not responding, muted = disconnected. Battery ≤ 15% (not charging) uses danger.

## Sizes (logical px)

- Panel: width 342, padding 16, gap 12, corner radius 14.
- Cards: radius 12, padding 12 (window: 16), 1 px border `line`.
- Segmented control: track `seg`, padding 2, radius 10, gap 2; button height 36 (window
  headset/app: 32–36), radius 8; the selected button is filled with `accent`.
- Icon buttons 40×40, radius 10. Toggle 46×28, knob 20.
- Type: Segoe UI. Captions 11/600, letter spacing 0.08em, uppercase, `muted`. Body 13–14.
  Secondary text 12. Battery 30 (window 36)/600. Mic state 22 (window 28)/600.
- Window: title bar 32, sidebar 220, content padding 24×28, page title 22/600.

## New rendering work

Today's primitives cover most of this. New code is needed for:

- The main window: a real top-level Win32 window with title bar, focus, tab order and
  scrolling content.
- Vertical EQ sliders (drag on the Y axis, send on release) with a value label above
  each band, and the curve drawn behind them (polyline, already a primitive).
- The panel's mini EQ curve (polyline plus a dashed 0 dB line; dashes may be new).
- Window `Output routing`: inline drop-down lists instead of the picker view.
