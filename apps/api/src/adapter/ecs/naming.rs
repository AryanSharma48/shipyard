use uuid::Uuid;

/// Deterministic ECS service & task family name (<= 40 chars) scoped to `(project_id, environment)`.
pub fn ecs_service_name(project_id: Uuid, environment: &str) -> String {
    let hex = project_id.simple().to_string();
    let short_id = &hex[..8];
    let sanitized_env = slugify_part(environment);
    let env_part = if sanitized_env.is_empty() {
        "production"
    } else {
        sanitized_env.as_str()
    };

    let mut name = format!("shipyard-{short_id}-{env_part}");
    if name.len() > 40 {
        name.truncate(40);
        while name.ends_with('-') {
            name.pop();
        }
    }
    name
}

pub fn slugify_project_name(name: &str) -> String {
    slugify_part(name)
}

/// Platform subdomains that cannot be claimed as project slugs.
const RESERVED_PROJECT_SLUGS: &[&str] =
    &["api", "www", "web", "admin", "auth", "mail", "ns1", "ns2"];

pub fn is_reserved_project_slug(slug: &str) -> bool {
    RESERVED_PROJECT_SLUGS.contains(&slug)
}

pub fn normalize_app_domain(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches('.')
        .trim_end_matches('/')
        .to_ascii_lowercase();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub fn format_app_url(public_base_url: &str, app_domain: Option<&str>, slug: &str) -> String {
    if let Some(domain) = app_domain.and_then(normalize_app_domain) {
        return format!("https://{slug}.{domain}/");
    }
    format!("{}/apps/{slug}/", public_base_url.trim_end_matches('/'))
}

fn slugify_part(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

pub(super) fn parse_region_from_ecr_url(url: &str) -> Option<String> {
    let parts: Vec<&str> = url.trim().split('/').next()?.split('.').collect();
    (parts.len() >= 5 && parts[1] == "dkr" && parts[2] == "ecr").then(|| parts[3].to_string())
}
