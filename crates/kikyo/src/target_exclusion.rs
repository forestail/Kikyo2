use serde::{Deserialize, Serialize};

/// An app identity with optional window conditions. All specified fields must match.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetExclusion {
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub class: String,
}

impl TargetExclusion {
    pub fn parse(value: &str) -> Result<Self, String> {
        let rule: Self = serde_json::from_str(value).map_err(|error| error.to_string())?;
        if rule.app.trim().is_empty() {
            return Err("exclude-target requires an app identity".into());
        }
        #[cfg(target_os = "macos")]
        if !rule.class.is_empty() {
            return Err("exclude-target class is only supported on Windows".into());
        }
        Ok(rule)
    }
}
