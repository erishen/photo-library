use std::{
    collections::HashMap,
    fs,
    io::Read,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use governor::{Quota, RateLimiter};
use tokio::sync::Mutex;
use tokio_rusqlite::Connection;
use walkdir::WalkDir;

use crate::{
    config::Config,
    error::{ApiError, BackendError},
    image_meta::{file_mtime, inspect_image},
    middleware::KeyedLimiter,
    model::{
        BucketStat, CameraStat, Category, CategoryStat, CleanupResult, DeleteScanResult,
        Disposition, DuplicateGroup, DuplicateItem, DuplicatePage, Image, ImagePage, ImageQuery,
        MoveOperation, NewImage, OrganizeMode, OrganizePlan, OrganizeResult, ScanPage, ScanQuery,
        ScanStatus, ScanTask, SimilarGroup, SimilarItem, SimilarPage, SizeBuckets, Stats,
        UpdateImageRequest,
    },
    organizer::{apply_move, build_plan, classify},
    perception::analyze,
};

const DEFAULT_PAGE_SIZE: usize = 50;
const MAX_PAGE_SIZE: usize = 500;
/// 每批并发解码数。大图（佳能原图 ~66MB 解码后）并发过高是扫描期内存与 CPU 峰值主因。
/// 默认 4：扫描时 CPU 不再被吃满（M3 8 核下约 30-50%），换低速约 2-3 倍；
/// 可用 `SCAN_CONCURRENCY` 环境变量覆盖（如设 8 更激进）。
fn scan_chunk() -> usize {
    std::env::var("SCAN_CONCURRENCY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4)
}

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS images (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    base_path     TEXT    NOT NULL DEFAULT '',
    relative_path TEXT    NOT NULL UNIQUE,
    name          TEXT    NOT NULL,
    extension     TEXT    NOT NULL,
    size_bytes    INTEGER NOT NULL,
    mtime         INTEGER NOT NULL DEFAULT 0,
    width         INTEGER,
    height        INTEGER,
    content_hash  TEXT    NOT NULL,
    taken_at      INTEGER NOT NULL,
    category      TEXT    NOT NULL,
    phash         INTEGER,
    sharpness     REAL,
    dominant_color TEXT,
    camera        TEXT,
    gps_lat       REAL,
    gps_lon       REAL,
    note          TEXT NOT NULL DEFAULT '',
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    disposition   TEXT NOT NULL DEFAULT 'undecided'
);
CREATE INDEX IF NOT EXISTS idx_images_category ON images(category);
CREATE INDEX IF NOT EXISTS idx_images_hash ON images(content_hash);

CREATE TABLE IF NOT EXISTS scan_tasks (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    root        TEXT    NOT NULL,
    status      TEXT    NOT NULL,
    total_files INTEGER NOT NULL DEFAULT 0,
    processed   INTEGER NOT NULL DEFAULT 0,
    added       INTEGER NOT NULL DEFAULT 0,
    duplicates  INTEGER NOT NULL DEFAULT 0,
    failed      INTEGER NOT NULL DEFAULT 0,
    error       TEXT,
    started_at  INTEGER NOT NULL,
    finished_at INTEGER
);
"#;

/// 为存量库补上 `base_path` 列和新感知列（新库已在 SCHEMA_SQL 中自带）。
fn migrate_schema(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    migrate_add_column(c, "base_path", "TEXT NOT NULL DEFAULT ''")?;
    migrate_add_column(c, "mtime", "INTEGER NOT NULL DEFAULT 0")?;
    migrate_add_column(c, "phash", "INTEGER")?;
    migrate_add_column(c, "sharpness", "REAL")?;
    migrate_add_column(c, "dominant_color", "TEXT")?;
    migrate_add_column(c, "camera", "TEXT")?;
    migrate_add_column(c, "gps_lat", "REAL")?;
    migrate_add_column(c, "gps_lon", "REAL")?;
    migrate_add_column(c, "note", "TEXT NOT NULL DEFAULT ''")?;
    migrate_add_column(c, "disposition", "TEXT NOT NULL DEFAULT 'undecided'")?;
    migrate_add_column(c, "rotation", "INTEGER NOT NULL DEFAULT 0")?;
    c.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_images_color ON images(dominant_color);
         CREATE INDEX IF NOT EXISTS idx_images_disposition ON images(disposition);",
    )?;
    Ok(())
}

fn migrate_add_column(
    c: &rusqlite::Connection,
    name: &str,
    ddl_type: &str,
) -> rusqlite::Result<()> {
    let n: i64 = c.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('images') WHERE name = ?1",
        rusqlite::params![name],
        |row| row.get(0),
    )?;
    if n == 0 {
        c.execute(
            &format!("ALTER TABLE images ADD COLUMN {name} {ddl_type}"),
            [],
        )?;
    }
    Ok(())
}

/// 进程级共享状态：SQLite 存储 + 配置 + 限流器 + 进行中扫描的取消句柄。
#[derive(Clone)]
pub struct AppState {
    pub(crate) store: Arc<ImageStore>,
    pub(crate) config: Config,
    pub(crate) rate_limiter: Arc<KeyedLimiter>,
    /// scan_id -> 取消标记。worker 每处理一批文件检查一次。
    active_scans: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>,
}

impl AppState {
    pub async fn new(config: Config) -> Self {
        let store = Arc::new(
            ImageStore::open(&config.db_path)
                .await
                .expect("failed to open sqlite store"),
        );
        if !config.library_root.exists() {
            fs::create_dir_all(&config.library_root).expect("failed to create LIBRARY_ROOT");
        }
        if !config.thumb_dir.exists() {
            fs::create_dir_all(&config.thumb_dir).expect("failed to create THUMB_DIR");
        }
        let rate_limiter = Arc::new(RateLimiter::keyed(Quota::per_second(
            NonZeroU32::new(config.rate_limit_per_sec.max(1)).expect("rate limit > 0"),
        )));
        Self {
            store,
            config,
            rate_limiter,
            active_scans: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 图片的绝对路径（扫描根 + 相对路径）。
    pub(crate) fn image_abs_path(&self, image: &Image) -> PathBuf {
        if image.base_path.is_empty() {
            self.config.library_root.join(&image.relative_path)
        } else {
            Path::new(&image.base_path).join(&image.relative_path)
        }
    }

    // ---------------- 扫描 ----------------

    pub(crate) async fn start_scan(&self, root: PathBuf) -> Result<ScanTask, ApiError> {
        let task = self.store.create_scan_task(&root).await?;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_scans
            .lock()
            .await
            .insert(task.id, cancel.clone());
        let worker = self.clone();
        tokio::spawn(async move {
            worker.scan_worker(task.id, cancel, root).await;
        });
        Ok(task)
    }

    pub(crate) async fn cancel_scan(&self, id: u64) -> Result<ScanStatus, ApiError> {
        if let Some(flag) = self.active_scans.lock().await.get(&id) {
            flag.store(true, Ordering::Relaxed);
        }
        let task = self
            .store
            .get_scan(id)
            .await?
            .ok_or_else(|| ApiError::not_found("scan task not found"))?;
        Ok(task.status)
    }

    /// 扫描 worker：遍历目录 -> 读元数据 + 内容哈希 -> 分批落库。
    async fn scan_worker(self, task_id: u64, cancel: Arc<AtomicBool>, root: PathBuf) {
        let store = self.store.clone();
        store.update_scan_status(task_id, ScanStatus::Running).await;

        let exts = self.config.image_extensions.clone();
        let base_root = root.clone();
        let collect_root = root.clone();
        let thumb_dir = self.config.thumb_dir.clone();
        // 文件枚举是阻塞 IO，挪到独立线程。
        let files: Vec<PathBuf> =
            match tokio::task::spawn_blocking(move || collect_image_files(&collect_root, &exts))
                .await
            {
                Ok(files) => files,
                Err(join_err) => {
                    let _ = store
                        .fail_scan(task_id, format!("collect files failed: {join_err}"))
                        .await;
                    return;
                }
            };
        store.set_scan_total(task_id, files.len()).await;

        // 增量扫描：加载存量 (size, mtime) 指纹，未变化的文件跳过解码分析。
        let base_path_str = base_root.to_string_lossy().to_string();
        let signatures = store
            .existing_signatures(&base_path_str)
            .await
            .unwrap_or_default();
        let signatures = Arc::new(signatures);

        let mut processed = 0usize;
        let mut added = 0usize;
        let mut duplicates = 0usize;
        let mut failed = 0usize;

        for chunk in files.chunks(scan_chunk()) {
            if cancel.load(Ordering::Relaxed) {
                let _ = store
                    .finish_scan(task_id, ScanStatus::Cancelled, None)
                    .await;
                self.active_scans.lock().await.remove(&task_id);
                return;
            }
            // 每批并发读取元数据 + 计算哈希（CPU/IO 密集，全部走 spawn_blocking）。
            let handles: Vec<_> = chunk
                .iter()
                .map(|path| {
                    let path = path.clone();
                    let base_root = base_root.clone();
                    let thumb_dir = thumb_dir.clone();
                    let signatures = signatures.clone();
                    tokio::task::spawn_blocking(move || {
                        read_image_file(&path, &base_root, &thumb_dir, &signatures)
                    })
                })
                .collect();
            let mut batch: Vec<NewImage> = Vec::with_capacity(chunk.len());
            for handle in handles {
                processed += 1;
                match handle.await {
                    Ok(Ok(Some(meta))) => batch.push(meta),
                    Ok(Ok(None)) => continue,
                    Ok(Err(err)) => {
                        failed += 1;
                        eprintln!("[DEBUG] scan image failed: {err}");
                    }
                    Err(join_err) => {
                        failed += 1;
                        eprintln!("[DEBUG] scan join failed: {join_err}");
                    }
                }
            }
            if !batch.is_empty() {
                // 感知信息（phash/锐度/主色）与缩略图已在 read_image_file 内完成。
                match store.batch_upsert(&batch).await {
                    Ok((added_now, dup_now)) => {
                        added += added_now;
                        duplicates += dup_now;
                    }
                    Err(err) => {
                        eprintln!("[DEBUG] batch upsert failed: {err}");
                    }
                }
            }
            store
                .update_scan_progress(task_id, processed, added, duplicates, failed)
                .await;
        }

        let _ = store.finish_scan(task_id, ScanStatus::Done, None).await;
        self.active_scans.lock().await.remove(&task_id);
    }

    // ---------------- 图片查询 ----------------

    pub(crate) async fn list_images(&self, query: ImageQuery) -> Result<ImagePage, ApiError> {
        self.store.list_images(query).await
    }

    pub(crate) async fn get_image(&self, id: u64) -> Result<Image, ApiError> {
        self.store
            .get_image(id)
            .await?
            .ok_or_else(|| ApiError::not_found("image not found"))
    }

    pub(crate) async fn update_image(
        &self,
        id: u64,
        request: UpdateImageRequest,
    ) -> Result<Image, ApiError> {
        let mut image = self
            .store
            .get_image(id)
            .await?
            .ok_or_else(|| ApiError::not_found("image not found"))?;

        if let Some(new_name) = request.name
            && image.name != new_name
        {
            let sanitized = sanitize_filename(&new_name);
            let parent = Path::new(&image.relative_path)
                .parent()
                .unwrap_or(Path::new(""))
                .to_path_buf();
            let new_rel = parent.join(&sanitized);
            let src = self.image_abs_path(&image);
            let dst = if image.base_path.is_empty() {
                self.config.library_root.join(&new_rel)
            } else {
                Path::new(&image.base_path).join(&new_rel)
            };
            if dst.exists() {
                return Err(ApiError::conflict("target name already exists"));
            }
            fs::rename(&src, &dst)
                .map_err(|e| ApiError::internal(format!("rename {} failed: {e}", src.display())))?;
            image.name = sanitized;
            image.relative_path = new_rel.to_string_lossy().to_string();
            self.store
                .rename_image(id, &image.name, &image.relative_path)
                .await?;
        }

        if let Some(category) = request.category {
            image.category = category;
            self.store.set_category(id, category).await?;
        }

        if let Some(note) = request.note {
            image.note = note.trim().to_owned();
            self.store.set_note(id, &image.note).await?;
        }

        if let Some(rotation) = request.rotation {
            image.rotation = ((rotation % 360) + 360) % 360;
            self.store.set_rotation(id, image.rotation).await?;
        }
        Ok(image)
    }

    pub(crate) async fn delete_image(&self, id: u64) -> Result<(), ApiError> {
        let image = self
            .store
            .get_image(id)
            .await?
            .ok_or_else(|| ApiError::not_found("image not found"))?;
        let _ = image;
        self.store.delete_image(id).await?;
        Ok(())
    }

    /// 删除扫描任务，并级联清理该任务扫描根下的图片索引。
    /// 运行中的任务不可删除；磁盘文件不受影响。
    pub(crate) async fn delete_scan(&self, id: u64) -> Result<DeleteScanResult, ApiError> {
        let task = self
            .store
            .get_scan(id)
            .await?
            .ok_or_else(|| ApiError::not_found("scan task not found"))?;
        if matches!(task.status, ScanStatus::Running | ScanStatus::Pending) {
            return Err(ApiError::conflict("cannot delete a running scan"));
        }
        if self.active_scans.lock().await.contains_key(&id) {
            self.active_scans.lock().await.remove(&id);
        }
        let removed_images = self
            .store
            .delete_scan_with_images(id, &task.root)
            .await?;
        Ok(DeleteScanResult {
            scan_id: id,
            root: task.root,
            removed_images,
        })
    }

    /// 应用人工决策：仅删除被标记为 `remove` 的索引（磁盘文件不动）。
    pub(crate) async fn apply_decisions(&self) -> Result<CleanupResult, ApiError> {
        let removed_images = self.store.apply_decisions().await?;
        Ok(CleanupResult { removed_images })
    }

    /// 按内容哈希组做人工决策（保留某张 / 整组标保留）。
    pub(crate) async fn decide_duplicate(
        &self,
        hash: &str,
        keep_id: Option<u64>,
    ) -> Result<usize, ApiError> {
        self.store.decide_duplicate(hash, keep_id).await
    }

    /// 按相似组做人工决策（保留某张 / 整组标保留）。
    pub(crate) async fn decide_similar(
        &self,
        group_id: u64,
        keep_id: Option<u64>,
    ) -> Result<usize, ApiError> {
        self.store.decide_similar(group_id, keep_id).await
    }

    /// 清空全部图片索引（磁盘文件不动）与扫描任务记录，便于重建索引。
    pub(crate) async fn cleanup_all(&self) -> Result<CleanupResult, ApiError> {
        self.active_scans.lock().await.clear();
        let removed_images = self.store.cleanup_all().await?;
        Ok(CleanupResult { removed_images })
    }

    // ---------------- 统计 / 重复 ----------------

    pub(crate) async fn stats(&self) -> Result<Stats, ApiError> {
        self.store.stats().await
    }

    pub(crate) async fn list_roots(&self) -> Result<Vec<(String, usize)>, ApiError> {
        self.store.list_roots().await
    }

    pub(crate) async fn duplicates(&self) -> Result<DuplicatePage, ApiError> {
        self.store.duplicates().await
    }

    pub(crate) async fn similar(&self) -> Result<SimilarPage, ApiError> {
        self.store.similar().await
    }

    // ---------------- 整理 ----------------

    pub(crate) async fn organize_plan(&self, mode: OrganizeMode) -> Result<OrganizePlan, ApiError> {
        let images = self.store.all_images().await?;
        let ops = build_plan(&self.config, &images, mode);
        let already_organized = images.len().saturating_sub(ops.len());
        Ok(OrganizePlan {
            ops,
            already_organized,
        })
    }

    pub(crate) async fn organize_apply(
        &self,
        mode: OrganizeMode,
    ) -> Result<OrganizeResult, ApiError> {
        let images = self.store.all_images().await?;
        let ops = build_plan(&self.config, &images, mode);
        if mode == OrganizeMode::Virtual {
            return self.virtual_apply(ops, images.len()).await;
        }
        let root = self.config.library_root.clone();
        let mut moved = 0usize;
        let mut failed = Vec::new();
        for op in ops {
            let source_root = if op.base_path.is_empty() {
                root.clone()
            } else {
                PathBuf::from(&op.base_path)
            };
            match apply_move(&source_root, &op.from, &op.to) {
                Ok(true) => {
                    self.store.move_image(op.id, &op.to).await?;
                    moved += 1;
                }
                Ok(false) => {}
                Err(err) => failed.push(format!("{}: {err}", op.from)),
            }
        }
        Ok(OrganizeResult {
            moved,
            skipped: images.len().saturating_sub(moved),
            failed,
        })
    }

    /// 虚拟整理：不触碰磁盘，仅把规划的目标类别写回数据库（文件保持原位）。
    async fn virtual_apply(
        &self,
        ops: Vec<MoveOperation>,
        total: usize,
    ) -> Result<OrganizeResult, ApiError> {
        let mut updated = 0usize;
        let mut failed = Vec::new();
        for op in ops {
            match self.store.set_category(op.id, op.category).await {
                Ok(()) => updated += 1,
                Err(err) => failed.push(format!("{}: {err}", op.from)),
            }
        }
        Ok(OrganizeResult {
            moved: updated,
            skipped: total.saturating_sub(updated),
            failed,
        })
    }

    // ---------------- 扫描任务查询 ----------------

    pub(crate) async fn list_scans(&self, query: ScanQuery) -> Result<ScanPage, ApiError> {
        self.store.list_scans(query).await
    }
}

/// 落库存储层。单 `tokio_rusqlite::Connection`，所有 SQL 经 `conn.call` 串行化。
#[derive(Clone)]
pub(crate) struct ImageStore {
    conn: Connection,
}

impl ImageStore {
    pub(crate) async fn open(path: &Path) -> Result<Self, BackendError> {
        if let Some(parent) = path.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent).map_err(|e| {
                BackendError::filesystem(format!("create {} failed: {e}", parent.display()))
            })?;
        }
        let conn = Connection::open(path)
            .await
            .map_err(|e| BackendError::database(e.to_string()))?;
        conn.call(|c| {
            c.execute_batch(SCHEMA_SQL)?;
            migrate_schema(c)
        })
        .await
        .map_err(|e| BackendError::database(e.to_string()))?;
        Ok(Self { conn })
    }

    // ---------- 扫描任务 ----------

    pub(crate) async fn create_scan_task(&self, root: &Path) -> Result<ScanTask, ApiError> {
        let root_string = root.to_string_lossy().to_string();
        let started_at = now();
        let conn = self.conn.clone();
        let stored_root = root_string.clone();
        let id = conn
            .call(move |c| -> rusqlite::Result<i64> {
                c.execute(
                    "INSERT INTO scan_tasks (root, status, started_at) VALUES (?1, 'pending', ?2)",
                    rusqlite::params![stored_root, started_at],
                )?;
                Ok(c.last_insert_rowid())
            })
            .await
            .map_err(map_tokio_err)?;
        Ok(ScanTask {
            id: id as u64,
            root: root_string,
            status: ScanStatus::Pending,
            total_files: 0,
            processed: 0,
            added: 0,
            duplicates: 0,
            failed: 0,
            error: None,
            started_at,
            finished_at: None,
        })
    }

    pub(crate) async fn set_scan_total(&self, id: u64, total: usize) {
        let conn = self.conn.clone();
        let _ = conn
            .call(move |c| -> rusqlite::Result<()> {
                c.execute(
                    "UPDATE scan_tasks SET total_files = ?1 WHERE id = ?2",
                    rusqlite::params![total as i64, id],
                )?;
                Ok(())
            })
            .await;
    }

    pub(crate) async fn update_scan_status(&self, id: u64, status: ScanStatus) {
        let status = status.as_str();
        let conn = self.conn.clone();
        let _ = conn
            .call(move |c| -> rusqlite::Result<()> {
                c.execute(
                    "UPDATE scan_tasks SET status = ?1 WHERE id = ?2",
                    rusqlite::params![status, id],
                )?;
                Ok(())
            })
            .await;
    }

    pub(crate) async fn update_scan_progress(
        &self,
        id: u64,
        processed: usize,
        added: usize,
        duplicates: usize,
        failed: usize,
    ) {
        let conn = self.conn.clone();
        let _ = conn
            .call(move |c| -> rusqlite::Result<()> {
                c.execute(
                    "UPDATE scan_tasks SET status='running', processed=?1, added=?2, duplicates=?3, failed=?4 WHERE id=?5",
                    rusqlite::params![
                        processed as i64,
                        added as i64,
                        duplicates as i64,
                        failed as i64,
                        id
                    ],
                )?;
                Ok(())
            })
            .await;
    }

    pub(crate) async fn finish_scan(
        &self,
        id: u64,
        status: ScanStatus,
        error: Option<String>,
    ) -> Result<(), BackendError> {
        let status = status.as_str();
        let finished_at = now();
        let conn = self.conn.clone();
        conn.call(move |c| -> rusqlite::Result<()> {
            c.execute(
                "UPDATE scan_tasks SET status=?1, error=?2, finished_at=?3 WHERE id=?4",
                rusqlite::params![status, error, finished_at, id],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| BackendError::database(e.to_string()))
    }

    pub(crate) async fn fail_scan(&self, id: u64, message: String) -> Result<(), BackendError> {
        self.finish_scan(id, ScanStatus::Failed, Some(message))
            .await
    }

    /// 事务内删除扫描任务及其扫描根下的图片索引，返回移除的图片数。
    pub(crate) async fn delete_scan_with_images(
        &self,
        scan_id: u64,
        root: &str,
    ) -> Result<usize, ApiError> {
        let root = root.to_owned();
        let conn = self.conn.clone();
        conn.call(move |c| {
            let tx = c.transaction()?;
            let removed = if root.is_empty() {
                0
            } else {
                tx.execute(
                    "DELETE FROM images WHERE base_path = ?1",
                    rusqlite::params![root],
                )?;
                tx.query_row("SELECT changes()", [], |r| r.get::<_, i64>(0))? as usize
            };
            tx.execute(
                "DELETE FROM scan_tasks WHERE id = ?1",
                rusqlite::params![scan_id],
            )?;
            tx.commit()?;
            Ok(removed)
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn get_scan(&self, id: u64) -> Result<Option<ScanTask>, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| -> rusqlite::Result<Option<ScanTask>> {
            c.query_row(
                "SELECT id, root, status, total_files, processed, added, duplicates, failed, error, started_at, finished_at FROM scan_tasks WHERE id = ?1",
                rusqlite::params![id],
                scan_from_row,
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn list_scans(&self, query: ScanQuery) -> Result<ScanPage, ApiError> {
        let (limit, offset) = page_bounds(query.offset, query.limit);
        let conn = self.conn.clone();
        conn.call(move |c| {
            let total: i64 = c.query_row("SELECT COUNT(*) FROM scan_tasks", [], |r| r.get(0))?;
            let mut stmt = c.prepare(
                "SELECT id, root, status, total_files, processed, added, duplicates, failed, error, started_at, finished_at FROM scan_tasks ORDER BY id DESC LIMIT ?1 OFFSET ?2",
            )?;
            let items = stmt
                .query_map(rusqlite::params![limit as i64, offset as i64], scan_from_row)?
                .collect::<Result<Vec<_>, _>>()?;
            let total_usize = total as usize;
            let next = next_offset(offset, items.len(), total_usize);
            Ok(ScanPage {
                items,
                total: total_usize,
                next_offset: next,
            })
        })
        .await
        .map_err(map_tokio_err)
    }

    // ---------- 图片 ----------

    /// 读取某扫描根下全部存量索引的「变化指纹」：(size_bytes, mtime)。
    /// 增量扫描据此判断文件是否变化：完全一致则跳过解码/感知分析。
    pub(crate) async fn existing_signatures(
        &self,
        base_path: &str,
    ) -> Result<HashMap<String, (u64, i64)>, BackendError> {
        let base_path = base_path.to_owned();
        let conn = self.conn.clone();
        conn.call(move |c| {
            let mut stmt = c.prepare(
                "SELECT relative_path, size_bytes, mtime FROM images WHERE base_path = ?1",
            )?;
            let rows = stmt.query_map(rusqlite::params![base_path], |r| {
                Ok((r.get::<_, String>(0)?, (r.get::<_, u64>(1)?, r.get::<_, i64>(2)?)))
            })?;
            let mut map = HashMap::new();
            for row in rows {
                let (path, sig) = row?;
                map.insert(path, sig);
            }
            Ok(map)
        })
        .await
        .map_err(map_tokio_err_backend)
    }

    /// 批量 upsert：相对路径已存在则更新元数据，否则插入。返回 (新增数, 重复数)。
    pub(crate) async fn batch_upsert(
        &self,
        batch: &[NewImage],
    ) -> Result<(usize, usize), BackendError> {
        let batch = batch.to_vec();
        let conn = self.conn.clone();
        conn.call(move |c| {
            let now = now();
            let mut added = 0usize;
            let mut duplicates = 0usize;
            let tx = c.transaction()?;
            {
                let mut select = tx.prepare(
                    "SELECT id FROM images WHERE base_path = ?1 AND relative_path = ?2",
                )?;
                let mut update = tx.prepare(
                    "UPDATE images SET size_bytes=?1, mtime=?2, width=?3, height=?4, content_hash=?5, taken_at=?6, category=?7, phash=?8, sharpness=?9, dominant_color=?10, camera=?11, gps_lat=?12, gps_lon=?13, updated_at=?14 WHERE id=?15",
                )?;
                let mut insert = tx.prepare(
                    "INSERT INTO images (base_path, relative_path, name, extension, size_bytes, mtime, width, height, content_hash, taken_at, category, phash, sharpness, dominant_color, camera, gps_lat, gps_lon, created_at, updated_at, rotation, disposition) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?18,0,?19)",
                )?;
                for image in &batch {
                    let existing_id: Option<i64> = select
                        .query_row(
                            rusqlite::params![image.base_path, image.relative_path],
                            |r| r.get(0),
                        )
                        .ok();
                    match existing_id {
                        Some(id) => {
                            update.execute(rusqlite::params![
                                image.size_bytes as i64,
                                image.mtime,
                                image.width.map(i64::from),
                                image.height.map(i64::from),
                                image.content_hash,
                                image.taken_at,
                                image.category.as_str(),
                                image.phash,
                                image.sharpness,
                                image.dominant_color,
                                image.camera,
                                image.gps_lat,
                                image.gps_lon,
                                now,
                                id,
                            ])?;
                        }
                        None => {
                            insert.execute(rusqlite::params![
                                image.base_path,
                                image.relative_path,
                                image.name,
                                image.extension,
                                image.size_bytes as i64,
                                image.mtime,
                                image.width.map(i64::from),
                                image.height.map(i64::from),
                                image.content_hash,
                                image.taken_at,
                                image.category.as_str(),
                                image.phash,
                                image.sharpness,
                                image.dominant_color,
                                image.camera,
                                image.gps_lat,
                                image.gps_lon,
                                now,
                                image.disposition.as_str(),
                            ])?;
                            added += 1;
                            // 同哈希已有他图 -> 视为重复。
                            let dup: i64 = tx.query_row(
                                "SELECT COUNT(*) FROM images WHERE content_hash = ?1 AND relative_path != ?2",
                                rusqlite::params![image.content_hash, image.relative_path],
                                |r| r.get(0),
                            )?;
                            if dup > 0 {
                                duplicates += 1;
                            }
                        }
                    }
                }
            }
            tx.commit()?;
            Ok((added, duplicates))
        })
        .await
        .map_err(map_tokio_err_backend)
    }

    pub(crate) async fn list_images(&self, query: ImageQuery) -> Result<ImagePage, ApiError> {
        let (limit, offset) = page_bounds(query.offset, query.limit);
        let q = query.q.unwrap_or_default().trim().to_owned();
        let category = query.category.map(|c| c.as_str().to_owned());
        let duplicate_only = query.duplicate_only.unwrap_or(false);
        let hide_duplicates = query.hide_duplicates.unwrap_or(true);
        // 排序白名单：只允许固定几种，避免注入。
        let order_by = match query.sort.as_deref().unwrap_or("ratio_group_desc") {
            "area_desc" => "COALESCE(width * height, 0) DESC",
            "area_asc" => "COALESCE(width * height, 0) ASC",
            // 宽高比一致的图相邻（ROUND 到 0.01 作为分组键），组内按面积排。
            // NULL 尺寸（无法解码的图）排最后。
            "ratio_group_desc" => "CASE WHEN width IS NULL OR height IS NULL THEN 1 ELSE 0 END ASC, ROUND(width * 1.0 / NULLIF(height, 0), 2) ASC, COALESCE(width * height, 0) DESC",
            "ratio_group_asc" => "CASE WHEN width IS NULL OR height IS NULL THEN 1 ELSE 0 END ASC, ROUND(width * 1.0 / NULLIF(height, 0), 2) ASC, COALESCE(width * height, 0) ASC",
            _ => "id DESC",
        };
        let sort = order_by.to_owned();
        let min_sharpness = query.min_sharpness.unwrap_or(0.0);
        let color = query.color.filter(|c| !c.trim().is_empty());
        let has_camera = query.has_camera.unwrap_or(false);
        let root = query.root.filter(|r| !r.trim().is_empty());
        let conn = self.conn.clone();
        conn.call(move |c| {
            let mut conditions = vec![];
            let mut params: Vec<rusqlite::types::Value> = vec![];
            if !q.is_empty() {
                let pattern = format!("%{q}%");
                conditions.push("(name LIKE ? OR relative_path LIKE ?)".to_owned());
                params.push(rusqlite::types::Value::Text(pattern.clone()));
                params.push(rusqlite::types::Value::Text(pattern));
            }
            if let Some(category) = category {
                conditions.push("category = ?".to_owned());
                params.push(rusqlite::types::Value::Text(category));
            }
            if duplicate_only {
                conditions.push(
                    "content_hash IN (SELECT content_hash FROM images GROUP BY content_hash HAVING COUNT(*) > 1)"
                        .to_owned(),
                );
            }
            if hide_duplicates {
                conditions.push(
                    "NOT EXISTS (
                        SELECT 1 FROM images other
                        WHERE other.content_hash = images.content_hash AND other.id < images.id
                    )".to_owned(),
                );
            }
            if min_sharpness > 0.0 {
                conditions.push("sharpness IS NOT NULL AND sharpness >= ?".to_owned());
                params.push(rusqlite::types::Value::Real(min_sharpness));
            }
            if let Some(color) = color {
                conditions.push("dominant_color = ?".to_owned());
                params.push(rusqlite::types::Value::Text(color));
            }
            if has_camera {
                conditions.push("camera IS NOT NULL AND camera != ''".to_owned());
            }
            if let Some(root) = root {
                conditions.push("base_path = ?".to_owned());
                params.push(rusqlite::types::Value::Text(root));
            }
            let where_clause = if conditions.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", conditions.join(" AND "))
            };

            let total: i64 = {
                let mut stmt = c.prepare(&format!("SELECT COUNT(*) FROM images {where_clause}"))?;
                stmt.query_row(rusqlite::params_from_iter(params.iter()), |r| r.get(0))?
            };
            let image_columns = "id, base_path, relative_path, name, extension, size_bytes, width, height, content_hash, taken_at, category, phash, sharpness, dominant_color, camera, gps_lat, gps_lon, note, created_at, updated_at, rotation, disposition";
            let sql = format!(
                "SELECT {image_columns} FROM images {where_clause} ORDER BY {sort} LIMIT {limit} OFFSET {offset}"
            );
            let mut stmt = c.prepare(&sql)?;
            let items = stmt
                .query_map(rusqlite::params_from_iter(params.iter()), image_from_row)?
                .collect::<Result<Vec<Image>, _>>()?;
            let total_usize = total as usize;
            let next = next_offset(offset, items.len(), total_usize);
            Ok(ImagePage {
                items,
                total: total_usize,
                next_offset: next,
            })
        })
        .await
        .map_err(map_tokio_err)
    }

    /// 列出所有扫描根目录（base_path）及其图片数量，供前端「扫描目录」筛选使用。
    pub(crate) async fn list_roots(&self) -> Result<Vec<(String, usize)>, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            let mut stmt = c.prepare(
                "SELECT base_path, COUNT(*) FROM images GROUP BY base_path ORDER BY base_path",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize)))?
                .collect::<Result<Vec<(String, usize)>, _>>()?;
            Ok(rows)
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn get_image(&self, id: u64) -> Result<Option<Image>, BackendError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            c.query_row(
                "SELECT id, base_path, relative_path, name, extension, size_bytes, width, height, content_hash, taken_at, category, phash, sharpness, dominant_color, camera, gps_lat, gps_lon, note, created_at, updated_at, rotation, disposition FROM images WHERE id = ?1",
                rusqlite::params![id],
                image_from_row,
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })
        })
        .await
        .map_err(map_tokio_err_backend)
    }

    pub(crate) async fn all_images(&self) -> Result<Vec<Image>, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            let mut stmt = c.prepare(
                "SELECT id, base_path, relative_path, name, extension, size_bytes, width, height, content_hash, taken_at, category, phash, sharpness, dominant_color, camera, gps_lat, gps_lon, note, created_at, updated_at, rotation, disposition FROM images ORDER BY id",
            )?;
            let items = stmt
                .query_map([], image_from_row)?
                .collect::<Result<Vec<Image>, _>>()?;
            Ok(items)
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn rename_image(
        &self,
        id: u64,
        name: &str,
        relative_path: &str,
    ) -> Result<(), ApiError> {
        let (name, relative_path) = (name.to_owned(), relative_path.to_owned());
        let conn = self.conn.clone();
        conn.call(move |c| {
            c.execute(
                "UPDATE images SET name=?1, relative_path=?2, updated_at=?3 WHERE id=?4",
                rusqlite::params![name, relative_path, now(), id],
            )?;
            Ok(())
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn set_category(&self, id: u64, category: Category) -> Result<(), ApiError> {
        let category = category.as_str();
        let conn = self.conn.clone();
        conn.call(move |c| {
            c.execute(
                "UPDATE images SET category=?1, updated_at=?2 WHERE id=?3",
                rusqlite::params![category, now(), id],
            )?;
            Ok(())
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn set_note(&self, id: u64, note: &str) -> Result<(), ApiError> {
        let note = note.to_owned();
        let conn = self.conn.clone();
        conn.call(move |c| {
            c.execute(
                "UPDATE images SET note=?1, updated_at=?2 WHERE id=?3",
                rusqlite::params![note, now(), id],
            )?;
            Ok(())
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn set_rotation(&self, id: u64, rotation: i64) -> Result<(), ApiError> {
        // 归一化到 0/90/180/270，避免累积出 360/450 之类。
        let normalized = ((rotation % 360) + 360) % 360;
        let conn = self.conn.clone();
        conn.call(move |c| {
            c.execute(
                "UPDATE images SET rotation=?1, updated_at=?2 WHERE id=?3",
                rusqlite::params![normalized, now(), id],
            )?;
            Ok(())
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn move_image(&self, id: u64, relative_path: &str) -> Result<(), ApiError> {
        let relative_path = relative_path.to_owned();
        let conn = self.conn.clone();
        conn.call(move |c| {
            c.execute(
                "UPDATE images SET relative_path=?1, updated_at=?2 WHERE id=?3",
                rusqlite::params![relative_path, now(), id],
            )?;
            Ok(())
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn delete_image(&self, id: u64) -> Result<(), ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            c.execute("DELETE FROM images WHERE id = ?1", rusqlite::params![id])?;
            Ok(())
        })
        .await
        .map_err(map_tokio_err)
    }

    // ---------- 统计 ----------

    pub(crate) async fn stats(&self) -> Result<Stats, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            let (total_images, total_bytes): (i64, i64) = c.query_row(
                "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM images",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let duplicate_groups: i64 = c.query_row(
                "SELECT COUNT(*) FROM (SELECT content_hash FROM images GROUP BY content_hash HAVING COUNT(*) > 1)",
                [],
                |r| r.get(0),
            )?;
            let duplicate_images: i64 = c.query_row(
                "SELECT COUNT(*) FROM images WHERE content_hash IN (SELECT content_hash FROM images GROUP BY content_hash HAVING COUNT(*) > 1)",
                [],
                |r| r.get(0),
            )?;
            let unique_images: i64 = c.query_row(
                "SELECT COUNT(DISTINCT content_hash) FROM images",
                [],
                |r| r.get(0),
            )?;
            let mut stmt = c.prepare(
                "SELECT category, COUNT(*), COALESCE(SUM(size_bytes), 0) FROM images GROUP BY category ORDER BY category",
            )?;
            let by_category = stmt
                .query_map([], |r| {
                    Ok(CategoryStatRow {
                        category: r.get(0)?,
                        count: r.get(1)?,
                        size_bytes: r.get(2)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;

            // 按扩展名分布
            let mut stmt = c.prepare(
                "SELECT CASE WHEN extension = '' OR extension IS NULL THEN '未知' ELSE extension END AS bucket, COUNT(*) AS cnt, COALESCE(SUM(size_bytes), 0) FROM images GROUP BY bucket ORDER BY cnt DESC",
            )?;
            let by_extension = stmt
                .query_map([], |r| {
                    Ok(KeyStatRow {
                        key: r.get(0)?,
                        count: r.get(1)?,
                        size_bytes: r.get(2)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;

            // 按拍摄年份 / 年月分布（无拍摄时间归入「未知」）
            let mut year_stmt = c.prepare(
                "SELECT CASE WHEN taken_at <= 0 THEN '未知' ELSE strftime('%Y', taken_at, 'unixepoch') END AS bucket, COUNT(*), COALESCE(SUM(size_bytes), 0) FROM images GROUP BY bucket ORDER BY bucket",
            )?;
            let by_year = year_stmt
                .query_map([], |r| {
                    Ok(KeyStatRow {
                        key: r.get(0)?,
                        count: r.get(1)?,
                        size_bytes: r.get(2)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut month_stmt = c.prepare(
                "SELECT CASE WHEN taken_at <= 0 THEN '未知' ELSE strftime('%Y-%m', taken_at, 'unixepoch') END AS bucket, COUNT(*), COALESCE(SUM(size_bytes), 0) FROM images GROUP BY bucket ORDER BY bucket",
            )?;
            let by_month = month_stmt
                .query_map([], |r| {
                    Ok(KeyStatRow {
                        key: r.get(0)?,
                        count: r.get(1)?,
                        size_bytes: r.get(2)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;

            // 相机型号 Top 10
            let mut cam_stmt = c.prepare(
                "SELECT COALESCE(camera, '未知') AS camera, COUNT(*) AS cnt FROM images GROUP BY camera ORDER BY cnt DESC LIMIT 10",
            )?;
            let by_camera = cam_stmt
                .query_map([], |r| {
                    Ok(CameraRow {
                        camera: r.get(0)?,
                        count: r.get(1)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;

            // 按最长边尺寸分桶
            let mut size_stmt = c.prepare(
                "SELECT CASE \
                    WHEN width IS NULL OR height IS NULL THEN 'unknown' \
                    WHEN (CASE WHEN width > height THEN width ELSE height END) < 800 THEN 'small' \
                    WHEN (CASE WHEN width > height THEN width ELSE height END) < 1920 THEN 'medium' \
                    ELSE 'large' END AS bucket, COUNT(*) \
                 FROM images GROUP BY bucket",
            )?;
            let size_rows = size_stmt
                .query_map([], |r| {
                    Ok(SizeBucketRow {
                        bucket: r.get(0)?,
                        count: r.get(1)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut size_buckets = SizeBuckets::default();
            for row in size_rows {
                match row.bucket.as_str() {
                    "small" => size_buckets.small = row.count as usize,
                    "medium" => size_buckets.medium = row.count as usize,
                    "large" => size_buckets.large = row.count as usize,
                    _ => size_buckets.unknown = row.count as usize,
                }
            }

            // 疑似模糊图（已解码且有锐度数据、低于阈值 3000）
            let blurry_count: i64 = c.query_row(
                "SELECT COUNT(*) FROM images WHERE sharpness IS NOT NULL AND sharpness < 1000",
                [],
                |r| r.get(0),
            )?;

            // 相似组（感知哈希近邻，复用 similar_groups 分组；与 /api/similar 同源）
            // 约定：similar_groups 的 p.0=phash(i64)、p.1=content_hash(String)，须与 similar() 传参一致。
            let similar_pairs: Vec<(i64, String)> = {
                let mut stmt = c.prepare("SELECT phash, content_hash FROM images WHERE phash IS NOT NULL")?;
                stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let similar_groups_vec = similar_groups(&similar_pairs);
            let similar_groups_count = similar_groups_vec.len();
            let similar_images_count: usize = similar_groups_vec.iter().map(|g| g.len()).sum();

            Ok(Stats {
                total_images: total_images as usize,
                unique_images: unique_images as usize,
                total_bytes: total_bytes as u64,
                duplicate_groups: duplicate_groups as usize,
                duplicate_images: duplicate_images as usize,
                similar_groups: similar_groups_count,
                similar_images: similar_images_count,
                by_category: by_category
                    .into_iter()
                    .map(|row| CategoryStat {
                        category: row.category,
                        count: row.count as usize,
                        size_bytes: row.size_bytes as u64,
                    })
                    .collect(),
                by_extension: by_extension
                    .into_iter()
                    .map(|row| BucketStat {
                        key: row.key,
                        count: row.count as usize,
                        size_bytes: row.size_bytes as u64,
                    })
                    .collect(),
                by_year: by_year
                    .into_iter()
                    .map(|row| BucketStat {
                        key: row.key,
                        count: row.count as usize,
                        size_bytes: row.size_bytes as u64,
                    })
                    .collect(),
                by_month: by_month
                    .into_iter()
                    .map(|row| BucketStat {
                        key: row.key,
                        count: row.count as usize,
                        size_bytes: row.size_bytes as u64,
                    })
                    .collect(),
                by_camera: by_camera
                    .into_iter()
                    .map(|row| CameraStat {
                        camera: row.camera,
                        count: row.count as usize,
                    })
                    .collect(),
                size_buckets,
                blurry_count: blurry_count as usize,
            })
        })
        .await
        .map_err(map_tokio_err)
    }

    pub(crate) async fn duplicates(&self) -> Result<DuplicatePage, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            let groups: Vec<(String, i64, i64)> = {
                let mut stmt = c.prepare(
                    "SELECT content_hash, COUNT(*), SUM(size_bytes) FROM images GROUP BY content_hash HAVING COUNT(*) > 1 ORDER BY COUNT(*) DESC",
                )?;
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut items = Vec::new();
            for (hash, count, size) in groups {
                let mut stmt = c.prepare(
                    "SELECT id, relative_path, disposition FROM images WHERE content_hash = ?1 ORDER BY id",
                )?;
                let images = stmt
                    .query_map(rusqlite::params![hash], |r| {
                        Ok(DuplicateItem {
                            id: r.get(0)?,
                            relative_path: r.get(1)?,
                            disposition: Disposition::parse(&r.get::<_, String>(2)?),
                            file_url: String::new(),
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                if images.len() > 1 {
                    items.push(DuplicateGroup {
                        content_hash: hash,
                        count: count as usize,
                        size_bytes: size as u64,
                        items: images,
                    });
                }
            }
            Ok(DuplicatePage { items })
        })
        .await
        .map_err(map_tokio_err)
    }

    /// 按内容哈希组做人工决策：
    /// - `keep_id = Some(id)`：该组内 `id` 标 `keep`，其余标 `remove`；
    /// - `keep_id = None`：整组标 `keep`（视为非重复，全部保留）。
    /// 返回被更新的行数。
    pub(crate) async fn decide_duplicate(
        &self,
        hash: &str,
        keep_id: Option<u64>,
    ) -> Result<usize, ApiError> {
        let hash = hash.to_owned();
        let conn = self.conn.clone();
        conn.call(move |c| {
            let ids: Vec<i64> = {
                let mut stmt = c.prepare("SELECT id FROM images WHERE content_hash = ?1 ORDER BY id")?;
                stmt.query_map(rusqlite::params![hash], |r| r.get(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            if ids.len() < 2 {
                return Ok(0);
            }
            let affected = match keep_id {
                Some(k) => {
                    if !ids.contains(&(k as i64)) {
                        return Err(rusqlite::Error::InvalidParameterName(
                            "keep_id 不属于该重复组".into(),
                        ));
                    }
                    c.execute(
                        "UPDATE images SET disposition = CASE WHEN id = ?1 THEN 'keep' ELSE 'remove' END WHERE content_hash = ?2",
                        rusqlite::params![k as i64, hash],
                    )?
                }
                None => c.execute(
                    "UPDATE images SET disposition = 'keep' WHERE content_hash = ?1",
                    rusqlite::params![hash],
                )?,
            };
            Ok(affected as usize)
        })
        .await
        .map_err(map_tokio_err)
    }

    /// 应用人工决策：仅删除被标记为 `remove` 的索引（磁盘文件不动），返回删除条数。
    pub(crate) async fn apply_decisions(&self) -> Result<usize, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            let removed = c.execute("DELETE FROM images WHERE disposition = 'remove'", [])?;
            Ok(removed as usize)
        })
        .await
        .map_err(map_tokio_err)
    }

    /// 事务内清空 images 表全部索引与 scan_tasks 任务记录。
    pub(crate) async fn cleanup_all(&self) -> Result<usize, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            let tx = c.transaction()?;
            let removed = tx.execute("DELETE FROM images", [])?;
            tx.execute("DELETE FROM scan_tasks", [])?;
            tx.commit()?;
            Ok(removed)
        })
        .await
        .map_err(map_tokio_err)
    }

    /// 相似图聚类：aHash 距离 ≤ 阈值、但内容哈希不同（排除精确重复）合并为一组。
    /// 先按感知哈希的高 16 位分桶，桶内两两比较，避免全表 O(n²)。
    /// 每组返回稳定 `group_id`（组内最小成员 id），供人工确认接口按组定位。
    pub(crate) async fn similar(&self) -> Result<SimilarPage, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            let rows: Vec<(i64, String, i64, String, i64, String, String)> = {
                let mut stmt = c.prepare(
                    "SELECT id, relative_path, phash, name, size_bytes, content_hash, disposition FROM images WHERE phash IS NOT NULL ORDER BY id",
                )?;
                stmt.query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
            };
            let pairs: Vec<(i64, String)> = rows.iter().map(|r| (r.2, r.5.clone())).collect();
            let groups_idx = similar_groups(&pairs);
            let mut items: Vec<SimilarGroup> = groups_idx
                .into_iter()
                .map(|group| {
                    let member_ids: Vec<u64> = group.iter().map(|&i| rows[i].0 as u64).collect();
                    let group_id = *member_ids.iter().min().unwrap();
                    let mut members: Vec<SimilarItem> = group
                        .iter()
                        .map(|&i| SimilarItem {
                            id: rows[i].0 as u64,
                            name: rows[i].3.clone(),
                            relative_path: rows[i].1.clone(),
                            content_hash: rows[i].5.clone(),
                            disposition: Disposition::parse(&rows[i].6),
                            file_url: String::new(),
                        })
                        .collect();
                    members.sort_by_key(|m| m.id);
                    let size_bytes: i64 = group.iter().map(|&i| rows[i].4).sum();
                    SimilarGroup {
                        group_id,
                        count: members.len(),
                        size_bytes: size_bytes as u64,
                        items: members,
                    }
                })
                .collect();
            items.sort_by(|a, b| {
                b.count
                    .cmp(&a.count)
                    .then_with(|| b.size_bytes.cmp(&a.size_bytes))
            });
            Ok(SimilarPage { items })
        })
        .await
        .map_err(map_tokio_err)
    }

    /// 按相似组 `group_id`（组内最小成员 id）做人工决策：
    /// - `keep_id = Some(id)`：该组内 `id` 标 `keep`，其余标 `remove`；
    /// - `keep_id = None`：整组标 `keep`（视为非重复，全部保留）。
    /// 返回被更新的行数。
    pub(crate) async fn decide_similar(
        &self,
        group_id: u64,
        keep_id: Option<u64>,
    ) -> Result<usize, ApiError> {
        let conn = self.conn.clone();
        conn.call(move |c| {
            let rows: Vec<(i64, i64, String)> = {
                let mut stmt = c.prepare(
                    "SELECT id, phash, content_hash FROM images WHERE phash IS NOT NULL ORDER BY id",
                )?;
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let pairs: Vec<(i64, String)> = rows.iter().map(|r| (r.1, r.2.clone())).collect();
            let groups_idx = similar_groups(&pairs);
            let target = groups_idx.into_iter().find(|g| {
                let min_id: u64 = g.iter().map(|&i| rows[i].0 as u64).min().unwrap();
                min_id == group_id
            });
            let idxs = match target {
                Some(g) => g,
                None => return Ok(0),
            };
            let member_ids: Vec<i64> = idxs.iter().map(|&i| rows[i].0).collect();
            let list = member_ids
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let affected = match keep_id {
                Some(k) => {
                    if !member_ids.contains(&(k as i64)) {
                        return Err(rusqlite::Error::InvalidParameterName(
                            "keep_id 不属于该相似组".into(),
                        ));
                    }
                    c.execute(
                        &format!(
                            "UPDATE images SET disposition = CASE WHEN id = ?1 THEN 'keep' ELSE 'remove' END WHERE id IN ({list})"
                        ),
                        rusqlite::params![k as i64],
                    )?
                }
                None => c.execute(
                    &format!("UPDATE images SET disposition = 'keep' WHERE id IN ({list})"),
                    [],
                )?,
            };
            Ok(affected as usize)
        })
        .await
        .map_err(map_tokio_err)
    }
}

struct CategoryStatRow {
    category: String,
    count: i64,
    size_bytes: i64,
}

struct KeyStatRow {
    key: String,
    count: i64,
    size_bytes: i64,
}

struct CameraRow {
    camera: String,
    count: i64,
}

struct SizeBucketRow {
    bucket: String,
    count: i64,
}

/// 基于感知哈希（aHash）的相似图并查集分组。
/// `pairs` 按图片 id 升序排列，元素为 `(phash, content_hash)`；内容哈希相同者视为精确重复，不参与相似合并。
/// 返回每组在 `pairs` 中的下标（已按 id 升序），仅含长度 ≥ 2 的组，按组大小降序、组内最小下标升序排序。
fn similar_groups(pairs: &[(i64, String)]) -> Vec<Vec<usize>> {
    let n = pairs.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    fn union(parent: &mut [usize], a: usize, b: usize) {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            parent[ra] = rb;
        }
    }
    // 按感知哈希高 16 位分桶，桶内两两比较，避免全表 O(n²)。
    let mut buckets: std::collections::HashMap<i64, Vec<usize>> = std::collections::HashMap::new();
    for (i, p) in pairs.iter().enumerate() {
        buckets.entry(p.0 >> 48).or_default().push(i);
    }
    for bucket in buckets.values() {
        for k in 0..bucket.len() {
            for l in (k + 1)..bucket.len() {
                let a = bucket[k];
                let b = bucket[l];
                if pairs[a].1 != pairs[b].1
                    && crate::perception::hamming_distance(pairs[a].0, pairs[b].0)
                        <= crate::perception::SIMILAR_HAMMING
                {
                    union(&mut parent, a, b);
                }
            }
        }
    }
    let mut groups: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    for i in 0..n {
        groups.entry(find(&mut parent, i)).or_default().push(i);
    }
    let mut out: Vec<Vec<usize>> = groups
        .into_values()
        .filter(|g| g.len() >= 2)
        .collect();
    out.sort_by(|a, b| {
        b.len()
            .cmp(&a.len())
            .then_with(|| a[0].cmp(&b[0]))
    });
    out
}

/// `conn.call().await` 返回 `tokio_rusqlite::Error`（内部包装 rusqlite::Error + 连接级错误）。
fn map_tokio_err(error: tokio_rusqlite::Error<rusqlite::Error>) -> ApiError {
    eprintln!("[DEBUG] tokio_rusqlite error: {error}");
    ApiError::internal("database error")
}

fn map_tokio_err_backend(error: tokio_rusqlite::Error<rusqlite::Error>) -> BackendError {
    eprintln!("[DEBUG] tokio_rusqlite error: {error}");
    BackendError::database("database error")
}

fn image_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Image> {
    let category: String = row.get(10)?;
    Ok(Image {
        id: row.get(0)?,
        base_path: row.get(1)?,
        relative_path: row.get(2)?,
        name: row.get(3)?,
        extension: row.get(4)?,
        size_bytes: row.get::<_, i64>(5)? as u64,
        width: row.get::<_, Option<i64>>(6)?.map(|v| v as u32),
        height: row.get::<_, Option<i64>>(7)?.map(|v| v as u32),
        content_hash: row.get(8)?,
        taken_at: row.get(9)?,
        category: Category::parse(&category).unwrap_or(Category::Other),
        phash: row.get(11)?,
        sharpness: row.get(12)?,
        dominant_color: row.get(13)?,
        camera: row.get(14)?,
        gps_lat: row.get(15)?,
        gps_lon: row.get(16)?,
        note: row.get(17)?,
        created_at: row.get(18)?,
        updated_at: row.get(19)?,
        rotation: row.get(20)?,
        disposition: {
            let raw: String = row.get(21)?;
            Disposition::parse(&raw)
        },
        // file_url 在 API 层按配置（是否要求 token）填充。
        file_url: String::new(),
    })
}

fn scan_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScanTask> {
    let status: String = row.get(2)?;
    Ok(ScanTask {
        id: row.get(0)?,
        root: row.get(1)?,
        status: ScanStatus::parse(&status).unwrap_or(ScanStatus::Failed),
        total_files: row.get::<_, i64>(3)? as usize,
        processed: row.get::<_, i64>(4)? as usize,
        added: row.get::<_, i64>(5)? as usize,
        duplicates: row.get::<_, i64>(6)? as usize,
        failed: row.get::<_, i64>(7)? as usize,
        error: row.get(8)?,
        started_at: row.get(9)?,
        finished_at: row.get(10)?,
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn page_bounds(offset: Option<usize>, limit: Option<usize>) -> (usize, usize) {
    let limit = limit.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE);
    let offset = offset.unwrap_or(0);
    (limit, offset)
}

fn next_offset(offset: usize, returned: usize, total: usize) -> Option<usize> {
    let next = offset + returned;
    if next < total { Some(next) } else { None }
}

fn ext_of(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// 递归收集根目录下所有图片文件（阻塞，跑在 spawn_blocking）。
fn collect_image_files(root: &Path, exts: &[String]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let ext = ext_of(path);
        if exts.iter().any(|e| e.eq_ignore_ascii_case(&ext)) {
            files.push(path.to_path_buf());
        }
    }
    files.sort_by_key(|p| p.to_string_lossy().to_string());
    files
}

/// 单文件的扫描结果：元数据 + 内容哈希 + 感知信息（顺带生成缩略图）。
/// 路径以扫描根 `base` 为基准：`base_path = base`，`relative_path` 相对它。
///
/// 增量扫描：`signatures` 里 `(relative_path, size_bytes, mtime)` 与磁盘完全一致时
/// 直接返回 `None`（跳过哈希/解码/感知分析，缩略图与感知数据沿用库里已有值）。
fn read_image_file(
    path: &Path,
    base: &Path,
    thumb_dir: &Path,
    signatures: &HashMap<String, (u64, i64)>,
) -> Result<Option<NewImage>, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Ok(None),
        Err(err) => return Err(format!("metadata {}: {err}", path.display())),
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let extension = ext_of(path);
    let size_bytes = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let relative_path = path
        .strip_prefix(base)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string_lossy().to_string())
        .replace('\\', "/");
    // 文件未变化：跳过重解码，增量扫描由此从分钟级降到秒级。
    if signatures.get(&relative_path) == Some(&(size_bytes, mtime)) {
        return Ok(None);
    }
    let image_meta = inspect_image(path);
    let width = image_meta.width;
    let height = image_meta.height;
    let taken_at = image_meta.taken_at.unwrap_or_else(|| file_mtime(path));
    let content_hash = match hash_file(path) {
        Ok(hash) => hash,
        Err(err) => return Err(format!("hash {}: {err}", path.display())),
    };
    let perception = analyze(path, &content_hash, thumb_dir);
    let category = classify(&name, &extension, width, height);
    Ok(Some(NewImage {
        base_path: base.to_string_lossy().to_string(),
        relative_path,
        name,
        extension,
        size_bytes,
        mtime,
        width,
        height,
        content_hash,
        taken_at,
        category,
        phash: perception.as_ref().and_then(|p| p.phash),
        sharpness: perception.as_ref().and_then(|p| p.sharpness),
        dominant_color: perception.as_ref().and_then(|p| p.dominant_color.clone()),
        camera: image_meta.camera,
        gps_lat: image_meta.gps_lat,
        gps_lon: image_meta.gps_lon,
        disposition: Disposition::Undecided,
    }))
}

/// blake3 内容哈希（流式，避免大图整读进内存）。
fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_ascii_control() { '_' } else { c })
        .map(|c| if matches!(c, '/' | '\\') { '_' } else { c })
        .collect();
    if cleaned.is_empty() {
        "unnamed".to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::similar_groups;

    #[test]
    fn groups_similar_by_phash_excluding_exact_dup() {
        // A 组两张：视觉相同（phash=0）但内容哈希不同 -> 应合并为相似组。
        // B 组两张：phash=1023（与 0 汉明距离 10 > 阈值）且内容哈希相同 -> 精确重复，不应合并。
        let pairs: Vec<(i64, String)> = vec![
            (0, "h1".to_string()),
            (0, "h2".to_string()),
            (0b1111111111, "h3".to_string()),
            (0b1111111111, "h3".to_string()),
        ];
        let groups = similar_groups(&pairs);
        assert_eq!(groups.len(), 1, "应只有一个相似组（精确重复被排除）");
        assert_eq!(groups[0].len(), 2);
    }

    #[test]
    fn does_not_group_when_hamming_above_threshold() {
        // 汉明距离 5（> SIMILAR_HAMMING=4）不应成组，即使内容哈希不同。
        let pairs: Vec<(i64, String)> = vec![
            (0, "x".to_string()),
            (0b11111, "y".to_string()),
        ];
        assert!(
            similar_groups(&pairs).is_empty(),
            "汉明距离 > 阈值不应成组"
        );
    }

    #[test]
    fn single_item_has_no_group() {
        let pairs: Vec<(i64, String)> = vec![(123, "z".to_string())];
        assert!(similar_groups(&pairs).is_empty());
    }
}
