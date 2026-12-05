//! Checking for, and installing, a newer release. The decisions only; the
//! network and the installer launch live in `win32::update`.
//!
//! No GitHub API: its unauthenticated limit is 60 requests an hour per
//! address, which a household of tray apps behind one router can use up. The
//! release feed (`releases.atom`) and the release download links are ordinary
//! web pages, list pre-releases too, and need no token.

use std::cmp::Ordering;
use std::sync::Mutex;

/// The repository releases are published from.
pub const REPO: &str = "Diddlik/windows-headset-control";

/// The release feed's path on github.com.
pub fn feed_path() -> String {
    format!("/{REPO}/releases.atom")
}

/// The setup executable of a release, as the pipeline names it.
pub fn setup_name(version: &str) -> String {
    format!("HeadsetTray-{version}-setup.exe")
}

/// The path of a release asset on github.com. GitHub redirects it to its
/// download host, which WinHTTP follows.
pub fn asset_path(tag: &str, name: &str) -> String {
    format!("/{REPO}/releases/download/{tag}/{name}")
}

/// This build's version.
pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// A semantic version: `MAJOR.MINOR.PATCH` and an optional pre-release such as
/// `beta.2`. Build metadata is not used by this project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim().trim_start_matches('v');
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, p.split('.').map(str::to_string).collect()),
            None => (s, Vec::new()),
        };
        let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
        let v = Version {
            core: [parts.next()??, parts.next()??, parts.next()??],
            pre,
        };
        (parts.next().is_none() && v.pre.iter().all(|p| !p.is_empty())).then_some(v)
    }
}

impl Ord for Version {
    /// SemVer precedence: a pre-release sorts before its release; identifiers
    /// compare numerically when both are numbers, else as text, and a number
    /// sorts before text.
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let o = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(x), Ok(y)) => x.cmp(&y),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => a.cmp(b),
                        };
                        if o != Ordering::Equal {
                            return o;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The newest release tag in the feed. Every `/releases/tag/<tag>` link
/// counts; the order of the feed is not relied on. Pre-releases count only
/// for a build that is one itself: a stable install stays on stable.
pub fn newest_in_feed(feed: &str, pre: bool) -> Option<String> {
    let marker = format!("/{REPO}/releases/tag/");
    feed.match_indices(&marker)
        .filter_map(|(i, _)| {
            let rest = &feed[i + marker.len()..];
            let end = rest.find(['"', '<', '\'', ' '])?;
            let tag = &rest[..end];
            let v = Version::parse(tag)?;
            (pre || v.pre.is_empty()).then(|| (v, tag.to_string()))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, tag)| tag)
}

/// The hash in a `.sha256` file: its first word, 64 hex digits.
pub fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    let word = text.split_whitespace().next()?;
    if word.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&word[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// Where the update check stands, for the panel, the window and the menu.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available {
        tag: String,
    },
    Downloading {
        tag: String,
    },
    Failed(String),
}

impl Status {
    /// One line for the user.
    pub fn text(&self) -> String {
        match self {
            Status::Idle => format!("Version {}", current()),
            Status::Checking => "Checking for updates...".into(),
            Status::UpToDate => format!("Version {} is the newest.", current()),
            Status::Available { tag } => format!("{tag} is available (you have {}).", current()),
            Status::Downloading { tag } => format!("Downloading {tag}..."),
            Status::Failed(why) => format!("Update check failed: {why}"),
        }
    }

    /// The tag to install, when there is one.
    pub fn available(&self) -> Option<&str> {
        match self {
            Status::Available { tag } => Some(tag),
            _ => None,
        }
    }

    pub fn busy(&self) -> bool {
        matches!(self, Status::Checking | Status::Downloading { .. })
    }
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);

pub fn status() -> Status {
    STATUS.lock().map(|s| s.clone()).unwrap_or_default()
}

pub fn set_status(s: Status) {
    if let Ok(mut g) = STATUS.lock() {
        *g = s;
    }
}

/// Whether this build is a pre-release, and so is offered pre-releases.
pub fn on_prerelease() -> bool {
    Version::parse(current()).is_some_and(|v| !v.pre.is_empty())
}

/// What a finished check means: the newest tag, against this build.
pub fn outcome(newest: Option<String>) -> Status {
    let here = Version::parse(current()).expect("the crate version is semver");
    match newest {
        Some(tag) if Version::parse(&tag).is_some_and(|v| v > here) => Status::Available { tag },
        Some(_) => Status::UpToDate,
        None => Status::Failed("no release found in the feed".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn semver_precedence() {
        let order = [
            "0.2.0-alpha.6",
            "0.3.0-alpha.1",
            "0.3.0-beta.1",
            "0.3.0-beta.2",
            "0.3.0-beta.10",
            "0.3.0-rc.1",
            "0.3.0",
            "0.3.1",
            "1.0.0",
        ];
        for w in order.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
        assert_eq!(v("v0.3.0-beta.2"), v("0.3.0-beta.2"));
        assert!(Version::parse("0.3").is_none());
        assert!(Version::parse("0.3.0-").is_none());
        assert!(Version::parse("x.y.z").is_none());
    }

    #[test]
    fn the_newest_tag_wins_whatever_the_feed_order() {
        let feed = format!(
            r#"<feed><entry><link rel="alternate" href="https://github.com/{REPO}/releases/tag/v0.3.0-beta.1"/></entry>
            <entry><link rel="alternate" href="https://github.com/{REPO}/releases/tag/v0.3.0-beta.10"/></entry>
            <entry><link rel="alternate" href="https://github.com/{REPO}/releases/tag/v0.3.0-beta.2"/></entry>
            <entry><link href="https://github.com/other/repo/releases/tag/v9.0.0"/></entry></feed>"#
        );
        assert_eq!(
            newest_in_feed(&feed, true).as_deref(),
            Some("v0.3.0-beta.10")
        );
        assert_eq!(newest_in_feed("<feed></feed>", true), None);
        // A stable install skips the betas: here, the only stable release.
        let with_stable = feed.replace("v0.3.0-beta.1\"", "v0.2.0\"");
        assert_eq!(
            newest_in_feed(&with_stable, false).as_deref(),
            Some("v0.2.0")
        );
        assert_eq!(newest_in_feed(&feed, false), None);
    }

    #[test]
    fn only_a_newer_release_is_offered() {
        assert_eq!(outcome(Some(format!("v{}", current()))), Status::UpToDate);
        assert_eq!(outcome(Some("v0.0.1".into())), Status::UpToDate);
        assert_eq!(
            outcome(Some("v99.0.0".into())),
            Status::Available {
                tag: "v99.0.0".into()
            }
        );
        assert!(matches!(outcome(None), Status::Failed(_)));
    }

    #[test]
    fn checksum_files_parse() {
        let h = "ab".repeat(32);
        assert_eq!(
            parse_sha256(&format!("{h}  HeadsetTray-1.0.0-setup.exe\n")),
            Some([0xAB; 32])
        );
        assert_eq!(parse_sha256(&h.to_uppercase()), Some([0xAB; 32]));
        assert_eq!(parse_sha256("abc"), None);
        assert_eq!(parse_sha256(&"zz".repeat(32)), None);
    }

    #[test]
    fn asset_names_match_the_pipeline() {
        assert_eq!(
            setup_name("0.3.0-beta.2"),
            "HeadsetTray-0.3.0-beta.2-setup.exe"
        );
        assert_eq!(
            asset_path("v0.3.0-beta.2", "x.exe"),
            format!("/{REPO}/releases/download/v0.3.0-beta.2/x.exe")
        );
    }
}
