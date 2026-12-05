# Audio EQ — Capture Plan

**Goal:** Find out, from the wire, whether the 10-band audio EQ in the vendor software is
sent to the headset, and if so which parameter carries it. Nothing in this plan writes to
the device from our own code. Every step is a USBPcap capture of the vendor software
driving our own hardware, recorded in `docs/device-research.md`.

**Why now:** The vendor UI says *"Alle EQ-Anpassungen werden für schnellen Zugriff in
deinem Headset gespeichert."* The README says the EQ is not the headset's to control. One
of the two is wrong, and only a capture decides which.

**Candidates (hypothesis only, not evidence):** `0x15` is read indexed 0–8, 11 bytes each,
and was written over the cable with `0x60`, `0x61` and `0x6B`. Ten bands plus one byte fits
11 bytes. Per the Unknown bytes policy none of this may be assumed until a capture shows a
value changing with a UI action.

## Setup

- [ ] PC variant on the dongle (`0x0577`), headset on, charged. Note which preset is active.
- [ ] USBPcap on the dongle's root hub, Wireshark filter on the dongle's USB address and
      `usb.transfer_type == 0x02 || usb.transfer_type == 0x01` (control + interrupt).
- [ ] Close the tray app (`headset-tray.exe`) so it adds no traffic of its own.
- [ ] One `.pcapng` per session, named `eq-sNN-<action>.pcapng`. Write the exact UI action
      and the time into a notes file while capturing.

## Sessions

Each session isolates **one** action. Wait ~3 s idle before and after the action.

- [ ] **S1 — Baseline.** Open the Sound tab, change nothing for 10 s. Shows what is polled.
- [x] **S2 — Preset switch.** Standard → Spiel → Film → Musik → Standard, ~3 s apart.
      Tells whether a preset is a single index write or a whole table.
- [x] **S3 — One band, one step.** In a custom preset, move 1 kHz from 0 to +1 dB,
      then +2, then back to 0. Smallest possible diff.
- [x] **S4 — Band clamps.** Same band to −6 dB, then +6 dB, pushing past the end.
      Establishes range and encoding (signed? step size?) by clamping, as sidetone was.
- [x] **S5 — Band position.** Move 31 Hz, then 16 kHz, one step each. Maps band index to
      byte offset.
- [x] **S6 — Reset.** "Aktuellen EQ zurücksetzen". Shows the default payload.
- [ ] **S7 — Persistence.** Power the headset off and on with the vendor software running.
      Do the handshake reads of `0x15` (or whatever S2–S5 point to) carry the new values?
      This is the test of "stored in the headset".
- [x] **S8 — Cable (`0x0576`).** Repeat S2 and S3 over the cable. Byte 9 is expected to
      be `00`.
- [ ] **S9 — Control: THX on/off.** Toggle Stereo ↔ THX Spatial Audio. Expected: no
      vendor HID traffic. If traffic appears, record it but do not interpret it here.

## Outcome A — EQ traffic is found

- [x] Record per session in `device-research.md`: request/response pairs, which bytes
      changed, and nothing beyond that. Name a parameter only where a value followed a UI
      action.
- [x] Note whether the write is whole-struct (read before write, like `0x12`).
- [x] Correct the README paragraph that says the EQ is not the headset's.
- [ ] Only then: a separate spec for allowlist, `headsetctl` command and tray UI.

## Outcome B — No EQ traffic

- [ ] Record that changing the EQ produced no vendor traffic (as was done for volume),
      so the README stays correct, and note that the vendor UI text is misleading.

## Not in scope

Mic EQ (`0x60` candidate), mic level, ULL, auto-off timer, dongle LED, call mix and audio
prompts. Each needs its own capture plan of the same shape once this one is done.

## Result (2026-12-05)

Outcome A. Done over the cable (`0x0576`) only, all sessions in one sitting:
S2, S3, S4, S5 (16 kHz; the 31 Hz drag did not register in the UI) and S6 were captured.
S7 was replaced by reading `0x15`/`0x60` back with `headsetctl param get`, which showed the
written values and the active-slot byte; no power cycle. S1, S9 and the dongle were not
done, and the tray was not checked for. No separate spec was written: `headsetctl eq`
was implemented directly; the tray has no EQ control yet. Captures were kept outside the
repository. Evidence: `docs/device-research.md`, "Audio equalizer".
