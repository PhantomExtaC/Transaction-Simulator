//! Compile-time build provenance for manifests and profile artifacts.

/// Immutable build metadata embedded into every Styx binary and manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildInfo {
    generator_version: &'static str,
    git_commit: &'static str,
    git_dirty: bool,
}

impl BuildInfo {
    /// Returns the build provenance captured at compile time.
    #[must_use]
    pub const fn current() -> Self {
        Self {
            generator_version: env!("CARGO_PKG_VERSION"),
            git_commit: env!("STYX_GIT_COMMIT"),
            git_dirty: matches!(env!("STYX_GIT_DIRTY").as_bytes(), b"true"),
        }
    }

    /// Workspace SemVer string (`CARGO_PKG_VERSION`).
    #[must_use]
    pub const fn generator_version(&self) -> &'static str {
        self.generator_version
    }

    /// 12-character short Git commit hash, or `"unknown"` if built outside Git.
    #[must_use]
    pub const fn git_commit(&self) -> &'static str {
        self.git_commit
    }

    /// `true` if uncommitted working-tree changes existed at compile time.
    #[must_use]
    pub const fn git_dirty(&self) -> bool {
        self.git_dirty
    }
}

#[cfg(test)]
mod tests {
    use super::BuildInfo;

    #[test]
    fn generator_version_is_non_empty_semver() {
        let info = BuildInfo::current();
        assert!(!info.generator_version().is_empty());
        assert_eq!(info.generator_version().split('.').count(), 3);
    }

    #[test]
    fn git_commit_is_non_empty() {
        let info = BuildInfo::current();
        assert!(!info.git_commit().is_empty());
    }
}
