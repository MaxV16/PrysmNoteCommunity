//! First-boot schema provisioning for a fresh PostgreSQL database.
//!
//! Up to now the schema was created by the Python backend's startup
//! `ensure_schema`. With the backend cut over to Rust, the server owns that
//! bootstrap: [`ensure_schema`] applies the embedded DDL (`sql/core_schema.sql`,
//! captured from the live reference schema) exactly once when the database has
//! no `users` table.
//!
//! Existing databases (including production, which Python already provisioned)
//! are detected by that marker and skipped, so this is a no-op on every boot
//! after the first. A blocking transaction-scoped advisory lock serializes
//! concurrent workers so two processes cannot race the bootstrap.

use sqlx::PgPool;

/// Transaction-scoped advisory lock key for schema provisioning. Distinct from
/// the background-loop leader key so the two never contend.
const PROVISION_LOCK_KEY: i64 = 0x7072_7973_6d73_6368; // "prysm sch"

const CORE_SCHEMA_SQL: &str = include_str!("../sql/core_schema.sql");

/// Idempotent additive migrations, applied on every boot after the initial
/// bootstrap check. On a fresh database these are no-ops (the bootstrap already
/// created the columns/table); on an existing database (production, which the
/// old backend provisioned) they add the inactivity lifecycle columns and the
/// audit table. Every statement is `IF NOT EXISTS`, so reruns are safe and
/// multi-worker boots are serialized by the advisory lock below.
const CORE_MIGRATIONS_SQL: &str = r#"
ALTER TABLE public.users ADD COLUMN IF NOT EXISTS last_active_at timestamp with time zone;
ALTER TABLE public.users ADD COLUMN IF NOT EXISTS inactivity_warned_at timestamp with time zone;

CREATE TABLE IF NOT EXISTS public.account_deletions (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    email_hash character varying(64) NOT NULL,
    reason character varying(32) NOT NULL,
    deleted_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_account_deletions_email_hash ON public.account_deletions USING btree (email_hash);
CREATE INDEX IF NOT EXISTS ix_account_deletions_user_id ON public.account_deletions USING btree (user_id);

-- User image uploads for task descriptions and subtasks. Bytes live in the
-- database so the normal Postgres backup covers them with no extra volume.
CREATE TABLE IF NOT EXISTS public.uploads (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    mime character varying(100) NOT NULL,
    filename character varying(255) NOT NULL,
    size integer NOT NULL,
    data bytea NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    PRIMARY KEY (id)
);

CREATE INDEX IF NOT EXISTS ix_uploads_user_id ON public.uploads USING btree (user_id);

ALTER TABLE public.uploads ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.uploads FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS user_isolation ON public.uploads;
CREATE POLICY user_isolation ON public.uploads USING ((user_id = public.rls_user_id())) WITH CHECK ((user_id = public.rls_user_id()));

-- user_tokens must NOT be row-level-secured: OAuth tokens are Fernet-encrypted
-- and every query scopes by user_id, while core background loops (the calendar
-- pull) read tokens across users on the app pool with no RLS context. A legacy
-- FORCE with no matching policy rejected every token write ("new row violates
-- row-level security policy for table user_tokens"), so clear it on existing
-- databases; fresh databases no longer enable it at all.
ALTER TABLE public.user_tokens NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.user_tokens DISABLE ROW LEVEL SECURITY;

-- Finance lite extensions: a free-text note, who it is owed to/from, a due
-- date, a settled marker and an optional linked task. `receivable` marks money
-- someone owes the user (see the Owed to me view + the AI receivables tools).
ALTER TABLE public.financial_items ADD COLUMN IF NOT EXISTS notes text;
ALTER TABLE public.financial_items ADD COLUMN IF NOT EXISTS counterparty character varying(200);
ALTER TABLE public.financial_items ADD COLUMN IF NOT EXISTS due_date date;
ALTER TABLE public.financial_items ADD COLUMN IF NOT EXISTS settled_at date;
ALTER TABLE public.financial_items ADD COLUMN IF NOT EXISTS receivable boolean NOT NULL DEFAULT false;
ALTER TABLE public.financial_items ADD COLUMN IF NOT EXISTS linked_task_id uuid;

-- Per-member task sharing: a NULL user_id is a whole-team share, a set value
-- targets one teammate (see task::access_condition + the drawer share popover).
ALTER TABLE public.task_shares ADD COLUMN IF NOT EXISTS user_id uuid;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'task_shares_user_id_fkey'
    ) THEN
        ALTER TABLE public.task_shares
            ADD CONSTRAINT task_shares_user_id_fkey
            FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS ix_task_shares_user ON public.task_shares USING btree (user_id);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'financial_items_linked_task_id_fkey'
    ) THEN
        ALTER TABLE public.financial_items
            ADD CONSTRAINT financial_items_linked_task_id_fkey
            FOREIGN KEY (linked_task_id) REFERENCES public.tasks(id) ON DELETE SET NULL;
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS ix_financial_items_user_due ON public.financial_items USING btree (user_id, due_date);

-- The MCP PAT lookup runs pre-auth on the BYPASSRLS system pool because
-- api_tokens is FORCE ROW LEVEL SECURITY and the app role is NOBYPASSRLS (the
-- app pool would see zero rows and reject every valid token). zz-init-roles.sh
-- grants the system role via default privileges, but a database provisioned
-- before that block existed lacks the grant; re-assert it here (the app role
-- owns the table, so it may grant). No-op on databases without the system role.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'prysm_system') THEN
        GRANT SELECT, UPDATE ON public.api_tokens TO prysm_system;
        -- The MCP OAuth token endpoint (crates/ee/src/mcp_oauth.rs) reads a
        -- user's token_version on the system pool, because an authorization
        -- code is exchanged before any user context exists. Without this grant
        -- the exchange silently failed with "invalid_grant" right after the
        -- browser approval, so no AI app could ever finish connecting.
        GRANT SELECT ON public.users TO prysm_system;
    END IF;
END $$;

-- Recurring tasks: occurrence rows used to be stored in the subtask column
-- (parent_task_id), so the UI hid them as subtasks and they never showed on the
-- timeline. Occurrences now point at their template through a dedicated
-- recurrence_parent_id, leaving parent_task_id exclusively for real subtasks.
ALTER TABLE public.tasks ADD COLUMN IF NOT EXISTS recurrence_parent_id uuid;

-- Per-task scheduled reminders: a one-off UTC fire time plus the delivery
-- channels chosen for that task. reminder_enabled stays the master switch and
-- existing rows keep their current behaviour (no reminder_at means the legacy
-- due-date/global-time engine handles them).
ALTER TABLE public.tasks ADD COLUMN IF NOT EXISTS reminder_at timestamp with time zone;
-- Older databases (and the old bootstrap SQL) created is_all_day NOT NULL with
-- no default, so inserts that omit it (the reminder engine test, scripts) fail.
ALTER TABLE public.tasks ALTER COLUMN is_all_day SET DEFAULT false;
ALTER TABLE public.tasks ALTER COLUMN is_archived SET DEFAULT false;
ALTER TABLE public.tasks ADD COLUMN IF NOT EXISTS reminder_inapp boolean NOT NULL DEFAULT true;
ALTER TABLE public.tasks ADD COLUMN IF NOT EXISTS reminder_push boolean NOT NULL DEFAULT false;
ALTER TABLE public.tasks ADD COLUMN IF NOT EXISTS reminder_email boolean NOT NULL DEFAULT false;

CREATE INDEX IF NOT EXISTS ix_tasks_reminder_at ON public.tasks USING btree (reminder_at) WHERE reminder_at IS NOT NULL AND deleted_at IS NULL;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conname = 'tasks_recurrence_parent_id_fkey'
    ) THEN
        ALTER TABLE public.tasks
            ADD CONSTRAINT tasks_recurrence_parent_id_fkey
            FOREIGN KEY (recurrence_parent_id) REFERENCES public.tasks(id) ON DELETE CASCADE;
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS idx_tasks_recurrence_parent ON public.tasks USING btree (recurrence_parent_id);
CREATE INDEX IF NOT EXISTS idx_tasks_recurrence_parent_start_date ON public.tasks USING btree (recurrence_parent_id, start_date);

-- Incremental sync pages by (user_id, updated_at); without this every sync
-- tick sorts the user's whole task set. Partial on live rows because the sync
-- query filters deleted_at.
CREATE INDEX IF NOT EXISTS ix_tasks_user_updated_at ON public.tasks USING btree (user_id, updated_at) WHERE deleted_at IS NULL;
-- Reminder dedupe probes notification_logs per reminder task.
CREATE INDEX IF NOT EXISTS ix_notification_logs_task_kind ON public.notification_logs USING btree (task_id, kind, sent_at DESC);
-- Calendar reconciliation looks events up by user + task + action.
CREATE INDEX IF NOT EXISTS ix_calendar_events_user_task_action ON public.calendar_events USING btree (user_id, task_id, sync_action);
-- Tag reuse is looked up by (user, name) on every task write.
CREATE INDEX IF NOT EXISTS ix_tags_user_name ON public.tags USING btree (user_id, name);
-- The workflow sweep reads every row for one preference key on the system pool.
CREATE INDEX IF NOT EXISTS ix_user_preferences_key ON public.user_preferences USING btree (key);

-- api_keys and task_embeddings were FORCE RLS with no policy, so the
-- NOBYPASSRLS app role could neither read nor write BYOK keys and embeddings.
ALTER TABLE public.api_keys ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.api_keys FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS user_isolation ON public.api_keys;
CREATE POLICY user_isolation ON public.api_keys USING ((user_id = public.rls_user_id())) WITH CHECK ((user_id = public.rls_user_id()));

ALTER TABLE public.task_embeddings ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.task_embeddings FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS user_isolation ON public.task_embeddings;
CREATE POLICY user_isolation ON public.task_embeddings
    USING ((EXISTS (SELECT 1 FROM public.tasks t WHERE t.id = task_embeddings.task_id AND t.user_id = public.rls_user_id())))
    WITH CHECK ((EXISTS (SELECT 1 FROM public.tasks t WHERE t.id = task_embeddings.task_id AND t.user_id = public.rls_user_id())));

-- Notes used to be keyed on the client-supplied id alone, so two accounts that
-- happened to use the same id collided (the second insert failed). Every note
-- query is already scoped by user_id, so the primary key belongs on
-- (user_id, id). Only rewrite it once: the DO block no-ops on later boots.
DO $$
BEGIN
    IF EXISTS (
        SELECT 1
        FROM pg_constraint c
        JOIN pg_class t ON t.oid = c.conrelid
        JOIN pg_namespace n ON n.oid = t.relnamespace
        WHERE n.nspname = 'public'
          AND t.relname = 'notes'
          AND c.conname = 'notes_pkey'
          AND array_length(c.conkey, 1) = 1
    ) THEN
        ALTER TABLE public.notes DROP CONSTRAINT notes_pkey;
        ALTER TABLE public.notes ADD CONSTRAINT notes_pkey PRIMARY KEY (user_id, id);
    END IF;
END $$;

-- Backfill existing occurrence rows from parent_task_id into
-- recurrence_parent_id. A real subtask never has a start_date (insert_subtask
-- does not set one) while an occurrence always does, so start_date IS NOT NULL
-- distinguishes them. tasks is FORCE ROW LEVEL SECURITY; the app role owns the
-- table, so clear FORCE for the backfill and re-enable it in the same
-- transaction.
ALTER TABLE public.tasks NO FORCE ROW LEVEL SECURITY;
UPDATE public.tasks
   SET recurrence_parent_id = parent_task_id,
       parent_task_id = NULL
 WHERE parent_task_id IS NOT NULL
   AND start_date IS NOT NULL
   AND parent_task_id IN (SELECT id FROM public.tasks WHERE recurrence_rule IS NOT NULL);
ALTER TABLE public.tasks FORCE ROW LEVEL SECURITY;

-- Legacy occurrence rows were also missing their template's list and board
-- section (the columns stayed NULL) and never got the template's tags, so once
-- these rows started showing as individual tasks they were still not where the
-- user expected. Fill the gaps from each occurrence's template. Idempotent: only
-- blank fields and missing tags are filled. Both tables are FORCE ROW LEVEL
-- SECURITY, so clear FORCE around the bulk writes and re-enable it in the same
-- transaction.
ALTER TABLE public.tasks NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.task_tags NO FORCE ROW LEVEL SECURITY;
UPDATE public.tasks o
   SET list_id = COALESCE(o.list_id, t.list_id),
       board_section_id = COALESCE(o.board_section_id, t.board_section_id)
  FROM public.tasks t
 WHERE o.recurrence_parent_id = t.id
   AND (o.list_id IS NULL OR o.board_section_id IS NULL);
INSERT INTO public.task_tags (task_id, tag_id)
SELECT o.id, tt.tag_id
  FROM public.tasks o
  JOIN public.task_tags tt ON tt.task_id = o.recurrence_parent_id
 WHERE o.recurrence_parent_id IS NOT NULL
ON CONFLICT DO NOTHING;
ALTER TABLE public.task_tags FORCE ROW LEVEL SECURITY;
ALTER TABLE public.tasks FORCE ROW LEVEL SECURITY;

-- Default list consolidation. The unfiltered "no list selected" view is now
-- the user's default "My Tasks" list, so every task, timeline section and
-- recurrence template/occurrence that lived outside a list (list_id IS NULL)
-- and every task/section on a legacy duplicate "My Tasks" list is merged into
-- the one canonical "My Tasks" row. The merge is idempotent and preserves all
-- rows: tasks move list, timeline sections move list and keep their ids,
-- duplicate lists are deleted only after their tasks/sections/preferences
-- point at the canonical default. Runs with FORCE RLS cleared for the bulk
-- pass and restores it in the same transaction.
ALTER TABLE public.lists NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.tasks NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.board_sections NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.user_preferences NO FORCE ROW LEVEL SECURITY;

INSERT INTO public.lists (user_id, name, position)
SELECT u.id, 'My Tasks',
       COALESCE((SELECT MAX(l.position) + 1 FROM public.lists l WHERE l.user_id = u.id), 0)
  FROM public.users u
 WHERE (EXISTS (SELECT 1 FROM public.tasks t WHERE t.user_id = u.id)
        OR EXISTS (SELECT 1 FROM public.lists l WHERE l.user_id = u.id))
   AND NOT EXISTS (
       SELECT 1 FROM public.lists l
        WHERE l.user_id = u.id AND lower(btrim(l.name)) = 'my tasks'
   );

CREATE TEMP TABLE _prysm_default_lists ON COMMIT DROP AS
SELECT DISTINCT ON (l.user_id) l.user_id, l.id AS default_id
  FROM public.lists l
 WHERE lower(btrim(l.name)) = 'my tasks'
 ORDER BY l.user_id, (l.name = 'My Tasks') DESC, l.position, l.created_at, l.id;

CREATE TEMP TABLE _prysm_duplicate_default_lists ON COMMIT DROP AS
SELECT l.id AS list_id, l.user_id, d.default_id
  FROM public.lists l
  JOIN _prysm_default_lists d ON d.user_id = l.user_id
 WHERE l.id <> d.default_id
   AND lower(btrim(l.name)) = 'my tasks';

UPDATE public.lists l
   SET name = 'My Tasks'
  FROM _prysm_default_lists d
 WHERE l.id = d.default_id
   AND l.name <> 'My Tasks';

UPDATE public.tasks t
   SET list_id = d.default_id
  FROM _prysm_default_lists d
 WHERE t.user_id = d.user_id
   AND (t.list_id IS NULL
        OR EXISTS (
            SELECT 1 FROM _prysm_duplicate_default_lists du
             WHERE du.user_id = t.user_id AND du.list_id = t.list_id
        ));

UPDATE public.board_sections b
   SET list_id = d.default_id
  FROM _prysm_default_lists d
 WHERE b.user_id = d.user_id
   AND ((b.kind = 'timeline' AND b.list_id IS NULL)
        OR EXISTS (
            SELECT 1 FROM _prysm_duplicate_default_lists du
             WHERE du.user_id = b.user_id AND du.list_id = b.list_id
        ));

WITH ranked AS (
    SELECT b.id,
           (row_number() OVER (
               PARTITION BY b.user_id, b.kind, b.list_id
               ORDER BY b.position, b.created_at, b.id
           ) - 1)::int AS position
      FROM public.board_sections b
      JOIN _prysm_default_lists d
        ON d.user_id = b.user_id AND d.default_id = b.list_id
)
UPDATE public.board_sections b
   SET position = r.position
  FROM ranked r
 WHERE b.id = r.id AND b.position <> r.position;

DELETE FROM public.lists l
USING _prysm_duplicate_default_lists du
WHERE l.id = du.list_id;

UPDATE public.user_preferences p
   SET value = to_json(du.default_id::text), updated_at = now()
  FROM _prysm_duplicate_default_lists du
 WHERE p.user_id = du.user_id
   AND p.key IN ('active_list', 'default_list')
   AND json_typeof(p.value) = 'string'
   AND (p.value::jsonb #>> '{}') = du.list_id::text;

DO $$
DECLARE
    pref RECORD;
    du RECORD;
    val_json jsonb;
    existing jsonb;
BEGIN
    FOR pref IN
        SELECT p.id, p.user_id, p.value::jsonb AS val
          FROM public.user_preferences p
         WHERE p.key = 'list_views'
           AND json_typeof(p.value) = 'object'
           AND EXISTS (
               SELECT 1 FROM _prysm_duplicate_default_lists d
                WHERE d.user_id = p.user_id
           )
    LOOP
        val_json := pref.val;
        FOR du IN
            SELECT d.list_id, d.default_id
              FROM _prysm_duplicate_default_lists d
             WHERE d.user_id = pref.user_id
        LOOP
            IF val_json ? du.list_id::text THEN
                existing := val_json -> du.list_id::text;
                val_json := val_json - du.list_id::text;
                IF NOT (val_json ? du.default_id::text) THEN
                    val_json := jsonb_set(val_json, ARRAY[du.default_id::text], existing, true);
                END IF;
            END IF;
        END LOOP;
        UPDATE public.user_preferences
           SET value = val_json::json, updated_at = now()
         WHERE id = pref.id;
    END LOOP;
END $$;

DO $$
DECLARE
    pref RECORD;
    section_json jsonb;
    updated_section jsonb;
    next_sections jsonb;
    next_ids jsonb;
    raw_id text;
    mapped_id text;
    seen text[];
BEGIN
    FOR pref IN
        SELECT p.id, p.user_id, p.value::jsonb AS val
          FROM public.user_preferences p
         WHERE p.key = 'list_sections'
           AND json_typeof(p.value) = 'object'
           AND EXISTS (
               SELECT 1 FROM _prysm_duplicate_default_lists d
                WHERE d.user_id = p.user_id
           )
    LOOP
        IF jsonb_typeof(pref.val -> 'sections') <> 'array' THEN
            CONTINUE;
        END IF;
        next_sections := '[]'::jsonb;
        FOR section_json IN
            SELECT value FROM jsonb_array_elements(pref.val -> 'sections')
        LOOP
            updated_section := section_json;
            IF jsonb_typeof(updated_section -> 'listIds') = 'array' THEN
                seen := ARRAY[]::text[];
                next_ids := '[]'::jsonb;
                FOR raw_id IN
                    SELECT value FROM jsonb_array_elements_text(updated_section -> 'listIds')
                LOOP
                    SELECT d.default_id::text INTO mapped_id
                      FROM _prysm_duplicate_default_lists d
                     WHERE d.user_id = pref.user_id AND d.list_id::text = raw_id
                     LIMIT 1;
                    IF mapped_id IS NULL THEN
                        mapped_id := raw_id;
                    END IF;
                    IF NOT (mapped_id = ANY(seen)) THEN
                        seen := array_append(seen, mapped_id);
                        next_ids := next_ids || to_jsonb(mapped_id);
                    END IF;
                    mapped_id := NULL;
                END LOOP;
                updated_section := jsonb_set(updated_section, '{listIds}', next_ids);
            END IF;
            next_sections := next_sections || jsonb_build_array(updated_section);
        END LOOP;
        UPDATE public.user_preferences
           SET value = jsonb_set(pref.val, '{sections}', next_sections)::json,
               updated_at = now()
         WHERE id = pref.id;
    END LOOP;
END $$;

ALTER TABLE public.user_preferences FORCE ROW LEVEL SECURITY;
ALTER TABLE public.board_sections FORCE ROW LEVEL SECURITY;
ALTER TABLE public.tasks FORCE ROW LEVEL SECURITY;
ALTER TABLE public.lists FORCE ROW LEVEL SECURITY;

-- Refresh-token rotation lineage. Only the SHA-256 hash of each token is
-- stored (never the raw token); `family_id` groups every rotation of one login
-- so reuse of a rotated token can revoke the lineage. No RLS: the refresh path
-- runs before a user session exists and every query is keyed by the hash.
CREATE TABLE IF NOT EXISTS public.refresh_tokens (
    token_hash character varying(64) NOT NULL,
    family_id uuid NOT NULL,
    user_id uuid NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    issued_at timestamp with time zone DEFAULT now() NOT NULL,
    rotated_at timestamp with time zone,
    revoked_at timestamp with time zone,
    PRIMARY KEY (token_hash)
);

CREATE INDEX IF NOT EXISTS ix_refresh_tokens_family_id ON public.refresh_tokens USING btree (family_id);
CREATE INDEX IF NOT EXISTS ix_refresh_tokens_expires_at ON public.refresh_tokens USING btree (expires_at);

-- ---------------------------------------------------------------------------
-- Vault (core, free in the community build, Premium on hosted)
-- ---------------------------------------------------------------------------
-- Markdown notes with wikilinks, tags, revisions and chunked embeddings. The
-- engine is core so a self-hosted instance gets the whole feature (BYOK for the
-- semantic half); the hosted build gates the routes behind its entitlement
-- provider. Caps are enforced in `vault.rs`, not by the schema.
CREATE TABLE IF NOT EXISTS public.vault_notes (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    title text NOT NULL,
    body text DEFAULT ''::text NOT NULL,
    tags text[] DEFAULT '{}'::text[] NOT NULL,
    aliases text[] DEFAULT '{}'::text[] NOT NULL,
    folder text DEFAULT ''::text NOT NULL,
    pinned boolean DEFAULT false NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    search tsvector GENERATED ALWAYS AS (
        to_tsvector('english'::regconfig, title || ' ' || body)
    ) STORED,
    PRIMARY KEY (id)
);

CREATE INDEX IF NOT EXISTS ix_vault_notes_user_updated
    ON public.vault_notes USING btree (user_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS ix_vault_notes_user_title
    ON public.vault_notes USING btree (user_id, lower(title));
CREATE INDEX IF NOT EXISTS ix_vault_notes_tags
    ON public.vault_notes USING gin (tags);
CREATE INDEX IF NOT EXISTS ix_vault_notes_search
    ON public.vault_notes USING gin (search);

CREATE TABLE IF NOT EXISTS public.vault_links (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    source_note_id uuid NOT NULL,
    target_title text NOT NULL,
    target_note_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    PRIMARY KEY (id)
);

CREATE INDEX IF NOT EXISTS ix_vault_links_user_source
    ON public.vault_links USING btree (user_id, source_note_id);
CREATE INDEX IF NOT EXISTS ix_vault_links_user_target
    ON public.vault_links USING btree (user_id, lower(target_title));

CREATE TABLE IF NOT EXISTS public.vault_revisions (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    note_id uuid NOT NULL,
    title text NOT NULL,
    body text DEFAULT ''::text NOT NULL,
    tags text[] DEFAULT '{}'::text[] NOT NULL,
    aliases text[] DEFAULT '{}'::text[] NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    PRIMARY KEY (id)
);

CREATE INDEX IF NOT EXISTS ix_vault_revisions_note
    ON public.vault_revisions USING btree (user_id, note_id, created_at DESC);

CREATE TABLE IF NOT EXISTS public.vault_templates (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    name text NOT NULL,
    body text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    PRIMARY KEY (id)
);

CREATE INDEX IF NOT EXISTS ix_vault_templates_user
    ON public.vault_templates USING btree (user_id, lower(name));

CREATE TABLE IF NOT EXISTS public.vault_chunks (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    note_id uuid NOT NULL,
    chunk_index integer DEFAULT 0 NOT NULL,
    content text NOT NULL,
    embedding public.vector(1536),
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    PRIMARY KEY (id)
);

CREATE INDEX IF NOT EXISTS ix_vault_chunks_user_note
    ON public.vault_chunks USING btree (user_id, note_id);

ALTER TABLE public.vault_notes ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.vault_notes FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS user_isolation ON public.vault_notes;
CREATE POLICY user_isolation ON public.vault_notes USING ((user_id = public.rls_user_id())) WITH CHECK ((user_id = public.rls_user_id()));

ALTER TABLE public.vault_links ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.vault_links FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS user_isolation ON public.vault_links;
CREATE POLICY user_isolation ON public.vault_links USING ((user_id = public.rls_user_id())) WITH CHECK ((user_id = public.rls_user_id()));

ALTER TABLE public.vault_revisions ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.vault_revisions FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS user_isolation ON public.vault_revisions;
CREATE POLICY user_isolation ON public.vault_revisions USING ((user_id = public.rls_user_id())) WITH CHECK ((user_id = public.rls_user_id()));

ALTER TABLE public.vault_templates ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.vault_templates FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS user_isolation ON public.vault_templates;
CREATE POLICY user_isolation ON public.vault_templates USING ((user_id = public.rls_user_id())) WITH CHECK ((user_id = public.rls_user_id()));

ALTER TABLE public.vault_chunks ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.vault_chunks FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS user_isolation ON public.vault_chunks;
CREATE POLICY user_isolation ON public.vault_chunks USING ((user_id = public.rls_user_id())) WITH CHECK ((user_id = public.rls_user_id()));
"#;

/// Provisions the core schema on a fresh database.
///
/// Runs the embedded bootstrap DDL only when `public.users` is absent (tries the
/// system role pool first, the provisioning role in some deployments, then the
/// app pool), then applies the idempotent additive migrations. The migrations
/// run as the **app** role: on production the app role owns the tables and
/// `zz-init-roles.sh` grants the system role access to objects the app role
/// creates, so new tables/columns are usable by both. Running them as the system
/// role would leave new objects system-owned and the app role without access.
pub async fn ensure_schema(pool: &PgPool, system_pool: &PgPool) -> Result<(), sqlx::Error> {
    match bootstrap(system_pool).await {
        Ok(()) => {}
        Err(err) => {
            tracing::warn!(
                "schema bootstrap via the system pool failed ({err}); retrying on the app pool"
            );
            bootstrap(pool).await?;
        }
    }
    match migrate(pool).await {
        Ok(()) => Ok(()),
        Err(err) => {
            tracing::warn!(
                "schema migrations via the app pool failed ({err}); retrying on the system pool"
            );
            migrate(system_pool).await
        }
    }
}

/// Create the full bootstrap schema only when `public.users` is absent.
async fn bootstrap(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    let exists: bool = sql_query_scalar_infer!("SELECT to_regclass('public.users') IS NOT NULL")
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        tracing::info!("provisioning the core schema on a fresh database");
        sqlx::raw_sql(CORE_SCHEMA_SQL).execute(&mut *tx).await?;
    }
    tx.commit().await
}

/// Apply the idempotent additive migrations on every boot.
async fn migrate(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    sqlx::raw_sql(CORE_MIGRATIONS_SQL).execute(&mut *tx).await?;
    tx.commit().await
}

async fn lock(tx: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sql_query!("SELECT pg_advisory_xact_lock($1)")
        .bind(PROVISION_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `user_tokens` must stay outside row-level security: the core calendar
    /// pull reads tokens across users on the app pool with no RLS context, and
    /// a legacy FORCE with no policy rejected every token write ("new row
    /// violates row-level security policy for table user_tokens"), which broke
    /// GitHub/Slack/email OAuth connects on fresh databases.
    #[test]
    fn user_tokens_is_not_row_level_secured() {
        assert!(!CORE_SCHEMA_SQL.contains("user_tokens ENABLE ROW LEVEL SECURITY"));
        assert!(!CORE_SCHEMA_SQL.contains("user_tokens FORCE ROW LEVEL SECURITY"));
        assert!(CORE_MIGRATIONS_SQL.contains("user_tokens NO FORCE ROW LEVEL SECURITY"));
        assert!(CORE_MIGRATIONS_SQL.contains("user_tokens DISABLE ROW LEVEL SECURITY"));
    }

    /// Note ids come from the client, so they are only unique per account: the
    /// primary key must include `user_id` or two accounts using the same id
    /// collide on insert.
    #[test]
    fn notes_primary_key_is_scoped_to_the_user() {
        assert!(CORE_SCHEMA_SQL.contains("ADD CONSTRAINT notes_pkey PRIMARY KEY (user_id, id)"));
        assert!(CORE_MIGRATIONS_SQL.contains("PRIMARY KEY (user_id, id)"));
    }

    /// The boot migration merges legacy unlisted/duplicate-default data into the
    /// canonical My Tasks list, preserves timeline sections and recurrence rows,
    /// and restores FORCE RLS on every table it touched.
    #[test]
    fn default_list_merge_is_an_idempotent_boot_migration() {
        for needle in [
            "CREATE TEMP TABLE _prysm_default_lists ON COMMIT DROP",
            "CREATE TEMP TABLE _prysm_duplicate_default_lists ON COMMIT DROP",
            "UPDATE public.tasks t",
            "SET list_id = d.default_id",
            "b.kind = 'timeline' AND b.list_id IS NULL",
            "p.key IN ('active_list', 'default_list')",
            "p.key = 'list_views'",
            "p.key = 'list_sections'",
            "DELETE FROM public.lists l",
        ] {
            assert!(CORE_MIGRATIONS_SQL.contains(needle), "missing {needle}");
        }
        assert!(
            CORE_MIGRATIONS_SQL.contains("ALTER TABLE public.lists NO FORCE ROW LEVEL SECURITY")
        );
        assert!(CORE_MIGRATIONS_SQL.contains("ALTER TABLE public.lists FORCE ROW LEVEL SECURITY"));
        assert!(!CORE_MIGRATIONS_SQL.chars().any(|c| c == '\u{2014}'));
    }
}
