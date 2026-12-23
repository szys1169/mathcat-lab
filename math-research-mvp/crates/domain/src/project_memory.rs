//! Shared project-memory catalog contracts; no storage dependency.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Working,
    Experiment,
    Experience,
    Conclusion,
    Material,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLifecycle {
    Active,
    Superseded,
    Withdrawn,
    Stale,
    NeedsRecheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldProvenance {
    HostObserved,
    ModelReported,
    UserSupplied,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryRef {
    pub memory_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub project_id: String,
    pub collection: String,
    pub source_id: String,
    pub source_revision: Option<u64>,
    pub content_hash: Option<String>,
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactRef {
    pub id: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BodyRef {
    Artifact {
        artifact: ArtifactRef,
        encoding: String,
        text_available: bool,
        hash_backfilled: bool,
    },
    FrozenSource {
        source_ref: SourceRef,
        encoding: String,
        text_available: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryVersion {
    pub memory_id: String,
    pub revision: u64,
    pub project_id: String,
    pub kind: MemoryKind,
    pub identity_key: String,
    pub title: String,
    pub tags: Vec<String>,
    pub created_at: String,
    pub supersedes_revision: Option<u64>,
    pub origin_problem_version: Option<u64>,
    pub source_refs: Vec<SourceRef>,
    pub body_ref: Option<BodyRef>,
    pub assumption_refs: Vec<SourceRef>,
    pub dependency_refs: Vec<MemoryRef>,
    pub provenance: BTreeMap<String, FieldProvenance>,
    pub lifecycle: MemoryLifecycle,
    pub assurance: Value,
    pub annotations: Vec<Value>,
}

fn default_limit() -> u16 {
    20
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryFilter {
    #[serde(default)]
    pub kinds: Vec<MemoryKind>,
    #[serde(default)]
    pub states: Vec<MemoryLifecycle>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_limit")]
    pub limit: u16,
    #[serde(default)]
    pub cursor: Option<String>,
}

impl Default for MemoryFilter {
    fn default() -> Self {
        Self {
            kinds: vec![],
            states: vec![],
            tags: vec![],
            limit: 20,
            cursor: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryCursor {
    pub catalog_revision: u64,
    pub filter_hash: String,
    pub last_created_at: String,
    pub last_memory_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryPage {
    pub items: Vec<MemoryVersion>,
    pub catalog_revision: u64,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryInputError {
    pub code: String,
    pub message: String,
}

fn default_read_length() -> usize {
    12000
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadSpec {
    pub reference: MemoryRef,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "default_read_length")]
    pub length: usize,
}

impl ReadSpec {
    /// Validate offsets against a Unicode character count, never a byte length.
    ///
    /// # Errors
    /// Returns an input error when the requested interval is invalid.
    pub fn validate(&self, total_chars: usize) -> Result<(), MemoryInputError> {
        if self.offset > total_chars
            || self.length > 12000
            || self.offset.checked_add(self.length).is_none()
            || self.reference.memory_id.is_empty()
            || self.reference.revision == 0
        {
            return Err(MemoryInputError { code: "MEMORY_INVALID_RANGE".into(), message: "Read must use a valid revision and character offset, with length at most 12000.".into() });
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryDelta {
    pub catalog_changed: bool,
    pub affected_memory_ids: Vec<String>,
    pub affected_reuse_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemorySlice {
    pub reference: MemoryRef,
    pub body_hash: String,
    pub offset: usize,
    pub length: usize,
    pub total_length: usize,
    pub next_offset: Option<usize>,
    pub text: String,
    pub source_refs: Vec<SourceRef>,
    pub lifecycle: MemoryLifecycle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnownField {
    #[serde(deserialize_with = "required_nullable")]
    pub value: Option<Value>,
    pub provenance: FieldProvenance,
    pub evidence_refs: Vec<ArtifactRef>,
    #[serde(deserialize_with = "required_nullable")]
    pub unknown_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentSubmission {
    pub program_ref: ArtifactRef,
    pub input_refs: Vec<ArtifactRef>,
    pub result_refs: Vec<ArtifactRef>,
    pub verification_refs: Vec<ArtifactRef>,
    pub parameters: KnownField,
    pub seeds: KnownField,
    pub environment: KnownField,
    pub command: KnownField,
    pub exit_code: KnownField,
    pub started_at: KnownField,
    pub ended_at: KnownField,
}

fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryChange {
    Annotate { text: String },
    ReviseContent { text: String },
    Withdraw,
    MarkStale,
    Pin { task_id: String },
    Unpin { task_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryUserChange {
    pub reference: MemoryRef,
    pub expected_catalog_revision: u64,
    pub reason: String,
    pub change: MemoryChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "input",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum MemoryRequest {
    List(MemoryFilter),
    Read(ReadSpec),
    History { memory_id: String },
}

/// Purpose-bound reuse of one exact memory version. Host checks never decide mathematics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReusePurpose {
    ProofPremise,
    MaterialReference,
    ExperimentReference,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReuseRange {
    pub offset: usize,
    pub length: usize,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionMapping {
    pub historical_condition: String,
    pub current_basis: String,
    #[serde(default)]
    pub references: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReuseSubmission {
    pub reference: MemoryRef,
    pub intended_use: ReusePurpose,
    pub read_receipt_ids: Vec<String>,
    pub required_ranges: Vec<ReuseRange>,
    pub conditions_mapping: Vec<ConditionMapping>,
    #[serde(default)]
    pub unresolved_conditions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryReuseRecord {
    pub reuse_id: String,
    pub memory_id: String,
    pub revision: u64,
    pub session_id: String,
    pub task_id: Option<String>,
    pub problem_version: u64,
    pub intended_use: ReusePurpose,
    pub read_receipt_ids: Vec<String>,
    pub conditions_mapping: Vec<ConditionMapping>,
    pub unresolved_conditions: Vec<String>,
    pub coverage: Value,
    pub obligations: Value,
    pub host_status: String,
    pub review_status: String,
}
