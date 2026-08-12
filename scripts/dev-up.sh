#!/usr/bin/env bash
# 同时启动后端（release）与前端（vite），Ctrl+C 一并退出。
# 端口被占用时先释放。可分别用 PORT / FE_PORT 覆盖。
set -euo pipefail
cd "$(dirname "$0")/.."

BACKEND_PORT="${PORT:-3100}"
FE_PORT="${FE_PORT:-5173}"

cleanup() {
  kill "$BACKEND_PID" "$FRONTEND_PID" 2>/dev/null || true
}
trap cleanup INT TERM EXIT

# 释放被占用端口
lsof -ti tcp:"$BACKEND_PORT" 2>/dev/null | xargs kill 2>/dev/null || true
lsof -ti tcp:"$FE_PORT" 2>/dev/null | xargs kill 2>/dev/null || true
sleep 1

# 后端（release 模式：图片解码等 CPU 密集操作快 5-20 倍）
cargo run --release &
BACKEND_PID=$!

# 等待后端真正监听后再起前端，避免启动瞬间大量代理报错
# （vite 秒起、cargo 需编译 release 后才 listening，二者就绪有时间差）
echo "等待后端就绪 (127.0.0.1:${BACKEND_PORT}) ..."
for _ in $(seq 1 120); do
  if (echo > "/dev/tcp/127.0.0.1/${BACKEND_PORT}") 2>/dev/null; then
    echo "后端已就绪，启动前端"
    break
  fi
  # 后端进程已退出（编译/启动失败）则不再空等
  if ! kill -0 "$BACKEND_PID" 2>/dev/null; then
    echo "警告：后端进程已退出，仍启动前端（代理可能持续报错）" >&2
    break
  fi
  sleep 1
done

# 前端
if [ ! -d frontend/node_modules ]; then
  npm --prefix frontend install >/dev/null
fi
npm --prefix frontend run dev &
FRONTEND_PID=$!

echo "后端: http://127.0.0.1:${BACKEND_PORT}  前端: http://127.0.0.1:${FE_PORT}（Ctrl+C 退出）"
wait
