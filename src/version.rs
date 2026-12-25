pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GIT_SHA: &str = env!("MKV_CLEANER_GIT_SHA");
pub const FULL_VERSION: &str = env!("MKV_CLEANER_FULL_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    fn is_valid_semver(v: &str) -> bool {
        let (core, prerelease) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (v, None),
        };

        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 {
            return false;
        }
        for part in parts {
            if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
            if part.len() > 1 && part.starts_with('0') {
                return false;
            }
        }

        if let Some(pre) = prerelease {
            if pre.is_empty() {
                return false;
            }
            for id in pre.split('.') {
                if id.is_empty()
                    || !id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    return false;
                }
                if id.chars().all(|c| c.is_ascii_digit()) && id.len() > 1 && id.starts_with('0') {
                    return false;
                }
            }
        }

        true
    }

    #[test]
    fn version_is_valid_semver() {
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
        assert!(
            is_valid_semver(VERSION),
            "expected valid SemVer 2.0.0 version, got {VERSION}"
        );

        for valid in ["0.2.0", "1.0.0-rc.1", "0.3.0-beta.2", "1.2.3-alpha"] {
            assert!(is_valid_semver(valid), "expected valid SemVer: {valid}");
        }
        for invalid in ["0.2", "01.2.3", "0.2.0-", "0.2.0-rc..1", "v0.2.0"] {
            assert!(!is_valid_semver(invalid), "expected invalid SemVer: {invalid}");
        }
    }

    #[test]
    fn containerfile_app_version_matches_cargo_toml() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Containerfile");
        let contents =
            std::fs::read_to_string(&path).expect("failed to read Containerfile from manifest dir");
        let expected = format!("ARG APP_VERSION={VERSION}");
        assert!(
            contents.lines().any(|line| line.trim() == expected),
            "Containerfile must contain '{expected}' to match Cargo.toml version"
        );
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
