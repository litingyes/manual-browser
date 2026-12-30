use serde_json::{Value, json};

use crate::error::{AppError, ErrorCode};
use crate::{CORE_SKILL_MD, PRESET_AUTHOR_SKILL_MD};

/// Lists all version-matched agent skills embedded inside the binary.
pub fn list_skills() -> Value {
    json!({
        "skills": [
            {
                "name": "core",
                "version": env!("CARGO_PKG_VERSION"),
                "description": "Core manual-browser workflow, Chrome connection modes, pace presets, and error recovery.",
            },
            {
                "name": "preset-author",
                "version": env!("CARGO_PKG_VERSION"),
                "description": "Authoring, exploring, drafting, and validating declarative site presets.",
            }
        ]
    })
}

/// Retrieves an embedded agent skill document by name.
pub fn get_skill(name: &str) -> Result<Value, AppError> {
    match name.trim() {
        "core" => Ok(json!({
            "name": "core",
            "version": env!("CARGO_PKG_VERSION"),
            "content": CORE_SKILL_MD,
        })),
        "preset-author" => Ok(json!({
            "name": "preset-author",
            "version": env!("CARGO_PKG_VERSION"),
            "content": PRESET_AUTHOR_SKILL_MD,
        })),
        other => Err(
            AppError::new(ErrorCode::InvalidArgs, format!("unknown skill: {other:?}")).with_hint(
                "Run `manual-browser skills list` to see available skills (core, preset-author).",
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CORE_SKILL_MD;

    #[test]
    fn test_skills_core_omits_debug_escape_hatch() {
        assert!(CORE_SKILL_MD.contains("snapshot -i"));
        assert!(CORE_SKILL_MD.contains("tab_gone"));
        assert!(CORE_SKILL_MD.contains("occluded"));
        assert!(CORE_SKILL_MD.contains("chrome://inspect/#remote-debugging"));
        assert!(CORE_SKILL_MD.contains("preset install"));
        assert!(CORE_SKILL_MD.contains("preset report"));
        assert!(!CORE_SKILL_MD.contains("MANUAL_BROWSER_DEBUG_INSTANT"));

        let lower = CORE_SKILL_MD.to_ascii_lowercase();
        assert!(!lower.contains("bypass"));
        assert!(!lower.contains("antidetect"));
        assert!(!lower.contains("stealth scraper"));

        let listed = list_skills();
        assert_eq!(listed["skills"][0]["name"], "core");

        let core = get_skill("core").unwrap();
        assert_eq!(core["name"], "core");
        assert_eq!(core["content"], CORE_SKILL_MD);
        assert!(get_skill("does-not-exist").is_err());
    }

    #[test]
    fn test_skills_includes_preset_author_with_hygiene_checks() {
        let listed = list_skills();
        let skills = listed["skills"].as_array().expect("skills array");
        let names: Vec<&str> = skills
            .iter()
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        assert!(names.contains(&"core"));
        assert!(names.contains(&"preset-author"));

        let author = get_skill("preset-author").expect("preset-author skill");
        assert_eq!(author["name"], "preset-author");
        assert_eq!(author["content"], crate::PRESET_AUTHOR_SKILL_MD);

        assert!(crate::PRESET_AUTHOR_SKILL_MD.contains("--explore"));
        assert!(crate::PRESET_AUTHOR_SKILL_MD.contains("explore capture"));
        assert!(crate::PRESET_AUTHOR_SKILL_MD.contains("preset draft"));
        assert!(crate::PRESET_AUTHOR_SKILL_MD.contains("preset validate"));
        assert!(crate::PRESET_AUTHOR_SKILL_MD.contains("preset verify"));
        assert!(crate::PRESET_AUTHOR_SKILL_MD.contains("handoff_required"));
        assert!(!crate::PRESET_AUTHOR_SKILL_MD.contains("MANUAL_BROWSER_DEBUG_INSTANT"));

        let lower = crate::PRESET_AUTHOR_SKILL_MD.to_ascii_lowercase();
        assert!(!lower.contains("bypass"));
        assert!(!lower.contains("antidetect"));
        assert!(!lower.contains("stealth scraper"));
    }
}
