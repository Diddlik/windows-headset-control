# Supporting more than one headset

Status: implemented on `feat/multi-device` (steps 1-5 below), with the V2 Pro protocol and
evidence from issue #5. The V2 Pro support is untested on hardware by this project; the
contributor's hardware is the test. Prompted by issue #5 (BlackShark V2 Pro, PID `0x0555`), whose contributor
already built a per-product profile and codec split in a fork. This document builds on that
work, takes it one layer higher so it also fits other manufacturers, and says how to get
there from `main` without breaking the V3 Pro.

## What issue #5 showed

The V2 Pro shares Razer's vendor id and some parameter numbers with the V3 Pro, and almost
nothing else:

| | V3 Pro | V2 Pro |
| --- | --- | --- |
| Control collection | usage page `0xFF14`, interface 5 | usage page `0xFF00`, interface 3 |
| Writes | `SET_REPORT` | interrupt OUT, endpoint `0x02` |
| Framing | one message per report, XOR checksum | `02 LEN` and several messages, no checksum |
| Headset off | the dongle answers the link read | the dongle answers nothing |
| Before the first request | nothing | an `e1 01` request, or only the link read is answered |

Two models from one vendor already differ in transport, framing, power-off behaviour and
start-up handshake. Another manufacturer will differ in all of that and in how a request is
built at all. Some protocols discover their features at run time instead of using fixed ids.
Logitech's HID++ is one example.

So a single "parameter id plus codec" abstraction is right *inside* a protocol family. It is
the wrong seam *between* families.

## Where the code is device-specific today

- `headset-device/src/select.rs`: `SUPPORTED_VENDOR_ID`, `SUPPORTED_PRODUCT_IDS`,
  `WIRED_PRODUCT_ID`.
- `headset-device/src/session.rs`: `CONTROL_USAGE_PAGE = 0xFF14`. The session also assumes
  one report per request, a checksum and `SET_REPORT`.
- `headset-protocol`: the parameter ids, the allowlists, the EQ slots, the noise encoding and
  the vendor library. These are all V3 Pro facts, exported as global constants.
- `headset-tray/src/worker.rs`: `refresh_all`, `apply` and the event handling call V3 Pro
  parameters by id.
- `headset-tray/src/state.rs` and `ui/`: `PC_DONGLE`, `pc_variant()`, `WHEEL_FUNCTIONS`,
  `SIDETONE_MAX`, `GAMECHAT_MAX`, the four EQ preset names and the 10-band layout. Both the
  panel and the main window decide what to show from product ids.

## The design

Four layers. Each one knows only the layer below it.

```
 UI (panel, main window, CLI)      renders Capabilities + State, sends Settings
        │
 worker                            generic loop: refresh, apply, events, reconnect
        │
 Driver  (trait, one per family)   Razer param family, later SteelSeries, Logitech HID++, ...
        │   └─ Codec (per model, inside a family; the fork's design)
 Transport (headset-device)        open collection, write method, read, timeouts, pacing
```

### 1. Transport: the device layer

`headset-device` keeps doing I/O only. It stops knowing which product it talks to. The
fork's `ControlShape` and `WriteMethod` move here unchanged:

- `WriteMethod::{SetOutputReport, InterruptOut, SetFeature}`.
- The report lengths and usage page that must match before anything is written.
- `exchange` becomes the primitive "send these bytes, collect replies until `accept(reply)` or
  timeout". Which reply answers which request is the driver's decision, not the session's.
  The V2 Pro packs several messages in one report, and HID++ matches replies by feature index.

Request pacing (`MIN_REQUEST_INTERVAL`) and timeouts become values in the profile, with
today's numbers as the V3 Pro values.

### 2. Registry: which device is this

```rust
pub struct DeviceProfile {
    pub name: &'static str,           // for messages; the UI shows the product string
    pub vendor_id: u16,
    pub product_ids: &'static [u16],  // dongle, cable, PC and PS variants of one model
    pub control: ControlShape,
    pub write_method: WriteMethod,
    pub driver: fn(Variant) -> Box<dyn Driver>,
    pub evidence: &'static str,       // the docs/ file the profile stands on
}
```

- A product is supported exactly when a profile matches its vid, pid **and** control shape.
  If the vid and pid match but the shape does not, the device is refused and nothing is sent.
  `headsetctl list` shows it as "recognised, shape mismatch".
- `product_ids` is a list, because one model already has three: the PS dongle `0x101B`, the
  PC dongle `0x0577` and the cable. The driver gets the matched pid as a `Variant`. That
  replaces `pc_variant()` and every `PC_DONGLE` comparison in the UI.
- Profiles stay in code, not in user-editable files. A data file that can name parameter ids
  would let anyone send any byte to any device. That breaks the one hard rule this project
  has: send only what was seen on the wire.

### 3. Driver: one per protocol family

```rust
pub trait Driver: Send {
    /// What this device has, with ranges and labels. Fixed for the session.
    fn capabilities(&self) -> &Capabilities;

    /// Anything the device needs before it answers (the V2 Pro's `e1 01`).
    fn open(&mut self, io: &mut dyn Io) -> Result<(), DeviceError>;

    /// Reads every readable feature. A failed optional read leaves that feature `None`
    /// and does not fail the refresh.
    fn refresh(&mut self, io: &mut dyn Io, into: &mut Snapshot) -> Result<(), DeviceError>;

    /// Writes one setting, then reads it back into `into`. A write-only feature
    /// reports `Access::Sent` instead.
    fn apply(&mut self, io: &mut dyn Io, s: Setting, into: &mut Snapshot)
        -> Result<(), DeviceError>;

    /// Turns an unprompted report into a change (mic switch, battery, link).
    fn event(&self, raw: &[u8]) -> Option<Change>;

    /// What a silent link means for this device: on the V3 Pro, a silent dongle; on the
    /// V2 Pro, a headset that is off.
    fn silence(&self) -> Silence;
}
```

The driver owns whole operations, not single parameters. An EQ change on the V3 Pro is five
writes, and switching a preset on the V2 Pro is a multi-write sequence. Only the driver knows
that sequence, so the worker can never assemble one from parts.

Inside the Razer family, the fork's `Codec` trait (ids, ranges, allowlists, framing per
model) is the right tool. `RazerDriver` holds a `&'static dyn Codec`, and V3 Pro and V2 Pro
are two codecs. A different manufacturer is a new driver that may not need a codec at all.

### 4. Capabilities and state

The UI stops hard-coding devices. Everything it now decides from product ids or constants
comes from `Capabilities`:

```rust
pub struct Capabilities {
    pub battery: Option<BatteryCap>,         // charging flag reported?
    pub link: LinkCap,                       // dongle answers while headset off?
    pub mic_mute: Option<Access>,            // hardware switch reported as event?
    pub sidetone: Option<RangeCap>,          // 0..=15 on V3 Pro
    pub game_chat: Option<BalanceCap>,       // 0..=20, centre 10, which end is game
    pub noise: Option<NoiseCap>,             // modes present, ANC level range
    pub eq: Option<EqCap>,                   // band frequencies, dB range, presets and
                                             // their names, writable slots, custom slot
    pub wheel: Option<ChoiceCap>,            // options with labels (V3 Pro PC dongle only)
    pub extra: &'static [ExtraCap],          // power saving, do not disturb, mic EQ, ...
}

pub enum Access { ReadWrite, ReadOnly, Sent /* written, never read back */ }
```

- `Snapshot`, the device-owned half of today's `HeadsetState`, holds one `Option` per
  capability. `None` still means "not read", so the `--` rule keeps working.
- `Access::Sent` covers the fork's V2 Pro sidetone, which can be written but whose value was
  never seen read back. The UI shows the value it sent, marked as sent. It does not claim the
  device confirmed it.
- `extra` holds simple settings: a toggle, a choice or a number, each with a label. A new
  device can then add one of those without a new UI widget. The panel shows them in Settings
  and the main window on the Headset page.

What this replaces in the UI:

| Today | Then |
| --- | --- |
| `state.product_id == Some(PC_DONGLE)` | `caps.wheel.is_some()` |
| `SIDETONE_MAX`, `GAMECHAT_MAX` | `caps.sidetone.max`, `caps.game_chat.max` |
| `WHEEL_FUNCTIONS` | `caps.wheel.options` |
| the four EQ names, `WRITE_SLOTS`, 10 bands | `caps.eq` |
| Sound page always shows noise control | shown when `caps.noise` is present |

A page or row whose capability is `None` is left out, not greyed out. Greyed out means
"exists but not readable right now". If the headset does not have the feature at all, there
should be nothing on screen for it.

### 5. More than one device at a time

- The worker manages one active device. When several supported devices are plugged in, the
  most recently connected one is chosen first. The user can switch in the sidebar status card
  of the main window and with `headsetctl --device <pid|serial>` in the CLI.
- Settings that belong to a headset are keyed by `vid:pid:serial-hash`: game profiles, the
  output devices for the game and chat channels, and last-known values. App settings stay
  global: start with Windows, appearance, hotkeys. The serial is never stored in clear,
  because captures and issue reports have shown it is the thing people need redacted.
- Game profiles store curves for a given `EqCap` layout. A profile with a different band
  layout from the active device is skipped, with a note in the menu. It is never
  interpolated onto other bands.

## Rules for adding a device

The current rules for the V3 Pro, written down for every new device:

1. **Ask first.** Open an issue with `headsetctl inspect` output before any capture. This is
   what issue #5 did.
2. **Evidence file.** One `docs/devices/<model>.md` per model holds the descriptor baseline
   and decoded request and response tables, one action per capture session. Unknown bytes
   stay unnamed. Raw pcaps never go into the repo.
3. **Clean room.** `docs/clean-room-notes.md` records which sources were and were not
   consulted.
4. **Fixture and tests.** Each driver ships a fake-backend fixture and passes the shared
   conformance tests (below).
5. **Partial support is fine.** A profile with only link, battery and mic is mergeable. Its
   capabilities say what is missing, and the UI shows only what exists.
6. **Hardware check by someone who owns it.** No change to a driver is merged without a run
   on that device. That includes refactors: the issue #5 refactor still needs a run on a
   V3 Pro.

### Conformance tests every driver runs

Written once in the driver crate and run against each driver's fixture:

- `refresh` fills only features its `Capabilities` declare.
- Every byte a driver writes matches its own allowlist. The fake backend records writes, and
  the test rejects any write outside the list.
- Each `apply` of a `ReadWrite` feature is followed by a read of that feature.
- An unknown or malformed event returns `None` and never panics.
- With the headset off, the result matches `silence()`: a dongle that still answers, or no
  answer at all.

## Crates after the change

```
headset-protocol   pure: codecs per model (razer/v3pro, razer/v2pro), no I/O
headset-device     transport, profiles registry, fake backend
headset-driver     new: Driver trait, Capabilities, Snapshot, conformance tests,
                   RazerDriver (later: other families as modules)
headset-cli        lists profiles, --device, settings from capabilities
headset-tray       worker over dyn Driver; UI from Capabilities
```

## Migration from `main`, one reviewable step at a time

Each step leaves the V3 Pro working and every existing test passing.

1. **Capabilities without behaviour change.** Add `Capabilities` and fill it for the V3 Pro
   from today's constants, including `Variant` for PS dongle, PC dongle and cable. The UI
   reads ranges, the wheel and EQ layout from it. `PC_DONGLE` and `pc_variant()` leave the UI.
2. **Driver trait, one implementation.** Move `refresh_all`, `apply`, the EQ sequences, the
   game-profile writes and event decoding out of `worker.rs` into `RazerDriver` with a V3 Pro
   codec. The worker only loops over `dyn Driver`.
3. **Registry and transport.** Replace `SUPPORTED_PRODUCT_IDS` and `CONTROL_USAGE_PAGE` with
   `PROFILES`, and add `WriteMethod` and the shape check to the session. This is where the
   fork's `refactor/device-profile` fits in, adapted to the newer `main` (PC variant, EQ,
   wheel).
4. **Second device.** The V2 Pro codec and profile from issue #5, rebased onto steps 1–3.
   This tests the design: if adding it needs changes outside its codec, profile, fixture and
   docs, the seam is in the wrong place.
5. **Several devices.** Active-device choice, per-device settings and the CLI `--device`.

Step 4 was meant for the issue #5 contributor, who owns the hardware. It was done here from
their fork's codec, research record and fixture, so it needs their confirmation on the device.
The questions they asked can then be answered:

1. **More than one device?** Yes.
2. **Profiles?** Yes, plus a driver layer above the codec so other manufacturers fit.
3. **Evidence?** Decoded tables only, no pcaps.
4. **Partial support?** Yes.

## How it landed

- `headset-device::profile` holds `PROFILES`. A profile names its ids, the cable product id,
  the control collection's shape, the write method, the protocol and a `docs/` record.
- `ControlSession` decodes with the profile's framing and sends the profile's opening report.
- `headset-driver` has `Capabilities`, `Snapshot`, `Setting`, the `Driver` trait, `RazerV3`
  and `RazerV2`, and conformance tests that run against every profile's fixture.
- Extras (`Capabilities::extras`) carry device-only toggles and choices, such as the V2 Pro's
  do not disturb, auto power off and mic EQ. The panel and the window list them generically.
- `Access::Sent` marks a value written but never seen read back, like the V2 Pro's sidetone.
  The UI shows it with "(sent)".
- The tray's worker loops over `dyn Driver`. The user picks a headset when several are
  plugged in, and the choice is stored as `PreferredDevice`. The CLI has `--device`,
  `status` and `apply`. The parameter-id commands refuse every headset but the V3 Pro.
- Silence is per profile: the V3 Pro dongle answers for itself, so silence means the dongle
  is wedged. The V2 Pro dongle does not, so silence means the headset is off.

## Open questions

- **Same physical headset, two products.** Settled: a profile's `wired_product_id` wins over
  its dongle. Two dongles of one model are refused as ambiguous.
- **Synapse warning.** It is Razer-only. Should it become a per-driver "vendor software that
  competes" list, such as SteelSeries GG or G HUB?
- **Firmware differences inside one PID.** If two firmware versions of the same model behave
  differently, is that a `Variant` keyed on the `bcdDevice` version, or a refusal?
