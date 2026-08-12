use std::{fs, path::Path};

use image::DynamicImage;

/// 从已解码的图片生成 JPEG 缩略图并缓存到 `thumb_dir/<hash>.jpg`（约 240px 短边）。
///
/// 调用方应保证已持有解码结果，避免同一文件被解码两次（大图解码是扫描期内存大头）。
/// 返回 `Ok(true)` 表示本次生成；`Ok(false)` 表示已有缓存。
pub(crate) fn generate_thumb_from_image(
    img: &DynamicImage,
    hash: &str,
    thumb_dir: &Path,
) -> Result<bool, String> {
    if !thumb_dir.exists() {
        fs::create_dir_all(thumb_dir)
            .map_err(|e| format!("create {} failed: {e}", thumb_dir.display()))?;
    }
    let thumb_file = thumb_dir.join(format!("{hash}.jpg"));
    if thumb_file.exists() {
        return Ok(false);
    }
    let thumb = img.thumbnail(240, 240);
    let tmp = thumb_dir.join(format!("{hash}.jpg.tmp"));
    {
        let mut file =
            fs::File::create(&tmp).map_err(|e| format!("create {} failed: {e}", tmp.display()))?;
        thumb
            .write_to(&mut file, image::ImageFormat::Jpeg)
            .map_err(|e| format!("encode {} failed: {e}", tmp.display()))?;
    }
    fs::rename(&tmp, &thumb_file).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename {} failed: {e}", thumb_file.display())
    })?;
    Ok(true)
}

/// 缩略图缓存文件名（与生成逻辑一致）。
pub(crate) fn thumb_path(thumb_dir: &Path, hash: &str) -> std::path::PathBuf {
    thumb_dir.join(format!("{hash}.jpg"))
}
