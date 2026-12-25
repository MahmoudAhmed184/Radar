use crate::proposal_store::table_exists;
use crate::{DesktopStore, StorageError, parse_dt};
use chrono::Utc;
use radar_core::{
    DEFAULT_PERSONA_NAME, FreelancerPersona, PERSONA_MAX_COUNT, PersonaFields, PersonaLanguage,
    format_utc_secs, generate_uuid_v4, seed_language_from_preferred, truncate_utc_secs,
    validate_persona_fields,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::str::FromStr;
use thiserror::Error;

/// Domain-specific errors enforced on `freelancer_personas` transactions (#31).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PersonaError {
    #[error("Cannot delete the last remaining persona.")]
    LastPersona,
    #[error("Cannot delete the active default persona. Mark another persona as default first.")]
    CannotDeleteDefault,
    #[error("Maximum of {PERSONA_MAX_COUNT} personas reached.")]
    MaxPersonasReached,
    #[error("A persona named '{0}' already exists.")]
    DuplicateName(String),
    #[error("Persona not found.")]
    NotFound,
    #[error("{0}")]
    Validation(String),
}

fn now_utc_str() -> String {
    format_utc_secs(truncate_utc_secs(Utc::now()))
}

fn table_has_column(conn: &Connection, table: &str, col: &str) -> Result<bool, StorageError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(cols.iter().any(|c| c == col))
}

fn row_to_persona(r: &rusqlite::Row<'_>) -> rusqlite::Result<FreelancerPersona> {
    let lang_raw: String = r.get(5)?;
    let created_raw: String = r.get(7)?;
    let updated_raw: String = r.get(8)?;
    Ok(FreelancerPersona {
        id: r.get(0)?,
        name: r.get(1)?,
        experience: r.get(2)?,
        portfolio: r.get(3)?,
        tone: r.get(4)?,
        language: PersonaLanguage::from_str(&lang_raw).unwrap_or(PersonaLanguage::Ar),
        is_default: r.get::<_, i64>(6)? != 0,
        created_at: parse_dt(Some(created_raw)).unwrap_or_else(Utc::now),
        updated_at: parse_dt(Some(updated_raw)).unwrap_or_else(Utc::now),
    })
}

pub(crate) fn list_personas_conn(
    conn: &Connection,
) -> Result<Vec<FreelancerPersona>, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, name, experience, portfolio, tone, language, is_default, created_at, updated_at
         FROM freelancer_personas
         ORDER BY is_default DESC, created_at ASC, name COLLATE NOCASE ASC",
    )?;
    let rows = stmt
        .query_map([], row_to_persona)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn get_persona_conn(
    conn: &Connection,
    id: &str,
) -> Result<Option<FreelancerPersona>, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, name, experience, portfolio, tone, language, is_default, created_at, updated_at
         FROM freelancer_personas
         WHERE id = ?1",
    )?;
    Ok(stmt.query_row(params![id], row_to_persona).optional()?)
}

/// Reads optional legacy `freelancer_profile.bio` and `preferred_languages` if `#23`'s table exists.
fn read_legacy_bio_seed(conn: &Connection) -> Result<(String, PersonaLanguage), StorageError> {
    if !table_exists(conn, "freelancer_profile")? {
        return Ok((String::new(), PersonaLanguage::Ar));
    }
    let has_bio = table_has_column(conn, "freelancer_profile", "bio")?;
    let has_pref_lang = table_has_column(conn, "freelancer_profile", "preferred_languages")?;
    if !has_bio && !has_pref_lang {
        return Ok((String::new(), PersonaLanguage::Ar));
    }

    let bio = if has_bio {
        conn.query_row("SELECT bio FROM freelancer_profile LIMIT 1", [], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
    } else {
        String::new()
    };

    let pref_lang = if has_pref_lang {
        conn.query_row(
            "SELECT preferred_languages FROM freelancer_profile LIMIT 1",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten()
    } else {
        None
    };

    Ok((bio, seed_language_from_preferred(pref_lang.as_deref())))
}

/// Additive transactional migration `v15 -> v16` (#31):
/// 1. Creates desktop-only `freelancer_personas` table with partial unique default index
///    and case-insensitive unique name index.
/// 2. Seeds one default persona named `"Default"` (language `'ar'`, or seeded from
///    `freelancer_profile.bio` / `preferred_languages` when that table exists).
/// 3. Rebuilds `drafts` once so `drafts.persona_id` carries
///    `REFERENCES freelancer_personas(id) ON DELETE SET NULL` while preserving `persona_name`.
pub(crate) fn migrate_v15_to_v16(conn: &mut Connection) -> Result<(), StorageError> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    if version >= 16 {
        return Ok(());
    }
    let tx = conn.transaction()?;

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS freelancer_personas (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            experience TEXT NOT NULL DEFAULT '',
            portfolio TEXT NOT NULL DEFAULT '',
            tone TEXT NOT NULL DEFAULT '',
            language TEXT NOT NULL DEFAULT 'ar' CHECK (language IN ('ar', 'en')),
            is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_freelancer_personas_single_default
            ON freelancer_personas(is_default) WHERE is_default = 1;
        CREATE UNIQUE INDEX IF NOT EXISTS idx_freelancer_personas_name_nocase
            ON freelancer_personas(name COLLATE NOCASE);",
    )?;

    let count: i64 = tx.query_row("SELECT COUNT(*) FROM freelancer_personas", [], |r| r.get(0))?;
    if count == 0 {
        let (bio, lang) = read_legacy_bio_seed(&tx)?;
        let now = now_utc_str();
        let seeded_id = generate_uuid_v4();
        let capped_bio: String = bio
            .chars()
            .take(radar_core::PERSONA_EXPERIENCE_MAX_CHARS)
            .collect();
        tx.execute(
            "INSERT INTO freelancer_personas (
                id, name, experience, portfolio, tone, language, is_default, created_at, updated_at
             ) VALUES (?1, ?2, ?3, '', '', ?4, 1, ?5, ?5)",
            params![
                seeded_id,
                DEFAULT_PERSONA_NAME,
                capped_bio,
                lang.as_str(),
                now
            ],
        )?;
    }

    // Ensure `drafts.persona_id` enforces `ON DELETE SET NULL` at the SQLite layer while keeping
    // historical `drafts.persona_name` snapshots untouched.
    let drafts_sql: Option<String> = tx
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'drafts'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let needs_drafts_rebuild = drafts_sql
        .as_deref()
        .is_some_and(|sql| !sql.contains("REFERENCES freelancer_personas"));

    if needs_drafts_rebuild {
        let mut stmt = tx.prepare("PRAGMA table_info(drafts)")?;
        let existing_cols: std::collections::HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        drop(stmt);

        if existing_cols.contains("persona_id") {
            // Clear any pre-existing orphaned persona IDs (leaving `persona_name` intact) before adding FK.
            tx.execute(
                "UPDATE drafts SET persona_id = NULL
                 WHERE persona_id IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM freelancer_personas p WHERE p.id = drafts.persona_id)",
                [],
            )?;
        }

        let col_or = |name: &str, fallback: &str| -> String {
            if existing_cols.contains(name) {
                name.to_string()
            } else {
                fallback.to_string()
            }
        };
        let style_expr = if existing_cols.contains("style_example_ids_json") {
            "style_example_ids_json"
        } else if existing_cols.contains("past_proposal_ids_json") {
            "past_proposal_ids_json"
        } else {
            "'[]'"
        };

        let prompt_tpl_fk = if table_exists(&tx, "prompt_templates")? {
            "REFERENCES prompt_templates(id) ON DELETE SET NULL"
        } else {
            ""
        };
        let create_drafts_sql = format!(
            "CREATE TABLE drafts_new (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                job_id INTEGER REFERENCES jobs(id) ON DELETE SET NULL,
                platform TEXT NOT NULL,
                external_job_id TEXT,
                system_prompt_id INTEGER REFERENCES system_prompts(id) ON DELETE SET NULL,
                template_id INTEGER REFERENCES default_templates(id) ON DELETE SET NULL,
                prompt_template_id INTEGER {prompt_tpl_fk},
                draft_text TEXT NOT NULL,
                model_name TEXT,
                execution_mode TEXT,
                provider TEXT,
                prompt_snapshot TEXT,
                suggested_bid REAL,
                suggested_days INTEGER,
                currency TEXT,
                request_id TEXT,
                error_reason TEXT,
                expires_at TEXT,
                user_edited INTEGER NOT NULL DEFAULT 0,
                style_example_ids_json TEXT NOT NULL DEFAULT '[]',
                linter_flags_json TEXT NOT NULL DEFAULT '[]',
                persona_id TEXT REFERENCES freelancer_personas(id) ON DELETE SET NULL,
                persona_name TEXT,
                status TEXT NOT NULL DEFAULT 'draft' CHECK (status IN (
                    'draft', 'final', 'archived', 'queued',
                    'prefilled', 'failed', 'expired', 'superseded'
                )),
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );"
        );
        tx.execute_batch(&create_drafts_sql)?;

        let copy_sql = format!(
            "INSERT INTO drafts_new (
                id, job_id, platform, external_job_id, system_prompt_id, template_id,
                prompt_template_id, draft_text, model_name, execution_mode, provider,
                prompt_snapshot, suggested_bid, suggested_days, currency, request_id,
                error_reason, expires_at, user_edited, style_example_ids_json,
                linter_flags_json, persona_id, persona_name, status, created_at, updated_at
            )
            SELECT
                {}, {}, {}, {}, {}, {},
                {}, {}, {}, {}, {},
                {}, {}, {}, {}, {},
                {}, {}, {}, {},
                {}, {}, {}, {}, {}, {}
            FROM drafts;",
            col_or("id", "NULL"),
            col_or("job_id", "NULL"),
            col_or("platform", "'mostaql'"),
            col_or("external_job_id", "NULL"),
            col_or("system_prompt_id", "NULL"),
            col_or("template_id", "NULL"),
            col_or("prompt_template_id", "NULL"),
            col_or("draft_text", "''"),
            col_or("model_name", "NULL"),
            col_or("execution_mode", "NULL"),
            col_or("provider", "NULL"),
            col_or("prompt_snapshot", "NULL"),
            col_or("suggested_bid", "NULL"),
            col_or("suggested_days", "NULL"),
            col_or("currency", "NULL"),
            col_or("request_id", "NULL"),
            col_or("error_reason", "NULL"),
            col_or("expires_at", "NULL"),
            col_or("user_edited", "0"),
            style_expr,
            col_or("linter_flags_json", "'[]'"),
            col_or("persona_id", "NULL"),
            col_or("persona_name", "NULL"),
            col_or("status", "'draft'"),
            col_or("created_at", "''"),
            col_or("updated_at", "''"),
        );
        tx.execute_batch(&copy_sql)?;
        tx.execute_batch(
            "DROP TABLE drafts;
            ALTER TABLE drafts_new RENAME TO drafts;
            CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_request_id
                ON drafts(request_id) WHERE request_id IS NOT NULL;
            CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_queued_job
                ON drafts(job_id) WHERE status = 'queued' AND job_id IS NOT NULL;",
        )?;
    }

    tx.pragma_update(None, "user_version", 16_i64)?;
    tx.commit()?;
    Ok(())
}

impl DesktopStore {
    /// Lists all saved freelancer personas ordered with the active default first (#31).
    pub fn list_personas(&self) -> Result<Vec<FreelancerPersona>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        list_personas_conn(&conn)
    }

    /// Fetches a single persona by UUID v4 `id` (#31).
    pub fn get_persona(&self, id: &str) -> Result<Option<FreelancerPersona>, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        get_persona_conn(&conn, id)
    }

    /// Returns the active default persona (guaranteed to exist after migration, #31).
    pub fn get_default_persona(&self) -> Result<FreelancerPersona, StorageError> {
        let conn = self.conn.lock().expect("desktop db mutex poisoned");
        let found: Option<FreelancerPersona> = conn
            .query_row(
                "SELECT id, name, experience, portfolio, tone, language, is_default, created_at, updated_at
                 FROM freelancer_personas
                 WHERE is_default = 1
                 LIMIT 1",
                [],
                row_to_persona,
            )
            .optional()?;
        match found {
            Some(p) => Ok(p),
            None => list_personas_conn(&conn)?
                .into_iter()
                .next()
                .ok_or_else(|| PersonaError::NotFound.into()),
        }
    }

    /// Creates a new persona inside one transaction enforcing `<= 10` rows and unique name (#31).
    pub fn create_persona(
        &self,
        fields: &PersonaFields,
    ) -> Result<FreelancerPersona, StorageError> {
        let (name, experience, portfolio, tone) = validate_persona_fields(
            &fields.name,
            &fields.experience,
            &fields.portfolio,
            &fields.tone,
        )
        .map_err(PersonaError::Validation)?;

        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        let count: i64 =
            tx.query_row("SELECT COUNT(*) FROM freelancer_personas", [], |r| r.get(0))?;
        if count as usize >= PERSONA_MAX_COUNT {
            return Err(PersonaError::MaxPersonasReached.into());
        }

        let dup: Option<String> = tx
            .query_row(
                "SELECT id FROM freelancer_personas WHERE name = ?1 COLLATE NOCASE LIMIT 1",
                params![name],
                |r| r.get(0),
            )
            .optional()?;
        if dup.is_some() {
            return Err(PersonaError::DuplicateName(name).into());
        }

        let effective_default = fields.is_default || count == 0;
        if effective_default {
            tx.execute(
                "UPDATE freelancer_personas SET is_default = 0 WHERE is_default = 1",
                [],
            )?;
        }

        let id = generate_uuid_v4();
        let now = now_utc_str();
        tx.execute(
            "INSERT INTO freelancer_personas (
                id, name, experience, portfolio, tone, language, is_default, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                id,
                name,
                experience,
                portfolio,
                tone,
                fields.language.as_str(),
                i64::from(effective_default),
                now,
            ],
        )?;
        let created = get_persona_conn(&tx, &id)?.ok_or(PersonaError::NotFound)?;
        tx.commit()?;
        Ok(created)
    }

    /// Updates an existing persona inside one transaction (#31).
    /// Setting `fields.is_default = true` atomically moves the default flag to this row.
    /// Directly unsetting `is_default` on the active default is rejected so a default always exists.
    pub fn update_persona(
        &self,
        id: &str,
        fields: &PersonaFields,
    ) -> Result<FreelancerPersona, StorageError> {
        let (name, experience, portfolio, tone) = validate_persona_fields(
            &fields.name,
            &fields.experience,
            &fields.portfolio,
            &fields.tone,
        )
        .map_err(PersonaError::Validation)?;

        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;

        let existing = get_persona_conn(&tx, id)?.ok_or(PersonaError::NotFound)?;

        let dup: Option<String> = tx
            .query_row(
                "SELECT id FROM freelancer_personas
                 WHERE name = ?1 COLLATE NOCASE AND id != ?2 LIMIT 1",
                params![name, id],
                |r| r.get(0),
            )
            .optional()?;
        if dup.is_some() {
            return Err(PersonaError::DuplicateName(name).into());
        }

        if existing.is_default && !fields.is_default {
            return Err(PersonaError::Validation(
                "Mark another persona as default first.".to_string(),
            )
            .into());
        }

        if fields.is_default && !existing.is_default {
            tx.execute(
                "UPDATE freelancer_personas SET is_default = 0 WHERE is_default = 1",
                [],
            )?;
        }

        let now = now_utc_str();
        tx.execute(
            "UPDATE freelancer_personas
             SET name = ?1, experience = ?2, portfolio = ?3, tone = ?4,
                 language = ?5, is_default = ?6, updated_at = ?7
             WHERE id = ?8",
            params![
                name,
                experience,
                portfolio,
                tone,
                fields.language.as_str(),
                i64::from(fields.is_default),
                now,
                id,
            ],
        )?;
        let updated = get_persona_conn(&tx, id)?.ok_or(PersonaError::NotFound)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Switches the active default persona inside a single SQLite transaction (#31).
    pub fn set_default_persona(&self, id: &str) -> Result<FreelancerPersona, StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let _existing = get_persona_conn(&tx, id)?.ok_or(PersonaError::NotFound)?;
        let now = now_utc_str();
        tx.execute(
            "UPDATE freelancer_personas SET is_default = 0 WHERE is_default = 1 AND id != ?1",
            params![id],
        )?;
        tx.execute(
            "UPDATE freelancer_personas SET is_default = 1, updated_at = ?1 WHERE id = ?2",
            params![now, id],
        )?;
        let updated = get_persona_conn(&tx, id)?.ok_or(PersonaError::NotFound)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Deletes a non-default persona when more than one row exists (#31).
    /// SQLite's `drafts.persona_id ON DELETE SET NULL` clears the FK while preserving `drafts.persona_name`.
    pub fn delete_persona(&self, id: &str) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().expect("desktop db mutex poisoned");
        let tx = conn.transaction()?;
        let count: i64 =
            tx.query_row("SELECT COUNT(*) FROM freelancer_personas", [], |r| r.get(0))?;
        let existing = get_persona_conn(&tx, id)?.ok_or(PersonaError::NotFound)?;
        if count <= 1 {
            return Err(PersonaError::LastPersona.into());
        }
        if existing.is_default {
            return Err(PersonaError::CannotDeleteDefault.into());
        }
        tx.execute("DELETE FROM freelancer_personas WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }
}
