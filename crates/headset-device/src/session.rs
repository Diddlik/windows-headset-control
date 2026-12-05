//! Device resolution and request/response correlation for the control channel.
//!
//! Two problems live here that no caller should have to solve twice.
//!
//! **Resolution.** A candidate index and a device path are both machine-local:
//! the control collection sits at a different absolute index on a different PC,
//! and the path embeds an instance id that changes when the dongle is replugged.
//! Nothing here persists either. Every session re-resolves by identity.
//!
//! **Correlation.** The device pushes unsolicited events — battery, mute, wheel
//! movement — on the same collection that carries responses. A naive
//! read-one-report would let a battery event satisfy a sidetone read. The
//! session matches on the command bytes and the response role, and routes
//! everything else to an event sink.

use std::time::{Duration, Instant};

use headset_protocol::{parse, v2pro, ParamFrame, ProtocolError, Role, CONTROL_REPORT_LEN};

use crate::backend::{HidBackend, HidTransport};
use crate::error::DeviceError;
use crate::model::{CollectionInfo, OpenMode};
use crate::profile::{profile_for, DeviceProfile, Protocol, PROFILES};

/// Minimum spacing between requests. Reserved in Phase 1; enforced here.
pub const MIN_REQUEST_INTERVAL: Duration = Duration::from_millis(250);

/// How long a single exchange may take, including any events that arrive while
/// waiting. Applies to the exchange as a whole, so a talkative device cannot
/// extend it indefinitely one event at a time.
pub const DEFAULT_EXCHANGE_TIMEOUT: Duration = Duration::from_millis(1500);

/// Per-read timeout inside an exchange. Shorter than the exchange budget so a
/// silent device is noticed without waiting out the whole deadline.
const READ_SLICE: Duration = Duration::from_millis(250);

/// A supported device's control collection and the profile it matched.
#[derive(Clone, Debug)]
pub struct Found {
    pub info: CollectionInfo,
    pub profile: &'static DeviceProfile,
}

impl Found {
    /// Whether this is the headset on its cable rather than a dongle.
    pub fn is_wired(&self) -> bool {
        self.profile.wired_product_id == Some(self.info.product_id)
    }
}

/// Every supported device's control collection, by identity: ids from a
/// profile and the usage page that profile's control collection uses. Ordered
/// by profile, then product id, so the order means the same on every run.
pub fn find_devices(backend: &dyn HidBackend) -> Result<Vec<Found>, DeviceError> {
    let mut out: Vec<Found> = backend
        .enumerate()?
        .into_iter()
        .filter_map(|info| {
            let profile = profile_for(&info)?;
            (info.usage_page == profile.control.usage_page).then_some(Found { info, profile })
        })
        .collect();
    let rank = |f: &Found| PROFILES.iter().position(|p| p.key == f.profile.key);
    out.sort_by_key(|f| (rank(f), f.info.product_id));
    Ok(out)
}

/// Picks the device to talk to: the headset with key `preferred` when it is
/// present, otherwise the first one found.
///
/// One headset may be present twice, on its cable and through its dongle; the
/// cable then wins, because the dongle reports the link down while it is in.
/// Two of the same model otherwise -- two dongles, say -- are refused rather
/// than picked, because picking silently would write to whichever enumerated
/// first.
pub fn choose<'a>(found: &'a [Found], preferred: Option<&str>) -> Result<&'a Found, DeviceError> {
    let key = preferred
        .filter(|k| found.iter().any(|f| f.profile.key == *k))
        .or_else(|| found.first().map(|f| f.profile.key))
        .ok_or(DeviceError::DongleNotFound)?;
    let same: Vec<&Found> = found.iter().filter(|f| f.profile.key == key).collect();
    match same.as_slice() {
        [one] => Ok(one),
        many => match many
            .iter()
            .filter(|f| f.is_wired())
            .collect::<Vec<_>>()
            .as_slice()
        {
            [wired] => Ok(wired),
            _ => Err(DeviceError::AmbiguousDevice(many.len())),
        },
    }
}

/// Finds and checks the device to talk to; see [`choose`].
pub fn resolve(backend: &dyn HidBackend, preferred: Option<&str>) -> Result<Found, DeviceError> {
    let found = find_devices(backend)?;
    let f = choose(&found, preferred)?;
    check_shape(f)?;
    Ok(f.clone())
}

/// Finds the control collection by identity, never by index or stored path.
pub fn resolve_control_device(backend: &dyn HidBackend) -> Result<CollectionInfo, DeviceError> {
    resolve(backend, None).map(|f| f.info)
}

/// Refuses a collection whose reports are not the shape the profile's
/// protocol was derived from, before anything is written to it.
fn check_shape(f: &Found) -> Result<(), DeviceError> {
    let (c, want) = (&f.info, f.profile.control);
    let mut wrong = Vec::new();
    if c.input_report_len != want.input_report_len {
        wrong.push(format!(
            "input report {} bytes, expected {}",
            c.input_report_len, want.input_report_len
        ));
    }
    if c.output_report_len != want.output_report_len {
        wrong.push(format!(
            "output report {} bytes, expected {}",
            c.output_report_len, want.output_report_len
        ));
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(DeviceError::UnexpectedControlShape(wrong.join("; ")))
    }
}

/// An open control channel that can exchange parameter requests.
pub struct ControlSession {
    transport: Box<dyn HidTransport>,
    info: CollectionInfo,
    profile: &'static DeviceProfile,
    last_request: Option<Instant>,
    exchange_timeout: Duration,
    /// Events observed while waiting for responses, oldest first.
    pending_events: Vec<ParamFrame>,
}

impl ControlSession {
    /// Resolves the device and opens it for read and write.
    pub fn open(backend: &dyn HidBackend) -> Result<Self, DeviceError> {
        Self::open_found(backend, resolve(backend, None)?)
    }

    /// Opens a device [`resolve`] or [`choose`] picked, for read and write.
    pub fn open_found(backend: &dyn HidBackend, found: Found) -> Result<Self, DeviceError> {
        let Found { info, profile } = found;
        let transport = backend.open(&info.id, OpenMode::ReadWrite(profile.write_method))?;
        let mut session = Self {
            transport,
            info,
            profile,
            last_request: None,
            exchange_timeout: DEFAULT_EXCHANGE_TIMEOUT,
            pending_events: Vec::new(),
        };
        // Some dongles answer nothing until they have seen the vendor
        // software's opening request. Its answer is outside the parameter
        // family, so the next exchange skips it like any other such report.
        if let Some(report) = profile.open_report {
            session.transport.write_report(&report())?;
            session.last_request = Some(Instant::now());
        }
        Ok(session)
    }

    /// Opens read-only, for listening without the ability to write.
    pub fn open_read_only(backend: &dyn HidBackend) -> Result<Self, DeviceError> {
        let Found { info, profile } = resolve(backend, None)?;
        let transport = backend.open(&info.id, OpenMode::Read)?;
        Ok(Self {
            transport,
            info,
            profile,
            last_request: None,
            exchange_timeout: DEFAULT_EXCHANGE_TIMEOUT,
            pending_events: Vec::new(),
        })
    }

    pub fn with_exchange_timeout(mut self, t: Duration) -> Self {
        self.exchange_timeout = t;
        self
    }

    pub fn info(&self) -> &CollectionInfo {
        &self.info
    }

    pub fn profile(&self) -> &'static DeviceProfile {
        self.profile
    }

    /// Whether this is the headset on its cable rather than a dongle. Requests
    /// are rewritten for it in [`Self::exchange`], so callers build them the
    /// same way for both.
    pub fn is_wired(&self) -> bool {
        self.profile.wired_product_id == Some(self.info.product_id)
    }

    /// Decodes one input report with the profile's framing. A V2 Pro report
    /// may carry several messages; a V3 Pro report carries at most one.
    fn decode(&self, raw: &[u8]) -> Result<Vec<ParamFrame>, ProtocolError> {
        match self.profile.protocol {
            Protocol::RazerV3 => parse(raw).map(|f| f.into_iter().collect()),
            Protocol::RazerV2 => v2pro::parse(raw),
        }
    }

    /// Events collected while waiting for responses. Draining hands ownership to
    /// the caller so a long-lived session does not accumulate them forever.
    pub fn drain_events(&mut self) -> Vec<ParamFrame> {
        std::mem::take(&mut self.pending_events)
    }

    /// Sends an encoded request and waits for the response that answers it.
    ///
    /// `param` and `is_write` describe the request, and only a frame matching
    /// both — with role `Response` — resolves the wait. Events are collected and
    /// do not satisfy it.
    pub fn exchange(
        &mut self,
        request: &[u8; CONTROL_REPORT_LEN],
        param: u8,
        is_write: bool,
    ) -> Result<ParamFrame, DeviceError> {
        self.pace();
        // Over its cable the V3 Pro takes the same request addressed to itself
        // rather than through the dongle.
        if self.is_wired() && self.profile.protocol == Protocol::RazerV3 {
            self.transport
                .write_report(&headset_protocol::direct(*request))?;
        } else {
            self.transport.write_report(request)?;
        }
        self.last_request = Some(Instant::now());

        let deadline = Instant::now() + self.exchange_timeout;
        let mut events_seen = 0usize;
        let mut buf = vec![0u8; self.transport.input_report_len() as usize];

        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self
                .transport
                .read_report(&mut buf, READ_SLICE.min(remaining))
            {
                Ok(n) => match self.decode(&buf[..n]) {
                    Ok(frames) => {
                        let mut answer = None;
                        for frame in frames {
                            if answer.is_none()
                                && frame.role == Role::Response
                                && frame.param == param
                                // A write and a read of the same parameter are
                                // distinct commands on the wire, so matching the
                                // parameter alone would let a read response
                                // satisfy a write issued alongside it.
                                && frame.is_write == is_write
                            {
                                answer = Some(frame);
                            } else if frame.role == Role::Event {
                                events_seen += 1;
                                self.pending_events.push(frame);
                            }
                            // A response for something else is dropped: it
                            // belongs to another writer on this collection.
                        }
                        if let Some(frame) = answer {
                            return Ok(frame);
                        }
                    }
                    // A frame that fails validation is not fatal to the
                    // exchange -- another process shares this collection.
                    // Keep waiting for ours.
                    Err(ProtocolError::ChecksumMismatch { .. }) => {
                        tracing::debug!("discarding a frame with a bad checksum");
                    }
                    Err(e) => {
                        tracing::debug!("discarding an undecodable frame: {e}");
                    }
                },
                Err(DeviceError::Timeout(_)) => continue,
                Err(e) => return Err(e),
            }
        }

        Err(DeviceError::NoResponse {
            param,
            waited: self.exchange_timeout,
            events_seen,
        })
    }

    /// Reads input reports until the deadline, collecting decoded events.
    ///
    /// Sends nothing. This is the listen path the tray's reader thread and
    /// `headsetctl watch` share.
    pub fn listen(&mut self, duration: Duration) -> Result<Vec<ParamFrame>, DeviceError> {
        let deadline = Instant::now() + duration;
        let mut out = std::mem::take(&mut self.pending_events);
        let mut buf = vec![0u8; self.transport.input_report_len() as usize];

        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self
                .transport
                .read_report(&mut buf, READ_SLICE.min(remaining))
            {
                Ok(n) => {
                    if let Ok(frames) = self.decode(&buf[..n]) {
                        out.extend(frames.into_iter().filter(|f| f.role == Role::Event));
                    }
                }
                Err(DeviceError::Timeout(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Honours `MIN_REQUEST_INTERVAL` between consecutive requests.
    fn pace(&self) {
        if let Some(last) = self.last_request {
            let elapsed = last.elapsed();
            if elapsed < MIN_REQUEST_INTERVAL {
                std::thread::sleep(MIN_REQUEST_INTERVAL - elapsed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHidBackend;
    use headset_protocol::{checksum, encode_read, Param};

    const FIXTURE: &str = include_str!("../tests/fixtures/blackshark-v3-pro-ps.json");
    const INTERLOPER: &str = include_str!("../tests/fixtures/blackshark-plus-interloper.json");

    fn response(param: u8, is_write: bool, payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; CONTROL_REPORT_LEN];
        b[0] = 0x02;
        b[1] = 0x02;
        b[2] = 0x60;
        b[6] = 4 + payload.len() as u8;
        b[9] = 0x80;
        b[10] = if is_write { param | 0x80 } else { param };
        b[11] = 0x01;
        b[12] = payload.len() as u8;
        b[13..13 + payload.len()].copy_from_slice(payload);
        b[62] = checksum(&b);
        b
    }

    fn event(param: u8, payload: &[u8]) -> Vec<u8> {
        let mut b = response(param, false, payload);
        b[9] = 0x00;
        b[11] = 0x02;
        b[62] = 0;
        b[62] = checksum(&b);
        b
    }

    #[test]
    fn resolves_the_control_collection_by_identity() {
        let b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        assert_eq!(info.usage_page, 0xFF14);
        assert_eq!(info.input_report_len, 64);
    }

    #[test]
    fn resolution_ignores_an_unrelated_vendors_wider_collection() {
        // The interloper fixture carries a non-Razer collection that outscores
        // the headset on shape alone. Identity-based resolution must not pick
        // it, which is the failure mode `list` and `probe` both had.
        let b = FakeHidBackend::from_fixture_str(INTERLOPER).unwrap();
        let info = resolve_control_device(&b).unwrap();
        assert_eq!(info.vendor_id, 0x1532);
    }

    #[test]
    fn a_read_exchange_returns_the_matching_response() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        b.push_read(&info.id, response(Param::Battery.id(), false, &[52]));

        let mut s = ControlSession::open(&b).unwrap();
        let req = encode_read(Param::Battery.id(), None).unwrap();
        let f = s.exchange(&req, Param::Battery.id(), false).unwrap();
        assert_eq!(f.value(), Some(52));
    }

    #[test]
    fn an_event_does_not_satisfy_a_pending_read() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        // A battery event arrives first; the sidetone response follows.
        b.push_read(&info.id, event(Param::Battery.id(), &[49]));
        b.push_read(&info.id, response(Param::Sidetone.id(), false, &[7]));

        let mut s = ControlSession::open(&b).unwrap();
        let req = encode_read(Param::Sidetone.id(), None).unwrap();
        let f = s.exchange(&req, Param::Sidetone.id(), false).unwrap();
        assert_eq!(f.value(), Some(7), "the event must not have answered this");

        let events = s.drain_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].param, Param::Battery.id());
        assert_eq!(events[0].value(), Some(49));
    }

    #[test]
    fn a_read_response_does_not_satisfy_a_write() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        // Same parameter, but the read form. It must not resolve a write.
        b.push_read(&info.id, response(Param::Sidetone.id(), false, &[7]));

        let mut s = ControlSession::open(&b)
            .unwrap()
            .with_exchange_timeout(Duration::from_millis(300));
        let req = encode_read(Param::Sidetone.id(), None).unwrap();
        assert!(s.exchange(&req, Param::Sidetone.id(), true).is_err());
    }

    #[test]
    fn a_silent_device_times_out_with_a_useful_message() {
        let b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let mut s = ControlSession::open(&b)
            .unwrap()
            .with_exchange_timeout(Duration::from_millis(300));
        let req = encode_read(Param::Battery.id(), None).unwrap();
        let err = s.exchange(&req, Param::Battery.id(), false).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("no response"), "{msg}");
        assert!(msg.contains("0 unrelated event"), "{msg}");

        // The variant matters as much as the wording. Silence used to arrive as
        // `ProtocolMismatch`, which says the device answered wrongly, and a
        // caller that wanted to act on "answered nothing" had no choice but to
        // match on this string.
        match err {
            DeviceError::NoResponse {
                param,
                waited,
                events_seen,
            } => {
                assert_eq!(param, Param::Battery.id());
                assert_eq!(waited, Duration::from_millis(300));
                assert_eq!(events_seen, 0);
            }
            other => panic!("silence should be NoResponse, got {other:?}"),
        }
    }

    #[test]
    fn the_request_reaches_the_wire_verbatim() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        b.push_read(&info.id, response(Param::Battery.id(), false, &[52]));

        let mut s = ControlSession::open(&b).unwrap();
        let req = encode_read(Param::Battery.id(), None).unwrap();
        s.exchange(&req, Param::Battery.id(), false).unwrap();

        let writes = b.writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], req.to_vec());
    }

    #[test]
    fn a_read_only_session_cannot_write() {
        let b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let mut s = ControlSession::open_read_only(&b).unwrap();
        let req = encode_read(Param::Battery.id(), None).unwrap();
        assert!(matches!(
            s.exchange(&req, Param::Battery.id(), false),
            Err(DeviceError::WriteNotSupported)
        ));
    }

    #[test]
    fn listen_collects_only_events() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        b.push_read(&info.id, event(Param::MicMute.id(), &[1]));
        b.push_read(&info.id, response(Param::Battery.id(), false, &[52]));
        b.push_read(&info.id, event(Param::Sidetone.id(), &[3]));

        let mut s = ControlSession::open_read_only(&b).unwrap();
        let events = s.listen(Duration::from_millis(400)).unwrap();
        assert_eq!(
            events.len(),
            2,
            "the response must not be reported as an event"
        );
        assert_eq!(events[0].param, Param::MicMute.id());
        assert_eq!(events[1].param, Param::Sidetone.id());
    }

    mod v2_pro {
        use super::*;
        use crate::model::WriteMethod;

        const V2: &str = include_str!("../tests/fixtures/blackshark-v2-pro.json");

        /// A device report: `02 LEN` and the given messages, padded to 64.
        fn report(messages: &[&[u8]]) -> Vec<u8> {
            let body: Vec<u8> = messages.concat();
            let mut b = vec![0u8; CONTROL_REPORT_LEN];
            b[0] = 0x02;
            b[1] = body.len() as u8;
            b[2..2 + body.len()].copy_from_slice(&body);
            b
        }

        /// One parameter message: `50 49 08 SEQ ?? ?? ?? ?? L 00`, then body.
        fn message(cmd: u8, role: u8, value: &[u8]) -> Vec<u8> {
            let mut m = vec![0x50, 0x49, 0x08, 0xC0, 0, 0, 0, 0, 3 + value.len() as u8, 0];
            m.extend_from_slice(&[cmd, role, value.len() as u8]);
            m.extend_from_slice(value);
            m
        }

        #[test]
        fn the_session_opens_for_interrupt_writes_and_sends_the_opening_request() {
            let b = FakeHidBackend::from_fixture_str(V2).unwrap();
            let s = ControlSession::open(&b).unwrap();
            assert_eq!(s.profile().key, "razer-blackshark-v2-pro");
            assert_eq!(b.write_method(), Some(WriteMethod::InterruptOut));
            assert_eq!(b.writes(), vec![v2pro::session_open_report().to_vec()]);
        }

        #[test]
        fn an_answer_packed_after_an_event_is_found_and_the_event_kept() {
            let mut b = FakeHidBackend::from_fixture_str(V2).unwrap();
            let info = resolve_control_device(&b).unwrap();
            b.push_read(
                &info.id,
                report(&[&message(0x55, 0x02, &[1]), &message(0x21, 0x01, &[55])]),
            );
            let mut s = ControlSession::open(&b).unwrap();
            let req = v2pro::encode_read(0x21, None).unwrap();
            assert_eq!(s.exchange(&req, 0x21, false).unwrap().value(), Some(55));
            let events = s.drain_events();
            assert_eq!(events.len(), 1);
            assert_eq!((events[0].param, events[0].value()), (0x55, Some(1)));
        }

        #[test]
        fn a_preferred_headset_is_chosen_when_both_are_present() {
            let v3 = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
            let v2 = FakeHidBackend::from_fixture_str(V2).unwrap();
            let mut found = find_devices(&v3).unwrap();
            found.extend(find_devices(&v2).unwrap());
            assert_eq!(
                choose(&found, None).unwrap().profile.key,
                "razer-blackshark-v3-pro"
            );
            let pick = choose(&found, Some("razer-blackshark-v2-pro")).unwrap();
            assert_eq!(pick.info.product_id, crate::profile::V2_PRO_DONGLE);
            // A preference for a headset that is not there falls back.
            assert!(choose(&found, Some("gone")).is_ok());
        }

        #[test]
        fn the_cable_wins_over_its_own_dongle() {
            let b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
            let mut found = find_devices(&b).unwrap();
            let mut wired = found[0].clone();
            wired.info.product_id = crate::profile::V3_PRO_WIRED;
            found.push(wired);
            assert!(choose(&found, None).unwrap().is_wired());
            // Two dongles of one model, and no cable, are refused.
            let mut two = find_devices(&b).unwrap();
            two.push(two[0].clone());
            assert!(matches!(
                choose(&two, None),
                Err(DeviceError::AmbiguousDevice(2))
            ));
        }
    }
}
