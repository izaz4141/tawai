pub const ACCESS_ALL: &str = "all";
pub const ACCESS_ADMIN: &str = "role:admin";

pub fn normalize_access_rule(raw: &str) -> Result<String, &'static str> {
    let raw = raw.trim();
    if raw.is_empty() || raw == ACCESS_ALL {
        return Ok(ACCESS_ALL.to_string());
    }
    if raw == ACCESS_ADMIN || raw == "owner" {
        return Ok(ACCESS_ADMIN.to_string());
    }
    if raw.starts_with("role:") {
        return Err("unsupported access role");
    }

    let ids: Vec<String> = serde_json::from_str(raw).map_err(|_| "invalid access rule")?;
    let mut cleaned = Vec::new();
    for id in ids {
        let id = id.trim();
        if id.is_empty() || cleaned.iter().any(|existing| existing == id) {
            continue;
        }
        cleaned.push(id.to_string());
    }
    if cleaned.is_empty() {
        return Err("access rule requires at least one user");
    }
    serde_json::to_string(&cleaned).map_err(|_| "invalid access rule")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_supported_access_rules() {
        assert_eq!(normalize_access_rule("").unwrap(), "all");
        assert_eq!(normalize_access_rule("all").unwrap(), "all");
        assert_eq!(normalize_access_rule("role:admin").unwrap(), "role:admin");
        assert_eq!(normalize_access_rule("owner").unwrap(), "role:admin");
        assert_eq!(
            normalize_access_rule(r#"[" user-1 ", "user-1", "", "user-2"]"#).unwrap(),
            r#"["user-1","user-2"]"#
        );
    }

    #[test]
    fn rejects_unsupported_or_empty_access_rules() {
        assert!(normalize_access_rule("role:user").is_err());
        assert!(normalize_access_rule("[]").is_err());
        assert!(normalize_access_rule("user-1").is_err());
    }
}
