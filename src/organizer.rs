use chrono::{DateTime, Datelike};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use crate::{
    config::Config,
    error::BackendError,
    model::{Category, Image, MoveOperation, OrganizeMode},
};

/// 按文件名判断是否截图。覆盖主流桌面工具的命名习惯。
fn is_screenshot_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "screenshot",
        "screen shot",
        "screencap",
        "截屏",
        "屏幕快照",
        "屏幕截图",
        "scrot",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// 语义分类启发式：
/// - 截图特征文件名 -> screenshot；
/// - gif/svg/ico 通常是图形素材 -> graphic；
/// - jpg/jpeg/tiff/heic 相机格式 -> photo；
/// - 大图 png/webp 视为 photo，小图视为 icon/图形；
/// - 其余 -> other。
pub(crate) fn classify(
    name: &str,
    extension: &str,
    width: Option<u32>,
    height: Option<u32>,
) -> Category {
    if is_screenshot_name(name) {
        return Category::Screenshot;
    }
    let ext = extension.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "tif" | "tiff" | "heic" | "heif" | "bmp" => Category::Photo,
        "gif" | "svg" | "ico" => Category::Graphic,
        "png" | "webp" => {
            let big = matches!((width, height), (Some(w), Some(h)) if w >= 800 && h >= 600);
            if big {
                Category::Photo
            } else {
                Category::Graphic
            }
        }
        _ => Category::Other,
    }
}

/// 目标目录名：`<Category>/<YYYY>/<YYYY-MM>`。无拍摄时间时归入 `unknown`。
pub(crate) fn target_rel_dir(config: &Config, category: Category, taken_at: i64) -> PathBuf {
    let stamp = DateTime::from_timestamp(taken_at, 0);
    let (year, ym) = match stamp {
        Some(dt) => {
            let year = format!("{}", dt.year());
            let ym = format!("{:04}-{:02}", dt.year(), dt.month());
            (year, ym)
        }
        None => ("unknown".to_owned(), "unknown".to_owned()),
    };
    PathBuf::from(&config.organize_root)
        .join(category.as_str())
        .join(year)
        .join(ym)
}

/// 幂等生成整理计划：已位于目标结构内的图片跳过，其余规划为一次移动。
/// `from` 为相对 library_root 的路径，`to` 为整理后的目标相对路径。
///
/// `mode == Virtual` 时不做任何磁盘改动，仅重打分类标签：
/// 每张图按 `classify` 重算目标类别，已匹配的跳过，`ops` 用作"记录 + 应用"
/// 的操作清单（`from` 即真实路径，`to` 为规划的虚拟目标路径）。
pub(crate) fn build_plan(
    config: &Config,
    images: &[Image],
    mode: OrganizeMode,
) -> Vec<MoveOperation> {
    let mut used: HashSet<String> = HashSet::new();
    let mut ops = Vec::new();

    for img in images {
        let category = if mode == OrganizeMode::Virtual {
            classify(&img.name, &img.extension, img.width, img.height)
        } else {
            img.category
        };
        let target_rel = target_rel_dir(config, category, img.taken_at);
        let source = Path::new(&img.relative_path);
        let fallback = if img.name.is_empty() {
            "unnamed".to_owned()
        } else {
            img.name.clone()
        };
        let file_name = source
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or(fallback);
        let mut candidate = target_rel.join(file_name);
        let mut final_rel = candidate.to_string_lossy().to_string();

        // 虚拟模式不产生真实文件，目标只用于展示，无需处理同名冲突。
        if mode == OrganizeMode::Virtual {
            let source_rel = img.relative_path.clone();
            if category == img.category {
                used.insert(source_rel);
                continue;
            }
            used.insert(source_rel.clone());
            ops.push(MoveOperation {
                id: img.id,
                base_path: img.base_path.clone(),
                from: source_rel,
                to: final_rel.replace('\\', "/"),
                category,
            });
            continue;
        }

        // 物理模式下目标已占用（同目录 + 同名）时追加 `-1/-2` 后缀，保证原文件不被覆盖。
        let base = candidate.clone();
        let mut counter = 1;
        while used.contains(&final_rel) {
            let stem = base
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let ext = base.extension().map(|e| e.to_string_lossy().to_string());
            let alt = match ext {
                Some(ext) => format!("{stem}-{counter}.{ext}"),
                None => format!("{stem}-{counter}"),
            };
            candidate = target_rel.join(alt);
            final_rel = candidate.to_string_lossy().to_string();
            counter += 1;
        }

        let source_rel = img.relative_path.clone();
        let normalized = final_rel.replace('\\', "/");
        if source_rel == normalized || source_rel.starts_with(&(config.organize_root.clone() + "/"))
        {
            used.insert(source_rel);
            continue;
        }
        used.insert(final_rel.clone());
        ops.push(MoveOperation {
            id: img.id,
            base_path: img.base_path.clone(),
            from: source_rel,
            to: final_rel,
            category,
        });
    }

    ops
}

/// 执行一次文件移动：目标目录自动创建，返回是否真的发生了移动。
pub(crate) fn apply_move(root: &Path, from: &str, to: &str) -> Result<bool, BackendError> {
    let src = root.join(from);
    let dst = root.join(to);
    if !src.exists() {
        return Err(BackendError::filesystem(format!(
            "source not found: {}",
            src.display()
        )));
    }
    if let Some(parent) = dst.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| {
            BackendError::filesystem(format!("create {} failed: {e}", parent.display()))
        })?;
    }
    if src == dst {
        return Ok(false);
    }
    fs::rename(&src, &dst).map_err(|e| {
        BackendError::filesystem(format!(
            "move {} -> {} failed: {e}",
            src.display(),
            dst.display()
        ))
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(id: u64, name: &str, category: Category, taken_at: i64) -> Image {
        Image {
            id,
            base_path: "/tmp/test-library".to_owned(),
            relative_path: format!("2025/{name}"),
            name: name.to_owned(),
            extension: "jpg".to_owned(),
            size_bytes: 100,
            width: Some(1920),
            height: Some(1080),
            content_hash: format!("hash-{id}"),
            taken_at,
            category,
            phash: None,
            sharpness: None,
            dominant_color: None,
            camera: None,
            gps_lat: None,
            gps_lon: None,
            note: String::new(),
            created_at: 0,
            updated_at: 0,
            disposition: crate::model::Disposition::Undecided,
            rotation: 0,
            file_url: String::new(),
        }
    }

    #[test]
    fn classify_detects_screenshot_by_name() {
        assert_eq!(
            classify("Screen Shot 2025-01-01.png", "png", None, None),
            Category::Screenshot
        );
        assert_eq!(
            classify("截屏2025-01-01.png", "png", None, None),
            Category::Screenshot
        );
        assert_eq!(
            classify("screenshot_abc.jpg", "jpg", Some(800), Some(600)),
            Category::Screenshot
        );
    }

    #[test]
    fn classify_split_by_extension_and_size() {
        assert_eq!(
            classify("IMG_0001.jpg", "jpg", Some(6000), Some(4000)),
            Category::Photo
        );
        assert_eq!(
            classify("icon.png", "png", Some(64), Some(64)),
            Category::Graphic
        );
        assert_eq!(
            classify("portrait.png", "png", Some(3000), Some(2000)),
            Category::Photo
        );
        assert_eq!(
            classify("animation.gif", "gif", None, None),
            Category::Graphic
        );
        assert_eq!(classify("logo.svg", "svg", None, None), Category::Graphic);
        assert_eq!(classify("weird.xyz", "xyz", None, None), Category::Other);
    }

    #[test]
    fn build_plan_keeps_organized_files_untouched() {
        let mut config = Config::default();
        let organized = image(1, "a.jpg", Category::Photo, 0);
        let organized_path = format!("{}/photo/2025/2025-01/a.jpg", config.organize_root);
        let mut organized = organized;
        organized.relative_path = organized_path;
        let raw = image(2, "b.jpg", Category::Photo, 0);
        let ops = build_plan(
            &config,
            &[organized.clone(), raw.clone()],
            OrganizeMode::Physical,
        );
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].from, "2025/b.jpg");
        config.organize_root = "_.Organized".to_owned();
        let _ = config;
    }

    #[test]
    fn virtual_plan_reclassifies_without_moving() {
        let config = Config::default();
        let raw = image(1, "IMG_0001.jpg", Category::Graphic, 0);
        let already = image(2, "screenshot_old.jpg", Category::Screenshot, 0);
        let ops = build_plan(&config, &[raw.clone(), already], OrganizeMode::Virtual);
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].id, 1);
        assert_eq!(ops[0].category, Category::Photo);
        assert_eq!(ops[0].from, "2025/IMG_0001.jpg");
        assert!(
            ops[0]
                .to
                .starts_with(&format!("{}/photo/", config.organize_root))
        );
    }

    #[test]
    fn physical_plan_handles_name_collision() {
        let config = Config::default();
        let a = image(1, "a.jpg", Category::Photo, 0);
        let b = image(2, "a.jpg", Category::Photo, 0);
        let ops = build_plan(&config, &[a, b], OrganizeMode::Physical);
        assert_eq!(ops.len(), 2);
        assert_ne!(ops[0].to, ops[1].to);
    }
}
