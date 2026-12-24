//! analytics persistence through the database-owned transaction boundary.
use super::super::*;

struct SessionAnalyticsOverviewCacheRepair {
    session_id: String,
    agent: String,
    session_path: String,
    overview: analytics::SessionAnalyticsOverviewRecord,
    analytics_json: Vec<u8>,
    parser_state_json: String,
}

impl Store {
    pub fn analytics_revision_for_scope(&self, scope_key: &ScopeKey) -> Result<u64> {
        with_database_read_lock_retry(|| {
            Ok(self
                .projection_head(scope_key, "analytics")?
                .map(|head| head.revision.value())
                .unwrap_or_default())
        })
    }

    pub(in crate::storage) fn analytics_overview_index_warnings_for_scope(
        &self,
        scope_key: &ScopeKey,
        agent: Option<AgentKind>,
    ) -> Result<Vec<String>> {
        let agent_value = agent.map(agent_label);
        let mut stmt = self.sessions.conn.prepare(
            "SELECT session_path, overview_index_error
             FROM scoped_session_analytics
             WHERE overview_index_error IS NOT NULL
               AND scope_key = ?1
               AND (?2 IS NULL OR agent = ?2)",
        )?;
        stmt.query_map(params![scope_key.as_str(), agent_value], |row| {
            Ok(format!(
                "analytics index unavailable for {}: {}",
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(Into::into)
    }

    pub fn refresh_session_analytics_for_scope_with_progress<F>(
        &self,
        scope_key: &ScopeKey,
        sessions: &[SessionRecord],
        on_progress: F,
    ) -> Result<AnalyticsRefreshReport>
    where
        F: FnMut(AnalyticsRefreshProgress),
    {
        self.refresh_session_analytics_for_scope_with_progress_inner(
            scope_key,
            sessions,
            on_progress,
        )
    }

    pub(in crate::storage) fn refresh_session_analytics_for_scope_with_progress_inner<F>(
        &self,
        scope_key: &ScopeKey,
        sessions: &[SessionRecord],
        mut on_progress: F,
    ) -> Result<AnalyticsRefreshReport>
    where
        F: FnMut(AnalyticsRefreshProgress),
    {
        let mut warnings = Vec::new();
        let mut report = AnalyticsRefreshReport {
            total: sessions.len(),
            parsed: 0,
            appended: 0,
            skipped: 0,
            failed: 0,
            warnings: Vec::new(),
        };
        on_progress(analytics_refresh_progress(&report, 0));

        for (batch_index, batch) in sessions.chunks(SESSION_ANALYTICS_BATCH_SIZE).enumerate() {
            let mut updates = Vec::new();
            {
                let keys = batch
                    .iter()
                    .map(|session| {
                        (
                            session.id.clone(),
                            agent_label(session.agent).to_string(),
                            session.path.display().to_string(),
                        )
                    })
                    .collect::<Vec<_>>();
                let placeholders = vec!["(?, ?, ?)"; keys.len()].join(", ");
                let sql = format!(
                    "SELECT session_id, agent, session_path, file_mtime, file_size,
                            parser_version
                     FROM scoped_session_analytics
                     WHERE scope_key = ? AND (session_id, agent, session_path) IN ({placeholders})"
                );
                let parameters = std::iter::once(scope_key.as_str())
                    .chain(keys.iter().flat_map(|(id, agent, path)| {
                        [id.as_str(), agent.as_str(), path.as_str()]
                    }));
                let mut statement = self.sessions.conn.prepare(&sql)?;
                let rows = statement.query_map(rusqlite::params_from_iter(parameters), |row| {
                    Ok((
                        (
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ),
                        (
                            row.get::<_, i64>(3)?,
                            row.get::<_, i64>(4)?,
                            row.get::<_, u32>(5)?,
                        ),
                    ))
                })?;
                let cached_rows =
                    rows.collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?;

                for session in batch {
                    let key = (
                        session.id.clone(),
                        agent_label(session.agent).to_string(),
                        session.path.display().to_string(),
                    );
                    let cached_row = cached_rows.get(&key);
                    let file_state = match crate::session_skills::session_file_state(&session.path)
                    {
                        Ok(state) => state,
                        Err(err) => {
                            report.failed += 1;
                            warnings.push(format!(
                                "analytics skipped {} {}: {err}",
                                agent_label(session.agent),
                                session.path.display()
                            ));
                            continue;
                        }
                    };
                    let parser_version =
                        crate::providers::agent_provider(session.agent).analytics_parser_version();
                    if cached_row.is_some_and(|(file_mtime, file_size, cached_parser_version)| {
                        *file_mtime == file_state.file_mtime
                            && *file_size == file_state.file_size
                            && *cached_parser_version == parser_version
                    }) {
                        report.skipped += 1;
                        continue;
                    }
                    let payload = if cached_row.is_some() {
                        self.sessions.conn.query_row(
                            "SELECT analytics_text, parser_state_json FROM scoped_session_analytics
                             WHERE scope_key=?1 AND session_id=?2 AND agent=?3 AND session_path=?4",
                            params![scope_key.as_str(), key.0, key.1, key.2],
                            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                        ).optional()?
                    } else {
                        None
                    };
                    let cached = cached_row.zip(payload.as_ref()).and_then(
                        |((file_mtime, file_size, _), (analytics_json, parser_state_json))| match (
                            serde_json::from_str(analytics_json).map_err(anyhow::Error::from),
                            serde_json::from_str(parser_state_json).map_err(anyhow::Error::from),
                        ) {
                            (Ok(analytics), Ok(state)) => Some(SessionAnalyticsRecord {
                                analytics,
                                state,
                                file_mtime: *file_mtime,
                                file_size: *file_size,
                            }),
                            (Err(err), _) | (_, Err(err)) => {
                                warnings.push(format!(
                                    "invalid scoped analytics cache row for {}: {err}",
                                    session.path.display()
                                ));
                                None
                            }
                        },
                    );
                    let was_append = cached.as_ref().is_some_and(|record| {
                        record.file_size >= 0 && record.file_size < file_state.file_size
                    });
                    match analytics::analyze_session(session, cached.as_ref()) {
                        Ok(record) => {
                            report.parsed += 1;
                            report.appended += usize::from(was_append);
                            updates.push(record);
                        }
                        Err(err) => {
                            report.failed += 1;
                            warnings.push(format!(
                                "analytics failed {} {}: {err}",
                                agent_label(session.agent),
                                session.path.display()
                            ));
                        }
                    }
                }
            }

            self.save_session_analytics_records_for_scope(scope_key, &updates)?;
            let completed = ((batch_index + 1) * SESSION_ANALYTICS_BATCH_SIZE).min(sessions.len());
            on_progress(analytics_refresh_progress(&report, completed));
        }

        report.warnings = warnings;
        Ok(report)
    }

    pub(crate) fn save_session_analytics_records_for_scope(
        &self,
        scope_key: &ScopeKey,
        records: &[SessionAnalyticsRecord],
    ) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        struct PreparedAnalytics<'a> {
            record: &'a SessionAnalyticsRecord,
            overview: analytics::AnalyticsOverviewIndex,
            overview_record: SessionAnalyticsOverviewRecord,
            session_path: String,
            analytics_json: Vec<u8>,
            parser_state_json: String,
            overview_json: String,
        }
        // Aggregation and JSON encoding scale with the transcript, not the row
        // count. Complete them before entering the shared database writer.
        let prepared = records
            .iter()
            .map(|record| {
                let overview_record = analytics::overview_record(record);
                Ok(PreparedAnalytics {
                    record,
                    overview: record.analytics.overview_index(&record.state),
                    session_path: record.analytics.session_path.display().to_string(),
                    analytics_json: compress_analytics_json(&serde_json::to_string(
                        &record.analytics,
                    )?)?,
                    parser_state_json: serde_json::to_string(&record.state)?,
                    overview_json: serde_json::to_string(&overview_record)?,
                    overview_record,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let source_version = SourceVersion::new(PROJECTION_PARSER_VERSION)
            .map_err(|error| anyhow::anyhow!(error))?;
        let indexed_at = unix_now().to_string();
        self.with_session_write_transaction("save_session_analytics_records_for_scope", |tx| {
        for prepared in &prepared {
            let record = prepared.record;
            let overview = &prepared.overview;
            let overview_record = &prepared.overview_record;
            shared_cache::execute_changed(tx,
                "INSERT INTO scoped_session_analytics (
                    scope_key, session_id, agent, session_path, file_mtime, file_size,
                    indexed_at, analytics_json, parser_state_json,
                    event_min_date, event_max_date, has_activity,
                    capability_token_usage, capability_reasoning_tokens,
                    capability_explicit_runs, capability_rate_limit_history,
                    overview_indexed, overview_index_error
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, 1, NULL)",
                params![
                    scope_key.as_str(),
                    record.analytics.session_id,
                    agent_label(record.analytics.agent),
                    prepared.session_path,
                    record.file_mtime,
                    record.file_size,
                    indexed_at,
                    prepared.analytics_json,
                    prepared.parser_state_json,
                    overview.first,
                    overview.last,
                    overview.has_activity,
                    overview.capabilities.token_usage,
                    overview.capabilities.reasoning_tokens,
                    overview.capabilities.explicit_runs,
                    overview.capabilities.rate_limit_history,
                ],
            )?;
            shared_cache::execute_changed(tx,
                "INSERT INTO scoped_session_analytics_overview (
                    scope_key, session_id, agent, session_path, event_min_date,
                    event_max_date, has_activity, overview_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    scope_key.as_str(),
                    &overview_record.session_id,
                    agent_label(overview_record.agent),
                    prepared.session_path,
                    &overview_record.first,
                    &overview_record.last,
                    overview_record.has_activity,
                    prepared.overview_json,
                ],
            )?;
        }
        advance_projection_head_in_tx(tx, scope_key, "analytics", Some(&source_version), "ready")?;
            Ok(())
        })?;
        Ok(())
    }

    /// Return analytics for one workspace only. Scoped analytics are stored in
    /// their own composite-key projection, so the workspace boundary is
    /// enforced by SQL rather than by filtering a global cache in memory.
    pub fn overview_analytics_for_scope(
        &self,
        scope_key: &ScopeKey,
        agent: Option<AgentKind>,
        days: u32,
        rank_days: u32,
    ) -> Result<OverviewAnalytics> {
        self.overview_analytics_for_scope_until(scope_key, agent, days, rank_days, None)
    }

    pub fn overview_analytics_for_scope_until(
        &self,
        scope_key: &ScopeKey,
        agent: Option<AgentKind>,
        days: u32,
        rank_days: u32,
        end_date: Option<&str>,
    ) -> Result<OverviewAnalytics> {
        let today = end_date
            .map(|value| {
                chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                    .with_context(|| format!("invalid analytics end date: {value}"))
            })
            .transpose()?
            .unwrap_or_else(|| chrono::Local::now().date_naive());
        let days = days.clamp(1, 365);
        let rank_days = rank_days.clamp(1, 730);
        let since = today - chrono::Duration::days(i64::from(days.saturating_sub(1)));
        let rank_since = today - chrono::Duration::days(i64::from(rank_days.saturating_sub(1)));
        let cutoff = since.min(rank_since).to_string();
        let (records, warnings) = self.load_session_analytics_overview_records_for_scope(
            scope_key, agent, &cutoff, end_date,
        )?;
        let mut overview = analytics::aggregate_overview_records_until(
            &records,
            days,
            rank_days,
            Some(today),
            warnings,
        );
        let mut capabilities = BTreeMap::<AgentKind, AnalyticsCapabilities>::new();
        for record in &records {
            let provider_capabilities = AnalyticsCapabilities::for_agent(record.agent);
            let entry = capabilities
                .entry(record.agent)
                .or_insert(provider_capabilities);
            entry.token_usage |= provider_capabilities.token_usage;
            entry.reasoning_tokens |= provider_capabilities.reasoning_tokens;
            entry.explicit_runs |= provider_capabilities.explicit_runs;
            entry.duration |= provider_capabilities.duration;
            entry.rate_limit_history |= provider_capabilities.rate_limit_history;
        }
        let agent_value = agent.map(agent_label);
        let (first, last, total_sessions, indexed_sessions, analyzed_sessions) =
            self.sessions.conn.query_row(
                "SELECT MIN(overview.event_min_date),
                    MAX(overview.event_max_date),
                    (SELECT COUNT(*) FROM (
                        SELECT session.id, session.agent, session.path
                        FROM scoped_sessions AS session
                        WHERE session.scope_key = ?1
                          AND (?2 IS NULL OR session.agent = ?2)
                        UNION
                        SELECT overview.session_id, overview.agent, overview.session_path
                        FROM scoped_session_analytics_overview AS overview
                        WHERE overview.scope_key = ?1
                          AND (?2 IS NULL OR overview.agent = ?2)
                    )),
                    COUNT(*),
                    COALESCE(SUM(CASE WHEN overview.has_activity THEN 1 ELSE 0 END), 0)
             FROM scoped_session_analytics_overview AS overview
             WHERE overview.scope_key = ?1
               AND (?2 IS NULL OR overview.agent = ?2)
               ",
                params![scope_key.as_str(), agent_value],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, i64>(2)? as usize,
                        row.get::<_, i64>(3)? as usize,
                        row.get::<_, i64>(4)? as usize,
                    ))
                },
            )?;
        overview.revision = self
            .projection_head(scope_key, "analytics")?
            .map(|head| head.revision.value())
            .unwrap_or(0);
        overview.coverage = AnalyticsCoverage {
            first,
            last,
            total_sessions,
            analyzed_sessions,
            indexing_sessions: total_sessions.saturating_sub(indexed_sessions),
        };
        overview.capabilities = capabilities
            .into_iter()
            .map(|(agent, capabilities)| AnalyticsProviderCapability {
                agent,
                capabilities,
            })
            .collect();
        overview
            .warnings
            .extend(self.analytics_overview_index_warnings_for_scope(scope_key, agent)?);
        Ok(overview)
    }

    /// Aggregate session analytics across all indexed workspaces, deduplicating
    /// identical `(agent, session_id, session_path)` records without scanning provider files.
    pub fn session_stats(
        &self,
        options: &crate::analytics::SessionStatsOptions,
    ) -> Result<crate::analytics::SessionStats> {
        self.session_stats_at(options, chrono::Local::now().date_naive())
    }

    pub(crate) fn session_stats_at(
        &self,
        options: &crate::analytics::SessionStatsOptions,
        today: chrono::NaiveDate,
    ) -> Result<crate::analytics::SessionStats> {
        let window = options.resolve_window(today)?;
        let roots = options
            .cwd
            .iter()
            .map(|path| canonical_workspace_root(path))
            .collect::<Vec<_>>();
        with_database_read_lock_retry(|| self.session_stats_once(options, window, &roots))
    }

    fn session_stats_once(
        &self,
        options: &crate::analytics::SessionStatsOptions,
        window: crate::analytics::stats::ResolvedStatsWindow,
        cwd_roots: &[PathBuf],
    ) -> Result<crate::analytics::SessionStats> {
        let agent_value = options.agent.map(agent_label);
        let since_str = window.since.map(|date| date.to_string());
        let until_inclusive_str = window
            .until
            .map(|date| (date - chrono::Duration::days(1)).to_string());

        let mut recorded_projects = std::collections::HashMap::<(String, String), PathBuf>::new();
        let mut scoped_session_keys = std::collections::HashSet::<(String, String)>::new();
        {
            let mut stmt = self.sessions.conn.prepare(
                "SELECT s.agent, s.session_id, s.session_path, r.project
                 FROM scoped_sessions_storage AS r
                 JOIN cache_sessions AS s ON s.id = r.session_ref
                 WHERE (?1 IS NULL OR s.agent = ?1)
                 ORDER BY s.agent ASC, s.session_id ASC, (r.project IS NOT NULL) DESC, r.updated_at_ms DESC",
            )?;
            let mut rows = stmt.query(params![agent_value])?;
            let mut last_key: Option<(String, String)> = None;
            while let Some(row) = rows.next()? {
                let agent: String = row.get(0)?;
                let session_id: String = row.get(1)?;
                let session_path: String = row.get(2)?;
                let key = (
                    agent,
                    if session_id.is_empty() {
                        session_path
                    } else {
                        session_id
                    },
                );
                if last_key.as_ref() == Some(&key) {
                    continue;
                }
                last_key = Some(key.clone());
                let project_path = row
                    .get::<_, Option<String>>(3)?
                    .filter(|value| !value.trim().is_empty())
                    .map(PathBuf::from);
                if let Some(path) = project_path {
                    recorded_projects.insert(key.clone(), path);
                }
                scoped_session_keys.insert(key);
            }
        }

        let mut overview_keys = std::collections::HashSet::<(String, String)>::new();
        let mut first: Option<String> = None;
        let mut last: Option<String> = None;
        let mut analyzed_sessions = 0usize;
        {
            let mut stmt = self.sessions.conn.prepare(
                "SELECT s.agent, s.session_id, s.session_path, o.event_min_date, o.event_max_date,
                        o.has_activity, o.project_overlay
                 FROM scoped_session_analytics_overview_storage AS o
                 JOIN cache_sessions AS s ON s.id = o.session_ref
                 WHERE (?1 IS NULL OR s.agent = ?1)
                 ORDER BY s.agent ASC,
                          s.session_id ASC,
                          EXISTS(
                              SELECT 1 FROM scoped_sessions_storage r
                              WHERE r.session_ref = o.session_ref
                          ) DESC,
                          o.event_max_date DESC,
                          (o.project_overlay IS NOT NULL) DESC,
                          o.rowid DESC",
            )?;
            let mut rows = stmt.query(params![agent_value])?;
            let mut last_key: Option<(String, String)> = None;
            while let Some(row) = rows.next()? {
                let agent: String = row.get(0)?;
                let session_id: String = row.get(1)?;
                let session_path: String = row.get(2)?;
                let key = (
                    agent,
                    if session_id.is_empty() {
                        session_path
                    } else {
                        session_id
                    },
                );
                if last_key.as_ref() == Some(&key) {
                    continue;
                }
                last_key = Some(key.clone());
                let overlay_project_path = row
                    .get::<_, Option<String>>(6)?
                    .and_then(|raw| {
                        serde_json::from_str::<Option<crate::analytics::AnalyticsProjectIdentity>>(
                            &raw,
                        )
                        .ok()
                        .flatten()
                    })
                    .map(|identity| PathBuf::from(identity.id))
                    .filter(|path| path.is_absolute());
                let matched = cwd_roots.is_empty()
                    || path_matches_cwd_roots(
                        recorded_projects
                            .get(&key)
                            .or(overlay_project_path.as_ref()),
                        cwd_roots,
                        options.exact_cwd,
                    );
                if !matched {
                    continue;
                }
                overview_keys.insert(key);
                if let Some(min_date) = row.get::<_, Option<String>>(3)?
                    && first.as_ref().is_none_or(|current| &min_date < current)
                {
                    first = Some(min_date);
                }
                if let Some(max_date) = row.get::<_, Option<String>>(4)?
                    && last.as_ref().is_none_or(|current| &max_date > current)
                {
                    last = Some(max_date);
                }
                if row.get::<_, bool>(5)? {
                    analyzed_sessions += 1;
                }
            }
        }

        let mut total_session_keys = overview_keys.clone();
        for key in scoped_session_keys {
            if cwd_roots.is_empty()
                || path_matches_cwd_roots(recorded_projects.get(&key), cwd_roots, options.exact_cwd)
            {
                total_session_keys.insert(key);
            }
        }
        let total_sessions = total_session_keys.len();
        let indexed_sessions = overview_keys.len();

        let mut records = Vec::new();
        let mut warnings = Vec::new();
        shared_cache::visit_overview_payloads_across_scopes(
            &self.sessions.conn,
            agent_value,
            since_str.as_deref(),
            until_inclusive_str.as_deref(),
            |_session_ref, session_id, agent, session_path, overview_json, project_overlay| {
                let parsed =
                    serde_json::from_slice::<SessionAnalyticsOverviewRecord>(overview_json)
                        .map_err(anyhow::Error::from)
                        .and_then(|mut record| {
                            record.project = project_overlay
                                .map(
                                    serde_json::from_slice::<
                                        Option<crate::analytics::AnalyticsProjectIdentity>,
                                    >,
                                )
                                .transpose()?
                                .flatten();
                            Ok(record)
                        });
                match parsed {
                    Ok(record) => {
                        let key = (
                            agent.to_string(),
                            if session_id.is_empty() {
                                session_path.to_string()
                            } else {
                                session_id.to_string()
                            },
                        );
                        let recorded_project = recorded_projects.get(&key).cloned();
                        let fallback_path = record
                            .project
                            .as_ref()
                            .map(|project| PathBuf::from(&project.id))
                            .filter(|path| path.is_absolute());
                        if cwd_roots.is_empty()
                            || path_matches_cwd_roots(
                                recorded_project.as_ref().or(fallback_path.as_ref()),
                                cwd_roots,
                                options.exact_cwd,
                            )
                        {
                            records.push(crate::analytics::stats::StatsRecordInput {
                                overview: record,
                                recorded_project,
                            });
                        }
                    }
                    Err(error) => {
                        warnings.push(format!(
                            "analytics overview decode failed for {agent} {session_id} ({session_path}): {error}"
                        ));
                    }
                }
                Ok(())
            },
        )?;

        if total_sessions > 0 && indexed_sessions == 0 {
            warnings.push(
                "no analyzed sessions in index; run tendi sessions stats --refresh".to_string(),
            );
        }

        let coverage = AnalyticsCoverage {
            first,
            last,
            total_sessions,
            analyzed_sessions,
            indexing_sessions: total_sessions.saturating_sub(indexed_sessions),
        };
        Ok(crate::analytics::stats::aggregate_session_stats(
            &records, options, window, coverage, warnings,
        ))
    }

    pub(in crate::storage) fn load_session_analytics_overview_records_for_scope(
        &self,
        scope_key: &ScopeKey,
        agent: Option<AgentKind>,
        cutoff: &str,
        end_date: Option<&str>,
    ) -> Result<(Vec<SessionAnalyticsOverviewRecord>, Vec<String>)> {
        let agent_value = agent.map(agent_label);
        let mut records = Vec::new();
        let mut warnings = Vec::new();
        let mut invalid = false;
        let mut invalid_overview_keys = std::collections::HashSet::new();
        let mut stale_pricing_keys = std::collections::HashSet::new();
        shared_cache::visit_overview_payloads(
            &self.sessions.conn,
            scope_key.as_str(),
            agent_value.as_deref(),
            cutoff,
            end_date,
            |session_id, agent, session_path, overview_json, project_overlay| {
                let record =
                    serde_json::from_slice::<SessionAnalyticsOverviewRecord>(overview_json)
                        .map_err(anyhow::Error::from)
                        .and_then(|mut record| {
                            record.project = project_overlay
                                .map(
                                    serde_json::from_slice::<
                                        Option<crate::analytics::AnalyticsProjectIdentity>,
                                    >,
                                )
                                .transpose()?
                                .flatten();
                            Ok(record)
                        });
                match record {
                    Ok(record) => {
                        let pricing_provider = crate::providers::agent_provider(record.agent);
                        let used_models = record
                            .days
                            .values()
                            .flat_map(|day| day.models.iter().map(|model| model.model.as_str()))
                            .collect::<std::collections::BTreeSet<_>>();
                        let pricing_is_stale = used_models.into_iter().any(|model| {
                            let Some(current_revision) =
                                pricing_provider.analytics_pricing_revision(model)
                            else {
                                return false;
                            };
                            record.model_pricing_revisions.get(model).map_or_else(
                                || current_revision != "unpriced",
                                |cached_revision| cached_revision != &current_revision,
                            )
                        });
                        if pricing_is_stale {
                            stale_pricing_keys.insert((
                                session_id.to_string(),
                                agent.to_string(),
                                session_path.to_string(),
                            ));
                        }
                        records.push(record);
                    }
                    Err(_) => {
                        invalid = true;
                        invalid_overview_keys.insert((
                            session_id.to_string(),
                            agent.to_string(),
                            session_path.to_string(),
                        ));
                    }
                }
                Ok(())
            },
        )?;

        if invalid || !stale_pricing_keys.is_empty() {
            if invalid {
                records.clear();
            } else {
                records.retain(|record| {
                    !stale_pricing_keys.contains(&(
                        record.session_id.clone(),
                        agent_label(record.agent).to_string(),
                        record.session_path.display().to_string(),
                    ))
                });
            }
            let mut cache_repairs = Vec::new();
            let mut stmt = self.sessions.conn.prepare(
                "SELECT session_id, agent, session_path, analytics_json, parser_state_json
                 FROM scoped_session_analytics
                 WHERE scope_key = ?1
                   AND (?2 IS NULL OR agent = ?2)
                   AND overview_indexed = 1
                   AND event_max_date >= ?3",
            )?;
            let rows = stmt.query_map(params![scope_key.as_str(), agent_value, cutoff], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;
            for row in rows {
                let (session_id, agent, session_path, source_json, parser_state_json) = row?;
                let overview_key = (session_id.clone(), agent.clone(), session_path.clone());
                if !invalid
                    && !stale_pricing_keys.contains(&overview_key)
                    && !invalid_overview_keys.contains(&overview_key)
                {
                    continue;
                }
                let analytics_json = match decompress_analytics_json(&source_json) {
                    Ok(value) => value,
                    Err(error) => {
                        warnings.push(format!("invalid scoped analytics cache row: {error}"));
                        continue;
                    }
                };
                match (
                    serde_json::from_str::<crate::analytics::SessionAnalytics>(&analytics_json),
                    serde_json::from_str::<crate::analytics::AnalyticsParserState>(
                        &parser_state_json,
                    ),
                ) {
                    (Ok(analytics), Ok(state)) => {
                        let source_record = SessionAnalyticsRecord {
                            analytics,
                            state,
                            file_mtime: 0,
                            file_size: 0,
                        };
                        let overview = analytics::overview_record(&source_record);
                        if invalid_overview_keys.contains(&overview_key)
                            || stale_pricing_keys.contains(&overview_key)
                        {
                            cache_repairs.push(SessionAnalyticsOverviewCacheRepair {
                                session_id,
                                agent,
                                session_path,
                                overview: overview.clone(),
                                analytics_json: source_json,
                                parser_state_json,
                            });
                        }
                        records.push(overview);
                    }
                    (Err(error), _) | (_, Err(error)) => {
                        warnings.push(format!("invalid scoped analytics cache row: {error}"));
                    }
                }
            }

            if !cache_repairs.is_empty() {
                match self
                    .repair_session_analytics_overview_cache_for_scope(scope_key, &cache_repairs)
                {
                    Ok(repaired_count) if repaired_count > 0 => {
                        crate::logging::global().info(
                            "analytics overview cache repaired",
                            serde_json::json!({
                                "scopeKey": scope_key.as_str(),
                                "recordCount": repaired_count,
                            }),
                        );
                    }
                    Ok(_) => {}
                    Err(error) => {
                        crate::logging::global().warn(
                            "analytics overview cache repair failed",
                            serde_json::json!({
                                "scopeKey": scope_key.as_str(),
                                "recordCount": cache_repairs.len(),
                                "error": format!("{error:#}"),
                            }),
                        );
                    }
                }
            }
        }
        Ok((records, warnings))
    }

    fn repair_session_analytics_overview_cache_for_scope(
        &self,
        scope_key: &ScopeKey,
        repairs: &[SessionAnalyticsOverviewCacheRepair],
    ) -> Result<usize> {
        struct PreparedRepair<'a> {
            repair: &'a SessionAnalyticsOverviewCacheRepair,
            overview_json: String,
        }

        let prepared = repairs
            .iter()
            .map(|repair| {
                Ok(PreparedRepair {
                    repair,
                    overview_json: serde_json::to_string(&repair.overview)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        self.with_session_write_transaction("repair_session_analytics_overview_cache", |tx| {
            let mut repaired_count = 0;
            for prepared in &prepared {
                let repair = prepared.repair;
                repaired_count += shared_cache::execute_changed(
                    tx,
                    "UPDATE scoped_session_analytics_overview
                     SET event_min_date = ?1,
                         event_max_date = ?2,
                         has_activity = ?3,
                         overview_json = ?4
                     WHERE scope_key = ?5
                       AND session_id = ?6
                       AND agent = ?7
                       AND session_path = ?8
                       AND EXISTS (
                           SELECT 1 FROM scoped_session_analytics source
                           WHERE source.scope_key = ?5
                             AND source.session_id = ?6
                             AND source.agent = ?7
                             AND source.session_path = ?8
                             AND source.analytics_json = ?9
                             AND source.parser_state_json = ?10
                       )",
                    params![
                        repair.overview.first,
                        repair.overview.last,
                        repair.overview.has_activity,
                        prepared.overview_json,
                        scope_key.as_str(),
                        repair.session_id,
                        repair.agent,
                        repair.session_path,
                        repair.analytics_json,
                        repair.parser_state_json,
                    ],
                )?;
            }
            Ok(repaired_count)
        })
    }
}

fn path_matches_cwd_roots(candidate: Option<&PathBuf>, roots: &[PathBuf], exact: bool) -> bool {
    let Some(candidate) = candidate else {
        return false;
    };
    let canonical = canonical_workspace_root(candidate);
    roots.iter().any(|root| {
        if exact {
            candidate.as_path() == root.as_path() || canonical.as_path() == root.as_path()
        } else {
            candidate.starts_with(root) || canonical.starts_with(root)
        }
    })
}
