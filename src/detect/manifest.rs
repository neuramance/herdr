use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock},
};

use regex::Regex;
use serde::Deserialize;

use super::{
    agent_label, manifest_update::ManifestVersion, parse_agent_label, Agent, AgentDetection,
    AgentState,
};

pub const DEFAULT_KNOWN_AGENT_IDLE_FALLBACK: &str = "default_known_agent_idle_fallback";

/// Input to the detection engine, carrying the screen snapshot plus any
/// OSC-derived strings captured from the terminal title / progress sequences.
/// Pass empty strings for `osc_title` and `osc_progress` when the data is not
/// available — behavior is identical to the pre-OSC engine in that case.
#[derive(Debug, Clone, Copy)]
pub struct DetectionInput<'a> {
    pub screen: &'a str,
    pub osc_title: &'a str,
    pub osc_progress: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionExplain {
    pub agent: Option<String>,
    pub state: AgentState,
    pub source: Option<ManifestSource>,
    pub matched_rule: Option<MatchedRule>,
    pub screen_detection_skipped: bool,
    pub visible_idle: bool,
    pub visible_blocker: bool,
    pub visible_working: bool,
    pub skip_state_update: bool,
    pub skipped_update_reason: Option<String>,
    pub fallback_reason: Option<String>,
    pub evaluated_rules: Vec<EvaluatedRule>,
    pub warning: Option<String>,
    pub manifest_version: Option<String>,
    pub cached_remote_version: Option<String>,
    pub local_override_shadowing_remote: bool,
    pub remote_update_status: Option<String>,
    pub remote_update_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestSource {
    Bundled,
    Remote { path: PathBuf, version: String },
    Override(PathBuf),
}

impl ManifestSource {
    pub fn label(&self) -> String {
        match self {
            Self::Bundled => "bundled".to_string(),
            Self::Remote { path, .. } => format!("remote:{}", path.display()),
            Self::Override(path) => path.display().to_string(),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Bundled => "bundled",
            Self::Remote { .. } => "remote",
            Self::Override(_) => "local override",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentManifestSummary {
    pub(crate) agent: Agent,
    pub(crate) active_source: ManifestSource,
    pub(crate) active_version: Option<String>,
    pub(crate) cached_remote_version: Option<String>,
    pub(crate) local_override_shadowing_remote: bool,
    pub(crate) warning: Option<String>,
}

pub(crate) fn manifest_summaries() -> Vec<AgentManifestSummary> {
    let lock = manifest_cache();
    let unloaded: Vec<Agent> = {
        let guard = match lock.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let missing: Vec<Agent> = guard
            .manifests
            .iter()
            .filter_map(|(agent, slot)| matches!(slot, CachedManifest::Unloaded).then_some(*agent))
            .collect();
        if missing.is_empty() {
            return manifest_summaries_from_cache(&guard);
        }
        missing
    };
    let loaded: Vec<(Agent, Option<Arc<LoadedManifest>>)> = unloaded
        .into_iter()
        .map(|agent| (agent, load_manifest_uncached(agent)))
        .collect();
    let mut guard = match lock.write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    for (agent, manifest) in loaded {
        if let Some((_, slot)) = guard
            .manifests
            .iter_mut()
            .find(|(cached_agent, _)| *cached_agent == agent)
            .filter(|(_, slot)| matches!(slot, CachedManifest::Unloaded))
        {
            *slot = CachedManifest::Loaded(manifest);
        }
    }
    manifest_summaries_from_cache(&guard)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedRule {
    pub id: String,
    pub priority: i32,
    pub region: String,
    pub state: AgentState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluatedRule {
    pub id: String,
    pub priority: i32,
    pub region: String,
    pub evidence: RuleEvidence,
    pub state: AgentState,
    pub matched: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleEvidence {
    pub contains: Vec<String>,
    pub regex: Vec<String>,
    pub line_regex: Vec<String>,
    pub all_count: usize,
    pub any_count: usize,
    pub not_count: usize,
    pub region_bytes: usize,
    pub region_preview: String,
}

#[derive(Debug, Clone)]
struct LoadedManifest {
    manifest: AgentManifest,
    // Keep Regex search caches warm across manifest loads and pane polling.
    compiled_rules: Arc<[CompiledRule]>,
    priority_order: Arc<[usize]>,
    source: ManifestSource,
    warning: Option<String>,
    cached_remote_version: Option<String>,
    local_override_shadowing_remote: bool,
}

#[derive(Debug, Clone)]
enum CachedManifest {
    Unloaded,
    Loaded(Option<Arc<LoadedManifest>>),
}

#[derive(Debug, Clone)]
struct ManifestCache {
    manifests: Vec<(Agent, CachedManifest)>,
}

impl ManifestCache {
    fn new_unloaded() -> Self {
        Self {
            manifests: Agent::SCREEN_MANIFEST_AGENTS
                .into_iter()
                .map(|agent| (agent, CachedManifest::Unloaded))
                .collect(),
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentManifest {
    id: String,
    version: Option<ManifestVersion>,
    min_engine_version: Option<u32>,
    #[serde(rename = "updated_at")]
    _updated_at: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    rules: Vec<ManifestRule>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct ManifestRule {
    id: String,
    state: Option<ManifestState>,
    #[serde(default)]
    priority: i32,
    #[serde(default = "default_region")]
    region: String,
    #[serde(default)]
    visible_idle: bool,
    #[serde(default)]
    visible_blocker: bool,
    #[serde(default)]
    visible_working: bool,
    #[serde(default)]
    skip_state_update: bool,
    #[serde(default)]
    all: Vec<ManifestGate>,
    #[serde(default)]
    any: Vec<ManifestGate>,
    #[serde(default, rename = "not")]
    not_gate: Vec<ManifestGate>,
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    regex: Vec<String>,
    #[serde(default)]
    line_regex: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct ManifestGate {
    #[serde(default)]
    all: Vec<ManifestGate>,
    #[serde(default)]
    any: Vec<ManifestGate>,
    #[serde(default, rename = "not")]
    not_gate: Vec<ManifestGate>,
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    regex: Vec<String>,
    #[serde(default)]
    line_regex: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegionSpec {
    OscTitle,
    OscProgress,
    WholeRecent,
    AfterLastPromptMarker,
    BeforeCurrentPromptMarker,
    WholeRecentWithoutCurrentPromptMarker,
    CurrentPromptBlockMarker,
    AfterCurrentPromptBlockMarker,
    PromptBoxBody,
    AbovePromptBox,
    LastNonEmptyAbovePromptBox,
    AfterLastHorizontalRule,
    BottomLines(usize),
    BottomNonEmptyLines(usize),
    TopNonEmptyLines(usize),
    Unknown,
}

#[derive(Debug, Clone)]
struct CompiledRule {
    gate: CompiledGate,
    region: RegionSpec,
    uses_contains: bool,
}

#[derive(Debug, Clone)]
struct CompiledGate {
    all: Vec<CompiledGate>,
    any: Vec<CompiledGate>,
    not_gate: Vec<CompiledGate>,
    contains: Vec<String>,
    regex: Vec<Regex>,
    line_regex: Vec<Regex>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ManifestState {
    Idle,
    Working,
    Blocked,
    Unknown,
}

impl From<ManifestState> for AgentState {
    fn from(value: ManifestState) -> Self {
        match value {
            ManifestState::Idle => AgentState::Idle,
            ManifestState::Working => AgentState::Working,
            ManifestState::Blocked => AgentState::Blocked,
            ManifestState::Unknown => AgentState::Unknown,
        }
    }
}

fn default_region() -> String {
    "whole_recent".to_string()
}

const BUNDLED_MANIFESTS: &[(&str, &str)] = &[
    ("amp", include_str!("manifests/amp.toml")),
    ("agy", include_str!("manifests/antigravity.toml")),
    ("claude", include_str!("manifests/claude.toml")),
    ("cline", include_str!("manifests/cline.toml")),
    ("codex", include_str!("manifests/codex.toml")),
    ("cursor", include_str!("manifests/cursor.toml")),
    ("devin", include_str!("manifests/devin.toml")),
    ("droid", include_str!("manifests/droid.toml")),
    ("gemini", include_str!("manifests/gemini.toml")),
    ("grok", include_str!("manifests/grok.toml")),
    ("hermes", include_str!("manifests/hermes.toml")),
    ("kilo", include_str!("manifests/kilo.toml")),
    ("kimi", include_str!("manifests/kimi.toml")),
    ("kiro", include_str!("manifests/kiro.toml")),
    ("letta", include_str!("manifests/letta.toml")),
    ("maki", include_str!("manifests/maki.toml")),
    ("muse", include_str!("manifests/muse.toml")),
    ("opencode", include_str!("manifests/opencode.toml")),
    ("pi", include_str!("manifests/pi.toml")),
    ("qodercli", include_str!("manifests/qodercli.toml")),
    ("qwen", include_str!("manifests/qwen.toml")),
    ("copilot", include_str!("manifests/github-copilot.toml")),
];

static MANIFEST_CACHE: OnceLock<RwLock<ManifestCache>> = OnceLock::new();
static BUNDLED_MANIFEST_CACHE: [OnceLock<Option<Arc<LoadedManifest>>>;
    Agent::SCREEN_MANIFEST_AGENTS.len()] =
    [const { OnceLock::new() }; Agent::SCREEN_MANIFEST_AGENTS.len()];
static MANIFEST_RELOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static MANIFEST_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn manifest_epoch() -> u64 {
    MANIFEST_EPOCH.load(std::sync::atomic::Ordering::Acquire)
}

const MAX_RULES_PER_MANIFEST: usize = 128;
const MAX_GATE_DEPTH: usize = 8;
const MAX_TOTAL_GATES: usize = 512;
const MAX_MATCHERS_PER_GATE: usize = 32;
const MAX_TOTAL_MATCHERS: usize = 1024;
const MAX_MATCHER_CHARS: usize = 512;

pub(crate) fn reload_manifests() -> Vec<AgentManifestSummary> {
    let _reload_guard = MANIFEST_RELOAD_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = build_manifest_cache();
    let summaries = manifest_summaries_from_cache(&cache);
    let lock = manifest_cache();
    let mut guard = match lock.write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = cache;
    MANIFEST_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
    summaries
}

pub(crate) fn reload_manifests_for_agents(agents: &[Agent]) {
    if agents.is_empty() {
        return;
    }

    let _reload_guard = MANIFEST_RELOAD_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let lock = manifest_cache();
    let replacements = Agent::SCREEN_MANIFEST_AGENTS
        .into_iter()
        .filter(|agent| agents.contains(agent))
        .map(|agent| (agent, load_manifest_uncached(agent)))
        .collect::<Vec<_>>();
    let mut cache = match lock.write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    for (agent, replacement) in replacements {
        if let Some((_, slot)) = cache
            .manifests
            .iter_mut()
            .find(|(cached_agent, _)| *cached_agent == agent)
        {
            *slot = CachedManifest::Loaded(replacement);
        }
    }
    MANIFEST_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
}

fn manifest_cache() -> &'static RwLock<ManifestCache> {
    MANIFEST_CACHE.get_or_init(|| RwLock::new(ManifestCache::new_unloaded()))
}

fn build_manifest_cache() -> ManifestCache {
    ManifestCache {
        manifests: Agent::SCREEN_MANIFEST_AGENTS
            .into_iter()
            .map(|agent| (agent, CachedManifest::Loaded(load_manifest_uncached(agent))))
            .collect(),
    }
}

fn manifest_summaries_from_cache(cache: &ManifestCache) -> Vec<AgentManifestSummary> {
    cache
        .manifests
        .iter()
        .filter_map(|(agent, slot)| match slot {
            CachedManifest::Loaded(Some(loaded)) => {
                Some(manifest_summary_from_loaded(*agent, loaded))
            }
            CachedManifest::Loaded(None) | CachedManifest::Unloaded => None,
        })
        .collect()
}

fn manifest_summary_from_loaded(agent: Agent, loaded: &LoadedManifest) -> AgentManifestSummary {
    AgentManifestSummary {
        agent,
        active_version: loaded.manifest.version.as_ref().map(ToString::to_string),
        active_source: loaded.source.clone(),
        cached_remote_version: loaded.cached_remote_version.clone(),
        local_override_shadowing_remote: loaded.local_override_shadowing_remote,
        warning: loaded.warning.clone(),
    }
}

#[allow(dead_code)] // shim for existing callers; detect_with_osc is the real path
pub fn detect(agent: Agent, screen_content: &str) -> AgentDetection {
    detect_with_osc(
        agent,
        DetectionInput {
            screen: screen_content,
            osc_title: "",
            osc_progress: "",
        },
    )
}

pub fn detect_with_osc(agent: Agent, input: DetectionInput<'_>) -> AgentDetection {
    let Some(loaded) = load_manifest(agent) else {
        return AgentDetection {
            state: AgentState::Idle,
            skip_state_update: false,
            visible_idle: false,
            visible_blocker: false,
            visible_working: false,
        };
    };
    detect_loaded_manifest(input, &loaded)
}

pub fn explain(agent: Agent, screen_content: &str) -> DetectionExplain {
    explain_with_input(
        agent,
        DetectionInput {
            screen: screen_content,
            osc_title: "",
            osc_progress: "",
        },
    )
}

pub fn explain_with_input(agent: Agent, input: DetectionInput<'_>) -> DetectionExplain {
    let Some(loaded) = load_manifest(agent) else {
        return fallback_explain(Some(agent), None, true);
    };
    evaluate_loaded_manifest(agent, input, &loaded, true)
}

pub fn explain_for_label(agent_label: &str, screen_content: &str) -> DetectionExplain {
    let Some(agent) = parse_agent_label(agent_label) else {
        return DetectionExplain {
            agent: Some(agent_label.to_string()),
            state: AgentState::Unknown,
            source: None,
            matched_rule: None,
            screen_detection_skipped: false,
            visible_idle: false,
            visible_blocker: false,
            visible_working: false,
            skip_state_update: false,
            skipped_update_reason: None,
            fallback_reason: Some("unknown_agent".to_string()),
            evaluated_rules: Vec::new(),
            warning: None,
            manifest_version: None,
            cached_remote_version: None,
            local_override_shadowing_remote: false,
            remote_update_status: None,
            remote_update_error: None,
        };
    };
    explain(agent, screen_content)
}

#[cfg(test)]
impl DetectionExplain {
    fn into_detection(self) -> AgentDetection {
        AgentDetection {
            state: self.state,
            skip_state_update: self.skip_state_update,
            visible_idle: self.visible_idle,
            visible_blocker: self.visible_blocker,
            visible_working: self.visible_working,
        }
    }
}

fn detect_loaded_manifest(input: DetectionInput<'_>, loaded: &LoadedManifest) -> AgentDetection {
    let mut region_cache: Vec<(RegionSpec, &str, Option<String>)> = Vec::new();
    for &idx in loaded.priority_order.iter() {
        let compiled_rule = &loaded.compiled_rules[idx];
        let spec = compiled_rule.region;
        let cache_pos = if let Some(pos) = region_cache.iter().position(|(s, _, _)| *s == spec) {
            pos
        } else {
            let text = region_by_spec(input, spec);
            region_cache.push((spec, text, None));
            region_cache.len() - 1
        };
        let (_, region_text, lower_slot) = &mut region_cache[cache_pos];
        let matched = if compiled_rule.uses_contains {
            let lower = lower_slot.get_or_insert_with(|| region_text.to_lowercase());
            compiled_gate_matches(&compiled_rule.gate, region_text, Some(lower.as_str()))
        } else {
            compiled_gate_matches(&compiled_rule.gate, region_text, None)
        };
        if matched {
            let rule = &loaded.manifest.rules[idx];
            let state = rule
                .state
                .map(AgentState::from)
                .unwrap_or(AgentState::Unknown);
            return AgentDetection {
                state,
                skip_state_update: rule.skip_state_update,
                visible_idle: rule.visible_idle && state == AgentState::Idle,
                visible_blocker: rule.visible_blocker && state == AgentState::Blocked,
                visible_working: rule.visible_working && state == AgentState::Working,
            };
        }
    }

    AgentDetection {
        state: AgentState::Idle,
        skip_state_update: false,
        visible_idle: false,
        visible_blocker: false,
        visible_working: false,
    }
}

fn evaluate_loaded_manifest(
    agent: Agent,
    input: DetectionInput<'_>,
    loaded: &LoadedManifest,
    include_update_status: bool,
) -> DetectionExplain {
    let mut matched: Option<(&ManifestRule, String)> = None;
    let mut evaluated_rules = Vec::new();

    for (rule, compiled_rule) in loaded
        .manifest
        .rules
        .iter()
        .zip(loaded.compiled_rules.iter())
    {
        let region_text = region_by_spec(input, compiled_rule.region);
        let matched_rule = compiled_rule_matches(compiled_rule, region_text);
        evaluated_rules.push(EvaluatedRule {
            id: rule.id.clone(),
            priority: rule.priority,
            region: rule.region.clone(),
            evidence: rule_evidence(rule, region_text),
            state: rule
                .state
                .map(AgentState::from)
                .unwrap_or(AgentState::Unknown),
            matched: matched_rule,
        });

        if !matched_rule {
            continue;
        }

        match matched {
            Some((previous, _)) if previous.priority >= rule.priority => {}
            _ => matched = Some((rule, rule.region.clone())),
        }
    }

    let Some((rule, region_name)) = matched else {
        return fallback_explain(
            Some(agent),
            Some((loaded, evaluated_rules)),
            include_update_status,
        );
    };

    let state = rule
        .state
        .map(AgentState::from)
        .unwrap_or(AgentState::Unknown);
    let skipped_update_reason = rule
        .skip_state_update
        .then(|| format!("matched_rule:{}", rule.id));

    let remote_update_status = include_update_status
        .then(|| remote_update_status(agent))
        .flatten();

    DetectionExplain {
        agent: Some(agent_label(agent).to_string()),
        state,
        source: Some(loaded.source.clone()),
        matched_rule: Some(MatchedRule {
            id: rule.id.clone(),
            priority: rule.priority,
            region: region_name,
            state,
        }),
        screen_detection_skipped: false,
        visible_idle: rule.visible_idle && state == AgentState::Idle,
        visible_blocker: rule.visible_blocker && state == AgentState::Blocked,
        visible_working: rule.visible_working && state == AgentState::Working,
        skip_state_update: rule.skip_state_update,
        skipped_update_reason,
        fallback_reason: None,
        evaluated_rules,
        warning: loaded.warning.clone(),
        manifest_version: loaded.manifest.version.as_ref().map(ToString::to_string),
        cached_remote_version: loaded.cached_remote_version.clone(),
        local_override_shadowing_remote: loaded.local_override_shadowing_remote,
        remote_update_status: remote_update_status
            .as_ref()
            .map(|status| status.last_result.clone()),
        remote_update_error: remote_update_status.and_then(|status| status.last_error),
    }
}

fn fallback_explain(
    agent: Option<Agent>,
    context: Option<(&LoadedManifest, Vec<EvaluatedRule>)>,
    include_update_status: bool,
) -> DetectionExplain {
    let (
        source,
        evaluated_rules,
        warning,
        manifest_version,
        cached_remote_version,
        local_override_shadowing_remote,
    ) = context
        .map(|(loaded, evaluated)| {
            (
                Some(loaded.source.clone()),
                evaluated,
                loaded.warning.clone(),
                loaded.manifest.version.as_ref().map(ToString::to_string),
                loaded.cached_remote_version.clone(),
                loaded.local_override_shadowing_remote,
            )
        })
        .unwrap_or((None, Vec::new(), None, None, None, false));
    let known_agent = agent.is_some();
    let remote_update_status = include_update_status
        .then(|| agent.and_then(remote_update_status))
        .flatten();

    DetectionExplain {
        agent: agent.map(|agent| agent_label(agent).to_string()),
        state: if known_agent {
            AgentState::Idle
        } else {
            AgentState::Unknown
        },
        source,
        matched_rule: None,
        screen_detection_skipped: false,
        visible_idle: false,
        visible_blocker: false,
        visible_working: false,
        skip_state_update: false,
        skipped_update_reason: None,
        fallback_reason: known_agent.then(|| DEFAULT_KNOWN_AGENT_IDLE_FALLBACK.to_string()),
        evaluated_rules,
        warning,
        manifest_version,
        cached_remote_version,
        local_override_shadowing_remote,
        remote_update_status: remote_update_status
            .as_ref()
            .map(|status| status.last_result.clone()),
        remote_update_error: remote_update_status.and_then(|status| status.last_error),
    }
}

fn load_manifest(agent: Agent) -> Option<Arc<LoadedManifest>> {
    let lock = manifest_cache();
    {
        let guard = match lock.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard
            .manifests
            .iter()
            .find(|(cached_agent, _)| *cached_agent == agent)
        {
            Some((_, CachedManifest::Loaded(loaded))) => return loaded.as_ref().map(Arc::clone),
            Some((_, CachedManifest::Unloaded)) => {}
            None => return None,
        }
    }
    let loaded = load_manifest_uncached(agent);
    let mut guard = match lock.write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some((_, slot)) = guard
        .manifests
        .iter_mut()
        .find(|(cached_agent, _)| *cached_agent == agent)
    {
        match slot {
            CachedManifest::Loaded(existing) => return existing.as_ref().map(Arc::clone),
            CachedManifest::Unloaded => {
                *slot = CachedManifest::Loaded(loaded.clone());
            }
        }
    }
    loaded
}

fn load_manifest_uncached(agent: Agent) -> Option<Arc<LoadedManifest>> {
    let bundled = bundled_loaded_manifest_arc(agent)?;
    let mut remote = read_remote_manifest(agent, &bundled);
    let cached_remote_version = remote.as_ref().and_then(|loaded| match &loaded.source {
        _ if loaded.cached_remote_version.is_some() => loaded.cached_remote_version.clone(),
        ManifestSource::Remote { version, .. } => Some(version.clone()),
        _ => None,
    });
    let Some(path) = override_path(agent) else {
        return Some(match remote {
            Some(mut loaded) => {
                loaded.cached_remote_version = cached_remote_version;
                Arc::new(loaded)
            }
            None => bundled,
        });
    };
    let local_override_shadowing_remote = path.exists() && cached_remote_version.is_some();
    if let Some(loaded) = remote.as_mut() {
        loaded.cached_remote_version = cached_remote_version.clone();
        loaded.local_override_shadowing_remote = local_override_shadowing_remote;
    }

    if !path.exists() {
        return Some(match remote {
            Some(loaded) => Arc::new(loaded),
            None => bundled,
        });
    }

    match read_override_manifest(&path) {
        Ok((manifest, compiled_rules)) if manifest_matches_agent(&manifest, agent) => {
            Some(Arc::new(loaded_manifest_from_compiled(
                manifest,
                compiled_rules,
                ManifestSource::Override(path),
                None,
                cached_remote_version,
                local_override_shadowing_remote,
            )))
        }
        Ok((manifest, _)) => {
            let mut loaded = remote.unwrap_or_else(|| {
                bundled_with_metadata(
                    &bundled,
                    None,
                    cached_remote_version,
                    local_override_shadowing_remote,
                )
            });
            loaded.warning = Some(format!(
                "ignored override {} because manifest id {} does not match {}",
                path.display(),
                manifest.id,
                agent_label(agent)
            ));
            Some(Arc::new(loaded))
        }
        Err(err) => {
            let mut loaded = remote.unwrap_or_else(|| {
                bundled_with_metadata(
                    &bundled,
                    None,
                    cached_remote_version,
                    local_override_shadowing_remote,
                )
            });
            loaded.warning = Some(format!(
                "ignored override {} because it could not be loaded: {err}",
                path.display()
            ));
            Some(Arc::new(loaded))
        }
    }
}

fn loaded_manifest_from_compiled(
    manifest: AgentManifest,
    compiled_rules: Vec<CompiledRule>,
    source: ManifestSource,
    warning: Option<String>,
    cached_remote_version: Option<String>,
    local_override_shadowing_remote: bool,
) -> LoadedManifest {
    let mut priority_order: Vec<usize> = (0..manifest.rules.len()).collect();
    priority_order.sort_by(|&a, &b| manifest.rules[b].priority.cmp(&manifest.rules[a].priority));
    LoadedManifest {
        manifest,
        compiled_rules: compiled_rules.into(),
        priority_order: priority_order.into(),
        source,
        warning,
        cached_remote_version,
        local_override_shadowing_remote,
    }
}

fn bundled_with_metadata(
    bundled: &Arc<LoadedManifest>,
    warning: Option<String>,
    cached_remote_version: Option<String>,
    local_override_shadowing_remote: bool,
) -> LoadedManifest {
    let mut loaded = (**bundled).clone();
    loaded.warning = warning;
    loaded.cached_remote_version = cached_remote_version;
    loaded.local_override_shadowing_remote = local_override_shadowing_remote;
    loaded
}

fn bundled_loaded_manifest_arc(agent: Agent) -> Option<Arc<LoadedManifest>> {
    let slot = Agent::SCREEN_MANIFEST_AGENTS
        .iter()
        .position(|candidate| *candidate == agent)?;
    BUNDLED_MANIFEST_CACHE[slot]
        .get_or_init(|| {
            let id = agent_label(agent);
            let (_, content) = BUNDLED_MANIFESTS
                .iter()
                .find(|(manifest_id, _)| *manifest_id == id)?;
            let (manifest, compiled_rules) = parse_and_compile_manifest(content)
                .unwrap_or_else(|err| panic!("bundled {id} manifest is invalid: {err}"));
            Some(Arc::new(loaded_manifest_from_compiled(
                manifest,
                compiled_rules,
                ManifestSource::Bundled,
                None,
                None,
                false,
            )))
        })
        .as_ref()
        .map(Arc::clone)
}

#[cfg(test)]
fn bundled_manifest(agent: Agent) -> Option<AgentManifest> {
    bundled_loaded_manifest_arc(agent).map(|loaded| loaded.manifest.clone())
}

fn read_override_manifest(path: &Path) -> Result<(AgentManifest, Vec<CompiledRule>), String> {
    let content = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    parse_and_compile_manifest(&content)
}

fn read_remote_manifest(agent: Agent, bundled: &Arc<LoadedManifest>) -> Option<LoadedManifest> {
    let path = super::manifest_update::remote_manifest_path(agent);
    if !path.exists() {
        return None;
    }
    match std::fs::read_to_string(&path)
        .map_err(|err| err.to_string())
        .and_then(|content| parse_remote_manifest_for_agent(agent, &content))
    {
        Ok(parsed) => {
            let version = parsed.version.to_string();
            if let Some(bundled_version) = bundled
                .manifest
                .version
                .as_ref()
                .filter(|version| &parsed.version < *version)
            {
                return Some(bundled_with_metadata(
                    bundled,
                    Some(format!(
                        "ignored remote manifest {} because cached version {} is older than bundled {bundled_version}",
                        path.display(),
                        parsed.version
                    )),
                    Some(version),
                    false,
                ));
            }
            Some(loaded_manifest_from_compiled(
                parsed.manifest,
                parsed.compiled_rules,
                ManifestSource::Remote { path, version },
                None,
                None,
                false,
            ))
        }
        Err(err) => Some(bundled_with_metadata(
            bundled,
            Some(format!(
                "ignored remote manifest {} because it could not be loaded: {err}",
                path.display()
            )),
            None,
            false,
        )),
    }
}

pub fn agent_state_label(state: AgentState) -> &'static str {
    match state {
        AgentState::Idle => "idle",
        AgentState::Working => "working",
        AgentState::Blocked => "blocked",
        AgentState::Unknown => "unknown",
    }
}

pub fn explain_to_json_value(explain: &DetectionExplain) -> serde_json::Value {
    let matched_rule = explain.matched_rule.as_ref().map(|rule| {
        serde_json::json!({
            "id": rule.id,
            "priority": rule.priority,
            "region": rule.region,
            "state": agent_state_label(rule.state),
        })
    });
    let evaluated_rules: Vec<_> = explain
        .evaluated_rules
        .iter()
        .map(|rule| {
            serde_json::json!({
                "id": rule.id,
                "priority": rule.priority,
                "region": rule.region,
                "state": agent_state_label(rule.state),
                "matched": rule.matched,
                "evidence": {
                    "contains": &rule.evidence.contains,
                    "regex": &rule.evidence.regex,
                    "line_regex": &rule.evidence.line_regex,
                    "all_count": rule.evidence.all_count,
                    "any_count": rule.evidence.any_count,
                    "not_count": rule.evidence.not_count,
                    "region_bytes": rule.evidence.region_bytes,
                    "region_preview": &rule.evidence.region_preview,
                },
            })
        })
        .collect();

    serde_json::json!({
        "agent": explain.agent,
        "state": agent_state_label(explain.state),
        "manifest_source": explain.source.as_ref().map(|source| source.label()),
        "manifest_version": &explain.manifest_version,
        "cached_remote_version": &explain.cached_remote_version,
        "local_override_shadowing_remote": explain.local_override_shadowing_remote,
        "remote_update_status": &explain.remote_update_status,
        "remote_update_error": &explain.remote_update_error,
        "matched_rule": matched_rule,
        "visible_idle": explain.visible_idle,
        "visible_blocker": explain.visible_blocker,
        "visible_working": explain.visible_working,
        "screen_detection_skipped": explain.screen_detection_skipped,
        "skip_state_update": explain.skip_state_update,
        "skipped_update_reason": explain.skipped_update_reason,
        "fallback_reason": explain.fallback_reason,
        "warning": explain.warning,
        "evaluated_rules": evaluated_rules,
    })
}

pub(crate) struct ParsedRemoteManifest {
    pub(crate) manifest: AgentManifest,
    pub(crate) version: ManifestVersion,
    compiled_rules: Vec<CompiledRule>,
}

fn parse_and_compile_manifest(content: &str) -> Result<(AgentManifest, Vec<CompiledRule>), String> {
    let manifest = toml::from_str::<AgentManifest>(content).map_err(|err| err.to_string())?;
    let compiled_rules = validate_and_compile_manifest(&manifest)?;
    Ok((manifest, compiled_rules))
}

#[cfg(test)]
pub(crate) fn parse_manifest(content: &str) -> Result<AgentManifest, String> {
    parse_and_compile_manifest(content).map(|(manifest, _)| manifest)
}

pub(crate) fn parse_remote_manifest_for_agent(
    agent: Agent,
    content: &str,
) -> Result<ParsedRemoteManifest, String> {
    let (manifest, compiled_rules) = parse_and_compile_manifest(content)?;
    if !manifest_matches_agent(&manifest, agent) {
        return Err(format!(
            "manifest id {} does not match {}",
            manifest.id,
            agent_label(agent)
        ));
    }
    let version = manifest
        .version
        .clone()
        .ok_or("remote manifest must include version")?;
    let min_engine_version = manifest
        .min_engine_version
        .ok_or("remote manifest must include min_engine_version")?;
    if min_engine_version > super::manifest_update::MANIFEST_ENGINE_VERSION {
        return Err(format!(
            "manifest requires engine {min_engine_version}, current engine is {}",
            super::manifest_update::MANIFEST_ENGINE_VERSION
        ));
    }
    Ok(ParsedRemoteManifest {
        manifest,
        version,
        compiled_rules,
    })
}

fn validate_and_compile_manifest(manifest: &AgentManifest) -> Result<Vec<CompiledRule>, String> {
    if manifest.rules.is_empty() {
        return Err("manifest must contain at least one rule".to_string());
    }
    if manifest.rules.len() > MAX_RULES_PER_MANIFEST {
        return Err(format!(
            "manifest contains {} rules, max is {MAX_RULES_PER_MANIFEST}",
            manifest.rules.len()
        ));
    }

    let mut complexity = ManifestComplexity::default();
    let mut compiled_rules = Vec::with_capacity(manifest.rules.len());
    for rule in &manifest.rules {
        if rule.id.trim().is_empty() {
            return Err("manifest rule id must not be empty".to_string());
        }
        if rule.skip_state_update {
            if rule.state != Some(ManifestState::Unknown) {
                return Err(format!(
                    "rule {} uses skip_state_update without state = \"unknown\"",
                    rule.id
                ));
            }
            if rule.visible_idle || rule.visible_blocker || rule.visible_working {
                return Err(format!(
                    "rule {} uses skip_state_update with visible state evidence",
                    rule.id
                ));
            }
        }
        validate_region_name(&rule.region)
            .map_err(|err| format!("rule {} uses invalid region: {err}", rule.id))?;
        if rule.region.trim().starts_with("top_non_empty_lines(")
            && manifest
                .min_engine_version
                .is_some_and(|version| version < TOP_NON_EMPTY_LINES_ENGINE_VERSION)
        {
            return Err(format!(
                "rule {} uses top_non_empty_lines but min_engine_version is below {}",
                rule.id, TOP_NON_EMPTY_LINES_ENGINE_VERSION
            ));
        }
        let gate =
            validate_and_compile_gate(GateParts::from_rule(rule), "rule", 0, &mut complexity)
                .map_err(|err| format!("rule {} has invalid matcher gates: {err}", rule.id))?;
        let uses_contains = gate_uses_contains(&gate);
        compiled_rules.push(CompiledRule {
            gate,
            region: parse_region_spec(&rule.region),
            uses_contains,
        });
    }

    Ok(compiled_rules)
}

#[derive(Default)]
struct ManifestComplexity {
    total_gates: usize,
    total_matchers: usize,
}

#[derive(Clone, Copy)]
struct GateParts<'a> {
    all: &'a [ManifestGate],
    any: &'a [ManifestGate],
    not_gate: &'a [ManifestGate],
    contains: &'a [String],
    regex: &'a [String],
    line_regex: &'a [String],
}

impl<'a> GateParts<'a> {
    fn from_rule(rule: &'a ManifestRule) -> Self {
        Self {
            all: &rule.all,
            any: &rule.any,
            not_gate: &rule.not_gate,
            contains: &rule.contains,
            regex: &rule.regex,
            line_regex: &rule.line_regex,
        }
    }

    fn from_gate(gate: &'a ManifestGate) -> Self {
        Self {
            all: &gate.all,
            any: &gate.any,
            not_gate: &gate.not_gate,
            contains: &gate.contains,
            regex: &gate.regex,
            line_regex: &gate.line_regex,
        }
    }

    fn has_positive_matcher(&self) -> bool {
        !self.contains.is_empty()
            || !self.regex.is_empty()
            || !self.line_regex.is_empty()
            || !self.all.is_empty()
            || !self.any.is_empty()
    }

    fn has_any_matcher(&self) -> bool {
        self.has_positive_matcher() || !self.not_gate.is_empty()
    }
}

fn validate_and_compile_gate(
    gate: GateParts<'_>,
    context: &str,
    depth: usize,
    complexity: &mut ManifestComplexity,
) -> Result<CompiledGate, String> {
    if depth > MAX_GATE_DEPTH {
        return Err(format!("{context} exceeds max gate depth {MAX_GATE_DEPTH}"));
    }
    complexity.total_gates += 1;
    if complexity.total_gates > MAX_TOTAL_GATES {
        return Err(format!("manifest exceeds max gate count {MAX_TOTAL_GATES}"));
    }
    validate_matcher_limits(gate, context, complexity)?;
    if !gate.has_positive_matcher() {
        return Err(format!("{context} must contain a positive matcher"));
    }
    let regex = compile_regex_patterns(gate.regex, context, "regex")?;
    let line_regex = compile_regex_patterns(gate.line_regex, context, "line_regex")?;
    let all = gate
        .all
        .iter()
        .map(|nested| {
            validate_and_compile_gate(
                GateParts::from_gate(nested),
                "all gate",
                depth + 1,
                complexity,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let any = gate
        .any
        .iter()
        .map(|nested| {
            validate_and_compile_gate(
                GateParts::from_gate(nested),
                "any gate",
                depth + 1,
                complexity,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let not_gate = gate
        .not_gate
        .iter()
        .map(|nested| {
            let parts = GateParts::from_gate(nested);
            if !parts.has_any_matcher() {
                return Err(format!("{context} contains an empty not gate"));
            }
            validate_and_compile_not_gate(parts, depth + 1, complexity)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let contains = gate
        .contains
        .iter()
        .map(|needle| needle.to_lowercase())
        .collect();
    Ok(CompiledGate {
        all,
        any,
        not_gate,
        contains,
        regex,
        line_regex,
    })
}

fn validate_and_compile_not_gate(
    gate: GateParts<'_>,
    depth: usize,
    complexity: &mut ManifestComplexity,
) -> Result<CompiledGate, String> {
    if depth > MAX_GATE_DEPTH {
        return Err(format!("not gate exceeds max gate depth {MAX_GATE_DEPTH}"));
    }
    complexity.total_gates += 1;
    if complexity.total_gates > MAX_TOTAL_GATES {
        return Err(format!("manifest exceeds max gate count {MAX_TOTAL_GATES}"));
    }
    validate_matcher_limits(gate, "not gate", complexity)?;
    if !gate.has_any_matcher() {
        return Err("not gate must contain a matcher".to_string());
    }
    let regex = compile_regex_patterns(gate.regex, "not gate", "regex")?;
    let line_regex = compile_regex_patterns(gate.line_regex, "not gate", "line_regex")?;
    let all = gate
        .all
        .iter()
        .map(|nested| {
            validate_and_compile_gate(
                GateParts::from_gate(nested),
                "not all gate",
                depth + 1,
                complexity,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let any = gate
        .any
        .iter()
        .map(|nested| {
            validate_and_compile_gate(
                GateParts::from_gate(nested),
                "not any gate",
                depth + 1,
                complexity,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let not_gate = gate
        .not_gate
        .iter()
        .map(|nested| {
            validate_and_compile_not_gate(GateParts::from_gate(nested), depth + 1, complexity)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let contains = gate
        .contains
        .iter()
        .map(|needle| needle.to_lowercase())
        .collect();
    Ok(CompiledGate {
        all,
        any,
        not_gate,
        contains,
        regex,
        line_regex,
    })
}

fn validate_matcher_limits(
    gate: GateParts<'_>,
    context: &str,
    complexity: &mut ManifestComplexity,
) -> Result<(), String> {
    let matcher_count = gate.contains.len() + gate.regex.len() + gate.line_regex.len();
    if matcher_count > MAX_MATCHERS_PER_GATE {
        return Err(format!(
            "{context} has {matcher_count} direct matchers, max is {MAX_MATCHERS_PER_GATE}"
        ));
    }
    complexity.total_matchers += matcher_count;
    if complexity.total_matchers > MAX_TOTAL_MATCHERS {
        return Err(format!(
            "manifest exceeds max matcher count {MAX_TOTAL_MATCHERS}"
        ));
    }
    for value in gate
        .contains
        .iter()
        .chain(gate.regex.iter())
        .chain(gate.line_regex.iter())
    {
        if value.chars().count() > MAX_MATCHER_CHARS {
            return Err(format!(
                "{context} matcher exceeds max length {MAX_MATCHER_CHARS}"
            ));
        }
    }
    Ok(())
}

fn compile_regex_patterns(
    patterns: &[String],
    context: &str,
    field: &str,
) -> Result<Vec<Regex>, String> {
    patterns
        .iter()
        .map(|pattern| {
            Regex::new(pattern).map_err(|err| {
                format!("{context} contains invalid {field} pattern {pattern:?}: {err}")
            })
        })
        .collect()
}

fn validate_region_name(spec: &str) -> Result<(), String> {
    let trimmed = spec.trim();
    match trimmed {
        "whole_recent"
        | "after_last_prompt_marker"
        | "before_current_prompt_marker"
        | "whole_recent_without_current_prompt_marker"
        | "current_prompt_block_marker"
        | "after_current_prompt_block_marker"
        | "prompt_box_body"
        | "above_prompt_box"
        | "last_non_empty_above_prompt_box"
        | "after_last_horizontal_rule"
        | "osc_title"
        | "osc_progress" => Ok(()),
        _ if region_count(trimmed, "bottom_lines").is_some()
            || region_count(trimmed, "bottom_non_empty_lines").is_some()
            || top_region_count(trimmed).is_some() =>
        {
            Ok(())
        }
        _ => Err(trimmed.to_string()),
    }
}

fn override_path(agent: Agent) -> Option<PathBuf> {
    Some(
        crate::config::config_dir()
            .join("agent-detection")
            .join(format!("{}.toml", agent_label(agent))),
    )
}

fn remote_update_status(agent: Agent) -> Option<super::manifest_update::AgentRemoteStatus> {
    super::manifest_update::load_status().agent_status(agent)
}

fn manifest_matches_agent(manifest: &AgentManifest, agent: Agent) -> bool {
    let id = agent_label(agent);
    manifest.id == id
        || manifest.aliases.iter().any(|alias| alias == id)
        || parse_agent_label(&manifest.id) == Some(agent)
        || manifest
            .aliases
            .iter()
            .any(|alias| parse_agent_label(alias) == Some(agent))
}

fn gate_uses_contains(gate: &CompiledGate) -> bool {
    !gate.contains.is_empty()
        || gate.all.iter().any(gate_uses_contains)
        || gate.any.iter().any(gate_uses_contains)
        || gate.not_gate.iter().any(gate_uses_contains)
}

fn compiled_rule_matches(rule: &CompiledRule, text: &str) -> bool {
    if rule.uses_contains {
        let lower_text = text.to_lowercase();
        compiled_gate_matches(&rule.gate, text, Some(&lower_text))
    } else {
        compiled_gate_matches(&rule.gate, text, None)
    }
}

fn rule_evidence(rule: &ManifestRule, region_text: &str) -> RuleEvidence {
    RuleEvidence {
        contains: rule.contains.clone(),
        regex: rule.regex.clone(),
        line_regex: rule.line_regex.clone(),
        all_count: rule.all.len(),
        any_count: rule.any.len(),
        not_count: rule.not_gate.len(),
        region_bytes: region_text.len(),
        region_preview: bounded_preview(region_text),
    }
}

fn bounded_preview(text: &str) -> String {
    const MAX_CHARS: usize = 240;
    let mut preview: String = text.chars().take(MAX_CHARS).collect();
    if text.chars().count() > MAX_CHARS {
        preview.push_str("...");
    }
    preview
}

fn compiled_gate_matches(gate: &CompiledGate, text: &str, lower_text: Option<&str>) -> bool {
    if !gate.contains.is_empty() {
        let lower = lower_text.unwrap_or(text);
        if !gate.contains.iter().all(|needle| lower.contains(needle)) {
            return false;
        }
    }

    if !gate.regex.iter().all(|regex| regex.is_match(text)) {
        return false;
    }

    if !gate
        .line_regex
        .iter()
        .all(|regex| text.lines().any(|line| regex.is_match(line)))
    {
        return false;
    }

    if !gate
        .all
        .iter()
        .all(|nested| compiled_gate_matches(nested, text, lower_text))
    {
        return false;
    }

    if !gate.any.is_empty()
        && !gate
            .any
            .iter()
            .any(|nested| compiled_gate_matches(nested, text, lower_text))
    {
        return false;
    }

    if gate
        .not_gate
        .iter()
        .any(|nested| compiled_gate_matches(nested, text, lower_text))
    {
        return false;
    }

    true
}

fn parse_region_spec(spec: &str) -> RegionSpec {
    let trimmed = spec.trim();
    match trimmed {
        "osc_title" => RegionSpec::OscTitle,
        "osc_progress" => RegionSpec::OscProgress,
        "whole_recent" => RegionSpec::WholeRecent,
        "after_last_prompt_marker" => RegionSpec::AfterLastPromptMarker,
        "before_current_prompt_marker" => RegionSpec::BeforeCurrentPromptMarker,
        "whole_recent_without_current_prompt_marker" => {
            RegionSpec::WholeRecentWithoutCurrentPromptMarker
        }
        "current_prompt_block_marker" => RegionSpec::CurrentPromptBlockMarker,
        "after_current_prompt_block_marker" => RegionSpec::AfterCurrentPromptBlockMarker,
        "prompt_box_body" => RegionSpec::PromptBoxBody,
        "above_prompt_box" => RegionSpec::AbovePromptBox,
        "last_non_empty_above_prompt_box" => RegionSpec::LastNonEmptyAbovePromptBox,
        "after_last_horizontal_rule" => RegionSpec::AfterLastHorizontalRule,
        _ => {
            if let Some(count) = region_count(trimmed, "bottom_lines") {
                return RegionSpec::BottomLines(count);
            }
            if let Some(count) = region_count(trimmed, "bottom_non_empty_lines") {
                return RegionSpec::BottomNonEmptyLines(count);
            }
            if let Some(count) = top_region_count(trimmed) {
                return RegionSpec::TopNonEmptyLines(count);
            }
            RegionSpec::Unknown
        }
    }
}

#[cfg(test)]
fn region<'a>(input: DetectionInput<'a>, spec: &str) -> &'a str {
    region_by_spec(input, parse_region_spec(spec))
}

fn region_by_spec<'a>(input: DetectionInput<'a>, spec: RegionSpec) -> &'a str {
    let content = input.screen;
    match spec {
        RegionSpec::OscTitle => input.osc_title,
        RegionSpec::OscProgress => input.osc_progress,
        RegionSpec::WholeRecent => content,
        RegionSpec::AfterLastPromptMarker => after_last_prompt_marker(content),
        RegionSpec::BeforeCurrentPromptMarker => before_current_prompt_marker(content),
        RegionSpec::WholeRecentWithoutCurrentPromptMarker => {
            whole_recent_without_current_prompt_marker(content)
        }
        RegionSpec::CurrentPromptBlockMarker => current_prompt_block_marker(content).unwrap_or(""),
        RegionSpec::AfterCurrentPromptBlockMarker => {
            after_current_prompt_block_marker(content).unwrap_or("")
        }
        RegionSpec::PromptBoxBody => prompt_box_body(content).unwrap_or(""),
        RegionSpec::AbovePromptBox => above_prompt_box(content),
        RegionSpec::LastNonEmptyAbovePromptBox => last_non_empty_line(above_prompt_box(content)),
        RegionSpec::AfterLastHorizontalRule => after_last_horizontal_rule(content),
        RegionSpec::BottomLines(count) => bottom_lines(content, count),
        RegionSpec::BottomNonEmptyLines(count) => bottom_non_empty_lines(content, count),
        RegionSpec::TopNonEmptyLines(count) => top_non_empty_lines(content, count),
        RegionSpec::Unknown => "",
    }
}

fn region_count(spec: &str, name: &str) -> Option<usize> {
    spec.strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('('))
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|count| count.parse::<usize>().ok())
}

const TOP_NON_EMPTY_LINES_ENGINE_VERSION: u32 = 3;
const MAX_TOP_REGION_LINE_COUNT: usize = u16::MAX as usize;

fn top_region_count(spec: &str) -> Option<usize> {
    let count = spec
        .strip_prefix("top_non_empty_lines")?
        .strip_prefix('(')?
        .strip_suffix(')')?;
    if count.starts_with('0') || !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    count
        .parse::<usize>()
        .ok()
        .filter(|count| *count <= MAX_TOP_REGION_LINE_COUNT)
}

fn bottom_lines(content: &str, count: usize) -> &str {
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(count);
    slice_from_line_index(content, &lines, start)
}

fn bottom_non_empty_lines(content: &str, count: usize) -> &str {
    let lines: Vec<&str> = content.lines().collect();
    let Some(start_index) = lines
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, line)| !line.trim().is_empty())
        .take(count)
        .last()
        .map(|(index, _)| index)
    else {
        return "";
    };
    slice_from_line_index(content, &lines, start_index)
}

fn top_non_empty_lines(content: &str, count: usize) -> &str {
    let lines: Vec<&str> = content.lines().collect();
    let Some(end_index) = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .take(count)
        .last()
        .map(|(index, _)| index)
    else {
        return "";
    };
    let byte_offset = line_start_offset(content, &lines, end_index + 1);
    &content[..byte_offset]
}

fn after_last_prompt_marker(content: &str) -> &str {
    let lines: Vec<&str> = content.lines().collect();
    let Some(index) = lines.iter().rposition(|line| codex_prompt_line(line)) else {
        return content;
    };
    slice_from_line_index(content, &lines, index + 1)
}

fn before_current_prompt_marker(content: &str) -> &str {
    let lines: Vec<&str> = content.lines().collect();
    let Some(index) = current_codex_prompt_index(&lines) else {
        return content;
    };
    let byte_offset = lines[..index]
        .iter()
        .map(|line| line.len() + 1)
        .sum::<usize>();
    &content[..byte_offset.min(content.len())]
}

fn whole_recent_without_current_prompt_marker(content: &str) -> &str {
    let lines: Vec<&str> = content.lines().collect();
    if current_codex_prompt_index(&lines).is_some() {
        ""
    } else {
        content
    }
}

fn current_prompt_block_marker(content: &str) -> Option<&str> {
    let lines: Vec<&str> = content.lines().collect();
    let prompt_index = current_codex_prompt_index(&lines)?;
    lines[..prompt_index]
        .iter()
        .rev()
        .find(|line| codex_block_marker_line(line))
        .copied()
}

fn after_current_prompt_block_marker(content: &str) -> Option<&str> {
    let lines: Vec<&str> = content.lines().collect();
    let prompt_index = current_codex_prompt_index(&lines)?;
    let block_index = lines[..prompt_index]
        .iter()
        .rposition(|line| codex_block_marker_line(line))?;
    Some(slice_from_line_index(content, &lines, block_index))
}

fn current_codex_prompt_index(lines: &[&str]) -> Option<usize> {
    let prompt_index = lines.iter().rposition(|line| codex_prompt_line(line))?;
    if lines[prompt_index + 1..]
        .iter()
        .any(|line| codex_block_marker_line(line))
    {
        return None;
    }
    Some(prompt_index)
}

fn codex_prompt_line(line: &str) -> bool {
    line == "›" || line.starts_with("› ")
}

fn codex_block_marker_line(line: &str) -> bool {
    line.starts_with('•') || line.starts_with('■') || line.starts_with('✗') || line.starts_with('✓')
}

fn prompt_box_body(content: &str) -> Option<&str> {
    let lines: Vec<&str> = content.lines().collect();
    let top = prompt_box_top_border_index(&lines)?;
    let start = line_start_offset(content, &lines, top + 1);
    let end_index = lines[top + 1..]
        .iter()
        .position(|line| is_horizontal_rule(line))
        .map(|relative| top + 1 + relative)
        .unwrap_or(lines.len());
    let end = line_start_offset(content, &lines, end_index);
    Some(&content[start.min(content.len())..end.min(content.len())])
}

fn above_prompt_box(content: &str) -> &str {
    let lines: Vec<&str> = content.lines().collect();
    let Some(top) = prompt_box_top_border_index(&lines) else {
        return content;
    };
    let end = line_start_offset(content, &lines, top);
    &content[..end.min(content.len())]
}

fn after_last_horizontal_rule(content: &str) -> &str {
    let mut last_rule_end = 0usize;
    let mut offset = 0usize;
    for line in content.lines() {
        let next_offset = offset + line.len() + 1;
        if is_horizontal_rule(line) {
            last_rule_end = next_offset.min(content.len());
        }
        offset = next_offset;
    }
    &content[last_rule_end..]
}

fn last_non_empty_line(content: &str) -> &str {
    content
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
}

fn prompt_box_top_border_index(lines: &[&str]) -> Option<usize> {
    let mut border_count = 0;
    for index in (0..lines.len()).rev() {
        if is_horizontal_rule(lines[index]) {
            border_count += 1;
            if border_count == 2 {
                return Some(index);
            }
        }
    }
    None
}

fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }

    let rule_chars = trimmed.chars().take_while(|&ch| ch == '─').count();
    if rule_chars == 0 {
        return false;
    }

    let rule_bytes = trimmed
        .char_indices()
        .nth(rule_chars)
        .map(|(index, _)| index)
        .unwrap_or(trimmed.len());
    let suffix = trimmed[rule_bytes..].trim_start();

    suffix.is_empty() || rule_chars >= 3
}

fn slice_from_line_index<'a>(content: &'a str, lines: &[&str], index: usize) -> &'a str {
    let byte_offset = line_start_offset(content, lines, index);
    &content[byte_offset.min(content.len())..]
}

fn line_start_offset(content: &str, lines: &[&str], index: usize) -> usize {
    lines[..index.min(lines.len())]
        .iter()
        .map(|line| line.len() + 1)
        .sum::<usize>()
        .min(content.len())
}

#[cfg(test)]
mod tests;
