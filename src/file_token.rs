//! 图片文件端点的短时签名 token。
//!
//! 浏览器 `<img>` 无法为跨源请求附带自定义头，所以 `/images/{id}/file`
//! 不能用 `x-api-key` 鉴权。改用后端签发的查询参数 token：
//! 图片列表/详情接口在返回时附带带签名的 `file_url`，前端原样用作 `<img src>`。
//! 配置 `API_KEY` 时该端点强制校验 token；未配置（本地默认）则放行。

use std::time::{SystemTime, UNIX_EPOCH};

/// token 有效期（秒）。列表里带签名的 URL 在此窗口内可访问。
const TOKEN_TTL_SECS: u64 = 3600;

/// 为某张图片生成带过期时间的签名 token。
/// 返回形如 `{exp}.{hex}`，其中 hex 是 `blake3` keyed-hash 的十六进制。
pub(crate) fn make_token(id: u64, secret: &[u8; 32]) -> String {
    let exp = now_secs() + TOKEN_TTL_SECS;
    let payload = format!("{id}:{exp}");
    let hash = blake3::keyed_hash(secret, payload.as_bytes());
    format!("{exp}.{}", to_hex(hash.as_bytes()))
}

/// 校验 token 是否对给定图片有效（签名正确且在有效期内）。
pub(crate) fn verify_token(id: u64, token: &str, secret: &[u8; 32]) -> bool {
    let Some((exp_str, mac)) = token.split_once('.') else {
        return false;
    };
    let Ok(exp) = exp_str.parse::<u64>() else {
        return false;
    };
    if exp <= now_secs() {
        return false;
    }
    let payload = format!("{id}:{exp}");
    let hash = blake3::keyed_hash(secret, payload.as_bytes());
    constant_time_eq(&to_hex(hash.as_bytes()), mac)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// 常量时间字符串比较，避免时序侧信道。
fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}
