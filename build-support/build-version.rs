//! The version a build shows. A release build (its commit tagged
//! `v<version>`) shows the package version alone; any other build adds
//! SemVer build metadata naming its commit: `0.3.4+583.g4c638d7`, the number
//! of commits up to it and its abbreviated hash. Build metadata takes no part
//! in version precedence, so a test build still compares as the release it
//! follows: comparisons (updates, the privileged service, the first start of
//! a version) keep the package version. `ARGUS_BUILD_METADATA` sets the
//! metadata instead; empty leaves it out.
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

pub struct BuildVersion {
    /// `0.8.0.1`, or `0.8.0.1+583.g4c638d7`: the upstream version, this
    /// fork's revision, and a test build's commit.
    pub full: String,
    /// The four numbers of the numeric file version: the upstream version's
    /// three parts and this fork's revision.
    pub numeric: [u16; 4],
}

pub fn detect() -> BuildVersion {
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    println!("cargo:rerun-if-env-changed=ARGUS_BUILD_METADATA");
    // Again when HEAD moves or a tag is made. Only paths that exist: Cargo
    // runs a build script that watches a missing file on every build.
    let head = git(&["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "packed-refs", "refs/tags"]
        .into_iter()
        .chain(head.as_deref())
    {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            let path = dir.join(Path::new(&path));
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    let count = git(&["rev-list", "--count", "HEAD"]).and_then(|count| count.parse::<u32>().ok());
    let metadata = match env::var("ARGUS_BUILD_METADATA") {
        Ok(metadata) => Some(metadata.trim().to_owned()).filter(|m| !m.is_empty()),
        Err(_) => {
            let release = git(&["tag", "--points-at", "HEAD"])
                .is_some_and(|tags| tags.lines().any(|tag| tag == format!("v{version}")));
            match (release, count, git(&["rev-parse", "--short=7", "HEAD"])) {
                (false, Some(count), Some(hash)) => Some(format!("{count}.g{hash}")),
                _ => None,
            }
        }
    };
    if let Some(metadata) = &metadata {
        assert!(
            metadata.split('.').all(|part| !part.is_empty()
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')),
            "build metadata must be dot-separated [0-9A-Za-z-] identifiers: {metadata}"
        );
    }
    // This fork shows its own revision after the upstream version: 0.8.0.1,
    // 0.8.0.2 and so on. Comparisons keep using the upstream version alone,
    // so an update never confuses the two.
    let revision = read_revision(&dir);
    let mut parts = version.split('.').map(|part| part.parse::<u16>().unwrap_or(0));
    let numeric = [
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        revision,
    ];
    let shown = format!("{version}.{revision}");
    BuildVersion {
        full: match &metadata {
            Some(metadata) => format!("{shown}+{metadata}"),
            None => shown,
        },
        numeric,
    }
}

/// This fork's revision from `resources/app.json`, 0 when it is missing.
fn read_revision(dir: &Path) -> u16 {
    let manifest = dir.join("../resources/app.json");
    std::fs::read(manifest)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| value.get("revision").and_then(|revision| revision.as_u64()))
        .map_or(0, |revision| revision.min(u64::from(u16::MAX)) as u16)
}
