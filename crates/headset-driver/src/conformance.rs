//! Checks every driver must pass, run against each profile's fixture. A new
//! device gets these by adding its fixture to `FIXTURES`.

use headset_device::{find_devices, FakeHidBackend, HidBackend, PROFILES};
use headset_protocol::{NoiseControl, NoiseMode};

use crate::{fresh_snapshot, open, plugged_in, Driver, Setting};

const FIXTURES: &[(&str, &str)] = &[
    (
        "razer-blackshark-v3-pro",
        include_str!("../../headset-device/tests/fixtures/blackshark-v3-pro-ps.json"),
    ),
    (
        "razer-blackshark-v2-pro",
        include_str!("../../headset-device/tests/fixtures/blackshark-v2-pro.json"),
    ),
];

fn open_fixture(json: &str) -> (FakeHidBackend, Box<dyn Driver>) {
    let b = FakeHidBackend::from_fixture_str(json).unwrap();
    let found = find_devices(&b).unwrap();
    let d = open(&b, found[0].clone()).unwrap();
    (b, d)
}

/// Every setting, each with a value some headset takes.
fn every_setting() -> Vec<Setting> {
    vec![
        Setting::Sidetone(3),
        Setting::GameChat(10),
        Setting::Noise(NoiseControl {
            mode: NoiseMode::Off,
            anc_level: 0,
        }),
        Setting::Wheel(0),
        Setting::SelectEq(0),
        Setting::Profile {
            bands: [0; 10],
            preset_id: 0,
        },
        Setting::Extra { index: 0, value: 0 },
    ]
}

fn has(d: &dyn Driver, s: &Setting) -> bool {
    let c = d.capabilities();
    match s {
        Setting::Sidetone(_) => c.sidetone.is_some(),
        Setting::GameChat(_) => c.game_chat.is_some(),
        Setting::Noise(_) => c.noise.is_some(),
        Setting::Wheel(_) => c.wheel.is_some(),
        Setting::SelectEq(_) | Setting::Eq(_) => c.eq.is_some(),
        Setting::Profile { .. } => c.eq.as_ref().is_some_and(|e| e.profiles),
        Setting::Extra { index, .. } => *index < c.extras.len(),
    }
}

#[test]
fn every_profile_has_a_fixture() {
    for p in PROFILES {
        assert!(
            FIXTURES.iter().any(|(k, _)| *k == p.key),
            "{} has no fixture",
            p.key
        );
    }
}

#[test]
fn each_fixture_opens_with_its_own_profile() {
    for (key, json) in FIXTURES {
        let (_, d) = open_fixture(json);
        assert_eq!(d.found().profile.key, *key);
    }
}

#[test]
fn a_setting_the_headset_lacks_sends_nothing() {
    for (_, json) in FIXTURES {
        let (b, mut d) = open_fixture(json);
        let mut snap = fresh_snapshot(d.as_ref(), vec![]);
        let before = b.writes().len();
        let lacking: Vec<Setting> = every_setting()
            .into_iter()
            .filter(|s| !has(d.as_ref(), s))
            .collect();
        for s in lacking {
            d.apply(s, &mut snap).unwrap();
            assert_eq!(b.writes().len(), before, "{s:?} reached the wire");
        }
    }
}

#[test]
fn capabilities_are_self_consistent() {
    for (_, json) in FIXTURES {
        let (_, d) = open_fixture(json);
        let c = d.capabilities();
        let snap = fresh_snapshot(d.as_ref(), vec![]);
        assert_eq!(snap.extras.len(), c.extras.len());
        for l in [c.sidetone, c.game_chat].into_iter().flatten() {
            assert!(l.max > 0);
        }
        if let Some(eq) = &c.eq {
            assert!(eq.writable.clone().all(|s| (s as usize) < eq.presets.len()));
        }
        for e in c.extras {
            assert!(!e.key.is_empty() && !e.title.is_empty());
        }
    }
}

#[test]
fn silence_means_what_the_profile_says() {
    for (_, json) in FIXTURES {
        let (_, mut d) = open_fixture(json);
        let mut snap = fresh_snapshot(d.as_ref(), vec![]);
        let r = d.refresh(&mut snap);
        if d.capabilities().link_answered_without_headset {
            // The dongle should have answered: report it so the worker can
            // count toward "dongle not responding".
            assert!(r.is_err());
        } else {
            r.unwrap();
            assert_eq!(snap.connected, Some(false));
        }
    }
}

#[test]
fn a_headset_on_cable_and_dongle_is_listed_once() {
    let b = FakeHidBackend::from_fixture_str(FIXTURES[0].1).unwrap();
    let mut found = find_devices(&b).unwrap();
    found.push(found[0].clone());
    assert_eq!(plugged_in(&found).len(), 1);
    let _: &dyn HidBackend = &b;
}
