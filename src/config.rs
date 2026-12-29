use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, ErrorCode};

/// Behavioral pacing preset controlling L1 motor kinematics and L2 cognitive dwell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PacePreset {
    Brisk,
    #[default]
    Natural,
    Careful,
}

impl PacePreset {
    /// Returns the lowercase string name of the pace preset.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Brisk => "brisk",
            Self::Natural => "natural",
            Self::Careful => "careful",
        }
    }
}

impl fmt::Display for PacePreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PacePreset {
    type Err = AppError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "brisk" => Ok(Self::Brisk),
            "natural" => Ok(Self::Natural),
            "careful" => Ok(Self::Careful),
            _ => Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("invalid pace preset: {raw:?}"),
            )
            .with_hint("Use one of: brisk, natural, careful.")),
        }
    }
}

/// Mutually exclusive Chrome connection mode for a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionMode {
    DefaultReuse,
    Profile(String),
    Isolated,
    Cdp(String),
}

impl ConnectionMode {
    /// Validates and constructs a `ConnectionMode` from mutually exclusive CLI flags.
    pub fn from_flags(
        profile: Option<&str>,
        isolated: bool,
        cdp: Option<&str>,
    ) -> Result<Self, AppError> {
        if let Some(p) = profile
            && p.trim().is_empty()
        {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                "--profile value cannot be empty",
            ));
        }
        if let Some(c) = cdp
            && c.trim().is_empty()
        {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                "--cdp value cannot be empty",
            ));
        }

        let count = (profile.is_some() as u8) + (isolated as u8) + (cdp.is_some() as u8);
        if count > 1 {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                "conflicting connection flags: --profile, --isolated, and --cdp are mutually exclusive",
            )
            .with_hint("Pass at most one of --profile, --isolated, or --cdp."));
        }

        if let Some(p) = profile {
            Ok(Self::Profile(p.to_string()))
        } else if isolated {
            Ok(Self::Isolated)
        } else if let Some(c) = cdp {
            Ok(Self::Cdp(c.to_string()))
        } else {
            Ok(Self::DefaultReuse)
        }
    }
}

/// Validated session identifier (`[a-zA-Z0-9_-]{1,64}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionId(String);

impl SessionId {
    /// Parses and validates a session identifier.
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        if raw.is_empty() || raw.len() > 64 {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("invalid session id {raw:?}: length must be between 1 and 64 characters"),
            )
            .with_hint("Use 1-64 ASCII characters matching [a-zA-Z0-9_-]."));
        }

        if !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!(
                    "invalid session id {raw:?}: only ASCII letters, digits, '_' and '-' are allowed"
                ),
            )
            .with_hint("Use 1-64 ASCII characters matching [a-zA-Z0-9_-]."));
        }

        Ok(Self(raw.to_string()))
    }

    /// Returns the underlying session identifier string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self("default".to_string())
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Resolves the manual-browser state home directory, honoring `MANUAL_BROWSER_HOME`.
pub fn resolve_home_dir() -> PathBuf {
    resolve_home_dir_from(std::env::var_os("MANUAL_BROWSER_HOME"), dirs::home_dir())
}

fn resolve_home_dir_from(env_override: Option<OsString>, home_dir: Option<PathBuf>) -> PathBuf {
    if let Some(custom) = env_override
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }

    home_dir
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".manual-browser")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_session_id_validation() {
        assert_eq!(SessionId::parse("default").unwrap().as_str(), "default");
        assert_eq!(SessionId::parse("work_1-a").unwrap().as_str(), "work_1-a");
        let max_len = "a".repeat(64);
        assert_eq!(SessionId::parse(&max_len).unwrap().as_str(), max_len);

        for invalid in ["", "../escape", "has space", "a/b", &"x".repeat(65)] {
            let err = SessionId::parse(invalid).unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::InvalidArgs,
                "expected InvalidArgs for {invalid:?}"
            );
        }
    }

    #[test]
    fn test_connection_mode_conflict_rejection() {
        assert_eq!(
            ConnectionMode::from_flags(None, false, None).unwrap(),
            ConnectionMode::DefaultReuse
        );
        assert_eq!(
            ConnectionMode::from_flags(Some("work"), false, None).unwrap(),
            ConnectionMode::Profile("work".to_string())
        );
        assert_eq!(
            ConnectionMode::from_flags(None, true, None).unwrap(),
            ConnectionMode::Isolated
        );
        assert_eq!(
            ConnectionMode::from_flags(None, false, Some("9222")).unwrap(),
            ConnectionMode::Cdp("9222".to_string())
        );

        let conflicts = [
            (Some("work"), true, None),
            (Some("work"), false, Some("9222")),
            (None, true, Some("ws://127.0.0.1:9222")),
            (Some("work"), true, Some("9222")),
        ];
        for (profile, isolated, cdp) in conflicts {
            let err = ConnectionMode::from_flags(profile, isolated, cdp).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidArgs);
        }

        assert_eq!(
            ConnectionMode::from_flags(Some(""), false, None)
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgs
        );
        assert_eq!(
            ConnectionMode::from_flags(None, false, Some("   "))
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgs
        );
    }

    #[test]
    fn test_pace_preset_default_and_parse() {
        assert_eq!(PacePreset::default(), PacePreset::Natural);
        assert_eq!("brisk".parse::<PacePreset>().unwrap(), PacePreset::Brisk);
        assert_eq!(
            "natural".parse::<PacePreset>().unwrap(),
            PacePreset::Natural
        );
        assert_eq!(
            "careful".parse::<PacePreset>().unwrap(),
            PacePreset::Careful
        );
        assert_eq!(
            serde_json::to_string(&PacePreset::Brisk).unwrap(),
            "\"brisk\""
        );
        let decoded: PacePreset = serde_json::from_str("\"careful\"").unwrap();
        assert_eq!(decoded, PacePreset::Careful);

        let err = "instant".parse::<PacePreset>().unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgs);
    }

    #[test]
    fn test_resolve_home_dir_from() {
        assert_eq!(
            resolve_home_dir_from(
                Some(OsString::from("/tmp/custom-mb")),
                Some(PathBuf::from("/Users/test"))
            ),
            PathBuf::from("/tmp/custom-mb")
        );
        assert_eq!(
            resolve_home_dir_from(Some(OsString::from("")), Some(PathBuf::from("/Users/test"))),
            PathBuf::from("/Users/test/.manual-browser")
        );
        assert_eq!(
            resolve_home_dir_from(None, Some(PathBuf::from("/Users/test"))),
            PathBuf::from("/Users/test/.manual-browser")
        );
    }
}
