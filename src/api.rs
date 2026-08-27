use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::Response,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{
    AppState,
    config::Config,
    error::ApiError,
    file_token::{make_token, verify_token},
    model::{
        CleanupResult, DecideKeepRequest, DeleteScanResult, DuplicatePage, Image, ImagePage,
        ImageQuery, OrganizeActionRequest, OrganizePlan, OrganizeResult, RootEntry, RootsResponse,
        ScanPage, ScanQuery, ScanStatus, ScanTask, SimilarPage, Stats, UpdateImageRequest,
    },
    thumb::thumb_path,
};

#[derive(Serialize)]
struct ServiceInfo {
    name: &'static str,
    message: &'static str,
    endpoints: &'static [&'static str],
}

#[derive(Serialize)]
struct HealthStatus {
    status: &'static str,
    image_count: usize,
}

#[derive(Serialize)]
struct VolumeInfo {
    /// 挂载点绝对路径，例如 /Volumes/MyDrive
    path: String,
    /// 展示名（卷名或 Home）
    label: String,
}

/// 列出可用挂载盘，供前端「选择磁盘」下拉使用（macOS 读 /Volumes，Linux 读 /mnt、/media、/run/media）。
fn list_volumes() -> Vec<VolumeInfo> {
    let mut vols: Vec<VolumeInfo> = Vec::new();
    for dir in ["/Volumes", "/mnt", "/media", "/run/media"] {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if name.is_empty() || name.starts_with('.') {
                    continue;
                }
                vols.push(VolumeInfo {
                    path: path.to_string_lossy().to_string(),
                    label: name,
                });
            }
        }
    }
    // 用户主目录所在卷（本机磁盘），避免与已列出的卷重复。
    if let Ok(home) = std::env::var("HOME") {
        if !vols.iter().any(|v| v.path == home) {
            vols.push(VolumeInfo {
                path: home,
                label: "Home".to_string(),
            });
        }
    }
    vols
}

/// 按文件夹名在「非本库的挂载盘」里定位真实绝对路径。
/// 浏览器选文件夹只给相对名（如 `20260712`/`DCIM`），拿不到移动硬盘挂载点；
/// 这里在服务端按卷枚举，做深度受限的目录名匹配（最多 3 层）。
/// 仅当唯一命中时返回；命中多个或零个都返回 None（交由前端退回手动填路径）。
fn resolve_folder_name(name: &str, library_root: &std::path::Path) -> Option<std::path::PathBuf> {
    if name.is_empty() {
        return None;
    }
    let roots: Vec<std::path::PathBuf> = list_volumes()
        .into_iter()
        .map(|v| std::path::PathBuf::from(v.path))
        // 排除包含本库的卷（如 Home），避免把本库子目录误当成外接盘命中
        .filter(|v| !library_root.starts_with(v))
        .collect();
    let mut found: Option<std::path::PathBuf> = None;
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&root)
            .max_depth(3)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if entry.file_type().is_dir() && entry.file_name().to_string_lossy() == name {
                match &found {
                    None => found = Some(entry.path().to_path_buf()),
                    Some(_) => return None, // 多候选，放弃自动解析
                }
            }
        }
    }
    found
}

#[derive(Deserialize)]
struct ResolveScanFolderBody {
    name: String,
}

#[derive(Serialize)]
struct ResolveScanFolderResult {
    path: Option<String>,
}

/// 前端「选择本库子目录」只能拿到文件夹的叶子名，用它去挂载盘里反查真实绝对路径。
async fn resolve_scan_folder(
    State(state): State<AppState>,
    Json(body): Json<ResolveScanFolderBody>,
) -> Json<ResolveScanFolderResult> {
    let name = body.name.clone();
    let lib = state.config.library_root.clone();
    let path = tokio::task::spawn_blocking(move || resolve_folder_name(&name, &lib))
        .await
        .unwrap_or(None);
    Json(ResolveScanFolderResult {
        path: path.map(|p| p.to_string_lossy().to_string()),
    })
}

async fn volumes() -> Json<Vec<VolumeInfo>> {
    Json(list_volumes())
}

#[derive(Debug, Deserialize)]
struct StartScanBody {
    /// 可选：要扫描的目录。
    /// 绝对路径可直接扫描任意目录；相对路径则相对 `LIBRARY_ROOT`；
    /// 缺省扫描整个 `LIBRARY_ROOT`。
    #[serde(alias = "root")]
    file: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct FileQuery {
    /// `thumb` 时优先返回缩略图缓存。
    size: Option<String>,
    /// 短时签名 token（配置 `API_KEY` 时必填，由图片列表/详情接口随附）。
    token: Option<String>,
}

pub fn router(state: AppState) -> Router {
    let protected = Router::<AppState>::new()
        .route("/images", get(list_images))
        .route(
            "/images/{id}",
            get(get_image).patch(update_image).delete(delete_image),
        )
        .route("/scan", get(list_scans).post(start_scan))
        .route("/scan/{id}", get(scan_status).delete(delete_scan))
        .route("/scan/{id}/cancel", post(cancel_scan))
        .route("/scan/resolve", post(resolve_scan_folder))
        .route("/organize/plan", post(organize_plan))
        .route("/organize/apply", post(organize_apply))
        .route("/stats", get(stats))
        .route("/roots", get(list_roots))
        .route("/volumes", get(volumes))
        .route("/duplicates", get(duplicates))
        .route("/similar", get(similar))
        .route("/duplicates/{hash}/keep", post(duplicate_keep))
        .route("/duplicates/{hash}/dismiss", post(duplicate_dismiss))
        .route("/similar/{groupId}/confirm", post(similar_confirm))
        .route("/similar/{groupId}/dismiss", post(similar_dismiss))
        .route("/cleanup/decisions", post(cleanup_decisions))
        .route("/cleanup/all", post(cleanup_all))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::api_key_guard,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::rate_limit,
        ));

    // 图片内容：高频、尺寸大的字节流。浏览器 <img> 无法为跨源请求附带自定义头，
    // 故豁免 API Key（改用查询参数里的短时签名 token，见 `image_file`）；缩略图豁免限流
    // （画廊一屏并发多，被 429 会砍空白），原图仍需限流防爬取（`rate_limit_file` 内部区分）。
    let content = Router::<AppState>::new()
        .route("/images/{id}/file", get(image_file))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::rate_limit_file,
        ));

    let api = protected.merge(content);

    Router::new()
        .route("/", get(index))
        .route("/health", get(health))
        .nest("/api", api)
        .with_state(state)
}

async fn index() -> Json<ServiceInfo> {
    Json(ServiceInfo {
        name: "photo-library",
        message: "Scan, browse, classify, dedupe, and analyze local images.",
        endpoints: &[
            "GET/PATCH/DELETE /api/images",
            "GET /api/images/{id}/file",
            "POST /api/scan",
            "GET /api/scan/{id}",
            "POST /api/scan/{id}/cancel",
            "POST /api/scan/resolve",
            "POST /api/organize/plan",
            "POST /api/organize/apply",
            "GET /api/stats",
            "GET /api/volumes",
            "GET /api/duplicates",
            "POST /api/duplicates/{hash}/keep",
            "POST /api/duplicates/{hash}/dismiss",
            "POST /api/similar/{groupId}/confirm",
            "POST /api/similar/{groupId}/dismiss",
            "POST /api/cleanup/decisions",
        ],
    })
}

async fn health(State(state): State<AppState>) -> Result<Json<HealthStatus>, ApiError> {
    let stats = state.stats().await?;
    Ok(Json(HealthStatus {
        status: "ok",
        image_count: stats.total_images,
    }))
}

/// 为某张图片构造访问原图的 URL。
/// 配置了 `API_KEY` 时附带短时签名 token（`?token=...`），未配置则等同 `/api/images/{id}/file`。
fn file_url_for(id: u64, config: &Config) -> String {
    if config.api_key.is_some() {
        format!(
            "/api/images/{}/file?token={}",
            id,
            make_token(id, &config.file_token_secret)
        )
    } else {
        format!("/api/images/{}/file", id)
    }
}

async fn list_images(
    State(state): State<AppState>,
    Query(query): Query<ImageQuery>,
) -> Result<Json<ImagePage>, ApiError> {
    let mut page = state.list_images(query).await?;
    for image in &mut page.items {
        image.file_url = file_url_for(image.id, &state.config);
    }
    Ok(Json(page))
}

/// 列出所有扫描根目录（base_path）及其图片数量。
async fn list_roots(State(state): State<AppState>) -> Result<Json<RootsResponse>, ApiError> {
    let rows = state.list_roots().await?;
    let roots = rows
        .into_iter()
        .map(|(path, count)| RootEntry { path, count })
        .collect();
    Ok(Json(RootsResponse { roots }))
}

async fn get_image(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Image>, ApiError> {
    let mut image = state.get_image(id).await?;
    image.file_url = file_url_for(image.id, &state.config);
    Ok(Json(image))
}

async fn update_image(
    State(state): State<AppState>,
    Path(id): Path<u64>,
    Json(request): Json<UpdateImageRequest>,
) -> Result<Json<Image>, ApiError> {
    let mut image = state.update_image(id, request).await?;
    image.file_url = file_url_for(image.id, &state.config);
    Ok(Json(image))
}

async fn delete_image(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<StatusCode, ApiError> {
    state.delete_image(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 以原始字节返回图片文件（浏览器可直接展示）。
/// `?size=thumb` 返回缓存缩略图；没有缩略图时回退原图。
async fn image_file(
    State(state): State<AppState>,
    Path(id): Path<u64>,
    Query(query): Query<FileQuery>,
) -> Result<Response, ApiError> {
    // 配置了 API_KEY 时，先校验签名 token（fail-closed）：无论 id 是否存在，
    // 无有效 token 一律 401，避免通过状态码差异枚举图片是否存在。
    if state.config.api_key.is_some() {
        let token = query.token.as_deref().unwrap_or("");
        if !verify_token(id, token, &state.config.file_token_secret) {
            return Err(ApiError::unauthorized("missing or invalid file token"));
        }
    }

    let image = state.get_image(id).await?;

    let wants_thumb = query.size.as_deref() == Some("thumb");
    let abs_path = if wants_thumb {
        let thumb_dir = &state.config.thumb_dir;
        let thumb = thumb_path(thumb_dir, &image.content_hash);
        if thumb.exists() {
            thumb
        } else {
            state.image_abs_path(&image)
        }
    } else {
        state.image_abs_path(&image)
    };
    let bytes = tokio::fs::read(&abs_path)
        .await
        .map_err(|_| ApiError::not_found("image file is unavailable"))?;
    let mime = mime_guess::from_path(&abs_path).first_or_octet_stream();
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CONTENT_DISPOSITION, "inline")
        .body(axum::body::Body::from(bytes))
        .expect("valid response"))
}

async fn start_scan(
    State(state): State<AppState>,
    Json(body): Json<StartScanBody>,
) -> Result<(StatusCode, Json<ScanTask>), ApiError> {
    let input_is_abs = body
        .file
        .as_ref()
        .map(|f| std::path::Path::new(f).is_absolute())
        .unwrap_or(false);
    let root = match body.file {
        Some(file) if std::path::Path::new(&file).is_absolute() => std::path::PathBuf::from(file),
        Some(rel) => state.config.library_root.join(rel),
        None => state.config.library_root.clone(),
    };
    if !root.exists() {
        let hint = if input_is_abs {
            " 请确认该绝对路径存在且可访问。"
        } else {
            " 若所选文件夹在移动硬盘等 LIBRARY_ROOT 之外，请用「选择磁盘」下拉选挂载点后再补子目录；「选择本库子目录」只能回填一级目录名，无法读取外接盘的真实路径。"
        };
        return Err(ApiError::bad_request(format!(
            "root not found: {}{}",
            root.display(),
            hint
        )));
    }
    let task = state.start_scan(root).await?;
    Ok((StatusCode::ACCEPTED, Json(task)))
}

async fn list_scans(
    State(state): State<AppState>,
    Query(query): Query<ScanQuery>,
) -> Result<Json<ScanPage>, ApiError> {
    Ok(Json(state.list_scans(query).await?))
}

async fn scan_status(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<ScanTask>, ApiError> {
    let task = state
        .store
        .get_scan(id)
        .await?
        .ok_or_else(|| ApiError::not_found("scan task not found"))?;
    Ok(Json(task))
}

async fn cancel_scan(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<ScanStatus>, ApiError> {
    let status = state.cancel_scan(id).await?;
    Ok(Json(status))
}

async fn delete_scan(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<DeleteScanResult>, ApiError> {
    Ok(Json(state.delete_scan(id).await?))
}

async fn organize_plan(
    State(state): State<AppState>,
    Json(body): Json<OrganizeActionRequest>,
) -> Result<Json<OrganizePlan>, ApiError> {
    Ok(Json(state.organize_plan(body.mode).await?))
}

async fn organize_apply(
    State(state): State<AppState>,
    Json(body): Json<OrganizeActionRequest>,
) -> Result<Json<OrganizeResult>, ApiError> {
    Ok(Json(state.organize_apply(body.mode).await?))
}

async fn stats(State(state): State<AppState>) -> Result<Json<Stats>, ApiError> {
    Ok(Json(state.stats().await?))
}

async fn duplicates(State(state): State<AppState>) -> Result<Json<DuplicatePage>, ApiError> {
    let mut page = state.duplicates().await?;
    for group in &mut page.items {
        for item in &mut group.items {
            item.file_url = file_url_for(item.id, &state.config);
        }
    }
    Ok(Json(page))
}

async fn similar(State(state): State<AppState>) -> Result<Json<SimilarPage>, ApiError> {
    let mut page = state.similar().await?;
    for group in &mut page.items {
        for item in &mut group.items {
            item.file_url = file_url_for(item.id, &state.config);
        }
    }
    Ok(Json(page))
}

async fn duplicate_keep(
    State(state): State<AppState>,
    Path(hash): Path<String>,
    Json(request): Json<DecideKeepRequest>,
) -> Result<Json<CleanupResult>, ApiError> {
    let affected = state.decide_duplicate(&hash, Some(request.keep_id)).await?;
    Ok(Json(CleanupResult {
        removed_images: affected,
    }))
}

async fn duplicate_dismiss(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Result<Json<CleanupResult>, ApiError> {
    let affected = state.decide_duplicate(&hash, None).await?;
    Ok(Json(CleanupResult {
        removed_images: affected,
    }))
}

async fn similar_confirm(
    State(state): State<AppState>,
    Path(group_id): Path<u64>,
    Json(request): Json<DecideKeepRequest>,
) -> Result<Json<CleanupResult>, ApiError> {
    let affected = state
        .decide_similar(group_id, Some(request.keep_id))
        .await?;
    Ok(Json(CleanupResult {
        removed_images: affected,
    }))
}

async fn similar_dismiss(
    State(state): State<AppState>,
    Path(group_id): Path<u64>,
) -> Result<Json<CleanupResult>, ApiError> {
    let affected = state.decide_similar(group_id, None).await?;
    Ok(Json(CleanupResult {
        removed_images: affected,
    }))
}

/// 应用人工决策：仅删除被标记为 `remove` 的索引（磁盘文件不动）。
async fn cleanup_decisions(State(state): State<AppState>) -> Result<Json<CleanupResult>, ApiError> {
    Ok(Json(state.apply_decisions().await?))
}

async fn cleanup_all(State(state): State<AppState>) -> Result<Json<CleanupResult>, ApiError> {
    Ok(Json(state.cleanup_all().await?))
}
