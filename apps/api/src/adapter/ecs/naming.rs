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
