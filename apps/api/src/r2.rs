use crate::aws::{AwsCredentials, AwsSigV4Client, SigV4Request, non_empty_env, percent_encode_uri};
use crate::error::ApiError;
use chrono::Utc;
use reqwest::header::CONTENT_TYPE;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

pub const DEFAULT_R2_KEEP_DEPLOYS: usize = 5;
pub const MAX_STATIC_ARCHIVE_BYTES: usize = 100 * 1024 * 1024;
pub const MAX_STATIC_TOTAL_UNPACKED_BYTES: usize = 150 * 1024 * 1024;
pub const MAX_STATIC_SINGLE_FILE_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_STATIC_FILE_COUNT: usize = 2_000;
const STAGING_PRESIGN_EXPIRES_SECS: u64 = 900;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct R2Config {
    pub endpoint: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl R2Config {
    pub fn from_env() -> Option<Self> {
        let bucket = non_empty_env("R2_BUCKET")?;
        let access_key_id = non_empty_env("R2_ACCESS_KEY_ID")?;
        let secret_access_key = non_empty_env("R2_SECRET_ACCESS_KEY")?;
        let endpoint = non_empty_env("R2_ENDPOINT").or_else(|| {
            non_empty_env("R2_ACCOUNT_ID")
                .map(|id| format!("https://{id}.r2.cloudflarestorage.com"))
        })?;

        Some(Self {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            bucket,
            access_key_id,
            secret_access_key,
        })
    }

    pub fn artifact_prefix(project_id: Uuid, build_id: Uuid) -> String {
        format!("{project_id}/{build_id}/")
    }

    pub fn staging_tar_key(project_id: Uuid, build_id: Uuid) -> String {
        format!("_staging/{project_id}/{build_id}.tar")
    }
}

/// Minimal S3-compatible client for Cloudflare R2 presigned staging uploads,
/// trusted artifact publishing, paginated listing, and deploy folder pruning.
#[derive(Clone)]
pub struct R2Client {
    aws: AwsSigV4Client,
    http: reqwest::Client,
    config: R2Config,
}

impl R2Client {
    pub fn new(config: R2Config) -> Self {
        let creds = AwsCredentials::new(
            "auto",
            config.access_key_id.clone(),
            config.secret_access_key.clone(),
            None,
        );
        Self {
            aws: AwsSigV4Client::new(creds),
            http: crate::aws::default_http_client(),
            config,
        }
    }

    pub fn config(&self) -> &R2Config {
        &self.config
    }

    fn object_url(&self, key: &str) -> String {
        let encoded_key = encode_s3_key_path(key.trim_start_matches('/'));
        format!(
            "{}/{}/{}",
            self.config.endpoint,
            percent_encode_uri(&self.config.bucket),
            encoded_key
        )
    }

    /// Generates a short-lived presigned PUT URL scoped to a single staging tarball key so
    /// untrusted build containers never receive shared R2 access keys or secrets.
    pub fn presign_staging_put_url(&self, staging_key: &str) -> Result<String, ApiError> {
        let url = self.object_url(staging_key);
        self.aws
            .presign_url("PUT", &url, "s3", STAGING_PRESIGN_EXPIRES_SECS, Utc::now())
    }

    /// Downloads a staged POSIX tar archive from R2, validates every entry in memory,
    /// publishes regular files to `artifact_prefix`, and always deletes the staging object.
    pub async fn publish_staging_tar(
        &self,
        staging_key: &str,
        artifact_prefix: &str,
    ) -> Result<usize, ApiError> {
        let result = self
            .download_and_publish_tar(staging_key, artifact_prefix)
            .await;
        // Always clean up the temporary staging tarball even if parsing or upload fails.
        let _ = self.delete_object(staging_key).await;
        result
    }

    async fn download_and_publish_tar(
        &self,
        staging_key: &str,
        artifact_prefix: &str,
    ) -> Result<usize, ApiError> {
        let bytes = self.get_object_bytes(staging_key).await?;
        if bytes.len() > MAX_STATIC_ARCHIVE_BYTES {
            return Err(ApiError::BadRequest(format!(
                "Static bundle exceeds maximum archive size ({MAX_STATIC_ARCHIVE_BYTES} bytes)"
            )));
        }
        let entries = parse_safe_tar_entries(&bytes)?;
        if entries.is_empty() {
            return Err(ApiError::BadRequest(
                "Static bundle archive contained no files to publish".to_string(),
            ));
        }
        let prefix = artifact_prefix.trim_end_matches('/');
        for (rel_path, content) in &entries {
            let key = format!("{prefix}/{rel_path}");
            let content_type = guess_content_type(rel_path);
            self.put_object(&key, content, content_type).await?;
        }
        Ok(entries.len())
    }

    /// Prunes stale R2 deploy prefixes for `project_id`, keeping any prefix in `keep_prefixes`
    /// plus the `keep_count` most recently modified non-protected deploy prefixes.
    pub async fn prune_old_deploys(
        &self,
        project_id: Uuid,
        keep_prefixes: &[&str],
        keep_count: usize,
    ) -> Result<usize, ApiError> {
        let project_prefix = format!("{project_id}/");
        let objects = self.list_objects(&project_prefix).await?;
        let keys_to_delete =
            select_stale_keys(&objects, &project_prefix, keep_prefixes, keep_count);
        let mut deleted = 0usize;
        for key in keys_to_delete {
            self.delete_object(&key).await?;
            deleted += 1;
        }
        Ok(deleted)
    }

    async fn get_object_bytes(&self, key: &str) -> Result<Vec<u8>, ApiError> {
        let url = self.object_url(key);
        let req = SigV4Request {
            method: "GET",
            url: &url,
            service: "s3",
            content_type: "application/octet-stream",
            target: None,
            body: b"",
        };
        let headers = self.aws.sign_headers(&req, Utc::now())?;
        let resp = self
            .http
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("R2 get_object failed: {err}")))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "R2 get_object '{key}' returned HTTP {status}: {body}"
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|err| ApiError::Internal(format!("R2 get_object read failed: {err}")))?;
        Ok(bytes.to_vec())
    }

    async fn put_object(&self, key: &str, body: &[u8], content_type: &str) -> Result<(), ApiError> {
        let url = self.object_url(key);
        let req = SigV4Request {
            method: "PUT",
            url: &url,
            service: "s3",
            content_type,
            target: None,
            body,
        };
        let mut headers = self.aws.sign_headers(&req, Utc::now())?;
        headers.insert(
            CONTENT_TYPE,
            content_type
                .parse()
                .map_err(|e| ApiError::Internal(format!("Invalid content-type header: {e}")))?,
        );
        let resp = self
            .http
            .put(&url)
            .headers(headers)
            .body(body.to_vec())
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("R2 put_object failed: {err}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "R2 put_object '{key}' returned HTTP {status}: {text}"
            )));
        }
        Ok(())
    }

    async fn list_objects(&self, prefix: &str) -> Result<Vec<(String, String)>, ApiError> {
        let mut all_objects = Vec::new();
        let mut continuation_token: Option<String> = None;
        let bucket = percent_encode_uri(&self.config.bucket);

        loop {
            // Canonical query parameters must be sorted alphabetically for SigV4.
            let mut params: BTreeMap<&str, String> = BTreeMap::new();
            params.insert("list-type", "2".to_string());
            params.insert("prefix", prefix.to_string());
            if let Some(token) = &continuation_token {
                params.insert("continuation-token", token.clone());
            }
            let query = params
                .iter()
                .map(|(k, v)| format!("{}={}", percent_encode_uri(k), percent_encode_uri(v)))
                .collect::<Vec<_>>()
                .join("&");
            let url = format!("{}/{}?{query}", self.config.endpoint, bucket);

            let req = SigV4Request {
                method: "GET",
                url: &url,
                service: "s3",
                content_type: "application/xml",
                target: None,
                body: b"",
            };
            let headers = self.aws.sign_headers(&req, Utc::now())?;
            let resp = self
                .http
                .get(&url)
                .headers(headers)
                .send()
                .await
                .map_err(|err| ApiError::Internal(format!("R2 list_objects failed: {err}")))?;
            let status = resp.status();
            let body = resp
                .text()
                .await
                .map_err(|err| ApiError::Internal(format!("R2 list_objects read failed: {err}")))?;
            if !status.is_success() {
                return Err(ApiError::Internal(format!(
                    "R2 list_objects returned HTTP {status}: {body}"
                )));
            }

            let page = parse_list_objects_page(&body);
            all_objects.extend(page.objects);

            if page.is_truncated {
                let Some(next) = page.next_continuation_token.filter(|t| !t.is_empty()) else {
                    return Err(ApiError::Internal(
                        "R2 list_objects reported IsTruncated=true without NextContinuationToken"
                            .to_string(),
                    ));
                };
                continuation_token = Some(next);
            } else {
                break;
            }
        }

        Ok(all_objects)
    }

    async fn delete_object(&self, key: &str) -> Result<(), ApiError> {
        let url = self.object_url(key);
        let req = SigV4Request {
            method: "DELETE",
            url: &url,
            service: "s3",
            content_type: "application/octet-stream",
            target: None,
            body: b"",
        };
        let headers = self.aws.sign_headers(&req, Utc::now())?;
        let resp = self
            .http
            .delete(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("R2 delete_object failed: {err}")))?;
        if !resp.status().is_success() && resp.status().as_u16() != 404 {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "R2 delete_object '{key}' returned HTTP {status}: {body}"
            )));
        }
        Ok(())
    }
}

pub struct ListObjectsPage {
    pub objects: Vec<(String, String)>,
    pub is_truncated: bool,
    pub next_continuation_token: Option<String>,
}

/// Parses a ListObjectsV2 XML page including truncation state and XML-decoded keys/tokens.
pub fn parse_list_objects_page(xml: &str) -> ListObjectsPage {
    let objects = extract_s3_objects(xml);
    let is_truncated =
        extract_xml_tag(xml, "IsTruncated").is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    let next_continuation_token = extract_xml_tag(xml, "NextContinuationToken");
    ListObjectsPage {
        objects,
        is_truncated,
        next_continuation_token,
    }
}

/// Extracts XML-decoded `(key, last_modified)` pairs from an S3 ListObjectsV2 XML body.
pub fn extract_s3_objects(xml: &str) -> Vec<(String, String)> {
    let mut results = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<Contents>") {
        let after_start = &rest[start + "<Contents>".len()..];
        let Some(end) = after_start.find("</Contents>") else {
            break;
        };
        let block = &after_start[..end];
        if let Some(key) = extract_xml_tag(block, "Key") {
            let last_modified = extract_xml_tag(block, "LastModified").unwrap_or_default();
            results.push((key, last_modified));
        }
        rest = &after_start[end + "</Contents>".len()..];
    }
    results
}

fn extract_xml_tag(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&close)? + start;
    Some(decode_xml_entities(&block[start..end]))
}

/// Decodes standard XML character and numeric entities inside S3/R2 XML text nodes.
pub fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let Some(semi) = after_amp.find(';') else {
            out.push('&');
            rest = after_amp;
            continue;
        };
        let entity = &after_amp[..semi];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                if let Ok(code) = u32::from_str_radix(&entity[2..], 16)
                    && let Some(ch) = char::from_u32(code)
                {
                    out.push(ch);
                } else {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            _ if entity.starts_with('#') => {
                if let Ok(code) = entity[1..].parse::<u32>()
                    && let Some(ch) = char::from_u32(code)
                {
                    out.push(ch);
                } else {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            _ => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = &after_amp[semi + 1..];
    }
    out.push_str(rest);
    out
}

/// Percent-encodes each path segment of an S3/R2 object key while preserving `/` separators.
pub fn encode_s3_key_path(key: &str) -> String {
    key.split('/')
        .map(percent_encode_uri)
        .collect::<Vec<_>>()
        .join("/")
}

/// Parses a POSIX `ustar` tar archive in memory, allowing only safe relative regular files
/// and directories while rejecting traversal, absolute paths, symlinks, hardlinks, and oversized payloads.
pub fn parse_safe_tar_entries(archive: &[u8]) -> Result<Vec<(String, Vec<u8>)>, ApiError> {
    let mut offset = 0usize;
    let mut total_bytes = 0usize;
    let mut entries = Vec::new();

    while offset + 512 <= archive.len() {
        let header = &archive[offset..offset + 512];
        offset += 512;

        if header.iter().all(|&b| b == 0) {
            break;
        }

        let name = read_tar_cstr(&header[0..100])?;
        let prefix = read_tar_cstr(&header[345..500])?;
        let raw_path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let typeflag = header[156];
        let size = parse_tar_octal(&header[124..136])?;
        let padded_size = size.div_ceil(512) * 512;

        if offset + padded_size > archive.len() {
            return Err(ApiError::BadRequest(
                "Truncated static bundle tar archive".to_string(),
            ));
        }

        let data = &archive[offset..offset + size];
        offset += padded_size;

        match typeflag {
            b'0' | 0 => {
                if size > MAX_STATIC_SINGLE_FILE_BYTES {
                    return Err(ApiError::BadRequest(format!(
                        "Static bundle file '{raw_path}' exceeds max size ({MAX_STATIC_SINGLE_FILE_BYTES} bytes)"
                    )));
                }
                let rel_path = sanitize_tar_path(&raw_path)?;
                entries.push((rel_path, data.to_vec()));
                total_bytes = total_bytes.saturating_add(size);
                if entries.len() > MAX_STATIC_FILE_COUNT {
                    return Err(ApiError::BadRequest(format!(
                        "Static bundle exceeds max file count ({MAX_STATIC_FILE_COUNT})"
                    )));
                }
                if total_bytes > MAX_STATIC_TOTAL_UNPACKED_BYTES {
                    return Err(ApiError::BadRequest(format!(
                        "Static bundle exceeds max unpacked size ({MAX_STATIC_TOTAL_UNPACKED_BYTES} bytes)"
                    )));
                }
            }
            b'5' => {
                // Validate directory entry path without uploading empty directory markers.
                let trimmed = raw_path.trim_end_matches('/');
                if !trimmed.is_empty() && trimmed != "." && trimmed != "./" {
                    let _ = sanitize_tar_path(trimmed)?;
                }
            }
            // Ignore macOS/GNU pax extended headers only when empty/metadata; reject links/devices.
            b'x' | b'g' => {}
            other => {
                return Err(ApiError::BadRequest(format!(
                    "Unsupported tar entry type '{}' for '{raw_path}' (symlinks/devices are blocked)",
                    other as char
                )));
            }
        }
    }

    Ok(entries)
}

fn read_tar_cstr(slice: &[u8]) -> Result<String, ApiError> {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    std::str::from_utf8(&slice[..end])
        .map(str::to_string)
        .map_err(|_| ApiError::BadRequest("Invalid UTF-8 path in tar archive".to_string()))
}

fn parse_tar_octal(slice: &[u8]) -> Result<usize, ApiError> {
    let s = read_tar_cstr(slice)?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(trimmed, 8)
        .map_err(|_| ApiError::BadRequest(format!("Invalid tar size field '{trimmed}'")))
}

fn sanitize_tar_path(raw: &str) -> Result<String, ApiError> {
    if raw.starts_with('/') || raw.contains('\\') {
        return Err(ApiError::BadRequest(format!(
            "Unsafe absolute or backslash path in static bundle: '{raw}'"
        )));
    }
    let mut parts = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                return Err(ApiError::BadRequest(format!(
                    "Path traversal blocked in static bundle: '{raw}'"
                )));
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(ApiError::BadRequest(format!(
            "Empty file path in static bundle: '{raw}'"
        )));
    }
    Ok(parts.join("/"))
}

pub fn guess_content_type(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("txt") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Selects object keys belonging to stale deploy folders while protecting `keep_prefixes`
/// and the `keep_count` newest remaining deploy folders.
pub fn select_stale_keys(
    objects: &[(String, String)],
    project_prefix: &str,
    keep_prefixes: &[&str],
    keep_count: usize,
) -> Vec<String> {
    let protected: HashSet<&str> = keep_prefixes
        .iter()
        .map(|p| p.trim_end_matches('/'))
        .collect();
    let mut groups: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();

    for (key, last_modified) in objects {
        let Some(rel) = key.strip_prefix(project_prefix) else {
            continue;
        };
        let Some((deploy_segment, _)) = rel.split_once('/') else {
            continue;
        };
        if deploy_segment.is_empty() {
            continue;
        }
        let deploy_prefix = format!("{project_prefix}{deploy_segment}/");
        let entry = groups
            .entry(deploy_prefix)
            .or_insert_with(|| (last_modified.clone(), Vec::new()));
        if last_modified > &entry.0 {
            entry.0 = last_modified.clone();
        }
        entry.1.push(key.clone());
    }

    let mut non_protected: Vec<(String, String, Vec<String>)> = groups
        .into_iter()
        .filter(|(prefix, _)| !protected.contains(prefix.trim_end_matches('/')))
        .map(|(prefix, (latest, keys))| (prefix, latest, keys))
        .collect();

    // Sort newest first by ISO-8601 LastModified string.
    non_protected.sort_by(|a, b| b.1.cmp(&a.1));

    non_protected
        .into_iter()
        .skip(keep_count)
        .flat_map(|(_, _, keys)| keys)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        decode_xml_entities, encode_s3_key_path, extract_s3_objects, parse_list_objects_page,
        parse_safe_tar_entries, select_stale_keys,
    };

    fn make_tar_entry(name: &str, typeflag: u8, data: &[u8]) -> Vec<u8> {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        let size_str = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size_str.as_bytes());
        header[156] = typeflag;
        header[257..263].copy_from_slice(b"ustar\0");
        let mut out = header.to_vec();
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.resize(out.len() + pad, 0);
        out
    }

    #[test]
    fn parses_list_objects_xml_and_prunes_oldest_deploys() {
        let xml = r#"
            <ListBucketResult>
              <IsTruncated>true</IsTruncated>
              <NextContinuationToken>tok+1/2&amp;3</NextContinuationToken>
              <Contents><Key>proj/d1/index.html</Key><LastModified>2026-01-01T00:00:00Z</LastModified></Contents>
              <Contents><Key>proj/d1/app.js</Key><LastModified>2026-01-01T00:00:01Z</LastModified></Contents>
              <Contents><Key>proj/d2/a&amp;b.js</Key><LastModified>2026-01-02T00:00:00Z</LastModified></Contents>
              <Contents><Key>proj/d3/index.html</Key><LastModified>2026-01-03T00:00:00Z</LastModified></Contents>
              <Contents><Key>proj/d4/index.html</Key><LastModified>2026-01-04T00:00:00Z</LastModified></Contents>
            </ListBucketResult>
        "#;
        let page = parse_list_objects_page(xml);
        assert!(page.is_truncated);
        assert_eq!(page.next_continuation_token.as_deref(), Some("tok+1/2&3"));
        assert_eq!(page.objects.len(), 5);
        assert_eq!(extract_s3_objects(xml)[2].0, "proj/d2/a&b.js");

        let stale = select_stale_keys(&page.objects, "proj/", &["proj/d1/"], 1);
        assert_eq!(stale.len(), 2);
        assert!(stale.contains(&"proj/d2/a&b.js".to_string()));
        assert!(stale.contains(&"proj/d3/index.html".to_string()));
    }

    #[test]
    fn decodes_xml_entities_and_encodes_s3_key_segments() {
        assert_eq!(
            decode_xml_entities("a&amp;b&lt;c&gt;&quot;d&apos;&#x23;&#37;"),
            "a&b<c>\"d'#%"
        );
        assert_eq!(
            encode_s3_key_path("proj/d1/my file&v1#2?3%4/café.js"),
            "proj/d1/my%20file%26v1%232%3F3%254/caf%C3%A9.js"
        );
    }

    #[test]
    fn tar_parser_extracts_regular_files_and_blocks_traversal_and_symlinks() {
        let mut tar = Vec::new();
        tar.extend(make_tar_entry("./index.html", b'0', b"<h1>ok</h1>"));
        tar.extend(make_tar_entry("./assets/app.js", b'0', b"console.log(1)"));
        tar.extend([0u8; 1024]);

        let parsed = parse_safe_tar_entries(&tar).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "index.html");
        assert_eq!(parsed[1].0, "assets/app.js");

        let mut traversal = make_tar_entry("../evil.txt", b'0', b"nope");
        traversal.extend([0u8; 1024]);
        assert!(parse_safe_tar_entries(&traversal).is_err());

        let mut symlink = make_tar_entry("link.js", b'2', b"");
        symlink.extend([0u8; 1024]);
        assert!(parse_safe_tar_entries(&symlink).is_err());
    }
}
