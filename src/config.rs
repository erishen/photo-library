use std::{env, path::PathBuf};

/// 进程级配置，全部来自环境变量。对标 rag-task-service 的 config.rs。
#[derive(Clone, Debug)]
pub struct Config {
    pub host: String,
    pub port: u16,
    /// 图片库根目录，扫描时递归遍历。
    pub library_root: PathBuf,
    /// SQLite 数据库路径。
    pub db_path: PathBuf,
    /// 支持的图片扩展名（小写，无点）。
    pub image_extensions: Vec<String>,
    /// 整理产物输出目录（相对 library_root）。
    pub organize_root: String,
    /// 缩略图缓存目录（JPEG，240px 短边）。扫描时批量生成。
    pub thumb_dir: PathBuf,
    pub(crate) api_key: Option<String>,
    pub(crate) rate_limit_per_sec: u32,
    /// 文件端点签名 token 的密钥（派生自 `API_KEY`）。仅在配置了 `API_KEY` 时用于校验 `/file` 的 token。
    pub(crate) file_token_secret: [u8; 32],
}

impl Config {
    pub fn from_env() -> Self {
        let host = env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
        let port = env::var("PORT")
            .ok()
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(3100);
        let library_root = env::var("LIBRARY_ROOT")
            .unwrap_or_else(|_| "data/library".to_owned())
            .into();
        let db_path = env::var("DATABASE_PATH")
            .unwrap_or_else(|_| "data/app.db".to_owned())
            .into();
        let image_extensions = env::var("IMAGE_EXTENSIONS")
            .unwrap_or_else(|_| "jpg,jpeg,png,gif,webp,bmp,tiff,tif,heic,heif".to_owned());
        let organize_root = env::var("ORGANIZE_ROOT").unwrap_or_else(|_| "Organized".to_owned());
        let thumb_dir = env::var("THUMB_DIR")
            .unwrap_or_else(|_| "data/thumbs".to_owned())
            .into();
        let api_key = env::var("API_KEY")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let rate_limit_per_sec = env::var("RATE_LIMIT_PER_SEC")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(60);

        Self {
            host,
            port,
            library_root,
            db_path,
            image_extensions: image_extensions
                .split(',')
                .map(|ext| ext.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|ext| !ext.is_empty())
                .collect(),
            organize_root,
            thumb_dir,
            api_key: api_key.clone(),
            rate_limit_per_sec,
            file_token_secret: derive_file_secret(api_key.as_deref()),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 3100,
            library_root: PathBuf::from("data/library"),
            db_path: PathBuf::from("data/app.db"),
            image_extensions: vec![
                "jpg".into(),
                "jpeg".into(),
                "png".into(),
                "gif".into(),
                "webp".into(),
                "bmp".into(),
                "tiff".into(),
                "tif".into(),
                "heic".into(),
                "heif".into(),
            ],
            organize_root: "Organized".to_owned(),
            thumb_dir: PathBuf::from("data/thumbs"),
            api_key: None,
            rate_limit_per_sec: 60,
            file_token_secret: derive_file_secret(None),
        }
    }
}

/// 由 `API_KEY` 派生 32 字节文件签名密钥。
/// 未配置 key 时返回全零（此时 `/file` 不要求 token，本地默认行为）。
fn derive_file_secret(api_key: Option<&str>) -> [u8; 32] {
    match api_key {
        Some(key) => {
            let hash = blake3::hash(key.as_bytes());
            let mut secret = [0u8; 32];
            secret.copy_from_slice(hash.as_bytes());
            secret
        }
        None => [0u8; 32],
    }
}
