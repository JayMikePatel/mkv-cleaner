pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GIT_SHA: &str = env!("MKV_CLEANER_GIT_SHA");
pub const FULL_VERSION: &str = env!("MKV_CLEANER_FULL_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_valid_semver() {
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
        let parts: Vec<&str> = VERSION.split('.').collect();
        assert_eq!(parts.len(), 3, "expected MAJOR.MINOR.PATCH, got {VERSION}");
        for part in parts {
            assert!(
                !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()),
                "non-numeric SemVer component '{part}' in '{VERSION}'"
            );
        }
    }

    #[test]
    fn git_sha_is_non_empty() {
        assert!(!GIT_SHA.trim().is_empty());
    }

    #[test]
    fn full_version_matches_semver_build_metadata() {
        if GIT_SHA == "unknown" {
            assert_eq!(FULL_VERSION, VERSION);
        } else {
            assert_eq!(FULL_VERSION, format!("{VERSION}+{GIT_SHA}"));
        }
    }
}
