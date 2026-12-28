use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::utils::logger;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SourceRules {
    pub record_history: bool,
    pub scrobble: bool,
    pub now_playing: bool,
    pub read_only: bool,
    pub propagate_deletes: bool,
    pub auto_scan: bool,
}

#[derive(Debug, Default, Deserialize)]
struct RawSourceRules {
    record_history: Option<bool>,
    scrobble: Option<bool>,
    now_playing: Option<bool>,
    read_only: Option<bool>,
    propagate_deletes: Option<bool>,
    auto_scan: Option<bool>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct SourceRulesPatch {
    pub record_history: Option<bool>,
    pub scrobble: Option<bool>,
    pub now_playing: Option<bool>,
    pub read_only: Option<bool>,
    pub propagate_deletes: Option<bool>,
    pub auto_scan: Option<bool>,
}

impl SourceRulesPatch {
    pub fn apply(self, base: &SourceRules) -> SourceRules {
        SourceRules {
            record_history: self.record_history.unwrap_or(base.record_history),
            scrobble: self.scrobble.unwrap_or(base.scrobble),
            now_playing: self.now_playing.unwrap_or(base.now_playing),
            read_only: self.read_only.unwrap_or(base.read_only),
            propagate_deletes: self.propagate_deletes.unwrap_or(base.propagate_deletes),
            auto_scan: self.auto_scan.unwrap_or(base.auto_scan),
        }
    }
}

impl Default for SourceRules {
    fn default() -> Self {
        Self::defaults_for("")
    }
}

impl SourceRules {
    pub fn defaults_for(source_type: &str) -> Self {
        Self {
            record_history: true,
            scrobble: source_type != "jellyfin",
            now_playing: true,
            read_only: false,
            propagate_deletes: true,
            auto_scan: true,
        }
    }

    pub fn parse_for(source_type: &str, raw: &str) -> Self {
        let mut rules = Self::defaults_for(source_type);
        let raw = raw.trim();
        if raw.is_empty() {
            return rules;
        }
        match serde_json::from_str::<RawSourceRules>(raw) {
            Ok(parsed) => {
                if let Some(v) = parsed.record_history {
                    rules.record_history = v;
                }
                if let Some(v) = parsed.scrobble {
                    rules.scrobble = v;
                }
                if let Some(v) = parsed.now_playing {
                    rules.now_playing = v;
                }
                if let Some(v) = parsed.read_only {
                    rules.read_only = v;
                }
                if let Some(v) = parsed.propagate_deletes {
                    rules.propagate_deletes = v;
                }
                if let Some(v) = parsed.auto_scan {
                    rules.auto_scan = v;
                }
            }
            Err(e) => {
                logger::warn(&format!(
                    "invalid library source rules JSON for {source_type}: {e}"
                ));
            }
        }
        rules
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn is_editable(&self, source_type: &str) -> bool {
        crate::libsources::is_editable(source_type) && !self.read_only
    }
}

pub fn report_allows_scrobble(
    rules: &SourceRules,
    reported_source: &str,
    source_type: &str,
) -> bool {
    rules.scrobble && reported_source != "jellyfin" && source_type != "jellyfin"
}

pub fn source_is_editable(source_type: &str, rules: &SourceRules) -> bool {
    rules.is_editable(source_type)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_enabled_except_jellyfin_scrobble() {
        let local = SourceRules::defaults_for("local");
        assert!(local.record_history);
        assert!(local.scrobble);
        assert!(local.now_playing);
        assert!(!local.read_only);
        assert!(local.propagate_deletes);
        assert!(local.auto_scan);

        let jellyfin = SourceRules::defaults_for("jellyfin");
        assert!(!jellyfin.scrobble);
        assert!(jellyfin.record_history);
    }

    #[test]
    fn parse_empty_and_partial_merges_over_type_defaults() {
        let jellyfin = SourceRules::parse_for("jellyfin", "{}");
        assert!(!jellyfin.scrobble);
        assert!(jellyfin.now_playing);

        let overridden = SourceRules::parse_for("jellyfin", r#"{"scrobble":true}"#);
        assert!(overridden.scrobble);

        let partial = SourceRules::parse_for("local", r#"{"read_only":true}"#);
        assert!(partial.read_only);
        assert!(partial.record_history);
        assert!(partial.scrobble);
    }

    #[test]
    fn parse_ignores_unknown_fields_and_bad_json() {
        let rules = SourceRules::parse_for("local", r#"{"now_playing":false,"future":true}"#);
        assert!(!rules.now_playing);
        assert!(rules.record_history);

        let bad = SourceRules::parse_for("local", "not json");
        assert_eq!(bad, SourceRules::defaults_for("local"));
    }

    #[test]
    fn round_trip_preserves_explicit_overrides() {
        let rules = SourceRules {
            record_history: false,
            scrobble: true,
            now_playing: false,
            read_only: true,
            propagate_deletes: false,
            auto_scan: false,
        };
        let parsed = SourceRules::parse_for("jellyfin", &rules.to_json());
        assert_eq!(parsed, rules);
    }

    #[test]
    fn read_only_blocks_editable_sources_only() {
        let mut rules = SourceRules::defaults_for("local");
        assert!(rules.is_editable("local"));
        rules.read_only = true;
        assert!(!rules.is_editable("local"));

        let rules = SourceRules::defaults_for("jellyfin");
        assert!(!rules.is_editable("jellyfin"));
    }

    #[test]
    fn reported_jellyfin_label_or_catalog_type_suppresses_scrobble() {
        let local = SourceRules::defaults_for("local");
        assert!(report_allows_scrobble(&local, "Local", "local"));
        assert!(!report_allows_scrobble(&local, "jellyfin", "local"));
        assert!(!report_allows_scrobble(&local, "Local", "jellyfin"));

        let jellyfin = SourceRules::defaults_for("jellyfin");
        assert!(!report_allows_scrobble(&jellyfin, "Jellyfin", "jellyfin"));
        let enabled_jellyfin = SourceRules::parse_for("jellyfin", r#"{"scrobble":true}"#);
        assert!(!report_allows_scrobble(
            &enabled_jellyfin,
            "Local",
            "jellyfin"
        ));

        let disabled = SourceRules::parse_for("local", r#"{"scrobble":false}"#);
        assert!(!report_allows_scrobble(&disabled, "Local", "local"));
    }
}
