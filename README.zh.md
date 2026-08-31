# photo-library（本地图片扫描、分类、查重与统计分析服务）

> **把一坨照片文件，变成可查询、本地优先的「数据索引」——而不只是一个相册。**

`photo-library` 在你的照片之上建立一层**结构化索引**，而不是让它们继续躺在文件夹里无法检索。它对每张图记录一整套信号：blake3 内容哈希（精确去重）、感知哈希（近重/相似检测）、EXIF（相机 / 镜头 / GPS / 拍摄时间 / 尺寸）、视觉属性（主色调 / 锐度），以及自动归类，全部存进你完全拥有的本地 SQLite 索引。

全程本地运行：不传云、不被第三方拿去训练、无厂商锁定。索引与文件树解耦，重扫增量极快，且**绝不改动你的原图**。

**和云端相册的区别**：它是一个你完全掌控的、可扩展的「数据层」（索引之上暴露干净的 REST API），而不是一个把你照片悄悄传上别人服务器的封闭查看器。

本地图片的扫描、分类、查重与统计分析服务，面向个人本地图库。复用 `rag-task-service` 的基本框架（axum + tokio-rusqlite + 环境变量配置 + 中间件），内置按 IP 限流与可选的 API Key 鉴权。

## 功能

- **扫描索引**：递归扫描图片库目录，提取尺寸 / EXIF 拍摄时间 / 相机型号 / GPS，并计算 blake3 内容哈希；同时生成 JPEG 缩略图缓存供浏览。
- **感知分析**：扫描时计算感知哈希（aHash）、锐度（模糊检测）、主色调 bucket，用于相似图聚类与筛选。
- **语义分类**：按文件名与尺寸启发式归入 `photo` / `screenshot` / `graphic` / `other`，支持手动覆盖。
- **重复检测（人工确认）**：分为两个独立 Tab：
  - **完全重复**：以 blake3 内容哈希识别字节级完全相同的重复图。
  - **相似图片**：以 aHash 聚类视觉相似的图（重压缩 / 重采样 / 轻微裁切，汉明距离 ≤ 4）。
  - 每组可在界面上逐张选择「保留此张」或整组「标记为非重复 / 忽略」，决策持久化到索引（`disposition` 列）；最后「应用清理」仅删除被标「待删除」的索引，**磁盘文件不动**，随时可重扫恢复。
- **图库统计**：只读仪表盘，展示总量 / 去重 / 体积、类别分布、重复组与相似组、拍摄时间线、格式与相机 Top、尺寸分布与低锐度候选，纯前端 CSS 可视化，**不触碰原图**。
- **图库浏览与管理**：分页 / 搜索 / 筛选，详情支持旋转与缩略图兜底。

## 图库浏览的默认行为

「图库浏览」Tab 默认聚焦于照片视角：

- 默认隐藏字节级重复图（`hide_duplicates`：同 `content_hash` 仅保留 `id` 最小者）；相似图照常显示。
- 默认只显示带相机 EXIF 信息的图片（`has_camera`）；提供「仅显示有相机信息」复选框可切换。
- 类别筛选默认停在「照片」（`photo`）。
- 可按扫描目录筛选（默认**全部目录**），选项来自 `GET /api/roots`。
- 详情视图：按 90° 步进旋转，并持久化到后端 `rotation`（归一化为 0/90/180/270），下次打开按保存角度展示；若原图不可用，自动回退到缓存缩略图。

## 快速开始

```bash
cp .env.example .env          # 按需修改 LIBRARY_ROOT 等
cargo run --release
```

常用 `make` 命令（`make help` 查看全部）：

```bash
make build        # 编译 release 版后端
make dev          # 同时启动前后端（release 后端 + vite），Ctrl+C 一起退出
make down         # 释放前后端端口
make test         # 后端单元测试
make lint         # clippy（-D warnings）
make fe-dev       # 仅启动前端开发服务器
make fe-build     # 构建前端生产产物
make smoke        # 端到端冒烟测试（需后端已启动）
```

启动后：

```bash
# 扫描图库（默认扫描整个 LIBRARY_ROOT）。
# `file` 为可选的绝对路径，或相对 LIBRARY_ROOT 的路径。
curl -X POST localhost:3100/api/scan -H 'Content-Type: application/json' -d '{"file":"/path/to/folder"}'

# 查看扫描进度
curl localhost:3100/api/scan

# 列出图片（支持筛选）
curl 'localhost:3100/api/images?category=screenshot'
curl 'localhost:3100/api/images?q=IMG_&duplicate_only=true'
curl 'localhost:3100/api/images?color=blue'                 # 按主色调筛选
curl 'localhost:3100/api/images?min_sharpness=500'          # 过滤模糊废片
curl 'localhost:3100/api/images?has_camera=true'            # 仅显示有相机信息的图
curl 'localhost:3100/api/images?root=/abs/scan/root'        # 仅某个扫描目录
curl 'localhost:3100/api/images?hide_duplicates=true'       # 隐藏完全重复

# 查看原图（浏览器可直接打开）；?size=thumb 返回缓存缩略图
curl localhost:3100/api/images/1/file
curl 'localhost:3100/api/images/1/file?size=thumb'

# 旋转并持久化：PATCH rotation（0/90/180/270，自动归一）
curl -X PATCH localhost:3100/api/images/1 -H 'Content-Type: application/json' -d '{"rotation":90}'

# 列出扫描根目录及其图片数量（供目录筛选使用）
curl localhost:3100/api/roots

# 列出可挂载的磁盘（选外接硬盘时使用）
curl localhost:3100/api/volumes

# 遍历完全重复 / 相似图片
curl localhost:3100/api/duplicates
curl localhost:3100/api/similar

# 统计
curl localhost:3100/api/stats
```

> ⚠️ 物理整理模式（`/api/organize/apply` 不带 `virtual`）会改动磁盘目录结构，与「不触碰原图」的默认定位相悖；日常使用建议保持文件原位，仅在明确需要重组目录时手动调用。

## Web 界面

`frontend/` 是 Vite + React 的可视化界面（Tab：扫描任务 / 图库浏览 / 完全重复 / 相似图片 / 图库统计）。开发模式下由 Vite 代理 `/api` 到后端（读取仓库根 `.env` 的 `API_KEY` 自动携带鉴权）：

```bash
cd frontend
npm install
npm run dev        # http://127.0.0.1:5173
```

生产构建：

```bash
cd frontend && npm run build   # 产物在 frontend/dist/
```

## API

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/health` | 健康检查 |
| GET/PATCH/DELETE | `/api/images` `/api/images/{id}` | 列表 / 详情 / 修改 / 删除 |
| GET | `/api/images/{id}/file` | 返回原图字节流；`?size=thumb` 返回缓存缩略图 |
| POST | `/api/scan` | 发起扫描，body `{"file":"可选的绝对路径或相对 LIBRARY_ROOT 的路径"}` |
| GET | `/api/scan` `/api/scan/{id}` | 扫描任务列表 / 详情 |
| POST | `/api/scan/{id}/cancel` | 取消扫描 |
| POST | `/api/scan/resolve` | 把文件夹名解析为外接盘上的绝对路径 |
| POST | `/api/organize/plan` | 生成整理计划（dry-run），body `{"mode":"physical"\|"virtual"}` |
| POST | `/api/organize/apply` | 执行整理，body 同上；`virtual` 仅更新分类、不移动文件 |
| GET | `/api/stats` | 图库整体统计 |
| GET | `/api/roots` | 所有扫描根目录（`base_path`）及其图片数量 |
| GET | `/api/volumes` | 可挂载磁盘列表（选外接盘用） |
| GET | `/api/duplicates` | 完全相同的重复图片分组（每项带 `disposition`） |
| GET | `/api/similar` | 视觉相似图片分组（aHash 汉明 ≤ 4，带稳定 `group_id`） |
| POST | `/api/duplicates/{hash}/keep` | 人工决策：保留该哈希组内 `keep_id` 那张，其余标「待删除」 |
| POST | `/api/duplicates/{hash}/dismiss` | 人工决策：整组标「保留」（视为非重复） |
| POST | `/api/similar/{groupId}/confirm` | 人工决策：保留相似组内 `keep_id` 那张，其余标「待删除」 |
| POST | `/api/similar/{groupId}/dismiss` | 人工决策：整组标「保留」（视为非重复） |
| POST | `/api/cleanup/decisions` | 应用决策：仅删除被标「待删除」的索引（不动磁盘文件） |

`/api/images` 查询参数：`q`（按名称搜索）、`category`、`color`、`min_sharpness`、`has_camera`、`root`（扫描根路径）、`hide_duplicates`、`duplicate_only`、`sort`（`ratio_group_desc` 默认 / `area_desc` / `area_asc` / `ratio_group_asc` / `newest`）、`offset`、`limit`。

`PATCH /api/images/{id}` 支持字段：`category`、`name`、`note`、`rotation`（归一化为 0/90/180/270）。

## 配置（环境变量）

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `HOST` / `PORT` | `127.0.0.1` / `3100` | 监听地址 |
| `LIBRARY_ROOT` | `data/library` | 图片库根目录，扫描与整理均以其为基准 |
| `DATABASE_PATH` | `data/app.db` | SQLite 索引库 |
| `IMAGE_EXTENSIONS` | `jpg,jpeg,png,gif,webp,bmp,tiff,tif,heic,heif` | 允许的图片扩展名 |
| `ORGANIZE_ROOT` | `Organized` | 整理输出目录（相对 LIBRARY_ROOT） |
| `API_KEY` | 空 | `x-api-key` 鉴权，留空放行（本地开发） |
| `RATE_LIMIT_PER_SEC` | `60` | 每 IP 每秒请求上限 |

## 代码结构

```
src/
├── main.rs         # 入口（启动 + dotenv）
├── lib.rs          # 模块声明与公共导出
├── config.rs       # 环境变量配置
├── api.rs          # axum 路由
├── middleware.rs   # 限流 + API Key 鉴权
├── error.rs        # ApiError / BackendError
├── model.rs        # 领域模型与请求/响应
├── store.rs        # AppState + SQLite 存储 + 扫描 worker
├── image_meta.rs   # 尺寸 / EXIF 拍摄时间 / 相机 / GPS 提取
├── perception.rs   # 感知哈希 / 锐度 / 主色调计算
├── thumb.rs        # JPEG 缩略图生成
└── organizer.rs    # 分类启发式 + 整理计划构建与执行
```

## 相关文章
- [本地照片索引：4 个设计决策，把"文件堆"变成可查询的数据集](https://erishen.cn/photo_library-zh/)
