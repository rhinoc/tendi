use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use crate::{
    coordination::{acquire_file_resources, canonical_resource_path},
    fsutil::create_symlink,
    providers::{ProviderContext, agent_providers},
    rules::{RuleRecord, RuleSource},
    skills::AgentKind,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleLocationState {
    Current,
    Available,
    Occupied,
}

#[derive(Debug, Serialize)]
pub struct RuleLocation {
    pub path: PathBuf,
    pub agent: AgentKind,
    pub state: RuleLocationState,
}

pub fn global_rule_locations(cwd: &Path, rule: &RuleRecord) -> Result<Vec<RuleLocation>> {
    locations(&ProviderContext::new(cwd), rule)
}

pub fn update_global_rule_locations(
    cwd: &Path,
    rule: &RuleRecord,
    add_paths: &[PathBuf],
    remove_paths: &[PathBuf],
) -> Result<PathBuf> {
    let resources = rule_location_resource_paths(rule, add_paths, remove_paths);
    let _resources = acquire_file_resources(&resources)?;
    update_locations(&ProviderContext::new(cwd), rule, add_paths, remove_paths)
}

pub fn rule_location_resource_paths(
    rule: &RuleRecord,
    add_paths: &[PathBuf],
    remove_paths: &[PathBuf],
) -> Vec<PathBuf> {
    std::iter::once(rule.resolved_path.clone())
        .chain(rule.sources.iter().map(|source| source.path.clone()))
        .chain(add_paths.iter().chain(remove_paths).cloned())
        .collect()
}

fn locations(ctx: &ProviderContext, rule: &RuleRecord) -> Result<Vec<RuleLocation>> {
    let candidates = agent_providers()
        .into_iter()
        .flat_map(|provider| {
            provider
                .global_rule_locations(ctx)
                .into_iter()
                .map(move |(kind, path)| (provider.kind(), kind, path))
        })
        .collect::<Vec<_>>();
    let is_global_location = |source: &RuleSource| {
        source.scope == "global"
            && candidates.iter().any(|(agent, kind, path)| {
                source.agent == *agent && source.kind == *kind && source.path == *path
            })
    };
    let global_paths = rule
        .sources
        .iter()
        .filter(|source| is_global_location(source))
        .map(|source| &source.path)
        .collect::<BTreeSet<_>>();
    if global_paths.is_empty()
        || !rule.sources.iter().all(|source| {
            // When the workspace is the home directory, a provider can report
            // the same entry as both a project and a global rule.
            is_global_location(source)
                || (source.scope == "project" && global_paths.contains(&source.path))
        })
    {
        return Ok(Vec::new());
    }

    candidates
        .into_iter()
        .map(|(agent, _, path)| {
            let state = match fs::symlink_metadata(&path) {
                Ok(_)
                    if rule.has_source(&path)
                        && fs::canonicalize(&path).ok().as_ref() == Some(&rule.resolved_path) =>
                {
                    RuleLocationState::Current
                }
                Ok(_) => RuleLocationState::Occupied,
                Err(error) if error.kind() == ErrorKind::NotFound => RuleLocationState::Available,
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to inspect {}", path.display()));
                }
            };
            Ok(RuleLocation { path, agent, state })
        })
        .collect()
}

fn update_locations(
    ctx: &ProviderContext,
    rule: &RuleRecord,
    add_paths: &[PathBuf],
    remove_paths: &[PathBuf],
) -> Result<PathBuf> {
    let locations = locations(ctx, rule)?;
    let remaining = validate_changes(rule, &locations, add_paths, remove_paths)?;
    for path in add_paths {
        fs::create_dir_all(path.parent().context("rule location has no parent")?)
            .with_context(|| format!("failed to prepare {}", path.display()))?;
    }
    let mut undo = Vec::new();
    match apply_changes(
        &rule.resolved_path,
        &remaining,
        add_paths,
        remove_paths,
        &mut undo,
    ) {
        Ok(path) => Ok(path),
        Err(error) => {
            let rollback_errors = undo
                .into_iter()
                .rev()
                .filter_map(|change| change.revert().err())
                .collect::<Vec<_>>();
            if rollback_errors.is_empty() {
                Err(error)
            } else {
                bail!("{error:#}; failed to restore rule locations: {rollback_errors:?}");
            }
        }
    }
}

fn validate_changes<'a>(
    rule: &RuleRecord,
    locations: &'a [RuleLocation],
    add_paths: &'a [PathBuf],
    remove_paths: &[PathBuf],
) -> Result<Vec<&'a PathBuf>> {
    ensure!(
        !locations.is_empty(),
        "rule does not support managing global locations"
    );
    ensure!(
        add_paths.iter().collect::<BTreeSet<_>>().len() == add_paths.len()
            && remove_paths.iter().collect::<BTreeSet<_>>().len() == remove_paths.len(),
        "duplicate rule location"
    );
    for (paths, expected) in [
        (add_paths, RuleLocationState::Available),
        (remove_paths, RuleLocationState::Current),
    ] {
        for path in paths {
            ensure!(
                locations
                    .iter()
                    .any(|location| location.path == *path && location.state == expected),
                "cannot change rule location {} because it is no longer {:?}",
                path.display(),
                expected
            );
        }
    }
    let remaining = locations
        .iter()
        .filter(|location| {
            location.state == RuleLocationState::Current && !remove_paths.contains(&location.path)
        })
        .map(|location| &location.path)
        .chain(add_paths)
        .collect::<Vec<_>>();
    ensure!(!remaining.is_empty(), "keep at least one rule location");
    ensure!(
        rule.sources.iter().all(|source| {
            locations.iter().any(|location| {
                location.path == source.path && location.state == RuleLocationState::Current
            })
        }),
        "rule locations changed; refresh and retry"
    );

    Ok(remaining)
}

fn apply_changes(
    original: &Path,
    remaining: &[&PathBuf],
    add_paths: &[PathBuf],
    remove_paths: &[PathBuf],
    undo: &mut Vec<Undo>,
) -> Result<PathBuf> {
    let mut canonical_entry = None;
    for path in remove_paths {
        let parent = path.parent().context("rule location has no parent")?;
        let name = path.file_name().context("rule location has no file name")?;
        if canonical_resource_path(parent)?.join(name) == original {
            canonical_entry = Some(path);
            break;
        }
    }
    let target = if canonical_entry.is_some() {
        let destination = remaining[0];
        if !add_paths.contains(destination) {
            unlink(destination, undo)?;
        }
        fs::rename(original, destination).with_context(|| {
            format!(
                "failed to move {} to {}",
                original.display(),
                destination.display()
            )
        })?;
        undo.push(Undo::MoveBack {
            original: original.to_path_buf(),
            destination: destination.clone(),
        });
        fs::canonicalize(destination)?
    } else {
        original.to_path_buf()
    };

    for path in remove_paths
        .iter()
        .filter(|path| Some(*path) != canonical_entry)
    {
        unlink(path, undo)?;
    }
    for path in remaining {
        if fs::canonicalize(path).ok().as_ref() == Some(&target) {
            continue;
        }
        if !add_paths.contains(path) {
            unlink(path, undo)?;
        }
        create_symlink(&target, path)
            .with_context(|| format!("failed to link {}", path.display()))?;
        undo.push(Undo::RemoveLink((*path).clone()));
    }
    Ok(target)
}

fn unlink(path: &Path, undo: &mut Vec<Undo>) -> Result<()> {
    let target =
        fs::read_link(path).with_context(|| format!("failed to read link {}", path.display()))?;
    fs::remove_file(path).with_context(|| format!("failed to unlink {}", path.display()))?;
    undo.push(Undo::RestoreLink {
        path: path.to_path_buf(),
        target,
    });
    Ok(())
}

enum Undo {
    RemoveLink(PathBuf),
    RestoreLink {
        path: PathBuf,
        target: PathBuf,
    },
    MoveBack {
        original: PathBuf,
        destination: PathBuf,
    },
}

impl Undo {
    fn revert(self) -> Result<()> {
        match self {
            Self::RemoveLink(path) => fs::remove_file(&path)
                .with_context(|| format!("failed to unlink {}", path.display())),
            Self::RestoreLink { path, target } => create_symlink(&target, &path)
                .with_context(|| format!("failed to restore {}", path.display())),
            Self::MoveBack {
                original,
                destination,
            } => fs::rename(&destination, &original)
                .with_context(|| format!("failed to restore {}", original.display())),
        }
    }
}

#[cfg(all(test, unix))]
#[path = "rule_locations_tests.rs"]
mod tests;
