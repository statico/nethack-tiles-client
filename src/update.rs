//! Tells the player when a newer release is out.
//!
//! The app asks GitHub once at startup for the latest release. It sends no
//! data about the player: the request is the same for everyone.

use std::process::Command;

const LATEST_URL: &str = "https://api.github.com/repos/statico/nethack-tiles-client/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Without the `v`: `0.2.1`.
    pub version: String,
    /// The release page, where the downloads are.
    pub url: String,
}

/// The release in `json` if it is newer than `current`. Anything that does
/// not parse gives `None`: a broken check must never nag.
pub fn newer_release(current: &str, json: &str) -> Option<Release> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let tag = v["tag_name"].as_str()?;
    let url = v["html_url"].as_str()?;
    (parse(tag)? > parse(current)?).then(|| Release {
        version: tag.trim_start_matches('v').to_string(),
        url: url.to_string(),
    })
}

fn parse(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.trim_start_matches('v').split('.').map(|p| p.parse().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

/// Asks GitHub for the latest release. Blocks, so call it off the UI thread.
///
/// It runs the system `curl` rather than link an HTTP and TLS stack for one
/// request. macOS and Windows 10 and later ship curl, and most Linux desktops
/// have it. Where it is missing, no banner shows.
pub fn check() -> Option<Release> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "10", "-H", "Accept: application/vnd.github+json", LATEST_URL]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A GUI app that starts a console program flashes a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    newer_release(env!("CARGO_PKG_VERSION"), std::str::from_utf8(&out.stdout).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest(tag: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","html_url":"https://github.com/statico/nethack-tiles-client/releases/tag/{tag}","draft":false}}"#)
    }

    #[test]
    fn a_newer_tag_is_an_update() {
        assert_eq!(
            newer_release("0.2.0", &latest("v0.2.1")),
            Some(Release {
                version: "0.2.1".into(),
                url: "https://github.com/statico/nethack-tiles-client/releases/tag/v0.2.1".into(),
            })
        );
    }

    #[test]
    fn the_same_or_an_older_tag_is_not() {
        assert_eq!(newer_release("0.2.1", &latest("v0.2.1")), None);
        assert_eq!(newer_release("0.2.1", &latest("v0.2.0")), None);
    }

    #[test]
    fn numbers_compare_as_numbers() {
        // As text, "0.1.10" sorts before "0.1.9".
        assert!(newer_release("0.1.9", &latest("v0.1.10")).is_some());
        assert!(newer_release("0.1.10", &latest("v0.1.9")).is_none());
    }

    #[test]
    fn anything_unexpected_is_no_update() {
        assert_eq!(newer_release("0.2.0", "not json"), None);
        assert_eq!(newer_release("0.2.0", r#"{"message":"API rate limit exceeded"}"#), None);
        assert_eq!(newer_release("0.2.0", &latest("nightly")), None);
        assert_eq!(newer_release("0.2.0", &latest("v1.0.0-beta.1")), None);
    }
}
