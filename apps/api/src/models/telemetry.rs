use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT: i64 = 180_000; // 50 hours / month

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComputeUsageEvent {
    pub id: Uuid,
    pub user_github_id: Option<i64>,
    pub project_id: Uuid,
    pub environment: String,
    pub deployment_id: Option<Uuid>,
    pub started_at: DateTime<Utc>,
    pub stopped_at: Option<DateTime<Utc>>,
    pub duration_seconds: Option<i64>,
    pub start_reason: String,
    pub stop_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserLimit {
    pub user_github_id: i64,
    pub monthly_fargate_seconds_limit: Option<i64>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MonthlyComputeTotals {
    pub fargate_seconds_used: i64,
    pub wake_count: i64,
    pub active_tasks: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageResponse {
    pub period_start: DateTime<Utc>,
    pub fargate_seconds_used: i64,
    pub monthly_fargate_seconds_limit: Option<i64>,
    pub remaining_seconds: Option<i64>,
    pub usage_percent: Option<f64>,
    pub wake_count: i64,
    pub active_tasks: i64,
    pub is_admin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EdgeTelemetryRollup {
    pub project_id: Uuid,
    pub bucket_hour: DateTime<Utc>,
    pub request_count: i64,
    pub cache_hit_count: i64,
    pub status_2xx: i64,
    pub status_4xx: i64,
    pub status_5xx: i64,
    pub latency_sum_ms: i64,
    pub latency_max_ms: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EdgeTelemetryBatchRequest {
    pub events: Vec<EdgeTelemetryEventInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EdgeTelemetryEventInput {
    pub project_id: Uuid,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default = "default_one")]
    pub request_count: i64,
    #[serde(default)]
    pub cache_hit_count: i64,
    #[serde(default)]
    pub status_2xx: i64,
    #[serde(default)]
    pub status_4xx: i64,
    #[serde(default)]
    pub status_5xx: i64,
    #[serde(default)]
    pub latency_sum_ms: i64,
    #[serde(default)]
    pub latency_max_ms: i64,
}

fn default_one() -> i64 {
    1
}

impl EdgeTelemetryEventInput {
    pub fn into_rollup(self, now: DateTime<Utc>) -> EdgeTelemetryRollup {
        let ts = self
            .timestamp
            .unwrap_or(now)
            .clamp(now - TimeDelta::days(30), now + TimeDelta::hours(1));
        let bucket_hour = truncate_to_hour(ts);
        let reqs = self.request_count.max(0);
        let latency_sum = self.latency_sum_ms.max(0);
        let latency_max = self.latency_max_ms.max(0);
        EdgeTelemetryRollup {
            project_id: self.project_id,
            bucket_hour,
            request_count: reqs,
            cache_hit_count: self.cache_hit_count.max(0),
            status_2xx: self.status_2xx.max(0),
            status_4xx: self.status_4xx.max(0),
            status_5xx: self.status_5xx.max(0),
            latency_sum_ms: latency_sum,
            latency_max_ms: latency_max,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectTelemetrySummary {
    pub request_count: i64,
    pub cache_hit_count: i64,
    pub cache_hit_rate: f64,
    pub status_2xx: i64,
    pub status_4xx: i64,
    pub status_5xx: i64,
    pub error_rate: f64,
    pub avg_latency_ms: f64,
    pub max_latency_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectTelemetryResponse {
    pub project_id: Uuid,
    pub window_hours: i64,
    pub summary: ProjectTelemetrySummary,
    pub buckets: Vec<EdgeTelemetryRollup>,
}

pub fn truncate_to_hour(ts: DateTime<Utc>) -> DateTime<Utc> {
    ts.duration_trunc(TimeDelta::hours(1)).unwrap_or(ts)
}

pub fn summarize_rollups(buckets: &[EdgeTelemetryRollup]) -> ProjectTelemetrySummary {
    let mut request_count = 0i64;
    let mut cache_hit_count = 0i64;
    let mut status_2xx = 0i64;
    let mut status_4xx = 0i64;
    let mut status_5xx = 0i64;
    let mut latency_sum_ms = 0i64;
    let mut max_latency_ms = 0i64;

    for b in buckets {
        request_count = request_count.saturating_add(b.request_count);
        cache_hit_count = cache_hit_count.saturating_add(b.cache_hit_count);
        status_2xx = status_2xx.saturating_add(b.status_2xx);
        status_4xx = status_4xx.saturating_add(b.status_4xx);
        status_5xx = status_5xx.saturating_add(b.status_5xx);
        latency_sum_ms = latency_sum_ms.saturating_add(b.latency_sum_ms);
        max_latency_ms = max_latency_ms.max(b.latency_max_ms);
    }

    let (cache_hit_rate, error_rate, avg_latency_ms) = if request_count > 0 {
        let reqs_f = request_count as f64;
        (
            (cache_hit_count as f64 / reqs_f) * 100.0,
            ((status_4xx + status_5xx) as f64 / reqs_f) * 100.0,
            latency_sum_ms as f64 / reqs_f,
        )
    } else {
        (0.0, 0.0, 0.0)
    };

    ProjectTelemetrySummary {
        request_count,
        cache_hit_count,
        cache_hit_rate,
        status_2xx,
        status_4xx,
        status_5xx,
        error_rate,
        avg_latency_ms,
        max_latency_ms,
    }
}
use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT: i64 = 180_000; // 50 hours / month

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComputeUsageEvent {
    pub id: Uuid,
    pub user_github_id: Option<i64>,
    pub project_id: Uuid,
    pub environment: String,
    pub deployment_id: Option<Uuid>,
    pub started_at: DateTime<Utc>,
    pub stopped_at: Option<DateTime<Utc>>,
    pub duration_seconds: Option<i64>,
    pub start_reason: String,
    pub stop_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserLimit {
    pub user_github_id: i64,
    pub monthly_fargate_seconds_limit: Option<i64>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MonthlyComputeTotals {
    pub fargate_seconds_used: i64,
    pub wake_count: i64,
    pub active_tasks: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageResponse {
    pub period_start: DateTime<Utc>,
    pub fargate_seconds_used: i64,
    pub monthly_fargate_seconds_limit: Option<i64>,
    pub remaining_seconds: Option<i64>,
    pub usage_percent: Option<f64>,
    pub wake_count: i64,
    pub active_tasks: i64,
    pub is_admin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EdgeTelemetryRollup {
    pub project_id: Uuid,
    pub bucket_hour: DateTime<Utc>,
    pub request_count: i64,
    pub cache_hit_count: i64,
    pub status_2xx: i64,
    pub status_4xx: i64,
    pub status_5xx: i64,
    pub latency_sum_ms: i64,
    pub latency_max_ms: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EdgeTelemetryBatchRequest {
    pub events: Vec<EdgeTelemetryEventInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EdgeTelemetryEventInput {
    pub project_id: Uuid,
    #[serde(default)]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default = "default_one")]
    pub request_count: i64,
    #[serde(default)]
    pub cache_hit_count: i64,
    #[serde(default)]
    pub status_2xx: i64,
    #[serde(default)]
    pub status_4xx: i64,
    #[serde(default)]
    pub status_5xx: i64,
    #[serde(default)]
    pub latency_sum_ms: i64,
    #[serde(default)]
    pub latency_max_ms: i64,
}

fn default_one() -> i64 {
    1
}

impl EdgeTelemetryEventInput {
    pub fn into_rollup(self, now: DateTime<Utc>) -> EdgeTelemetryRollup {
        let ts = self.timestamp.unwrap_or(now);
        let bucket_hour = truncate_to_hour(ts);
        let reqs = self.request_count.max(0);
        let latency_sum = self.latency_sum_ms.max(0);
        let latency_max = self.latency_max_ms.max(0);
        EdgeTelemetryRollup {
            project_id: self.project_id,
            bucket_hour,
            request_count: reqs,
            cache_hit_count: self.cache_hit_count.max(0),
            status_2xx: self.status_2xx.max(0),
            status_4xx: self.status_4xx.max(0),
            status_5xx: self.status_5xx.max(0),
            latency_sum_ms: latency_sum,
            latency_max_ms: latency_max,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectTelemetrySummary {
    pub request_count: i64,
    pub cache_hit_count: i64,
    pub cache_hit_rate: f64,
    pub status_2xx: i64,
    pub status_4xx: i64,
    pub status_5xx: i64,
    pub error_rate: f64,
    pub avg_latency_ms: f64,
    pub max_latency_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectTelemetryResponse {
    pub project_id: Uuid,
    pub window_hours: i64,
    pub summary: ProjectTelemetrySummary,
    pub buckets: Vec<EdgeTelemetryRollup>,
}

pub fn truncate_to_hour(ts: DateTime<Utc>) -> DateTime<Utc> {
    ts.duration_trunc(TimeDelta::hours(1)).unwrap_or(ts)
}

pub fn summarize_rollups(buckets: &[EdgeTelemetryRollup]) -> ProjectTelemetrySummary {
    let mut request_count = 0i64;
    let mut cache_hit_count = 0i64;
    let mut status_2xx = 0i64;
    let mut status_4xx = 0i64;
    let mut status_5xx = 0i64;
    let mut latency_sum_ms = 0i64;
    let mut max_latency_ms = 0i64;

    for b in buckets {
        request_count = request_count.saturating_add(b.request_count);
        cache_hit_count = cache_hit_count.saturating_add(b.cache_hit_count);
        status_2xx = status_2xx.saturating_add(b.status_2xx);
        status_4xx = status_4xx.saturating_add(b.status_4xx);
        status_5xx = status_5xx.saturating_add(b.status_5xx);
        latency_sum_ms = latency_sum_ms.saturating_add(b.latency_sum_ms);
        max_latency_ms = max_latency_ms.max(b.latency_max_ms);
    }

    let (cache_hit_rate, error_rate, avg_latency_ms) = if request_count > 0 {
        let reqs_f = request_count as f64;
        (
            (cache_hit_count as f64 / reqs_f) * 100.0,
            ((status_4xx + status_5xx) as f64 / reqs_f) * 100.0,
            latency_sum_ms as f64 / reqs_f,
        )
    } else {
        (0.0, 0.0, 0.0)
    };

    ProjectTelemetrySummary {
        request_count,
        cache_hit_count,
        cache_hit_rate,
        status_2xx,
        status_4xx,
        status_5xx,
        error_rate,
        avg_latency_ms,
        max_latency_ms,
    }
}

