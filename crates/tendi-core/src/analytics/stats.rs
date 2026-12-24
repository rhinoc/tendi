use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use anyhow::{Result, bail};
use chrono::{Datelike, Duration, Local, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::skills::AgentKind;

use super::{
    AnalyticsCapabilities, AnalyticsCost, AnalyticsCoverage, AnalyticsModelUsage,
    AnalyticsOverviewSummary, AnalyticsRankItem, AnalyticsTokenUsage, ModelUsageAccumulator,
    RankAccumulator, SessionAnalyticsOverviewRecord, add_model_run, add_run, agent_key,
    finalize_rank_all, finish_model_usage, run_duration_ms,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatsPeriod {
    Day,
    Week,
    Month,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatsSort {
    #[default]
    Tokens,
    Cost,
    Aborts,
    Compactions,
    Duration,
    Runs,
}

#[derive(Debug, Clone)]
pub struct SessionStatsOptions {
    pub since: Option<String>,
    pub until: Option<String>,
    pub days: Option<u32>,
    pub all: bool,
    pub agent: Option<AgentKind>,
    pub cwd: Vec<PathBuf>,
    pub exact_cwd: bool,
    pub group_by: Option<SessionStatsPeriod>,
    pub top: usize,
    pub rank_sessions: SessionStatsSort,
}

impl Default for SessionStatsOptions {
    fn default() -> Self {
        Self {
            since: None,
            until: None,
            days: Some(30),
            all: false,
            agent: None,
            cwd: Vec::new(),
            exact_cwd: false,
            group_by: None,
            top: 20,
            rank_sessions: SessionStatsSort::Tokens,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResolvedStatsWindow {
    pub since: Option<NaiveDate>,
    pub until: Option<NaiveDate>,
    pub days: Option<u32>,
}

fn parse_local_date(value: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
        .map_err(|_| anyhow::anyhow!("invalid date {value}; expected YYYY-MM-DD"))
}

impl SessionStatsOptions {
    pub(crate) fn resolve_window(&self, today: NaiveDate) -> Result<ResolvedStatsWindow> {
        let since = self.since.as_deref().map(parse_local_date).transpose()?;
        let until = self.until.as_deref().map(parse_local_date).transpose()?;
        if self.all {
            if since.is_some() || until.is_some() || self.days.is_some() {
                bail!("--all cannot be combined with --days, --since, or --until");
            }
            return Ok(ResolvedStatsWindow {
                since: None,
                until: None,
                days: None,
            });
        }
        if let Some(days) = self.days {
            if days == 0 {
                bail!("--days must be at least 1");
            }
            if since.is_some() {
                bail!("--days cannot be combined with --since");
            }
            let until = until.unwrap_or_else(|| today + Duration::days(1));
            let since = until - Duration::days(i64::from(days));
            return Ok(ResolvedStatsWindow {
                since: Some(since),
                until: Some(until),
                days: Some(days),
            });
        }
        let until = match (since, until) {
            (Some(_), None) => Some(today + Duration::days(1)),
            (_, until) => until,
        };
        if let (Some(since), Some(until)) = (since, until) {
            if since >= until {
                bail!("--until must be later than --since");
            }
            let span = (until - since).num_days();
            return Ok(ResolvedStatsWindow {
                since: Some(since),
                until: Some(until),
                days: u32::try_from(span).ok(),
            });
        }
        Ok(ResolvedStatsWindow {
            since,
            until,
            days: None,
        })
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatsWindow {
    pub since: Option<String>,
    pub until: Option<String>,
    pub days: Option<u32>,
    pub agent: Option<AgentKind>,
    pub cwd: Vec<PathBuf>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatsAgentRow {
    pub agent: AgentKind,
    pub sessions: usize,
    pub responses: u64,
    pub runs: u64,
    pub total_ms: u64,
    pub aborted: u64,
    pub compacted: u64,
    pub usage: AnalyticsTokenUsage,
    pub cost: AnalyticsCost,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatsProjectRow {
    pub id: String,
    pub name: String,
    pub sessions: usize,
    pub responses: u64,
    pub runs: u64,
    pub total_ms: u64,
    pub aborted: u64,
    pub compacted: u64,
    pub usage: AnalyticsTokenUsage,
    pub cost: AnalyticsCost,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatsSessionRow {
    pub session_id: String,
    pub agent: AgentKind,
    pub path: PathBuf,
    pub project: Option<String>,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub responses: u64,
    pub runs: u64,
    pub total_ms: u64,
    pub aborted: u64,
    pub compacted: u64,
    pub usage: AnalyticsTokenUsage,
    pub cost: AnalyticsCost,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatsTimelineRow {
    pub period: String,
    pub sessions: usize,
    pub responses: u64,
    pub runs: u64,
    pub total_ms: u64,
    pub aborted: u64,
    pub compacted: u64,
    pub usage: AnalyticsTokenUsage,
    pub cost: AnalyticsCost,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStats {
    pub generated_at: String,
    pub window: SessionStatsWindow,
    pub coverage: AnalyticsCoverage,
    pub summary: AnalyticsOverviewSummary,
    pub by_agent: Vec<SessionStatsAgentRow>,
    pub by_model: Vec<AnalyticsModelUsage>,
    pub by_project: Vec<SessionStatsProjectRow>,
    pub tools: Vec<AnalyticsRankItem>,
    pub skills: Vec<AnalyticsRankItem>,
    pub top_sessions: Vec<SessionStatsSessionRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeline: Option<Vec<SessionStatsTimelineRow>>,
    pub warnings: Vec<String>,
}

pub(crate) struct StatsRecordInput {
    pub overview: SessionAnalyticsOverviewRecord,
    pub recorded_project: Option<PathBuf>,
}

#[derive(Default)]
struct BucketAccumulator {
    sessions: BTreeSet<String>,
    responses: u64,
    runs: u64,
    total_ms: u64,
    aborted: u64,
    compacted: u64,
    usage: AnalyticsTokenUsage,
    cost: AnalyticsCost,
}

#[derive(Default)]
struct ProjectBucketAccumulator {
    name: String,
    bucket: BucketAccumulator,
}

fn period_key(date: NaiveDate, period: SessionStatsPeriod) -> String {
    match period {
        SessionStatsPeriod::Day => date.format("%Y-%m-%d").to_string(),
        SessionStatsPeriod::Week => {
            let iso = date.iso_week();
            format!("{:04}-W{:02}", iso.year(), iso.week())
        }
        SessionStatsPeriod::Month => date.format("%Y-%m").to_string(),
    }
}

fn cmp_f64_desc(a: f64, b: f64) -> Ordering {
    b.partial_cmp(&a).unwrap_or(Ordering::Equal)
}

fn in_window(date: NaiveDate, window: ResolvedStatsWindow) -> bool {
    window.since.is_none_or(|since| date >= since) && window.until.is_none_or(|until| date < until)
}

pub(crate) fn aggregate_session_stats(
    records: &[StatsRecordInput],
    options: &SessionStatsOptions,
    window: ResolvedStatsWindow,
    coverage: AnalyticsCoverage,
    warnings: Vec<String>,
) -> SessionStats {
    let mut summary = AnalyticsOverviewSummary::default();
    let mut summary_sessions = BTreeSet::<String>::new();
    let mut compacted_sessions = BTreeSet::<String>::new();
    let mut by_agent = BTreeMap::<AgentKind, BucketAccumulator>::new();
    let mut by_model = BTreeMap::<String, ModelUsageAccumulator>::new();
    let mut by_project = BTreeMap::<String, ProjectBucketAccumulator>::new();
    let mut tools = BTreeMap::<String, RankAccumulator>::new();
    let mut skills = BTreeMap::<String, RankAccumulator>::new();
    let mut timeline = options
        .group_by
        .map(|_| BTreeMap::<String, BucketAccumulator>::new());
    let mut session_rows = Vec::<SessionStatsSessionRow>::new();

    for input in records {
        let record = &input.overview;
        let duration_supported = AnalyticsCapabilities::for_agent(record.agent).duration;
        let identity = format!(
            "{}\0{}\0{}",
            agent_key(record.agent),
            record.session_id,
            record.session_path.display()
        );

        let mut session_active = false;
        let mut session_has_response_or_run = false;
        let mut session_first: Option<String> = None;
        let mut session_last: Option<String> = None;
        let mut session_responses = 0u64;
        let mut session_runs = 0u64;
        let mut session_total_ms = 0u64;
        let mut session_aborted = 0u64;
        let mut session_compacted = 0u64;
        let mut session_usage = AnalyticsTokenUsage::default();
        let mut session_cost = AnalyticsCost::default();

        for (date, contribution) in &record.days {
            let Ok(date_value) = date.parse::<NaiveDate>() else {
                continue;
            };
            if !in_window(date_value, window) {
                continue;
            }
            let day_active = contribution.responses > 0
                || !contribution.runs.is_empty()
                || contribution.aborted > 0
                || contribution.compacted > 0
                || !contribution.tools.is_empty()
                || !contribution.skills.is_empty();
            if !day_active {
                continue;
            }
            session_active = true;
            if contribution.has_response_or_run {
                session_has_response_or_run = true;
            }
            if session_first.as_ref().is_none_or(|cur| date < cur) {
                session_first = Some(date.clone());
            }
            if session_last.as_ref().is_none_or(|cur| date > cur) {
                session_last = Some(date.clone());
            }

            let mut day_runs = 0u64;
            let mut day_total_ms = 0u64;
            for run in &contribution.runs {
                add_run(&mut summary.runs, run, duration_supported);
                add_model_run(&mut by_model, run, duration_supported);
                if run.counted {
                    day_runs += 1;
                    if !run.run.model.trim().is_empty() {
                        let model_runs = &mut by_model
                            .entry(run.run.model.trim().to_string())
                            .or_default()
                            .runs;
                        *model_runs = model_runs.saturating_add(1);
                    }
                }
                if let Some(elapsed) = run_duration_ms(run, duration_supported) {
                    day_total_ms = day_total_ms.saturating_add(elapsed);
                }
            }

            for model in &contribution.models {
                if !model.model.trim().is_empty() {
                    let entry = by_model.entry(model.model.trim().to_string()).or_default();
                    entry.total_tokens = entry.total_tokens.saturating_add(model.total_tokens);
                    entry.input_tokens = entry.input_tokens.saturating_add(model.input_tokens);
                    entry.cached_input_tokens = entry
                        .cached_input_tokens
                        .saturating_add(model.cached_input_tokens);
                    entry.cost.add_assign(model.cost);
                }
            }

            summary.usage.add_assign(contribution.usage);
            summary.cost.add_assign(contribution.cost);
            summary.responses += contribution.responses;
            summary.aborted += contribution.aborted;
            summary.compacted += contribution.compacted;
            if contribution.compacted > 0 {
                compacted_sessions.insert(identity.clone());
            }

            session_usage.add_assign(contribution.usage);
            session_cost.add_assign(contribution.cost);
            session_responses += contribution.responses;
            session_runs += day_runs;
            session_total_ms = session_total_ms.saturating_add(day_total_ms);
            session_aborted += contribution.aborted;
            session_compacted += contribution.compacted;

            let agent_bucket = by_agent.entry(record.agent).or_default();
            agent_bucket.sessions.insert(identity.clone());
            agent_bucket.responses += contribution.responses;
            agent_bucket.runs += day_runs;
            agent_bucket.total_ms = agent_bucket.total_ms.saturating_add(day_total_ms);
            agent_bucket.aborted += contribution.aborted;
            agent_bucket.compacted += contribution.compacted;
            agent_bucket.usage.add_assign(contribution.usage);
            agent_bucket.cost.add_assign(contribution.cost);

            if let Some(project) = record.project.as_ref() {
                let project_entry = by_project.entry(project.id.clone()).or_default();
                if project_entry.name.is_empty() {
                    project_entry.name = project.name.clone();
                }
                project_entry.bucket.sessions.insert(identity.clone());
                project_entry.bucket.responses += contribution.responses;
                project_entry.bucket.runs += day_runs;
                project_entry.bucket.total_ms =
                    project_entry.bucket.total_ms.saturating_add(day_total_ms);
                project_entry.bucket.aborted += contribution.aborted;
                project_entry.bucket.compacted += contribution.compacted;
                project_entry.bucket.usage.add_assign(contribution.usage);
                project_entry.bucket.cost.add_assign(contribution.cost);
            }

            for call in &contribution.tools {
                let key = format!("{}\0{}", call.server, call.name);
                let rank = tools.entry(key).or_default();
                rank.name = call.name.clone();
                rank.server = call.server.clone();
                rank.calls += call.calls;
                rank.sessions.insert(identity.clone());
            }
            for call in &contribution.skills {
                let rank = skills.entry(call.name.clone()).or_default();
                rank.name = call.name.clone();
                rank.calls += call.calls;
                rank.sessions.insert(identity.clone());
            }

            if let (Some(period), Some(map)) = (options.group_by, timeline.as_mut()) {
                let bucket = map.entry(period_key(date_value, period)).or_default();
                bucket.sessions.insert(identity.clone());
                bucket.responses += contribution.responses;
                bucket.runs += day_runs;
                bucket.total_ms = bucket.total_ms.saturating_add(day_total_ms);
                bucket.aborted += contribution.aborted;
                bucket.compacted += contribution.compacted;
                bucket.usage.add_assign(contribution.usage);
                bucket.cost.add_assign(contribution.cost);
            }
        }

        if session_has_response_or_run {
            summary_sessions.insert(identity.clone());
        }
        if session_active {
            let project_label = input
                .recorded_project
                .as_ref()
                .map(|path| path.display().to_string())
                .or_else(|| record.project.as_ref().map(|p| p.id.clone()));
            session_rows.push(SessionStatsSessionRow {
                session_id: record.session_id.clone(),
                agent: record.agent,
                path: record.session_path.clone(),
                project: project_label,
                first_date: session_first,
                last_date: session_last,
                responses: session_responses,
                runs: session_runs,
                total_ms: session_total_ms,
                aborted: session_aborted,
                compacted: session_compacted,
                usage: session_usage,
                cost: session_cost,
            });
        }
    }

    summary.sessions = summary_sessions.len();
    summary.compacted_sessions = compacted_sessions.len();
    summary.aborted_rate = if summary.runs.started > 0 {
        summary.aborted as f64 / summary.runs.started as f64
    } else {
        0.0
    };

    let mut agent_rows: Vec<SessionStatsAgentRow> = by_agent
        .into_iter()
        .map(|(agent, bucket)| SessionStatsAgentRow {
            agent,
            sessions: bucket.sessions.len(),
            responses: bucket.responses,
            runs: bucket.runs,
            total_ms: bucket.total_ms,
            aborted: bucket.aborted,
            compacted: bucket.compacted,
            usage: bucket.usage,
            cost: bucket.cost,
        })
        .collect();
    agent_rows.sort_by(|a, b| {
        b.usage
            .total_tokens
            .cmp(&a.usage.total_tokens)
            .then_with(|| cmp_f64_desc(a.cost.total_usd, b.cost.total_usd))
            .then_with(|| b.runs.cmp(&a.runs))
            .then_with(|| b.sessions.cmp(&a.sessions))
            .then_with(|| a.agent.label().cmp(b.agent.label()))
    });

    let mut model_rows: Vec<AnalyticsModelUsage> =
        by_model.into_iter().map(finish_model_usage).collect();
    model_rows.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| cmp_f64_desc(a.cost.total_usd, b.cost.total_usd))
            .then_with(|| b.runs.cmp(&a.runs))
            .then_with(|| a.model.cmp(&b.model))
    });
    model_rows.truncate(options.top);

    let mut project_rows: Vec<SessionStatsProjectRow> = by_project
        .into_iter()
        .map(|(id, entry)| SessionStatsProjectRow {
            id,
            name: entry.name,
            sessions: entry.bucket.sessions.len(),
            responses: entry.bucket.responses,
            runs: entry.bucket.runs,
            total_ms: entry.bucket.total_ms,
            aborted: entry.bucket.aborted,
            compacted: entry.bucket.compacted,
            usage: entry.bucket.usage,
            cost: entry.bucket.cost,
        })
        .collect();
    project_rows.sort_by(|a, b| {
        b.usage
            .total_tokens
            .cmp(&a.usage.total_tokens)
            .then_with(|| cmp_f64_desc(a.cost.total_usd, b.cost.total_usd))
            .then_with(|| b.runs.cmp(&a.runs))
            .then_with(|| b.sessions.cmp(&a.sessions))
            .then_with(|| a.name.cmp(&b.name))
    });
    project_rows.truncate(options.top);

    let mut tool_rows = finalize_rank_all(tools);
    tool_rows.truncate(options.top);

    let mut skill_rows = finalize_rank_all(skills);
    skill_rows.truncate(options.top);

    session_rows.sort_by(|a, b| {
        let primary = match options.rank_sessions {
            SessionStatsSort::Tokens => b.usage.total_tokens.cmp(&a.usage.total_tokens),
            SessionStatsSort::Cost => cmp_f64_desc(a.cost.total_usd, b.cost.total_usd),
            SessionStatsSort::Aborts => b.aborted.cmp(&a.aborted),
            SessionStatsSort::Compactions => b.compacted.cmp(&a.compacted),
            SessionStatsSort::Duration => b.total_ms.cmp(&a.total_ms),
            SessionStatsSort::Runs => b.runs.cmp(&a.runs),
        };
        primary
            .then_with(|| b.usage.total_tokens.cmp(&a.usage.total_tokens))
            .then_with(|| b.runs.cmp(&a.runs))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    session_rows.truncate(options.top);

    let timeline_rows = timeline.map(|map| {
        map.into_iter()
            .map(|(period, bucket)| SessionStatsTimelineRow {
                period,
                sessions: bucket.sessions.len(),
                responses: bucket.responses,
                runs: bucket.runs,
                total_ms: bucket.total_ms,
                aborted: bucket.aborted,
                compacted: bucket.compacted,
                usage: bucket.usage,
                cost: bucket.cost,
            })
            .collect()
    });

    SessionStats {
        generated_at: Local::now().to_rfc3339(),
        window: SessionStatsWindow {
            since: window.since.map(|date| date.to_string()),
            until: window.until.map(|date| date.to_string()),
            days: window.days,
            agent: options.agent,
            cwd: options.cwd.clone(),
        },
        coverage,
        summary,
        by_agent: agent_rows,
        by_model: model_rows,
        by_project: project_rows,
        tools: tool_rows,
        skills: skill_rows,
        top_sessions: session_rows,
        timeline: timeline_rows,
        warnings,
    }
}

#[cfg(test)]
#[path = "stats_tests.rs"]
mod tests;
