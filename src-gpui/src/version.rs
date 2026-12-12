//! The version this fork releases: the upstream version with its own revision
//! right of it (`0.8.0.1`). SemVer has three numbers, so the fourth is kept
//! apart and compared after them wherever releases are ordered: the update
//! check, the manifests it reads and the installer's upgrade guard.

/// A release as its two parts: the upstream version SemVer ranks, and this
/// fork's revision of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Release {
    pub(crate) version: semver::Version,
    pub(crate) revision: u64,
}

impl Release {
    /// SemVer precedence first, then the revision: `0.8.0.2` outranks `0.8.0.1`,
    /// and both outrank the upstream `0.8.0` they follow.
    pub(crate) fn order(&self, other: &Self) -> std::cmp::Ordering {
        (
            self.version.cmp_precedence(&other.version),
            self.revision,
        )
            .cmp(&(std::cmp::Ordering::Equal, other.revision))
    }
}

/// `0.8.0` or `0.8.0.1` as a release; the upstream form has revision 0.
pub(crate) fn release_version(value: &str) -> Option<Release> {
    let value = value.trim().trim_start_matches('v');
    if let Ok(version) = semver::Version::parse(value) {
        return Some(Release { version, revision: 0 });
    }
    let (upstream, revision) = value.rsplit_once('.')?;
    Some(Release {
        version: semver::Version::parse(upstream).ok()?,
        revision: revision.parse().ok()?,
    })
}

/// Whether `candidate` is a later release than `than`, revision included.
pub(crate) fn is_newer(candidate: &str, than: &str) -> bool {
    match (release_version(candidate), release_version(than)) {
        (Some(candidate), Some(than)) => candidate.order(&than).is_gt(),
        _ => false,
    }
}

/// Whether `candidate` names a prerelease of any version.
pub(crate) fn is_prerelease(value: &str) -> bool {
    release_version(value).is_some_and(|release| !release.version.pre.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{is_newer, is_prerelease, release_version, Release};

    #[test]
    fn the_revision_orders_releases_of_one_upstream_version() {
        assert!(is_newer("0.8.0.2", "0.8.0.1"));
        assert!(!is_newer("0.8.0.1", "0.8.0.1"));
        assert!(!is_newer("0.8.0.1", "0.8.0.2"));
        assert!(is_newer("0.8.0.1", "0.8.0"));
        assert!(!is_newer("0.8.0", "0.8.0.1"));
        assert!(is_newer("0.9.0.1", "0.8.0.9"));
        assert!(is_newer("v0.8.1", "0.8.0.4"));
        assert!(!is_newer("not a version", "0.8.0.1"));
    }

    #[test]
    fn a_four_part_version_keeps_its_revision_and_prerelease() {
        assert_eq!(release_version("0.8.0.1"), Some(Release {
            version: semver::Version::parse("0.8.0").expect("version"),
            revision: 1,
        }));
        assert!(is_prerelease("0.9.0-beta.1"));
        assert!(!is_prerelease("0.9.0"));
        assert!(!is_prerelease("0.9.0.2"));
    }
}