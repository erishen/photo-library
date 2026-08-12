use serde::{Deserialize, Serialize};

/// 图片语义类别。分类依据见 `organizer::classify`，允许用户手动覆盖。
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Category {
    #[default]
    Photo,
    Screenshot,
    Graphic,
    Other,
}

impl Category {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Screenshot => "screenshot",
            Self::Graphic => "graphic",
            Self::Other => "other",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "photo" => Self::Photo,
            "screenshot" => Self::Screenshot,
            "graphic" => Self::Graphic,
            "other" => Self::Other,
            _ => return None,
        })
    }
}

/// 重复/相似检测中人工决策的处置状态。
/// 仅影响「应用清理」行为，不改变检测本身的展示。
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Disposition {
    /// 未决定（默认）。
    #[default]
    Undecided,
    /// 人工指定保留。
    Keep,
    /// 人工指定删除（应用清理时从索引移除）。
    Remove,
}

impl Disposition {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Undecided => "undecided",
            Self::Keep => "keep",
            Self::Remove => "remove",
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "keep" => Self::Keep,
            "remove" => Self::Remove,
            _ => Self::Undecided,
        }
    }
}

/// 单张图片的持久化元数据。
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Image {
    pub(crate) id: u64,
    /// 扫描根的绝对路径；`relative_path` 相对它。
    pub(crate) base_path: String,
    pub(crate) relative_path: String,
    pub(crate) name: String,
    pub(crate) extension: String,
    pub(crate) size_bytes: u64,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) content_hash: String,
    /// Unix 秒；优先 EXIF 拍摄时间，缺省回退到文件 mtime。
    pub(crate) taken_at: i64,
    pub(crate) category: Category,
    /// 感知哈希（aHash），相似图聚类用。
    pub(crate) phash: Option<i64>,
    /// 锐度估计（梯度能量均方差），模糊筛选用。
    pub(crate) sharpness: Option<f64>,
    /// 主色调 bucket。
    pub(crate) dominant_color: Option<String>,
    /// EXIF 相机型号。
    pub(crate) camera: Option<String>,
    /// EXIF GPS 经纬度（WGS84 十进制度）。
    pub(crate) gps_lat: Option<f64>,
    pub(crate) gps_lon: Option<f64>,
    /// 用户备注。
    pub(crate) note: String,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    /// 用户设定的展示旋转角度（0/90/180/270），仅视图变换，不触碰原图文件。
    pub(crate) rotation: i64,
    /// 人工处置状态（重复/相似检测用）。
    pub(crate) disposition: Disposition,
    /// 访问原图文件的 URL（含短时签名 token，当 `API_KEY` 配置时）。
    /// 前端直接用作 `<img src>`；`API_KEY` 未配置时等同 `/api/images/{id}/file`。
    pub(crate) file_url: String,
}

#[derive(Clone, Debug)]
pub(crate) struct NewImage {
    pub(crate) base_path: String,
    pub(crate) relative_path: String,
    pub(crate) name: String,
    pub(crate) extension: String,
    pub(crate) size_bytes: u64,
    /// 文件修改时间（Unix 秒）。增量扫描用它判定文件是否变化，未变则跳过解码分析。
    pub(crate) mtime: i64,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) content_hash: String,
    pub(crate) taken_at: i64,
    pub(crate) category: Category,
    pub(crate) phash: Option<i64>,
    pub(crate) sharpness: Option<f64>,
    pub(crate) dominant_color: Option<String>,
    pub(crate) camera: Option<String>,
    pub(crate) gps_lat: Option<f64>,
    pub(crate) gps_lon: Option<f64>,
    /// 人工处置状态（重复/相似检测用），新扫描默认为 `Undecided`。
    pub(crate) disposition: Disposition,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ImageQuery {
    pub(crate) q: Option<String>,
    pub(crate) category: Option<Category>,
    /// 只看内容重复的图片（content_hash 出现多次）。
    pub(crate) duplicate_only: Option<bool>,
    /// 隐藏重复图片：每组内容相同的图片仅保留一条（保留 id 最小者）。
    pub(crate) hide_duplicates: Option<bool>,
    /// 只显示锐度不低于该值的图片（过滤模糊废片）。
    pub(crate) min_sharpness: Option<f64>,
    /// 只显示主色调为指定 bucket 的图片。
    pub(crate) color: Option<String>,
    /// 只看带有相机信息的图片（camera 非空）。默认不过滤。
    pub(crate) has_camera: Option<bool>,
    /// 只看指定扫描根目录（base_path）下的图片。默认不过滤（全部）。
    pub(crate) root: Option<String>,
    /// 排序：`newest`（默认，id 倒序）/ `area_desc`（面积大→小）/ `area_asc`（面积小→大）。
    pub(crate) sort: Option<String>,
    pub(crate) offset: Option<usize>,
    pub(crate) limit: Option<usize>,
}

#[derive(Serialize)]
pub(crate) struct ImagePage {
    pub(crate) items: Vec<Image>,
    pub(crate) total: usize,
    pub(crate) next_offset: Option<usize>,
}

/// 一个扫描根目录及其图片数量。
#[derive(Serialize)]
pub(crate) struct RootEntry {
    pub(crate) path: String,
    pub(crate) count: usize,
}

/// `GET /api/roots` 的返回：所有扫描根目录（base_path）+ 各自图片数。
#[derive(Serialize)]
pub(crate) struct RootsResponse {
    pub(crate) roots: Vec<RootEntry>,
}

/// 手动覆盖分类或改名。
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct UpdateImageRequest {
    pub(crate) category: Option<Category>,
    pub(crate) name: Option<String>,
    pub(crate) note: Option<String>,
    /// 展示旋转角度（0/90/180/270），仅视图变换，不触碰原图文件。
    pub(crate) rotation: Option<i64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScanStatus {
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl ScanStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "pending" => Self::Pending,
            "running" => Self::Running,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}

/// 一次目录扫描任务。扫描并发时把结果分批落库。
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ScanTask {
    pub(crate) id: u64,
    pub(crate) root: String,
    pub(crate) status: ScanStatus,
    pub(crate) total_files: usize,
    pub(crate) processed: usize,
    pub(crate) added: usize,
    pub(crate) duplicates: usize,
    pub(crate) failed: usize,
    pub(crate) error: Option<String>,
    pub(crate) started_at: i64,
    pub(crate) finished_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ScanQuery {
    pub(crate) offset: Option<usize>,
    pub(crate) limit: Option<usize>,
}

#[derive(Serialize)]
pub(crate) struct ScanPage {
    pub(crate) items: Vec<ScanTask>,
    pub(crate) total: usize,
    pub(crate) next_offset: Option<usize>,
}

/// 删除扫描任务的执行结果（级联清理该扫描根下的图片索引）。
#[derive(Serialize)]
pub(crate) struct DeleteScanResult {
    pub(crate) scan_id: u64,
    pub(crate) root: String,
    pub(crate) removed_images: usize,
}

/// 批量清理重复索引的结果。
#[derive(Serialize)]
pub(crate) struct CleanupResult {
    pub(crate) removed_images: usize,
}

#[derive(Serialize)]
pub(crate) struct CategoryStat {
    pub(crate) category: String,
    pub(crate) count: usize,
    pub(crate) size_bytes: u64,
}

/// 通用聚合桶：按某个维度（扩展名 / 年 / 月）分组后的数量与体积。
#[derive(Serialize)]
pub(crate) struct BucketStat {
    pub(crate) key: String,
    pub(crate) count: usize,
    pub(crate) size_bytes: u64,
}

/// 相机型号出现次数（Top N）。
#[derive(Serialize)]
pub(crate) struct CameraStat {
    pub(crate) camera: String,
    pub(crate) count: usize,
}

/// 按图片最长边尺寸分桶。
#[derive(Serialize, Default)]
pub(crate) struct SizeBuckets {
    pub(crate) small: usize,
    pub(crate) medium: usize,
    pub(crate) large: usize,
    pub(crate) unknown: usize,
}

#[derive(Serialize)]
pub(crate) struct Stats {
    pub(crate) total_images: usize,
    /// 去重后（按 content_hash）的图片数，与图库默认隐藏重复的视图一致。
    pub(crate) unique_images: usize,
    pub(crate) total_bytes: u64,
    pub(crate) duplicate_groups: usize,
    pub(crate) duplicate_images: usize,
    /// 相似组数量（感知哈希近邻，汉明距离 ≤ 4）。
    pub(crate) similar_groups: usize,
    /// 相似组涉及的图片总数。
    pub(crate) similar_images: usize,
    pub(crate) by_category: Vec<CategoryStat>,
    /// 按扩展名分布。
    pub(crate) by_extension: Vec<BucketStat>,
    /// 按拍摄年份分布（`未知` 表示无拍摄时间）。
    pub(crate) by_year: Vec<BucketStat>,
    /// 按拍摄年月分布，用于时间线。
    pub(crate) by_month: Vec<BucketStat>,
    /// 相机型号 Top 10。
    pub(crate) by_camera: Vec<CameraStat>,
    /// 按最长边尺寸分桶。
    pub(crate) size_buckets: SizeBuckets,
    /// 锐度低于阈值的疑似模糊图数量（仅统计已解码、有锐度数据的图）。
    pub(crate) blurry_count: usize,
}

#[derive(Serialize)]
pub(crate) struct DuplicateGroup {
    pub(crate) content_hash: String,
    pub(crate) count: usize,
    pub(crate) size_bytes: u64,
    pub(crate) items: Vec<DuplicateItem>,
}

#[derive(Serialize)]
pub(crate) struct DuplicateItem {
    pub(crate) id: u64,
    pub(crate) relative_path: String,
    pub(crate) disposition: Disposition,
    /// 访问原图文件的 URL（含短时签名 token，当 `API_KEY` 配置时）。
    pub(crate) file_url: String,
}

#[derive(Serialize)]
pub(crate) struct DuplicatePage {
    pub(crate) items: Vec<DuplicateGroup>,
}

/// 指定某组重复/相似图片中保留哪一张。
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct DecideKeepRequest {
    pub(crate) keep_id: u64,
}

/// 相似图组（基于感知哈希，内容不同但视觉相似），用于找出重压缩/重采样/轻微裁切的图。
#[derive(Serialize)]
pub(crate) struct SimilarGroup {
    /// 稳定组标识：组内最小成员 id。跨请求稳定（数据库未变时）。
    pub(crate) group_id: u64,
    pub(crate) count: usize,
    pub(crate) size_bytes: u64,
    pub(crate) items: Vec<SimilarItem>,
}

#[derive(Serialize)]
pub(crate) struct SimilarItem {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) relative_path: String,
    pub(crate) content_hash: String,
    pub(crate) disposition: Disposition,
    /// 访问原图文件的 URL（含短时签名 token，当 `API_KEY` 配置时）。
    pub(crate) file_url: String,
}

#[derive(Serialize)]
pub(crate) struct SimilarPage {
    pub(crate) items: Vec<SimilarGroup>,
}

/// 整理计划中的一次移动：相对路径 -> 目标相对路径。
#[derive(Clone, Debug, Serialize)]
pub(crate) struct MoveOperation {
    pub(crate) id: u64,
    /// 源文件所属扫描根（绝对路径）。
    pub(crate) base_path: String,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) category: Category,
}

#[derive(Serialize)]
pub(crate) struct OrganizePlan {
    pub(crate) ops: Vec<MoveOperation>,
    /// 已位于目标结构、无需移动的数量。
    pub(crate) already_organized: usize,
}

/// 整理执行模式。
///
/// - `Virtual`：不触碰磁盘，仅把分类结果与目标路径写入数据库，文件保持原位（默认）。
/// - `Physical`：真正把文件移动到 `Organized/<类别>/<年>/<年月>/`。
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OrganizeMode {
    #[default]
    Virtual,
    Physical,
}

/// `POST /api/organize/plan`、`/api/organize/apply` 的请求体（均向后兼容缺省 `{}`）。
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub(crate) struct OrganizeActionRequest {
    #[serde(default)]
    pub(crate) mode: OrganizeMode,
}

#[derive(Serialize)]
pub(crate) struct OrganizeResult {
    /// 物理模式为实际移动数；虚拟模式为更新分类的记录数。
    pub(crate) moved: usize,
    pub(crate) skipped: usize,
    pub(crate) failed: Vec<String>,
}
