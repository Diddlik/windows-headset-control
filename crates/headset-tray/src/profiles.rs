//! Game profiles: an EQ curve, and the programs that should bring it up.
//!
//! Synapse calls these "game profiles": while a listed game runs, its curve is
//! on the headset, and when the game ends a default comes back. Here they live
//! in a JSON file the user edits (`%APPDATA%\HeadsetTray\profiles.json`), and
//! the tray polls the process list and switches.
//!
//! A curve from a game profile is written into [`TRAY_SLOT`] with the five
//! writes captured for the vendor UI's own library slots
//! (`headset_protocol::encode_profile_writes`), so the user's Standard, Game,
//! Movie and Music slots are never overwritten. A default that names one of
//! those four does not copy it anywhere: it makes that slot active again, with
//! whatever bands the user has given it.
//!
//! Everything here is pure, so the choice of profile is tested without a
//! process list or a headset.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use headset_protocol::{library_preset, BAND_DB_RANGE, TRAY_SLOT};
use serde::{Deserialize, Serialize};

/// The file's name inside the app's data folder.
pub const FILE_NAME: &str = "profiles.json";

/// One profile as written in the file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Shown to the user, and what `default` refers to.
    pub name: String,
    /// A key of `headset_protocol::LIBRARY` (`apex`, `cs2`, `game`, ...): the
    /// curve to start from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Ten gains in dB, 31 Hz to 16 kHz, -6..=6. Replaces the preset's curve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bands: Option<[i8; 10]>,
    /// Executable names, without a path, compared ignoring case (`bf6.exe`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processes: Vec<String>,
}

/// The whole file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFile {
    /// Name of the profile to return to when no listed program runs. Absent
    /// means "leave the headset as it is".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Checked top to bottom; the first one with a running program wins.
    #[serde(default)]
    pub profiles: Vec<Profile>,
}

/// What a profile asks of the headset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Make one of the vendor presets (slots 0-3) active as it stands.
    VendorSlot(u8),
    /// Write this curve into [`TRAY_SLOT`] and make it active.
    Curve { bands: [i8; 10], preset_id: u16 },
}

/// A profile resolved against the library, ready to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub name: String,
    pub target: Target,
}

/// The vendor presets' slots, by library key. The ids of Movie and Music are
/// the other way round from their slots; this is the slot.
const VENDOR_SLOTS: [(&str, u8); 4] = [("standard", 0), ("game", 1), ("movie", 2), ("music", 3)];

impl Profile {
    /// Turns the file entry into something the headset can be sent, or says
    /// what is wrong with it in words the user can act on.
    pub fn resolve(&self) -> Result<Resolved, String> {
        let preset = match &self.preset {
            Some(key) => Some(library_preset(key).ok_or_else(|| {
                format!(
                    "profile \"{}\": unknown preset \"{key}\" (known: {})",
                    self.name,
                    known_presets()
                )
            })?),
            None => None,
        };
        let target = match (self.bands, preset) {
            (Some(bands), p) => {
                let (lo, hi) = BAND_DB_RANGE;
                if let Some(db) = bands.iter().find(|db| **db < lo || **db > hi) {
                    return Err(format!(
                        "profile \"{}\": band {db} dB is outside {lo}..={hi}",
                        self.name
                    ));
                }
                Target::Curve {
                    bands,
                    preset_id: p.map_or(0, |p| p.id),
                }
            }
            (None, Some(p)) => match VENDOR_SLOTS.iter().find(|(k, _)| *k == p.key) {
                Some((_, slot)) => Target::VendorSlot(*slot),
                None => Target::Curve {
                    bands: p.bands,
                    preset_id: p.id,
                },
            },
            (None, None) => {
                return Err(format!(
                    "profile \"{}\" needs a \"preset\" or ten \"bands\"",
                    self.name
                ))
            }
        };
        Ok(Resolved {
            name: self.name.clone(),
            target,
        })
    }

    fn matches(&self, running: &HashSet<String>) -> bool {
        self.processes
            .iter()
            .any(|p| running.contains(&p.to_ascii_lowercase()))
    }
}

fn known_presets() -> String {
    headset_protocol::LIBRARY
        .iter()
        .map(|p| p.key)
        .collect::<Vec<_>>()
        .join(", ")
}

impl ProfileFile {
    pub fn parse(text: &str) -> Result<ProfileFile, String> {
        let file: ProfileFile =
            serde_json::from_str(text).map_err(|e| format!("{FILE_NAME}: {e}"))?;
        file.check()?;
        Ok(file)
    }

    /// Every profile resolves and the default names one of them.
    fn check(&self) -> Result<(), String> {
        for p in &self.profiles {
            p.resolve()?;
        }
        if let Some(d) = &self.default {
            if self.find(d).is_none() {
                return Err(format!("default \"{d}\" is not the name of a profile"));
            }
        }
        Ok(())
    }

    fn find(&self, name: &str) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
    }

    /// The profile that should be on the headset, given the lower-cased names
    /// of the running executables. `None` when nothing runs and there is no
    /// default.
    pub fn choose(&self, running: &HashSet<String>) -> Option<Resolved> {
        let p = self
            .profiles
            .iter()
            .find(|p| p.matches(running))
            .or_else(|| self.default.as_deref().and_then(|d| self.find(d)))?;
        p.resolve().ok()
    }

    /// What a new install starts with: the library's game curves bound to the
    /// games' executables, and the user's own Game preset as the default.
    pub fn seed() -> ProfileFile {
        let game = |name: &str, preset: &str, exes: &[&str]| Profile {
            name: name.into(),
            preset: Some(preset.into()),
            bands: None,
            processes: exes.iter().map(|s| s.to_string()).collect(),
        };
        ProfileFile {
            default: Some("Game".into()),
            profiles: vec![
                game("Battlefield 6", "battlefield6", &["bf6.exe"]),
                game("Apex Legends", "apex", &["r5apex_dx12.exe", "r5apex.exe"]),
                game("Call of Duty", "cod", &["cod.exe"]),
                game(
                    "Fortnite",
                    "fortnite",
                    &["FortniteClient-Win64-Shipping.exe"],
                ),
                game("Counter-Strike 2", "cs2", &["cs2.exe"]),
                game("Halo Infinite", "halo", &["HaloInfinite.exe"]),
                game("Valorant", "valorant", &["VALORANT-Win64-Shipping.exe"]),
                game("Game", "game", &[]),
            ],
        }
    }

    pub fn to_pretty_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("plain data serialises")
    }

    /// Gives a profile one of the library's curves, in place of its own.
    pub fn set_preset(&mut self, index: usize, key: &str) {
        if let Some(p) = self.profiles.get_mut(index) {
            p.preset = Some(key.to_string());
            p.bands = None;
        }
    }

    /// Adds a profile for a program, named after it, with the Game curve.
    /// A program some profile already lists is not added twice. Returns the
    /// index of the profile that lists it.
    pub fn add_game(&mut self, exe: &str) -> usize {
        if let Some(i) = self
            .profiles
            .iter()
            .position(|p| p.processes.iter().any(|x| x.eq_ignore_ascii_case(exe)))
        {
            return i;
        }
        let stem = exe
            .strip_suffix(".exe")
            .or(exe.strip_suffix(".EXE"))
            .unwrap_or(exe);
        let mut name = stem.to_string();
        let mut n = 2;
        while self.find(&name).is_some() {
            name = format!("{stem} {n}");
            n += 1;
        }
        // Before the profiles without a game, so it is matched first.
        let at = self
            .profiles
            .iter()
            .position(|p| p.processes.is_empty())
            .unwrap_or(self.profiles.len());
        self.profiles.insert(
            at,
            Profile {
                name,
                preset: Some("game".into()),
                bands: None,
                processes: vec![exe.to_string()],
            },
        );
        at
    }

    /// Removes a profile, and the default with it when it named that one.
    pub fn remove(&mut self, index: usize) {
        if index >= self.profiles.len() {
            return;
        }
        let gone = self.profiles.remove(index);
        if self
            .default
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&gone.name))
        {
            self.default = None;
        }
    }

    /// The profile used while no listed game runs, or none.
    pub fn set_default(&mut self, index: Option<usize>) {
        self.default = index
            .and_then(|i| self.profiles.get(i))
            .map(|p| p.name.clone());
    }
}

/// Changes the profile file in place: reads it (or the seed, when there is
/// none yet), applies `change`, writes it back. A file that does not parse is
/// left alone, so a hand edit with a typo is not thrown away.
pub fn edit(path: &Path, change: impl FnOnce(&mut ProfileFile)) -> Result<(), String> {
    ensure_file(path).map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut file = ProfileFile::parse(&text)?;
    change(&mut file);
    file.check()?;
    std::fs::write(path, file.to_pretty_json()).map_err(|e| e.to_string())
}

/// `%APPDATA%\HeadsetTray\profiles.json`, or `None` without an `APPDATA`.
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("HeadsetTray").join(FILE_NAME))
}

/// Writes [`ProfileFile::seed`] unless the file exists. Never overwrites the
/// user's edits.
pub fn ensure_file(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, ProfileFile::seed().to_pretty_json())
}

/// Polls the file and decides when the headset needs a different profile.
///
/// Sends only on a change of choice, so a profile the user overrides by hand
/// in the panel stays overridden until a game starts or ends.
#[derive(Debug, Default)]
pub struct Watcher {
    file: Option<ProfileFile>,
    loaded_at: Option<SystemTime>,
    applied: Option<Resolved>,
    /// The last load error, reported once per change of the file.
    pub error: Option<String>,
}

impl Watcher {
    /// Re-reads the file when its modification time moved. A file that no
    /// longer parses keeps the last good one in force and sets `error`.
    /// Returns `true` when a new error appeared, so it can be shown once.
    pub fn reload(&mut self, path: &Path) -> bool {
        let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else {
            return false;
        };
        if self.loaded_at == Some(modified) {
            return false;
        }
        self.loaded_at = Some(modified);
        match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| ProfileFile::parse(&t))
        {
            Ok(f) => {
                self.file = Some(f);
                self.error = None;
                // A changed curve for the profile in force must be sent again.
                self.applied = None;
                false
            }
            Err(e) => {
                self.error = Some(e);
                true
            }
        }
    }

    /// The profile to send now, if it differs from the one last sent.
    pub fn tick(&mut self, running: &HashSet<String>) -> Option<Resolved> {
        let want = self.file.as_ref()?.choose(running)?;
        if self.applied.as_ref() == Some(&want) {
            return None;
        }
        self.applied = Some(want.clone());
        Some(want)
    }

    /// Forget what was sent, so the next tick sends again. For a headset that
    /// went away and came back, or a write that failed.
    pub fn forget(&mut self) {
        self.applied = None;
    }

    /// The profile last sent, for the menu.
    pub fn applied(&self) -> Option<&Resolved> {
        self.applied.as_ref()
    }

    /// The file last loaded, if any.
    pub fn file(&self) -> Option<&ProfileFile> {
        self.file.as_ref()
    }

    #[cfg(test)]
    fn with(file: ProfileFile) -> Watcher {
        Watcher {
            file: Some(file),
            ..Watcher::default()
        }
    }
}

/// The slot game profiles go to, re-exported for the panel's wording.
pub const PROFILE_SLOT: u8 = TRAY_SLOT;

#[cfg(test)]
mod tests {
    #[test]
    fn a_game_gets_its_own_profile_once_and_ahead_of_the_default() {
        let mut f = ProfileFile::seed();
        let before = f.profiles.len();
        let i = f.add_game("Cyberpunk2077.exe");
        assert_eq!(f.profiles.len(), before + 1);
        assert_eq!(f.profiles[i].name, "Cyberpunk2077");
        assert_eq!(f.profiles[i].processes, ["Cyberpunk2077.exe"]);
        assert!(f.profiles[i + 1..].iter().all(|p| p.processes.is_empty()));
        assert_eq!(f.add_game("cyberpunk2077.exe"), i);
        assert_eq!(f.profiles.len(), before + 1);
        assert!(f.check().is_ok());
    }

    #[test]
    fn curves_defaults_and_removal_stay_consistent() {
        let mut f = ProfileFile::seed();
        let i = f.add_game("x.exe");
        f.set_preset(i, "cs2");
        assert_eq!(f.profiles[i].preset.as_deref(), Some("cs2"));
        f.set_default(Some(i));
        assert_eq!(f.default.as_deref(), Some("x"));
        f.remove(i);
        assert_eq!(f.default, None);
        assert!(f.check().is_ok());
        f.set_default(None);
        assert_eq!(f.default, None);
    }

    #[test]
    fn editing_a_broken_file_leaves_it_alone() {
        let dir = std::env::temp_dir().join(format!("ht-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("profiles.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(edit(&path, |f| f.set_default(None)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        std::fs::remove_file(&path).unwrap();
        edit(&path, |f| {
            f.add_game("y.exe");
        })
        .unwrap();
        let f = ProfileFile::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(f.profiles.iter().any(|p| p.name == "y"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    fn running(names: &[&str]) -> HashSet<String> {
        names.iter().map(|s| s.to_ascii_lowercase()).collect()
    }

    #[test]
    fn the_seed_parses_and_round_trips() {
        let seed = ProfileFile::seed();
        let text = seed.to_pretty_json();
        assert_eq!(ProfileFile::parse(&text).unwrap(), seed);
    }

    #[test]
    fn a_running_game_wins_and_its_end_brings_the_default_back() {
        let f = ProfileFile::seed();
        let bf = f.choose(&running(&["explorer.exe", "BF6.EXE"])).unwrap();
        assert_eq!(bf.name, "Battlefield 6");
        assert_eq!(
            bf.target,
            Target::Curve {
                bands: [1, 1, 2, 2, 2, -1, -1, 2, 2, 2],
                preset_id: 0x011D
            }
        );
        let idle = f.choose(&running(&["explorer.exe"])).unwrap();
        assert_eq!(idle.name, "Game");
        assert_eq!(
            idle.target,
            Target::VendorSlot(1),
            "the user's own Game slot"
        );
    }

    #[test]
    fn earlier_profiles_win_when_two_games_run() {
        let f = ProfileFile::seed();
        let r = f.choose(&running(&["cs2.exe", "bf6.exe"])).unwrap();
        assert_eq!(r.name, "Battlefield 6");
    }

    #[test]
    fn no_default_leaves_the_headset_alone() {
        let mut f = ProfileFile::seed();
        f.default = None;
        assert_eq!(f.choose(&running(&["explorer.exe"])), None);
    }

    #[test]
    fn own_bands_keep_the_preset_id_they_started_from() {
        let p = Profile {
            name: "Mine".into(),
            preset: Some("apex".into()),
            bands: Some([0, 0, 0, 0, 0, 0, 0, 0, 0, 6]),
            processes: vec![],
        };
        assert_eq!(
            p.resolve().unwrap().target,
            Target::Curve {
                bands: [0, 0, 0, 0, 0, 0, 0, 0, 0, 6],
                preset_id: 0x000E
            }
        );
        let bare = Profile {
            preset: None,
            ..p.clone()
        };
        assert!(matches!(
            bare.resolve().unwrap().target,
            Target::Curve { preset_id: 0, .. }
        ));
    }

    #[test]
    fn mistakes_are_reported_not_sent() {
        let bad = |json: &str| ProfileFile::parse(json).unwrap_err();
        assert!(bad(r#"{"profiles":[{"name":"x","preset":"doom"}]}"#).contains("unknown preset"));
        assert!(
            bad(r#"{"profiles":[{"name":"x","bands":[0,0,0,0,0,0,0,0,0,7]}]}"#).contains("outside")
        );
        assert!(bad(r#"{"profiles":[{"name":"x"}]}"#).contains("needs"));
        assert!(
            bad(r#"{"default":"y","profiles":[{"name":"x","preset":"game"}]}"#).contains("default")
        );
        assert!(bad(r#"{"profiles":[{"name":"x","bands":[1,2]}]}"#).contains(FILE_NAME));
    }

    #[test]
    fn the_watcher_sends_only_on_a_change() {
        let mut w = Watcher::with(ProfileFile::seed());
        let first = w.tick(&running(&[])).unwrap();
        assert_eq!(first.name, "Game");
        assert_eq!(w.tick(&running(&[])), None, "nothing changed");
        assert_eq!(
            w.tick(&running(&["cs2.exe"])).unwrap().name,
            "Counter-Strike 2"
        );
        assert_eq!(w.tick(&running(&["cs2.exe"])), None);
        assert_eq!(w.tick(&running(&[])).unwrap().name, "Game", "game ended");
        w.forget();
        assert_eq!(
            w.tick(&running(&[])).unwrap().name,
            "Game",
            "after reconnect"
        );
    }

    #[test]
    fn the_watcher_reloads_on_change_and_keeps_the_last_good_file() {
        let dir = std::env::temp_dir().join(format!("headset-profiles-{}", std::process::id()));
        let path = dir.join(FILE_NAME);
        let _ = std::fs::remove_dir_all(&dir);
        ensure_file(&path).unwrap();
        let mut w = Watcher::default();
        assert!(!w.reload(&path));
        assert_eq!(
            w.tick(&running(&["halo infinite.exe"])).unwrap().name,
            "Game"
        );
        assert_eq!(
            w.tick(&running(&["haloinfinite.exe"])).unwrap().name,
            "Halo Infinite"
        );

        // A broken edit: reported, and the last good file stays in force.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, "{ not json").unwrap();
        bump_mtime(&path);
        assert!(w.reload(&path));
        assert!(w.error.is_some());
        assert_eq!(w.tick(&running(&["haloinfinite.exe"])), None);

        // ensure_file never overwrites.
        ensure_file(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Some filesystems keep coarse timestamps; make the change visible.
    fn bump_mtime(path: &Path) {
        let f = std::fs::File::options().write(true).open(path).unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        f.set_modified(later).unwrap();
    }
}
