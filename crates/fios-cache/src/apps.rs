//! `apps`: list, explain, store and clear stored apps; and the cache
//! arguments `run` and `shot` take (Swift's MCPTools+Apps.swift).

use fios_core::FiosError;
use fios_core::units::parse_duration;
use fios_inspect::fingerprint::{self, FingerprintDiff, FingerprintOptions, Kind};
use serde::Serialize;

use crate::build::AppCacheRequest;
use crate::store::{self, CachedApp, absolute, iso};

/// One stored app in `apps --json`.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppsEntry {
    pub fingerprint: String,
    /// expo (native inputs only) or files (every file).
    pub kind: String,
    #[serde(rename = "projectID")]
    pub project_id: String,
    pub project_name: String,
    pub configuration: String,
    pub variant: Option<String>,
    pub bundle_identifier: String,
    pub app_name: String,
    /// Path of the stored .app.
    pub app: String,
    pub architectures: Vec<String>,
    pub xcode_version: String,
    /// ISO 8601.
    pub built_at: String,
    pub stored_at: String,
    pub last_used_at: String,
    pub size_bytes: i64,
    pub build_seconds: Option<f64>,
}

impl AppsEntry {
    pub fn new(m: &CachedApp) -> Self {
        Self {
            fingerprint: m.fingerprint.clone(),
            kind: m.kind.as_str().into(),
            project_id: m.project_id.clone(),
            project_name: m.project_name.clone(),
            configuration: m.configuration.clone(),
            variant: m.variant.clone(),
            bundle_identifier: m.bundle_identifier.clone(),
            app_name: m.app_name.clone(),
            app: store::app_path(m).to_string_lossy().into_owned(),
            architectures: m.architectures.clone(),
            xcode_version: m.xcode_version.clone(),
            built_at: iso(&m.built_at),
            stored_at: iso(&m.stored_at),
            last_used_at: iso(&m.last_used_at),
            size_bytes: m.size_bytes,
            build_seconds: m.build_seconds,
        }
    }
}

/// `apps --json`.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppsOutput {
    pub schema_version: i64,
    pub action: String,
    /// The cache folder.
    pub folder: String,
    /// list: stored apps, most recently used first. add: the stored app.
    /// clear: what was removed.
    pub apps: Vec<AppsEntry>,
    pub total_bytes: i64,
    pub max_bytes: i64,
    /// why: the comparison.
    pub why: Option<WhyResult>,
    pub message: String,
}

impl AppsOutput {
    pub fn new(action: &str, apps: &[CachedApp], why: Option<WhyResult>, message: impl Into<String>) -> Self {
        Self {
            schema_version: fios_core::SCHEMA_VERSION,
            action: action.into(),
            folder: crate::folder().to_string_lossy().into_owned(),
            apps: apps.iter().map(AppsEntry::new).collect(),
            total_bytes: store::list().iter().map(|m| m.size_bytes).sum(),
            max_bytes: crate::max_bytes(),
            why,
            message: message.into(),
        }
    }
}

/// `fast-ios apps why <project>`: why the project hits or misses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhyResult {
    pub fingerprint: String,
    pub kind: String,
    pub hit: bool,
    /// The stored app compared with: the same project, the same
    /// configuration, most recently used. null when none is stored.
    pub compared_with: Option<String>,
    pub changed: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub message: String,
}

/// Explains hits and misses (Swift's `AppsWhy`).
pub struct AppsWhy;

impl AppsWhy {
    pub async fn explain(folder: &str, options: &FingerprintOptions) -> Result<WhyResult, FiosError> {
        let fp = fingerprint::compute(folder, options).await?;
        let what =
            if fp.kind == Kind::Expo { "native inputs (@expo/fingerprint)" } else { "every file in the repository" };
        let kind = fp.kind.as_str().to_string();
        let all = store::list();
        if let Some(hit) = all.iter().find(|m| m.fingerprint == fp.hash) {
            return Ok(WhyResult {
                fingerprint: fp.hash.clone(),
                kind,
                hit: true,
                compared_with: Some(hit.fingerprint.clone()),
                changed: vec![],
                added: vec![],
                removed: vec![],
                message: format!(
                    "Hit: {} matches {}, built {}. `fast-ios run` here reuses it. Keyed by {what}.",
                    fp.short(),
                    hit.app_name,
                    store::ago(&hit.built_at)
                ),
            });
        }
        let same: Vec<&CachedApp> = all.iter().filter(|m| m.project_id == fp.project_id).collect();
        let Some(other) = same.iter().find(|m| m.configuration == fp.configuration).or(same.first()) else {
            return Ok(WhyResult {
                fingerprint: fp.hash.clone(),
                kind,
                hit: false,
                compared_with: None,
                changed: vec![],
                added: vec![],
                removed: vec![],
                message: format!(
                    "Miss: nothing is stored for this project yet (fingerprint {}, keyed by {what}). Store a build with `fast-ios apps add <app> --project {folder}`, or run with --build.",
                    fp.short()
                ),
            });
        };
        let d = FingerprintDiff::new(&other.inputs, &fp.inputs);
        let names: Vec<&String> = d.changed.iter().chain(&d.added).chain(&d.removed).collect();
        let mut list = names.iter().take(8).map(|n| Self::plain(n)).collect::<Vec<_>>().join(", ");
        if names.len() > 8 {
            list += &format!(", and {} more", names.len() - 8);
        }
        let message = format!(
            "Miss: {} differs from the stored {} ({}, built {}) in {} input{}: {list}.",
            fp.short(),
            other.app_name,
            &other.fingerprint[..other.fingerprint.len().min(12)],
            store::ago(&other.built_at),
            names.len(),
            if names.len() == 1 { "" } else { "s" }
        );
        Ok(WhyResult {
            fingerprint: fp.hash.clone(),
            kind,
            hit: false,
            compared_with: Some(other.fingerprint.clone()),
            changed: d.changed.clone(),
            added: d.added.clone(),
            removed: d.removed.clone(),
            message,
        })
    }

    /// "file:ios/Podfile.lock" -> "ios/Podfile.lock"; "xcode" -> "Xcode version".
    pub fn plain(input: &str) -> String {
        match input {
            "xcode" => "Xcode version".into(),
            "configuration" => "configuration".into(),
            "arch" => "Mac architecture".into(),
            "variant" => "variant".into(),
            "kind" => "fingerprint kind".into(),
            "schema" => "fast-ios fingerprint rules".into(),
            "expo:hash" => "the whole Expo fingerprint".into(),
            _ => ["file:", "expo:", "env:"].iter().find_map(|p| input.strip_prefix(p)).unwrap_or(input).to_string(),
        }
    }
}

/// The `apps` tool's arguments.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppsInput {
    /// list (default), why, add or clear.
    pub action: Option<String>,
    /// why: the project folder. add: the built .app. clear: a fingerprint or
    /// its first characters (None clears all).
    pub target: Option<String>,
    /// add: the project folder the app was built from.
    pub project: Option<String>,
    pub configuration: Option<String>,
    pub variant: Option<String>,
    /// add: how long the build took.
    pub build_seconds: Option<f64>,
}

fn current_folder() -> String {
    std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| ".".into())
}

/// `apps`.
pub async fn apps(a: &AppsInput) -> Result<AppsOutput, FiosError> {
    let action = a.action.as_deref().unwrap_or("list");
    match action {
        "list" => {
            let all = store::list();
            let message = if all.is_empty() {
                "No stored apps. Store one with `fast-ios apps add <app> --project <folder>`, or run with --build."
                    .to_string()
            } else {
                format!("{} stored app{}.", all.len(), if all.len() == 1 { "" } else { "s" })
            };
            Ok(AppsOutput::new(action, &all, None, message))
        }
        "why" => {
            let folder = a.target.clone().unwrap_or_else(current_folder);
            let o = FingerprintOptions {
                configuration: a.configuration.clone().unwrap_or_else(|| "Debug".into()),
                variant: a.variant.clone(),
                ..Default::default()
            };
            let why = AppsWhy::explain(&folder, &o).await?;
            let message = why.message.clone();
            Ok(AppsOutput::new(action, &[], Some(why), message))
        }
        "add" => {
            let Some(target) = &a.target else {
                return Err(FiosError::invalid(
                    "`fast-ios apps add` needs the built .app: `fast-ios apps add <app> --project <folder>`. Nothing was stored.",
                ));
            };
            let app = fios_inspect::locate_app(target)?;
            let project = a.project.clone().unwrap_or_else(current_folder);
            let Some(configuration) =
                a.configuration.clone().or_else(|| store::configuration_from_path(&app.to_string_lossy()))
            else {
                let name = app.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                return Err(FiosError::invalid(format!(
                    "fast-ios cannot tell the configuration of {name} from its folder. Pass --configuration Debug (or the one it was built with). Nothing was stored."
                )));
            };
            let o = FingerprintOptions { configuration, variant: a.variant.clone(), ..Default::default() };
            let fp = fingerprint::compute(&project, &o).await?;
            let name = absolute(&project).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let stored = store::add(&app, &fp, &name, a.variant.as_deref(), a.build_seconds)?;
            let what = if fp.kind == Kind::Expo { "native code" } else { "source files" };
            let message = format!(
                "Stored {} as {}. `fast-ios run` in any worktree of this project with the same {what} now reuses it.",
                stored.app_name,
                fp.short()
            );
            Ok(AppsOutput::new(action, &[stored], None, message))
        }
        "clear" => {
            let removed = store::clear(a.target.as_deref())?;
            let message = if removed.is_empty() {
                "Nothing was stored.".to_string()
            } else {
                format!("Removed {} stored app{}.", removed.len(), if removed.len() == 1 { "" } else { "s" })
            };
            Ok(AppsOutput::new(action, &removed, None, message))
        }
        other => Err(FiosError::invalid(format!(
            "apps takes list, why, add or clear; got {other}. Nothing was changed. See `fast-ios apps --help`."
        ))),
    }
}

/// The app cache arguments of `run` and `shot`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CacheInput {
    /// Shell command that builds the simulator app on a miss.
    pub build: Option<String>,
    /// Where the build writes the .app, relative to the project folder.
    pub built_app: Option<String>,
    /// Build configuration, part of the fingerprint. Default Debug.
    pub configuration: Option<String>,
    /// Free text added to the fingerprint.
    pub variant: Option<String>,
    /// How long to wait for another agent's build, "20m" (the default).
    pub build_timeout: Option<String>,
}

/// The request for [`crate::build::resolve`], with Swift's messages for bad
/// arguments.
pub fn cache_request(a: &CacheInput) -> Result<AppCacheRequest, FiosError> {
    let mut c = AppCacheRequest { build: a.build.clone(), built_app: a.built_app.clone(), ..Default::default() };
    if let Some(conf) = &a.configuration {
        if conf.is_empty() {
            return Err(FiosError::invalid("configuration must not be empty, such as Debug."));
        }
        c.options.configuration = conf.clone();
    }
    c.options.variant = a.variant.clone();
    if let Some(t) = &a.build_timeout {
        c.timeout = parse_duration(t)
            .ok_or_else(|| FiosError::invalid(format!("buildTimeout must look like 90s, 20m or 1h; got {t}.")))?;
    }
    Ok(c)
}
