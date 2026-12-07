use crate::{
    loopback_scope_catalog::loopback_scope_keys, loopback_token_grants::session_all_token_grant,
};
use std::collections::BTreeSet;

const OWNER_ONLY_SCOPES: &[&str] = &[
    "loopback.manifest.read",
    "loopback.tokens.read",
    "loopback.tokens.write",
    "loopback.tokens.delete",
];

pub(super) fn is_owner_only_scope(scope: &str) -> bool {
    OWNER_ONLY_SCOPES.contains(&scope.trim())
}

pub(super) fn resolve_requested_scopes(
    grant_profile_id: Option<String>,
    scopes: Option<Vec<String>>,
    kit_access: Option<String>,
) -> Result<(Option<String>, Vec<String>), String> {
    let kit_access = kit_access.map(|value| value.trim().to_string()).filter(|value| !value.is_empty());
    let is_kit = |profile: &str| crate::mcp_kits::Kit::for_profile(Some(profile)).is_some();
    if kit_access.is_some() && !grant_profile_id.as_deref().map(str::trim).is_some_and(is_kit) {
        return Err("kitAccess is for a compact or minimal key".to_string());
    }
    let known_scopes = loopback_scope_keys().into_iter().collect::<BTreeSet<_>>();
    let grant_profiles = session_all_token_grant().grant_profiles;
    if let Some(grant_profile_id) = grant_profile_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        let Some(profile) = grant_profiles
            .iter()
            .find(|profile| profile.id == grant_profile_id)
        else {
            return Err(format!(
                "unknown loopback grant profile: {grant_profile_id}"
            ));
        };
        if !profile.client_issuable
            || profile
                .scopes
                .iter()
                .any(|scope| is_owner_only_scope(scope))
        {
            return Err(format!(
                "loopback grant profile is owner-only and cannot be issued to a connector: {grant_profile_id}"
            ));
        }
        if is_kit(&grant_profile_id) {
            // A kit key's level is a preset of scopes; scopes sent with the
            // profile are a custom level. Either stays inside the kit's own.
            if let Some(access) = kit_access {
                if scopes.as_ref().is_some_and(|scopes| !scopes.is_empty()) {
                    return Err("send kitAccess or scopes for a kit key, not both".to_string());
                }
                let level = crate::loopback_token_grants::kit_access_scopes(&grant_profile_id, &access).ok_or_else(|| {
                    let levels: Vec<&str> = crate::loopback_token_grants::KIT_ACCESS_LEVELS
                        .iter()
                        .copied()
                        .filter(|level| crate::loopback_token_grants::kit_access_scopes(&grant_profile_id, level).is_some())
                        .collect();
                    format!("a {grant_profile_id} key has no access level \"{access}\": choose one of {}", levels.join(", "))
                })?;
                return Ok((Some(grant_profile_id), level));
            }
            if let Some(custom) = scopes.filter(|scopes| !scopes.is_empty()) {
                let mut held = BTreeSet::from(["mcp.tools.read".to_string(), "mcp.tools.call".to_string()]);
                for scope in custom {
                    let scope = scope.trim().to_string();
                    if !profile.scopes.iter().any(|allowed| *allowed == scope) {
                        return Err(format!("a {grant_profile_id} key cannot hold the scope {scope}: it is outside what the kit can do"));
                    }
                    held.insert(scope);
                }
                // In the kit's own order, so two keys with the same scopes store the same list.
                let ordered = profile.scopes.iter().filter(|scope| held.contains(**scope)).map(|scope| (*scope).to_string()).collect();
                return Ok((Some(grant_profile_id), ordered));
            }
        }
        return Ok((
            Some(grant_profile_id),
            profile
                .scopes
                .iter()
                .map(|scope| (*scope).to_string())
                .collect(),
        ));
    }

    let scopes = scopes.unwrap_or_else(|| {
        grant_profiles
            .iter()
            .find(|profile| profile.id == "read-only")
            .map(|profile| {
                profile
                    .scopes
                    .iter()
                    .map(|scope| (*scope).to_string())
                    .collect()
            })
            .unwrap_or_default()
    });
    let mut normalized = Vec::new();
    let mut seen = BTreeSet::new();
    for scope in scopes {
        let scope = scope.trim().to_string();
        if scope.is_empty() || !seen.insert(scope.clone()) {
            continue;
        }
        if !known_scopes.contains(scope.as_str()) {
            return Err(format!("unknown loopback scope: {scope}"));
        }
        if is_owner_only_scope(&scope) {
            return Err(format!(
                "loopback scope is owner-only and cannot be issued to a connector: {scope}"
            ));
        }
        normalized.push(scope);
    }
    if normalized.is_empty() {
        return Err("loopback client token needs at least one scope".to_string());
    }
    Ok((None, normalized))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_scope_resolution_deduplicates_and_validates() {
        let (_, scopes) = resolve_requested_scopes(
            None,
            Some(vec![
                "graphs.read".to_string(),
                "graphs.read".to_string(),
                "documents.read".to_string(),
            ]),
            None,
        )
        .expect("resolve scopes");

        assert_eq!(scopes, vec!["graphs.read", "documents.read"]);
    }

    #[test]
    fn grant_profile_resolution_uses_catalog_scopes() {
        let (profile_id, scopes) = resolve_requested_scopes(
            Some("read-only".to_string()),
            Some(vec!["graphs.delete".to_string()]),
            None,
        )
        .expect("resolve profile");

        assert_eq!(profile_id.as_deref(), Some("read-only"));
        assert!(scopes.contains(&"graphs.read".to_string()));
        assert!(!scopes.contains(&"graphs.delete".to_string()));
    }

    #[test]
    fn unknown_scope_is_rejected() {
        let error = resolve_requested_scopes(None, Some(vec!["graphs.fly".to_string()]), None)
            .expect_err("unknown scope rejected");

        assert!(error.contains("unknown loopback scope"));
    }

    #[test]
    fn explicit_owner_scopes_are_rejected() {
        for scope in OWNER_ONLY_SCOPES {
            let error = resolve_requested_scopes(None, Some(vec![(*scope).to_string()]), None)
                .expect_err("owner scope rejected");

            assert!(error.contains("owner-only"), "unexpected error: {error}");
        }
    }
}
