use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogFile {
    pub version: String,
    pub items: Vec<CatalogItem>,
    #[serde(default)]
    pub relations: Vec<CatalogRelation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogItem {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub install_hint: String,
    #[serde(default = "native")]
    pub fit_source: String,
    #[serde(default)]
    pub exec_name: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub kind: String,
}

fn native() -> String { "native".into() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogRelation {
    pub from: String,
    pub to: String,
    pub kind: String,
    #[serde(default = "one")]
    pub weight: f64,
}

fn one() -> f64 { 1.0 }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotPayload {
    pub protocol: u8,
    pub install_id: String,
    pub consent_version: u8,
    pub catalog_version: String,
    #[serde(default)]
    pub distro_family: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub window_days: Option<i32>,
    pub tools: Vec<ToolPayload>,
    #[serde(default)]
    pub stack: Vec<String>,
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub client_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolPayload {
    pub id: String,
    pub runs_bucket: i32,
    pub focus_bucket: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackPayload {
    pub protocol: u8,
    pub install_id: String,
    pub events: Vec<FeedbackEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackEvent {
    pub software_id: String,
    pub outcome: String,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub position: Option<i32>,
    #[serde(default)]
    pub algorithm_version: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PkgstatsPayload {
    pub packages: Vec<serde_json::Value>,
    #[serde(default)]
    pub architecture: Option<String>,
    #[serde(default)]
    pub mirror: Option<String>,
    #[serde(default)]
    pub install_id: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SoftwareView {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub summary: String,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    pub homepage: String,
    pub kind: String,
    pub install_hint: String,
    pub fit_source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiftRow {
    pub context: String,
    pub candidate: String,
    pub observed: i64,
    pub expected: f64,
    pub support: i64,
    pub lift: f64,
    pub ci_low: f64,
    pub algorithm: String,
}
