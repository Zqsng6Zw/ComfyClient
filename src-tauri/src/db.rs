//! SQLite による永続化 (SPEC §4.2)。
//!
//! rusqlite は同期 API のため `Mutex<Connection>` で包んでいる。
//! 1 クエリあたりの実行時間が短いこと、単一プロセスからしか触らないことを前提とする。

use crate::error::{AppError, Result};
use crate::model::*;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

pub struct Db {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS jobs (
  id                 TEXT PRIMARY KEY,
  name               TEXT NOT NULL,
  template_id        TEXT NOT NULL,
  template_name      TEXT NOT NULL,
  template_snapshot  TEXT NOT NULL,
  -- 利用者が指定した値。実行しても書き換えない（seed の "random" は "random" のまま）
  param_values       TEXT NOT NULL,
  -- 実行時に確定した値。random シードの抽選結果などが入る
  resolved_values    TEXT,
  resolved_prompt    TEXT,

  state              TEXT NOT NULL,
  result             TEXT,
  failure_kind       TEXT,

  prompt_id          TEXT,
  client_id          TEXT,
  attempt            INTEGER NOT NULL DEFAULT 0,
  max_retry          INTEGER NOT NULL DEFAULT 2,
  priority           INTEGER NOT NULL DEFAULT 0,

  error_message      TEXT,
  outputs            TEXT,

  created_at         TEXT NOT NULL,
  updated_at         TEXT NOT NULL,
  started_at         TEXT,
  finished_at        TEXT,
  duration_ms        INTEGER,

  -- ごみ箱。削除は論理削除で行い、物理削除は明示的な操作でのみ行う
  deleted_at         TEXT
);

CREATE INDEX IF NOT EXISTS idx_jobs_state    ON jobs(state, result);
CREATE INDEX IF NOT EXISTS idx_jobs_template ON jobs(template_id);
CREATE INDEX IF NOT EXISTS idx_jobs_created  ON jobs(created_at);
-- 後から追加した列のインデックスは migrate() で作る。
-- 既存 DB では CREATE TABLE IF NOT EXISTS が no-op になるため、
-- ここに書くと列が無いまま CREATE INDEX が走って失敗する。

-- 試行ごとの実行ログ (SPEC §8.3)
CREATE TABLE IF NOT EXISTS job_logs (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  job_id      TEXT NOT NULL,
  attempt     INTEGER NOT NULL,
  level       TEXT NOT NULL,
  message     TEXT NOT NULL,
  at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_job_logs_job ON job_logs(job_id, id);

-- comfyInputFile のアップロード重複抑止 (SPEC §5.3)
CREATE TABLE IF NOT EXISTS upload_cache (
  sha256      TEXT NOT NULL,
  base_url    TEXT NOT NULL,
  remote_name TEXT NOT NULL,
  subfolder   TEXT NOT NULL DEFAULT '',
  at          TEXT NOT NULL,
  PRIMARY KEY (sha256, base_url)
);
"#;

/// 既存 DB への列追加。`CREATE TABLE IF NOT EXISTS` では列は増えないので、
/// 不足している列をここで足す。
fn migrate(conn: &Connection) -> Result<()> {
    let existing: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(jobs)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    if !existing.iter().any(|c| c == "resolved_values") {
        conn.execute("ALTER TABLE jobs ADD COLUMN resolved_values TEXT", [])?;
        log::info!("jobs.resolved_values 列を追加しました");
    }
    if !existing.iter().any(|c| c == "deleted_at") {
        conn.execute("ALTER TABLE jobs ADD COLUMN deleted_at TEXT", [])?;
        log::info!("jobs.deleted_at 列を追加しました");
    }

    // 列が揃ってからインデックスを張る。新規 DB・既存 DB のどちらでも通る。
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_jobs_deleted ON jobs(deleted_at)",
        [],
    )?;
    Ok(())
}

/// ソート可能な列のホワイトリスト。SQL インジェクションを防ぐため
/// フロントエンドから来た文字列はここに載っているものだけを通す。
const SORTABLE: &[&str] = &[
    "created_at",
    "updated_at",
    "name",
    "state",
    "result",
    "started_at",
    "finished_at",
    "duration_ms",
    "template_name",
    "attempt",
    "priority",
];

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        // Mutex が毒された場合でも接続自体は有効なので中身を取り出して継続する。
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // -----------------------------------------------------------------------
    // ジョブ
    // -----------------------------------------------------------------------

    pub fn insert_job(&self, job: &Job, template_snapshot: &JobTemplate) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            r#"INSERT INTO jobs (
                 id, name, template_id, template_name, template_snapshot, param_values,
                 resolved_prompt, state, result, failure_kind, prompt_id, client_id,
                 attempt, max_retry, priority, error_message, outputs,
                 created_at, updated_at, started_at, finished_at, duration_ms, resolved_values
               ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)"#,
            params![
                job.id,
                job.name,
                job.template_id,
                job.template_name,
                serde_json::to_string(template_snapshot)?,
                serde_json::to_string(&job.param_values)?,
                job.resolved_prompt.as_ref().map(|v| v.to_string()),
                job.state.as_str(),
                job.result.map(|r| r.as_str()),
                job.failure_kind.map(|k| k.as_str()),
                job.prompt_id,
                job.client_id,
                job.attempt,
                job.max_retry,
                job.priority,
                job.error_message,
                job.outputs.as_ref().map(|v| v.to_string()),
                job.created_at,
                job.updated_at,
                job.started_at,
                job.finished_at,
                job.duration_ms,
                job.resolved_values
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
            ],
        )?;
        Ok(())
    }

    /// 複数ジョブを 1 トランザクションで挿入する（バッチ生成 SPEC §9）。
    pub fn insert_jobs(&self, jobs: &[(Job, JobTemplate)]) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                r#"INSERT INTO jobs (
                     id, name, template_id, template_name, template_snapshot, param_values,
                     resolved_prompt, state, result, failure_kind, prompt_id, client_id,
                     attempt, max_retry, priority, error_message, outputs,
                     created_at, updated_at, started_at, finished_at, duration_ms, resolved_values
                   ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)"#,
            )?;
            for (job, tpl) in jobs {
                stmt.execute(params![
                    job.id,
                    job.name,
                    job.template_id,
                    job.template_name,
                    serde_json::to_string(tpl)?,
                    serde_json::to_string(&job.param_values)?,
                    job.resolved_prompt.as_ref().map(|v| v.to_string()),
                    job.state.as_str(),
                    job.result.map(|r| r.as_str()),
                    job.failure_kind.map(|k| k.as_str()),
                    job.prompt_id,
                    job.client_id,
                    job.attempt,
                    job.max_retry,
                    job.priority,
                    job.error_message,
                    job.outputs.as_ref().map(|v| v.to_string()),
                    job.created_at,
                    job.updated_at,
                    job.started_at,
                    job.finished_at,
                    job.duration_ms,
                    job.resolved_values
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn update_job(&self, job: &Job) -> Result<()> {
        let conn = self.lock();
        let n = conn.execute(
            r#"UPDATE jobs SET
                 name=?2, param_values=?3, resolved_prompt=?4, state=?5, result=?6,
                 failure_kind=?7, prompt_id=?8, client_id=?9, attempt=?10, max_retry=?11,
                 priority=?12, error_message=?13, outputs=?14, updated_at=?15,
                 started_at=?16, finished_at=?17, duration_ms=?18, resolved_values=?19
               WHERE id=?1"#,
            params![
                job.id,
                job.name,
                serde_json::to_string(&job.param_values)?,
                job.resolved_prompt.as_ref().map(|v| v.to_string()),
                job.state.as_str(),
                job.result.map(|r| r.as_str()),
                job.failure_kind.map(|k| k.as_str()),
                job.prompt_id,
                job.client_id,
                job.attempt,
                job.max_retry,
                job.priority,
                job.error_message,
                job.outputs.as_ref().map(|v| v.to_string()),
                job.updated_at,
                job.started_at,
                job.finished_at,
                job.duration_ms,
                job.resolved_values
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
            ],
        )?;
        if n == 0 {
            return Err(AppError::NotFound(format!("ジョブ {}", job.id)));
        }
        Ok(())
    }

    pub fn get_job(&self, id: &str) -> Result<Option<Job>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!("SELECT {COLS} FROM jobs WHERE id=?1"))?;
        let job = stmt.query_row(params![id], row_to_job).optional()?;
        job.transpose()
    }

    /// ジョブ作成時に固定したテンプレートのスナップショット (SPEC §4.3)。
    pub fn get_template_snapshot(&self, job_id: &str) -> Result<JobTemplate> {
        let conn = self.lock();
        let text: Option<String> = conn
            .query_row(
                "SELECT template_snapshot FROM jobs WHERE id=?1",
                params![job_id],
                |r| r.get(0),
            )
            .optional()?;
        let text = text.ok_or_else(|| AppError::NotFound(format!("ジョブ {job_id}")))?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn list_jobs(&self, filter: &JobFilter) -> Result<Vec<Job>> {
        // 既定では未削除のみ。`trashed` を立てるとごみ箱の中身だけを返す。
        let mut sql = format!(
            "SELECT {COLS} FROM jobs WHERE deleted_at IS {}",
            if filter.trashed.unwrap_or(false) {
                "NOT NULL"
            } else {
                "NULL"
            }
        );
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if let Some(states) = &filter.states {
            if !states.is_empty() {
                let ph = vec!["?"; states.len()].join(",");
                sql.push_str(&format!(" AND state IN ({ph})"));
                for s in states {
                    args.push(Box::new(s.as_str().to_string()));
                }
            }
        }
        if let Some(results) = &filter.results {
            if !results.is_empty() {
                let ph = vec!["?"; results.len()].join(",");
                sql.push_str(&format!(" AND result IN ({ph})"));
                for r in results {
                    args.push(Box::new(r.as_str().to_string()));
                }
            }
        }
        if let Some(ids) = &filter.template_ids {
            if !ids.is_empty() {
                let ph = vec!["?"; ids.len()].join(",");
                sql.push_str(&format!(" AND template_id IN ({ph})"));
                for id in ids {
                    args.push(Box::new(id.clone()));
                }
            }
        }
        if let Some(q) = &filter.search {
            let q = q.trim();
            if !q.is_empty() {
                sql.push_str(
                    " AND (name LIKE ? ESCAPE '\\' OR param_values LIKE ? ESCAPE '\\' \
                       OR template_name LIKE ? ESCAPE '\\')",
                );
                let like = format!("%{}%", escape_like(q));
                args.push(Box::new(like.clone()));
                args.push(Box::new(like.clone()));
                args.push(Box::new(like));
            }
        }
        if let Some(from) = &filter.created_from {
            sql.push_str(" AND created_at >= ?");
            args.push(Box::new(from.clone()));
        }
        if let Some(to) = &filter.created_to {
            sql.push_str(" AND created_at <= ?");
            args.push(Box::new(to.clone()));
        }

        let sort_col = filter
            .sort_by
            .as_deref()
            .filter(|c| SORTABLE.contains(c))
            .unwrap_or("created_at");
        let dir = if filter.sort_desc.unwrap_or(true) {
            "DESC"
        } else {
            "ASC"
        };
        sql.push_str(&format!(" ORDER BY {sort_col} {dir}, id {dir}"));

        if let Some(limit) = filter.limit {
            sql.push_str(" LIMIT ?");
            args.push(Box::new(limit));
            if let Some(offset) = filter.offset {
                sql.push_str(" OFFSET ?");
                args.push(Box::new(offset));
            }
        }

        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params_from_iter(args.iter().map(|b| b.as_ref())),
            row_to_job,
        )?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }

    pub fn get_jobs_by_ids(&self, ids: &[String]) -> Result<Vec<Job>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; ids.len()].join(",");
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!("SELECT {COLS} FROM jobs WHERE id IN ({ph})"))?;
        let rows = stmt.query_map(params_from_iter(ids.iter()), row_to_job)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }

    /// `state` が一致するジョブ ID を優先度・作成順で返す。ごみ箱の中身は除く。
    pub fn job_ids_in_state(&self, state: JobState) -> Result<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id FROM jobs WHERE state=?1 AND deleted_at IS NULL \
             ORDER BY priority DESC, created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![state.as_str()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// ごみ箱に入れる（論理削除）。取り消せるようにするため実体は消さない。
    pub fn trash_jobs(&self, ids: &[String]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let ph = vec!["?"; ids.len()].join(",");
        let now = crate::util::now_iso();
        let conn = self.lock();
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(now)];
        for id in ids {
            args.push(Box::new(id.clone()));
        }
        let n = conn.execute(
            &format!("UPDATE jobs SET deleted_at=?1 WHERE id IN ({ph}) AND deleted_at IS NULL"),
            params_from_iter(args.iter().map(|b| b.as_ref())),
        )?;
        Ok(n)
    }

    /// ごみ箱から戻す。
    pub fn restore_jobs(&self, ids: &[String]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let ph = vec!["?"; ids.len()].join(",");
        let conn = self.lock();
        let n = conn.execute(
            &format!("UPDATE jobs SET deleted_at=NULL WHERE id IN ({ph})"),
            params_from_iter(ids.iter()),
        )?;
        Ok(n)
    }

    /// 物理削除。取り消せないので、明示的な操作からのみ呼ぶ。
    pub fn purge_jobs(&self, ids: &[String]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let ph = vec!["?"; ids.len()].join(",");
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            &format!("DELETE FROM job_logs WHERE job_id IN ({ph})"),
            params_from_iter(ids.iter()),
        )?;
        let n = tx.execute(
            &format!("DELETE FROM jobs WHERE id IN ({ph})"),
            params_from_iter(ids.iter()),
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// ごみ箱に入っているジョブ ID。
    pub fn trashed_ids(&self) -> Result<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT id FROM jobs WHERE deleted_at IS NOT NULL")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn count_by_state(&self) -> Result<Vec<(String, Option<String>, i64)>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT state, result, COUNT(*) FROM jobs \
             WHERE deleted_at IS NULL GROUP BY state, result",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // 実行ログ
    // -----------------------------------------------------------------------

    pub fn append_log(&self, job_id: &str, attempt: i64, level: &str, message: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO job_logs (job_id, attempt, level, message, at) VALUES (?1,?2,?3,?4,?5)",
            params![job_id, attempt, level, message, crate::util::now_iso()],
        )?;
        Ok(())
    }

    pub fn get_logs(&self, job_id: &str) -> Result<Vec<Value>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT attempt, level, message, at FROM job_logs WHERE job_id=?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![job_id], |r| {
            Ok(serde_json::json!({
                "attempt": r.get::<_, i64>(0)?,
                "level":   r.get::<_, String>(1)?,
                "message": r.get::<_, String>(2)?,
                "at":      r.get::<_, String>(3)?,
            }))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // アップロードキャッシュ (SPEC §5.3)
    // -----------------------------------------------------------------------

    pub fn get_upload(&self, sha256: &str, base_url: &str) -> Result<Option<(String, String)>> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT remote_name, subfolder FROM upload_cache WHERE sha256=?1 AND base_url=?2",
                params![sha256, base_url],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    pub fn put_upload(
        &self,
        sha256: &str,
        base_url: &str,
        remote_name: &str,
        subfolder: &str,
    ) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR REPLACE INTO upload_cache (sha256, base_url, remote_name, subfolder, at)
             VALUES (?1,?2,?3,?4,?5)",
            params![
                sha256,
                base_url,
                remote_name,
                subfolder,
                crate::util::now_iso()
            ],
        )?;
        Ok(())
    }
}

const COLS: &str = "id, name, template_id, template_name, param_values, resolved_prompt, \
                    state, result, failure_kind, prompt_id, client_id, attempt, max_retry, \
                    priority, error_message, outputs, created_at, updated_at, started_at, \
                    finished_at, duration_ms, resolved_values, deleted_at";

/// `COLS` の並びに対応させて 1 行を `Job` に変換する。
///
/// JSON のパースは `rusqlite::Error` に載せられないため、外側の `Result` を
/// 二重に返して呼び出し側で潰している。
fn row_to_job(row: &Row<'_>) -> rusqlite::Result<Result<Job>> {
    let parse = || -> Result<Job> {
        let param_values: ParamValues = serde_json::from_str(&row.get::<_, String>(4)?)?;
        let resolved_values = row
            .get::<_, Option<String>>(21)?
            .map(|s| serde_json::from_str::<ParamValues>(&s))
            .transpose()?;
        let resolved_prompt = row
            .get::<_, Option<String>>(5)?
            .map(|s| serde_json::from_str::<Value>(&s))
            .transpose()?;
        let outputs = row
            .get::<_, Option<String>>(15)?
            .map(|s| serde_json::from_str::<Value>(&s))
            .transpose()?;

        Ok(Job {
            id: row.get(0)?,
            name: row.get(1)?,
            template_id: row.get(2)?,
            template_name: row.get(3)?,
            param_values,
            resolved_values,
            resolved_prompt,
            state: JobState::parse(&row.get::<_, String>(6)?),
            result: row
                .get::<_, Option<String>>(7)?
                .and_then(|s| JobResult::parse(&s)),
            failure_kind: row
                .get::<_, Option<String>>(8)?
                .and_then(|s| FailureKind::parse(&s)),
            prompt_id: row.get(9)?,
            client_id: row.get(10)?,
            attempt: row.get(11)?,
            max_retry: row.get(12)?,
            priority: row.get(13)?,
            error_message: row.get(14)?,
            outputs,
            created_at: row.get(16)?,
            updated_at: row.get(17)?,
            started_at: row.get(18)?,
            finished_at: row.get(19)?,
            duration_ms: row.get(20)?,
            deleted_at: row.get(22)?,
        })
    };
    Ok(parse())
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (Db, std::path::PathBuf) {
        let path =
            std::env::temp_dir().join(format!("comfyclient-test-{}.sqlite3", uuid::Uuid::new_v4()));
        (Db::open(&path).unwrap(), path)
    }

    fn sample_template() -> JobTemplate {
        JobTemplate {
            format_version: 1,
            id: "t1".into(),
            name: "tpl".into(),
            description: None,
            created_at: crate::util::now_iso(),
            updated_at: crate::util::now_iso(),
            source: serde_json::json!({}),
            parameters: vec![],
            defaults: TemplateDefaults::default(),
        }
    }

    fn sample_job(id: &str) -> Job {
        let now = crate::util::now_iso();
        Job {
            id: id.into(),
            name: format!("job {id}"),
            template_id: "t1".into(),
            template_name: "tpl".into(),
            param_values: ParamValues::new(),
            resolved_values: None,
            resolved_prompt: None,
            state: JobState::Pending,
            result: None,
            failure_kind: None,
            prompt_id: None,
            client_id: None,
            attempt: 0,
            max_retry: 2,
            priority: 0,
            error_message: None,
            outputs: None,
            created_at: now.clone(),
            updated_at: now,
            started_at: None,
            finished_at: None,
            duration_ms: None,
            deleted_at: None,
        }
    }

    /// 削除は取り消せること。ごみ箱に入れた時点では実体を消さない。
    #[test]
    fn trash_hides_then_restore_brings_back() {
        let (db, path) = temp_db();
        let tpl = sample_template();
        db.insert_job(&sample_job("a"), &tpl).unwrap();
        db.insert_job(&sample_job("b"), &tpl).unwrap();

        let visible = JobFilter::default();
        let trashed = JobFilter {
            trashed: Some(true),
            ..Default::default()
        };

        assert_eq!(db.list_jobs(&visible).unwrap().len(), 2);

        assert_eq!(db.trash_jobs(&["a".into()]).unwrap(), 1);
        assert_eq!(db.list_jobs(&visible).unwrap().len(), 1);
        assert_eq!(db.list_jobs(&trashed).unwrap().len(), 1);
        // 実体は残っているので取り出せる
        assert!(db.get_job("a").unwrap().is_some());
        assert!(db.get_job("a").unwrap().unwrap().deleted_at.is_some());

        assert_eq!(db.restore_jobs(&["a".into()]).unwrap(), 1);
        assert_eq!(db.list_jobs(&visible).unwrap().len(), 2);
        assert_eq!(db.list_jobs(&trashed).unwrap().len(), 0);

        let _ = std::fs::remove_file(path);
    }

    /// ごみ箱のジョブは実行対象にも集計にも現れないこと。
    #[test]
    fn trashed_jobs_are_excluded_from_run_and_counts() {
        let (db, path) = temp_db();
        let tpl = sample_template();
        db.insert_job(&sample_job("a"), &tpl).unwrap();
        db.insert_job(&sample_job("b"), &tpl).unwrap();
        db.trash_jobs(&["a".into()]).unwrap();

        let pending = db.job_ids_in_state(JobState::Pending).unwrap();
        assert_eq!(pending, vec!["b".to_string()]);

        let total: i64 = db.count_by_state().unwrap().iter().map(|r| r.2).sum();
        assert_eq!(total, 1);

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn purge_removes_for_good() {
        let (db, path) = temp_db();
        db.insert_job(&sample_job("a"), &sample_template()).unwrap();
        db.append_log("a", 0, "info", "hello").unwrap();
        db.trash_jobs(&["a".into()]).unwrap();

        assert_eq!(db.purge_jobs(&["a".into()]).unwrap(), 1);
        assert!(db.get_job("a").unwrap().is_none());
        assert!(db.get_logs("a").unwrap().is_empty());
        assert!(db.trashed_ids().unwrap().is_empty());

        let _ = std::fs::remove_file(path);
    }

    /// 既存 DB を開き直しても列追加が二重に走らないこと。
    #[test]
    fn migration_is_idempotent() {
        let (db, path) = temp_db();
        db.insert_job(&sample_job("a"), &sample_template()).unwrap();
        drop(db);

        let db = Db::open(&path).unwrap();
        assert_eq!(db.list_jobs(&JobFilter::default()).unwrap().len(), 1);

        let _ = std::fs::remove_file(path);
    }

    /// `resolved_values` / `deleted_at` を持たない旧スキーマの DB を開けること。
    ///
    /// `CREATE TABLE IF NOT EXISTS` は既存テーブルに列を足さないため、
    /// 新しい列に対する処理を SCHEMA 側に書くと既存 DB で壊れる。
    #[test]
    fn opens_database_created_before_new_columns() {
        let path = std::env::temp_dir().join(format!(
            "comfyclient-legacy-{}.sqlite3",
            uuid::Uuid::new_v4()
        ));

        // 旧スキーマ（新しい 2 列がない）でテーブルを作る
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                r#"CREATE TABLE jobs (
                     id TEXT PRIMARY KEY, name TEXT NOT NULL, template_id TEXT NOT NULL,
                     template_name TEXT NOT NULL, template_snapshot TEXT NOT NULL,
                     param_values TEXT NOT NULL, resolved_prompt TEXT,
                     state TEXT NOT NULL, result TEXT, failure_kind TEXT,
                     prompt_id TEXT, client_id TEXT,
                     attempt INTEGER NOT NULL DEFAULT 0, max_retry INTEGER NOT NULL DEFAULT 2,
                     priority INTEGER NOT NULL DEFAULT 0,
                     error_message TEXT, outputs TEXT,
                     created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                     started_at TEXT, finished_at TEXT, duration_ms INTEGER
                   );
                   INSERT INTO jobs (id, name, template_id, template_name, template_snapshot,
                     param_values, state, attempt, max_retry, priority, created_at, updated_at)
                   VALUES ('old', 'legacy job', 't1', 'tpl', '{}', '{}', 'pending', 0, 2, 0,
                           '2026-01-01T00:00:00+09:00', '2026-01-01T00:00:00+09:00');"#,
            )
            .unwrap();
        }

        let db = Db::open(&path).expect("旧スキーマの DB を開けること");
        let jobs = db.list_jobs(&JobFilter::default()).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "old");
        assert!(jobs[0].deleted_at.is_none());
        assert!(jobs[0].resolved_values.is_none());

        // 新しい列を使う操作も通ること
        assert_eq!(db.trash_jobs(&["old".into()]).unwrap(), 1);
        assert_eq!(db.list_jobs(&JobFilter::default()).unwrap().len(), 0);

        let _ = std::fs::remove_file(path);
    }
}
