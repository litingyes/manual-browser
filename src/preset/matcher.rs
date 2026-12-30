use url::Url;

use crate::error::{AppError, ErrorCode};

/// Returns `true` if `raw_url` uses a navigation scheme permitted when presets are active (`http`, `https`, or `about:blank`).
pub fn is_allowed_navigation_scheme(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    match Url::parse(trimmed) {
        Ok(url) => matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        Err(_) => false,
    }
}

/// Validates and normalizes a host pattern (`flow.google.com` or `*.google.com`) to lowercase ASCII.
pub fn normalize_host_pattern(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            "host pattern cannot be empty",
        ));
    }
    if trimmed.contains("://") {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!("invalid host pattern {raw:?}: must not include URL scheme"),
        )
        .with_hint(
            "Use a bare hostname or leading wildcard like \"flow.google.com\" or \"*.google.com\".",
        ));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | ':'))
    {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!(
                "invalid host pattern {raw:?}: must not contain port, path, query, or whitespace"
            ),
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    let (prefix, domain_part) = if let Some(rest) = lower.strip_prefix("*.") {
        ("*.", rest)
    } else {
        ("", lower.as_str())
    };

    if domain_part.is_empty() || domain_part.contains('*') {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!(
                "invalid host pattern {raw:?}: wildcards are only allowed as a leading '*.' subdomain prefix"
            ),
        ));
    }

    if !is_valid_ascii_hostname(domain_part) {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!("invalid host pattern {raw:?}: expected valid lowercase ASCII domain labels"),
        ));
    }

    Ok(format!("{prefix}{domain_part}"))
}

fn is_valid_ascii_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Returns `true` if `host` matches `pattern`.
///
/// Wildcard patterns `*.example.com` match subdomains only, never apex `example.com`.
pub fn host_matches_pattern(host: &str, pattern: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    let pattern = pattern.trim().to_ascii_lowercase();
    if host.is_empty() || pattern.is_empty() {
        return false;
    }

    if let Some(suffix) = pattern.strip_prefix("*.") {
        let dot_suffix = format!(".{suffix}");
        host.len() > dot_suffix.len() && host.ends_with(&dot_suffix)
    } else {
        host == pattern
    }
}

/// Canonicalizes an HTTP(S) URL to `<lowercase-host>[:non-default-port]<path>[?<query>]` with `#fragment` stripped.
pub fn canonicalize_url_for_glob(raw_url: &str) -> Result<String, AppError> {
    let url = Url::parse(raw_url.trim()).map_err(|err| {
        AppError::new(
            ErrorCode::PresetBlocked,
            format!("invalid URL {raw_url:?}: {err}"),
        )
    })?;

    if !matches!(url.scheme(), "http" | "https") {
        return Err(AppError::new(
            ErrorCode::PresetBlocked,
            format!(
                "unsupported URL scheme {:?} for preset matching",
                url.scheme()
            ),
        ));
    }

    let host = url.host_str().ok_or_else(|| {
        AppError::new(
            ErrorCode::PresetBlocked,
            format!("URL {raw_url:?} has no host"),
        )
    })?;

    let mut out = host.to_ascii_lowercase();
    if let Some(port) = url.port() {
        out.push(':');
        out.push_str(&port.to_string());
    }
    out.push_str(url.path());
    if let Some(query) = url.query() {
        out.push('?');
        out.push_str(query);
    }
    Ok(out)
}

/// Validates and normalizes a URL glob pattern, rejecting explicit `http://` / `https://` scheme prefixes.
pub fn normalize_url_glob(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            "URL glob pattern cannot be empty",
        ));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!("invalid URL glob {raw:?}: must not contain whitespace or control characters"),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.contains("://") {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!("invalid URL glob {raw:?}: omit URL scheme"),
        )
        .with_hint(
            "Omit \"http://\" or \"https://\" (e.g. \"flow.google.com/*\" or \"*/signin*\").",
        ));
    }

    Ok(lowercase_host_prefix(trimmed))
}

fn lowercase_host_prefix(glob: &str) -> String {
    let delim_idx = glob
        .char_indices()
        .find(|&(_, ch)| ch == '/' || ch == '?')
        .map(|(idx, _)| idx);

    if let Some(idx) = delim_idx {
        let (prefix, rest) = glob.split_at(idx);
        return format!("{}{}", prefix.to_ascii_lowercase(), rest);
    }

    // No '/' or '?' in pattern: lowercase host-like prefix cleanly without altering `*Path` suffixes.
    if let Some(after_wildcard) = glob.strip_prefix("*.") {
        if let Some(star_idx) = after_wildcard.find('*') {
            let cut = 2 + star_idx;
            let (prefix, rest) = glob.split_at(cut);
            format!("{}{}", prefix.to_ascii_lowercase(), rest)
        } else {
            glob.to_ascii_lowercase()
        }
    } else if glob.starts_with('*') {
        glob.to_string()
    } else if let Some(star_idx) = glob.find('*') {
        let (prefix, rest) = glob.split_at(star_idx);
        format!("{}{}", prefix.to_ascii_lowercase(), rest)
    } else {
        glob.to_ascii_lowercase()
    }
}

/// Matches a canonical URL string against a URL glob where `*` matches zero or more characters and host prefix matching is ASCII case-insensitive.
pub fn url_glob_matches(canonical_url: &str, glob: &str) -> bool {
    let norm_url = lowercase_host_prefix(canonical_url.trim());
    let norm_glob = lowercase_host_prefix(glob.trim());
    wildcard_matches(&norm_url, &norm_glob)
}

fn wildcard_matches(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pi < p.len() && p[pi] == t[ti] {
            ti += 1;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }

    pi == p.len()
}

/// Extracts an explicit host pattern from a URL glob if the pattern does not start with a wildcard.
pub fn extract_host_from_glob(glob: &str) -> Option<String> {
    let trimmed = glob.trim();
    if trimmed.is_empty() || trimmed.starts_with('*') {
        return None;
    }

    let authority = trimmed.split(['/', '?']).next().unwrap_or("").trim();
    if authority.is_empty() || authority.contains('*') {
        return None;
    }

    let host = match authority.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => authority,
    };

    normalize_host_pattern(host).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn test_host_pattern_exact_and_subdomain_only() {
        assert_eq!(
            normalize_host_pattern("FLOW.Google.com").unwrap(),
            "flow.google.com"
        );
        assert_eq!(
            normalize_host_pattern("*.Example.COM").unwrap(),
            "*.example.com"
        );

        assert!(host_matches_pattern("flow.example.com", "*.example.com"));
        assert!(host_matches_pattern("a.b.example.com", "*.example.com"));
        assert!(host_matches_pattern("FLOW.EXAMPLE.COM", "*.example.com"));
        assert!(!host_matches_pattern("example.com", "*.example.com"));
        assert!(!host_matches_pattern("badexample.com", "*.example.com"));

        assert!(host_matches_pattern("FLOW.google.com", "flow.google.com"));
        assert!(!host_matches_pattern(
            "sub.flow.google.com",
            "flow.google.com"
        ));

        for bad in [
            "",
            "https://example.com",
            "http://example.com",
            "example.com/path",
            "example.com:443",
            "a.*.example.com",
            "foo*.example.com",
            "*",
            "*.",
            ".example.com",
            "example.com.",
            "a..b.com",
        ] {
            let err = normalize_host_pattern(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::PresetInvalid, "should reject {bad:?}");
        }
    }

    #[test]
    fn test_canonical_url_glob_ports_query_fragment_and_schemes() {
        assert_eq!(
            canonicalize_url_for_glob("https://FLOW.Google.com:443/a/b?action=delete#frag")
                .unwrap(),
            "flow.google.com/a/b?action=delete"
        );
        assert_eq!(
            canonicalize_url_for_glob("https://FLOW.Google.com:8443/a/b?action=delete#frag")
                .unwrap(),
            "flow.google.com:8443/a/b?action=delete"
        );
        assert_eq!(
            canonicalize_url_for_glob("http://example.com:80").unwrap(),
            "example.com/"
        );

        let canonical =
            canonicalize_url_for_glob("https://FLOW.Google.com:443/account?action=delete#frag")
                .unwrap();
        assert!(url_glob_matches(&canonical, "*/account?action=delete*"));
        assert!(url_glob_matches(&canonical, "FLOW.Google.com/account*"));
        assert!(!url_glob_matches(&canonical, "*#frag*"));

        assert!(is_allowed_navigation_scheme("about:blank"));
        assert!(is_allowed_navigation_scheme("https://flow.google.com/"));
        assert!(is_allowed_navigation_scheme("http://localhost:3000/app"));
        for blocked in [
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "chrome://settings",
        ] {
            assert!(
                !is_allowed_navigation_scheme(blocked),
                "should disallow {blocked:?}"
            );
        }

        assert_eq!(
            extract_host_from_glob("accounts.google.com/*"),
            Some("accounts.google.com".to_string())
        );
        assert_eq!(
            extract_host_from_glob("ACCOUNTS.google.com:8443/signin*"),
            Some("accounts.google.com".to_string())
        );
        assert_eq!(extract_host_from_glob("*/signin*"), None);
        assert_eq!(extract_host_from_glob("*.recaptcha.net/*"), None);
    }
}
