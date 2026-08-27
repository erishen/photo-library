use std::collections::HashMap;

use image::DynamicImage;

use crate::thumb::generate_thumb_from_image;

/// 感知信息集合：相似哈希 + 锐度 + 主色 + 生成缩略图。
#[derive(Clone, Debug, Default)]
pub(crate) struct Perception {
    /// 8×8 平均哈希（64 bit）按 i64 位模式存储；用于相似图聚类。
    pub(crate) phash: Option<i64>,
    /// 灰度 128×128 梯度能量的均方差，衡量模糊程度；越糊越小。
    pub(crate) sharpness: Option<f64>,
    /// 主色调 bucket（white/gray/black/red/orange/yellow/green/cyan/blue/purple/pink）。
    pub(crate) dominant_color: Option<String>,
}

/// 读取并解码图片（一次解码），计算感知信息并顺带生成缩略图。
/// 解码失败（heic 等无系统 libheif）时返回 `None`，不阻塞扫描。
pub(crate) fn analyze(
    path: &std::path::Path,
    hash: &str,
    thumb_dir: &std::path::Path,
) -> Option<Perception> {
    let reader = match image::ImageReader::open(path) {
        Ok(reader) => reader,
        Err(err) => {
            eprintln!("[DEBUG] analysis open {} failed: {err}", path.display());
            return None;
        }
    };
    let reader = match reader.with_guessed_format() {
        Ok(reader) => reader,
        Err(err) => {
            eprintln!("[DEBUG] analysis guess {} failed: {err}", path.display());
            return None;
        }
    };
    let img = match reader.decode() {
        Ok(img) => img,
        Err(err) => {
            eprintln!("[DEBUG] analysis decode {} failed: {err}", path.display());
            return None;
        }
    };
    let _ = generate_thumb_from_image(&img, hash, thumb_dir);
    Some(Perception {
        phash: compute_phash(&img),
        sharpness: compute_sharpness(&img),
        dominant_color: dominant_color(&img),
    })
}

/// 平均哈希（aHash）：缩到 8×8 灰度，逐像素与均值比较生成 64bit。
pub(crate) fn compute_phash(img: &DynamicImage) -> Option<i64> {
    let gray = img
        .resize_exact(8, 8, image::imageops::FilterType::Lanczos3)
        .to_luma8();
    let pixels: Vec<u32> = gray.iter().map(|v| *v as u32).collect();
    let mean = pixels.iter().sum::<u32>() / pixels.len() as u32;
    let mut hash = 0u64;
    for (i, &p) in pixels.iter().enumerate() {
        if p >= mean {
            hash |= 1u64 << (63 - i as u64);
        }
    }
    Some(hash as i64)
}

/// 汉明距离：两个感知哈希的位差异数。
pub(crate) fn hamming_distance(a: i64, b: i64) -> u32 {
    (a as u64 ^ b as u64).count_ones()
}

/// 锐度估计：128×128 灰度图上相邻像素差的平方和均值。
/// 该尺度下高分辨率照片的梯度能量会被下采样稀释，绝对值偏低——实测库内分布约 226~3135
/// （最锐的 8K 原图也仅 ~2500~3100）。因此「疑似模糊」的判定阈值（见 `stats()` 中的
/// `sharpness < 1000`）应取真实量级下限，而非更高值，否则会把绝大多数清晰图误判为模糊。
pub(crate) fn compute_sharpness(img: &DynamicImage) -> Option<f64> {
    let gray = img
        .resize_exact(128, 128, image::imageops::FilterType::Lanczos3)
        .to_luma8();
    let (w, h) = gray.dimensions();
    let get = |x: u32, y: u32| gray.get_pixel(x.min(w - 1), y.min(h - 1)).0[0] as f64;
    let mut energy = 0.0;
    let mut count = 0.0;
    for y in 0..h {
        for x in 0..w {
            let p = get(x, y);
            let right = get(x + 1, y);
            let down = get(x, y + 1);
            energy += (right - p) * (right - p) + (down - p) * (down - p);
            count += 1.0;
        }
    }
    Some(energy / count)
}

/// 找 32×32 降采样后占比最高的颜色 bucket。
pub(crate) fn dominant_color(img: &DynamicImage) -> Option<String> {
    let small = img
        .resize_exact(32, 32, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let mut counts: HashMap<&'static str, u32> = HashMap::new();
    for pixel in small.pixels() {
        let [r, g, b] = pixel.0;
        *counts.entry(color_bucket(r, g, b)).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(bucket, _)| bucket.to_string())
}

/// 简单 HSV 启发式归桶，供颜色筛选使用。
fn color_bucket(r: u8, g: u8, b: u8) -> &'static str {
    let (max, min) = (r.max(g).max(b) as f32, r.min(g).min(b) as f32);
    let v = max / 255.0;
    let s = if max > 0.0 { (max - min) / max } else { 0.0 };
    if v < 0.18 {
        return "black";
    }
    if s < 0.12 {
        return if v > 0.85 { "white" } else { "gray" };
    }
    let c = max - min;
    let hue = {
        let mut h = if max == r as f32 {
            ((g as f32 - b as f32) / c).rem_euclid(6.0)
        } else if max == g as f32 {
            (b as f32 - r as f32) / c + 2.0
        } else {
            (r as f32 - g as f32) / c + 4.0
        };
        h *= 60.0;
        if h < 0.0 {
            h += 360.0;
        }
        h
    };
    match hue {
        h if !(15.0..345.0).contains(&h) => "red",
        h if h < 45.0 => "orange",
        h if h < 70.0 => "yellow",
        h if h < 160.0 => "green",
        h if h < 200.0 => "cyan",
        h if h < 260.0 => "blue",
        h if h < 320.0 => "purple",
        _ => "pink",
    }
}

/// 相似图聚类阈值：aHash 汉明距离 ≤ 此值视为相似。
pub(crate) const SIMILAR_HAMMING: u32 = 4;
