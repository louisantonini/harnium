use semver::{Version, VersionReq};

/// Stable client identity sent to native harnesses during protocol negotiation.
pub const CLIENT_NAME: &str = "harnium";

pub fn allows(requirement: &str, actual: &str) -> bool {
    let (Ok(req), Ok(version)) = (VersionReq::parse(requirement), Version::parse(actual)) else {
        return false;
    };
    req.matches(&version)
}

pub fn check(requirement: &str, actual: &str, error: &str) -> Result<(), String> {
    if allows(requirement, actual) {
        Ok(())
    } else {
        Err(format!("{error} {actual} (expected {requirement})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_bare_requirements() {
        assert!(allows("=1.5.31", "1.5.31"));
        assert!(!allows("=1.5.31", "1.5.32"));
        assert!(allows("1.5.31", "1.5.31"));
        assert!(allows("1.5.31", "1.5.32"));
        assert!(allows("1.5.31", "1.9.0"));
        assert!(!allows("1.5.31", "2.0.0"));
        assert!(check("=1.5.31", "1.5.31", "unsupported version").is_ok());
        assert_eq!(
            check("=1.5.31", "1.5.32", "unsupported version"),
            Err("unsupported version 1.5.32 (expected =1.5.31)".to_string())
        );
    }

    #[test]
    fn ranges() {
        assert!(allows(">=2.1.0, <3.0.0", "2.1.332"));
        assert!(allows(">=2.1.0, <3.0.0", "2.9.0"));
        assert!(!allows(">=2.1.0, <3.0.0", "2.0.9"));
        assert!(!allows(">=2.1.0, <3.0.0", "3.0.0"));
        assert!(allows("^0.179.0", "0.179.0"));
        assert!(allows("^0.179.0", "0.179.5"));
        assert!(!allows("^0.179.0", "0.180.0"));
    }

    #[test]
    fn invalid_inputs() {
        assert!(!allows("not-a-req", "1.0.0"));
        assert!(!allows("=1.0.0", "not-a-version"));
        assert!(!allows("", "1.0.0"));
        assert!(!allows("=1.0.0", ""));
        assert!(check("=1.0.0", "invalid", "bad").is_err());
    }

    #[test]
    fn prerelease() {
        assert!(allows("=1.2.3-alpha.1", "1.2.3-alpha.1"));
        assert!(!allows("=1.2.3-alpha.1", "1.2.3-alpha.2"));
        assert!(!allows(">=1.2.0, <2.0.0", "1.2.3-alpha.1"));
        assert!(allows(">=1.2.3-alpha.1, <1.2.3", "1.2.3-alpha.2"));
    }
}
