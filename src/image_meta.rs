use std::{
    fs::{self, File},
    io::BufReader,
    path::Path,
    time::UNIX_EPOCH,
};

/// 从图片元数据推断的信息集合。EXIF 类解析失败时静默降级为 None。
#[derive(Clone, Debug)]
pub(crate) struct ImageMeta {
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    /// 拍摄时间（Unix 秒）。仅当 EXIF 中有 `DateTimeOriginal` 时提供。
    pub(crate) taken_at: Option<i64>,
    /// 相机/镜头型号（EXIF `Model`，如 "iPhone 15 Pro"）。
    pub(crate) camera: Option<String>,
    /// GPS 经纬度（WGS84 十进制度）。
    pub(crate) gps_lat: Option<f64>,
    pub(crate) gps_lon: Option<f64>,
}

/// 提取图片元数据：尺寸用 `imagesize`（只读头部，快），拍摄时间 / 相机 / GPS 用 EXIF。
/// 调用方负责把 `taken_at` 回退到文件 mtime。
pub(crate) fn inspect_image(path: &Path) -> ImageMeta {
    let (width, height) = read_dimensions(path);
    let (taken_at, camera, gps_lat, gps_lon) = read_exif(path);
    ImageMeta {
        width,
        height,
        taken_at,
        camera,
        gps_lat,
        gps_lon,
    }
}

fn read_dimensions(path: &Path) -> (Option<u32>, Option<u32>) {
    match imagesize::size(path) {
        Ok(size) => (Some(size.width as u32), Some(size.height as u32)),
        Err(_) => (None, None),
    }
}

/// 读取 EXIF 中的拍摄时间、相机型号与 GPS 坐标；任何一个失败都不影响其他。
fn read_exif(path: &Path) -> (Option<i64>, Option<String>, Option<f64>, Option<f64>) {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return (None, None, None, None),
    };
    let mut reader = BufReader::new(file);
    let exif = match exif::Reader::new().read_from_container(&mut reader) {
        Ok(exif) => exif,
        Err(_) => return (None, None, None, None),
    };
    let taken_at = exif
        .get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY)
        .and_then(|field| parse_datetime(&field.display_value().to_string()));
    // 取 EXIF Model。注意：部分相机（尤其手机）把 Model 存成多分量 ASCII
    // 数组（首分量为真实型号、其余为空），display_value() 会把每个分量分别
    // 加引号并用 ", " 连接，再被 trim_matches('"') 只剥首尾引号 → 脏字符串。
    // 这里只取首个非空分量，避免这种污染。
    let camera = exif
        .get_field(exif::Tag::Model, exif::In::PRIMARY)
        .and_then(|field| {
            if let exif::Value::Ascii(components) = &field.value {
                components
                    .iter()
                    .map(|b| String::from_utf8_lossy(b).trim().to_string())
                    .find(|s| !s.is_empty())
            } else {
                let s = field.display_value().to_string();
                let s = s.trim_matches('"').trim().to_string();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            }
        })
        .filter(|s| !s.is_empty() && s != "N/A");
    let (gps_lat, gps_lon) = read_gps(&exif);
    (taken_at, camera, gps_lat, gps_lon)
}

fn parse_datetime(value: &str) -> Option<i64> {
    // kamadak-exif 输出形如 "2019:03:03 16:10:29"
    match chrono::NaiveDateTime::parse_from_str(value, "%Y:%m:%d %H:%M:%S") {
        Ok(naive) => Some(naive.and_utc().timestamp()),
        Err(_) => None,
    }
}

fn read_gps(exif: &exif::Exif) -> (Option<f64>, Option<f64>) {
    use exif::Value;
    fn coord(
        exif: &exif::Exif,
        tag: exif::Tag,
        ref_tag: exif::Tag,
        negative_ref: &str,
    ) -> Option<f64> {
        let field = exif.get_field(tag, exif::In::PRIMARY)?;
        let rationals = match &field.value {
            Value::Rational(values) => values,
            _ => return None,
        };
        if rationals.len() < 3 {
            return None;
        }
        let deg = rationals[0].to_f64();
        let min = rationals[1].to_f64() / 60.0;
        let sec = rationals[2].to_f64() / 3600.0;
        let mut value = deg + min + sec;
        let ref_value = exif
            .get_field(ref_tag, exif::In::PRIMARY)
            .map(|f| f.display_value().to_string())
            .unwrap_or_default();
        if ref_value.contains(negative_ref) {
            value = -value;
        }
        Some(value)
    }
    (
        coord(exif, exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef, "S"),
        coord(exif, exif::Tag::GPSLongitude, exif::Tag::GPSLongitudeRef, "W"),
    )
}

/// 文件 mtime 作为拍摄时间的回退值。
pub(crate) fn file_mtime(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}
