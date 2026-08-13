use std::net::SocketAddr;

use axum::{
    extract::{ConnectInfo, Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
};
use governor::{RateLimiter, clock::DefaultClock, state::keyed::DefaultKeyedStateStore};

use crate::store::AppState;

/// per-IP 令牌桶限流器，键为客户端 IP。
pub(crate) type KeyedLimiter =
    RateLimiter<std::net::IpAddr, DefaultKeyedStateStore<std::net::IpAddr>, DefaultClock>;

/// 限流中间件：超出 per-IP 配额返回 429。放最外层，防止暴力请求打爆文件索引。
pub(crate) async fn rate_limit(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    // 本地回环（127.0.0.1 / ::1）是工具自身，豁免限流以免单用户本地使用被自我限流 429；
    // 远程客户端（含暴露到局域网的访问）仍受令牌桶约束，防爬取/防暴力不变。
    if !addr.ip().is_loopback() {
        state
            .rate_limiter
            .check_key(&addr.ip())
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    }
    Ok(next.run(request).await)
}

/// 文件端点限流：缩略图（`?size=thumb`）是正常 UI 资源，画廊一屏可能并发几十~上百个，
/// 豁免限流以免被 429 砍成空白；原图（无 `size` 或 `size=orig`）仍限流防爬取。
/// 注意：缩略图依然要走 `image_file` 的签名 token 校验，这里只放开配额。
pub(crate) async fn rate_limit_file(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let is_thumb = request
        .uri()
        .query()
        .map(|q| {
            q.split('&')
                .any(|kv| kv == "size=thumb" || kv.starts_with("size=thumb&"))
        })
        .unwrap_or(false);
    if is_thumb {
        return Ok(next.run(request).await);
    }
    // 本地回环豁免（见 rate_limit 注释）；其余仍受令牌桶约束
    if !addr.ip().is_loopback() {
        state
            .rate_limiter
            .check_key(&addr.ip())
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    }
    Ok(next.run(request).await)
}

/// API key 中间件：配置了 `API_KEY` 时强制校验 `x-api-key` header；未配置则放行（本地开发）。
pub(crate) async fn api_key_guard(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if let Some(expected) = state.config.api_key.as_deref()
        && request
            .headers()
            .get("x-api-key")
            .and_then(|value| value.to_str().ok())
            != Some(expected)
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(request).await)
}
