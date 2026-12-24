//! Peer sync persistence through the database-owned transaction boundary.
use super::super::*;
use crate::peer_sync::{
    PeerSyncCategories, PeerSyncConfig, PeerSyncRole, SyncActivityRecord, SyncItemKind,
    SyncItemMetadata, SyncItemRecord,
};

const MAX_SYNC_ACTIVITY_ROWS: i64 = 100;

impl Store {
    pub fn peer_sync_config(&self) -> Result<PeerSyncConfig> {
        with_database_read_lock_retry(|| self.peer_sync_config_once())
    }

    fn peer_sync_config_once(&self) -> Result<PeerSyncConfig> {
        let row = self
            .conn
            .query_row(
                "SELECT device_id, role, listen_addr, remote_url, sync_token,
                        current_rev, last_synced_at, categories_json, updated_at
                 FROM sync_config
                 WHERE id = 1",
                [],
                |row| {
                    let role_raw: String = row.get(1)?;
                    let categories_raw: String = row.get(7)?;
                    Ok((
                        row.get::<_, String>(0)?,
                        role_raw,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, Option<i64>>(6)?,
                        categories_raw,
                        row.get::<_, i64>(8)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            device_id,
            role_raw,
            listen_addr,
            remote_url,
            sync_token,
            current_rev,
            last_synced_at,
            categories_raw,
            updated_at,
        )) = row
        else {
            return Ok(PeerSyncConfig::default_for_new_device());
        };

        let role = PeerSyncRole::parse(&role_raw)?;
        let categories: PeerSyncCategories =
            serde_json::from_str(&categories_raw).context("invalid sync categories")?;
        Ok(PeerSyncConfig {
            device_id,
            role,
            listen_addr,
            remote_url,
            sync_token,
            current_rev: u64::try_from(current_rev.max(0)).unwrap_or(0),
            last_synced_at,
            categories,
            updated_at,
        })
    }

    pub fn save_peer_sync_config(&self, config: &PeerSyncConfig) -> Result<PeerSyncConfig> {
        config.validate()?;
        let now = unix_now() as i64;
        let categories_json = serde_json::to_string(&config.categories)?;
        self.with_named_write_transaction("save_peer_sync_config", |tx| {
            tx.execute(
                "INSERT INTO sync_config (
                    id, device_id, role, listen_addr, remote_url, sync_token,
                    current_rev, last_synced_at, categories_json, updated_at
                 ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                    device_id = excluded.device_id,
                    role = excluded.role,
                    listen_addr = excluded.listen_addr,
                    remote_url = excluded.remote_url,
                    sync_token = excluded.sync_token,
                    current_rev = excluded.current_rev,
                    last_synced_at = excluded.last_synced_at,
                    categories_json = excluded.categories_json,
                    updated_at = excluded.updated_at",
                params![
                    config.device_id,
                    config.role.as_str(),
                    config.listen_addr,
                    config.remote_url,
                    config.sync_token,
                    i64::try_from(config.current_rev).unwrap_or(i64::MAX),
                    config.last_synced_at,
                    categories_json,
                    now,
                ],
            )?;
            Ok(())
        })?;
        let mut saved = config.clone();
        saved.updated_at = now;
        Ok(saved)
    }

    pub fn update_peer_sync_revision(
        &self,
        current_rev: u64,
        last_synced_at: Option<i64>,
    ) -> Result<()> {
        let now = unix_now() as i64;
        self.with_named_write_transaction("update_peer_sync_revision", |tx| {
            tx.execute(
                "UPDATE sync_config
                 SET current_rev = ?1,
                     last_synced_at = COALESCE(?2, last_synced_at),
                     updated_at = ?3
                 WHERE id = 1",
                params![
                    i64::try_from(current_rev).unwrap_or(i64::MAX),
                    last_synced_at,
                    now,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_sync_items(&self) -> Result<Vec<SyncItemRecord>> {
        with_database_read_lock_retry(|| self.list_sync_items_once())
    }

    fn list_sync_items_once(&self) -> Result<Vec<SyncItemRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT entity_id, kind, logical_key, display_name, metadata_json,
                    content_sha256, base_sha256, main_rev, deleted, base_deleted, updated_at
             FROM sync_items
             ORDER BY entity_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, i64>(9)?,
                row.get::<_, i64>(10)?,
            ))
        })?;

        let mut items = Vec::new();
        for row in rows {
            let (
                entity_id,
                kind_raw,
                logical_key,
                display_name,
                metadata_json,
                content_sha256,
                base_sha256,
                main_rev,
                deleted,
                base_deleted,
                updated_at,
            ) = row?;
            let kind = SyncItemKind::parse(&kind_raw)?;
            let metadata: SyncItemMetadata =
                serde_json::from_str(&metadata_json).context("invalid sync item metadata")?;
            items.push(SyncItemRecord {
                entity_id,
                kind,
                logical_key,
                display_name,
                metadata,
                content_sha256,
                base_sha256,
                main_rev: u64::try_from(main_rev.max(0)).unwrap_or(0),
                deleted: deleted != 0,
                base_deleted: base_deleted != 0,
                updated_at,
            });
        }
        Ok(items)
    }

    pub fn upsert_sync_items(&self, items: &[SyncItemRecord]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let encoded = items
            .iter()
            .map(|item| Ok((item, serde_json::to_string(&item.metadata)?)))
            .collect::<Result<Vec<_>>>()?;
        self.with_named_write_transaction("upsert_sync_items", |tx| {
            for (item, metadata_json) in &encoded {
                tx.execute(
                    "INSERT INTO sync_items (
                        entity_id, kind, logical_key, display_name, metadata_json,
                        content_sha256, base_sha256, main_rev, deleted, base_deleted, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                     ON CONFLICT(entity_id) DO UPDATE SET
                        kind = excluded.kind,
                        logical_key = excluded.logical_key,
                        display_name = excluded.display_name,
                        metadata_json = excluded.metadata_json,
                        content_sha256 = excluded.content_sha256,
                        base_sha256 = excluded.base_sha256,
                        main_rev = excluded.main_rev,
                        deleted = excluded.deleted,
                        base_deleted = excluded.base_deleted,
                        updated_at = excluded.updated_at",
                    params![
                        item.entity_id,
                        item.kind.as_str(),
                        item.logical_key,
                        item.display_name,
                        metadata_json,
                        item.content_sha256,
                        item.base_sha256,
                        i64::try_from(item.main_rev).unwrap_or(i64::MAX),
                        i64::from(item.deleted),
                        i64::from(item.base_deleted),
                        item.updated_at,
                    ],
                )?;
            }
            Ok(())
        })
    }

    pub fn clear_sync_items(&self) -> Result<()> {
        self.with_named_write_transaction("clear_sync_items", |tx| {
            tx.execute("DELETE FROM sync_items", [])?;
            Ok(())
        })
    }

    pub fn list_sync_exclusions(&self) -> Result<BTreeSet<String>> {
        with_database_read_lock_retry(|| self.list_sync_exclusions_once())
    }

    fn list_sync_exclusions_once(&self) -> Result<BTreeSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT entity_id FROM sync_exclusions ORDER BY entity_id ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<BTreeSet<_>>>()
            .map_err(Into::into)
    }

    pub fn replace_sync_exclusions(&self, ids: &[String]) -> Result<BTreeSet<String>> {
        let normalized = ids
            .iter()
            .map(|id| id.trim())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect::<BTreeSet<_>>();
        self.with_named_write_transaction("replace_sync_exclusions", |tx| {
            tx.execute("DELETE FROM sync_exclusions", [])?;
            for id in &normalized {
                tx.execute(
                    "INSERT INTO sync_exclusions (entity_id) VALUES (?1)",
                    params![id],
                )?;
                // Drop tracking rows for excluded items so exclusion never emits a delete tombstone
                // and re-including later reconciles cleanly.
                tx.execute(
                    "DELETE FROM sync_items WHERE entity_id = ?1",
                    params![id],
                )?;
            }
            Ok(())
        })?;
        Ok(normalized)
    }

    pub fn append_sync_activity(&self, entries: &[SyncActivityRecord]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        self.with_named_write_transaction("append_sync_activity", |tx| {
            for entry in entries {
                tx.execute(
                    "INSERT INTO sync_activity (
                        created_at, direction, kind, entity_id, display_name, action, detail
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        entry.created_at,
                        entry.direction,
                        entry.kind,
                        entry.entity_id,
                        entry.display_name,
                        entry.action,
                        entry.detail,
                    ],
                )?;
            }
            tx.execute(
                "DELETE FROM sync_activity
                 WHERE id NOT IN (
                     SELECT id FROM sync_activity ORDER BY id DESC LIMIT ?1
                 )",
                params![MAX_SYNC_ACTIVITY_ROWS],
            )?;
            Ok(())
        })
    }

    pub fn list_sync_activity(&self, limit: usize) -> Result<Vec<SyncActivityRecord>> {
        with_database_read_lock_retry(|| self.list_sync_activity_once(limit))
    }

    fn list_sync_activity_once(&self, limit: usize) -> Result<Vec<SyncActivityRecord>> {
        let limit = i64::try_from(limit.clamp(1, 100)).unwrap_or(20);
        let mut stmt = self.conn.prepare(
            "SELECT id, created_at, direction, kind, entity_id, display_name, action, detail
             FROM sync_activity
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |row| {
            Ok(SyncActivityRecord {
                id: row.get(0)?,
                created_at: row.get(1)?,
                direction: row.get(2)?,
                kind: row.get(3)?,
                entity_id: row.get(4)?,
                display_name: row.get(5)?,
                action: row.get(6)?,
                detail: row.get(7)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn delete_skill_source_for_workspace(
        &self,
        workspace_root: &Path,
        skill_path: &Path,
    ) -> Result<()> {
        let scope_key = workspace_scope_key(&canonical_workspace_root(workspace_root))?;
        let resource = crate::coordination::canonical_resource_path(skill_path)?;
        self.with_named_write_transaction("delete_skill_source_for_workspace", |tx| {
            tx.execute(
                "DELETE FROM scoped_skill_sources WHERE scope_key = ?1 AND skill_path = ?2",
                params![scope_key.as_str(), skill_path.display().to_string()],
            )?;
            tx.execute(
                "DELETE FROM scoped_skill_snapshots WHERE scope_key = ?1 AND skill_path = ?2",
                params![scope_key.as_str(), skill_path.display().to_string()],
            )?;
            self.mark_projection_resources_in_tx(
                tx,
                &scope_key,
                "skills",
                std::slice::from_ref(&resource),
                false,
                true,
            )?;
            Ok(())
        })
    }
}
