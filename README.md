# photo-library

> **Turn a folder of photos into a queryable, local-first data index — not just another gallery.**

`photo-library` builds a **structured index on top of your photos** instead of leaving them as an unsearchable pile of files. For every image it records a rich signal set — blake3 content hash (exact dedup), perceptual hash (near-duplicate detection), EXIF (camera, lens, GPS, capture time, dimensions), visual attributes (dominant color, sharpness), and an auto-assigned category — stored in a SQLite index you fully own.

Everything runs locally: no cloud upload, no third-party training, no vendor lock-in. The index is decoupled from the file tree, so re-scans are incremental and your originals are never touched.

**Why it's different from a cloud photo app:** it's a private, extensible *data layer* you control (a clean REST API over the index), not a closed viewer that ships your photos off to someone else's servers.

A local image **scanning, classification, deduplication, and statistics** service for a personal photo library. It reuses the `rag-task-service` framework (axum + tokio-rusqlite + env-based config + middleware, with per-IP rate limiting and optional API-key auth).

## Features

- **Scan & index** — Recursively scans the library directory, extracting dimensions, EXIF capture time, camera model, and GPS, and computes a blake3 content hash. JPEG thumbnails are generated and cached for browsing.
- **Perceptual analysis** — Computes a perceptual hash (aHash), sharpness (blur detection), and dominant-color bucket at scan time, used for similarity clustering and filtering.
- **Classification** — Heuristically assigns each image to `photo` / `screenshot` / `graphic` / `other` by file name and dimensions; can be overridden manually.
- **Duplicate detection with human confirmation** — Two separate tabs:
  - *Exact duplicates*: byte-identical images detected by blake3 content hash.
  - *Similar images*: visually similar images (re-compressed / re-sampled / slightly cropped) clustered by aHash (Hamming distance ≤ 4).
  - For each group you can pick "keep this one" or mark the whole group as "not a duplicate / ignore". Decisions persist to the index (`disposition` column). "Apply cleanup" only removes the index rows flagged for deletion — **disk files are never touched** and can be re-scanned at any time.
- **Library statistics** — A read-only dashboard showing total / deduplicated counts, total size, category distribution, duplicate & similar groups, capture timeline, format & camera Top-N, size distribution, and low-sharpness candidates. Pure front-end CSS visualization, **never touches the originals**.
- **Browse & manage** — Gallery with pagination / search / filters, plus a detail view with rotation and a thumbnail fallback.

## Gallery behavior

The Gallery tab defaults to a focused, photo-centric view:

- Hides byte-identical duplicates (`hide_duplicates` — keeps the lowest `id` per `content_hash`); similar images are still shown.
- Shows only images that carry camera EXIF info (`has_camera`); an "only show images with camera info" checkbox toggles this.
- Defaults the category filter to `photo`.
- Lets you filter by scan directory (default: **all directories**), populated from `GET /api/roots`.
- Detail view: rotate by 90° steps (persisted to the backend as `rotation`, normalized to 0/90/180/270) so the next open shows the saved angle; if the original file is unavailable, it falls back to the cached thumbnail.

## Quick start

```bash
cp .env.example .env          # adjust LIBRARY_ROOT etc. as needed
cargo run --release
```

Common `make` targets (`make help` for all):

```bash
make build        # build release backend
make dev          # start backend (release) + vite frontend together, Ctrl+C to stop both
make down         # free backend/frontend ports
make test         # backend unit tests
make lint         # clippy (-D warnings)
make fe-dev       # frontend dev server only
make fe-build     # build frontend production bundle
make smoke        # end-to-end smoke test (requires backend running)
```

After starting:

```bash
# Scan the library (defaults to the whole LIBRARY_ROOT).
# `file` is an optional absolute path, or a path relative to LIBRARY_ROOT.
curl -X POST localhost:3100/api/scan -H 'Content-Type: application/json' -d '{"file":"/path/to/folder"}'

# Check scan progress
curl localhost:3100/api/scan

# List images (filtering supported)
curl 'localhost:3100/api/images?category=screenshot'
curl 'localhost:3100/api/images?q=IMG_&duplicate_only=true'
curl 'localhost:3100/api/images?color=blue'               # filter by dominant color
curl 'localhost:3100/api/images?min_sharpness=500'        # drop blurry rejects
curl 'localhost:3100/api/images?has_camera=true'          # only images with camera EXIF
curl 'localhost:3100/api/images?root=/abs/scan/root'      # only a specific scan directory
curl 'localhost:3100/api/images?hide_duplicates=true'     # hide exact duplicates

# View original (browser can open directly); ?size=thumb serves cached thumbnail
curl localhost:3100/api/images/1/file
curl 'localhost:3100/api/images/1/file?size=thumb'

# Rotate / persist: PATCH rotation (0/90/180/270, normalized)
curl -X PATCH localhost:3100/api/images/1 -H 'Content-Type: application/json' -d '{"rotation":90}'

# List scan roots and their image counts (used by the directory filter)
curl localhost:3100/api/roots

# List mountable volumes (used when selecting external disks)
curl localhost:3100/api/volumes

# Exact duplicates / similar images
curl localhost:3100/api/duplicates
curl localhost:3100/api/similar

# Statistics
curl localhost:3100/api/stats
```

> ⚠️ The physical organize mode (`/api/organize/apply` without `virtual`) moves files on disk and contradicts the default "never touch originals" principle. Keep files in place for daily use; only invoke manual reorganization when you explicitly need it.

## Web UI

`frontend/` is a Vite + React app (tabs: Scan tasks / Gallery / Exact duplicates / Similar images / Library stats). In dev, Vite proxies `/api` to the backend and reads `API_KEY` from the repo-root `.env` to send auth automatically:

```bash
cd frontend
npm install
npm run dev        # http://127.0.0.1:5173
```

Production build:

```bash
cd frontend && npm run build   # output in frontend/dist/
```

## API

| Method | Path | Description |
| --- | --- | --- |
| GET | `/health` | Health check |
| GET / PATCH / DELETE | `/api/images` `/api/images/{id}` | List / detail / update / delete |
| GET | `/api/images/{id}/file` | Original bytes; `?size=thumb` serves cached thumbnail |
| POST | `/api/scan` | Start a scan. Body `{"file":"optional abs or LIBRARY_ROOT-relative path"}` |
| GET | `/api/scan` `/api/scan/{id}` | Scan task list / detail |
| POST | `/api/scan/{id}/cancel` | Cancel a scan |
| POST | `/api/scan/resolve` | Resolve a folder name to an absolute path on an external disk |
| POST | `/api/organize/plan` | Build an organize plan (dry-run), body `{"mode":"physical"\|"virtual"}` |
| POST | `/api/organize/apply` | Apply organize; same body; `virtual` only updates classification, no file move |
| GET | `/api/stats` | Library-wide stats |
| GET | `/api/roots` | All scan roots (`base_path`) with per-root image counts |
| GET | `/api/volumes` | Mountable volumes for selecting external disks |
| GET | `/api/duplicates` | Exact-duplicate groups (each with `disposition`) |
| GET | `/api/similar` | Visually-similar groups (aHash Hamming ≤ 4, stable `group_id`) |
| POST | `/api/duplicates/{hash}/keep` | Keep `keep_id` in the hash group, flag others for deletion |
| POST | `/api/duplicates/{hash}/dismiss` | Mark the whole group as kept (not a duplicate) |
| POST | `/api/similar/{groupId}/confirm` | Keep `keep_id` in the similar group, flag others for deletion |
| POST | `/api/similar/{groupId}/dismiss` | Mark the whole similar group as kept |
| POST | `/api/cleanup/decisions` | Apply decisions: only delete index rows flagged for deletion (no disk changes) |

`/api/images` query parameters: `q` (name search), `category`, `color`, `min_sharpness`, `has_camera`, `root` (scan root path), `hide_duplicates`, `duplicate_only`, `sort` (`ratio_group_desc` default / `area_desc` / `area_asc` / `ratio_group_asc` / `newest`), `offset`, `limit`.

`PATCH /api/images/{id}` accepts: `category`, `name`, `note`, `rotation` (normalized to 0/90/180/270).

## Configuration (environment variables)

| Variable | Default | Description |
| --- | --- | --- |
| `HOST` / `PORT` | `127.0.0.1` / `3100` | Listen address |
| `LIBRARY_ROOT` | `data/library` | Library root; scans and organize are based on it |
| `DATABASE_PATH` | `data/app.db` | SQLite index |
| `IMAGE_EXTENSIONS` | `jpg,jpeg,png,gif,webp,bmp,tiff,tif,heic,heif` | Allowed image extensions |
| `ORGANIZE_ROOT` | `Organized` | Organize output dir (relative to LIBRARY_ROOT) |
| `API_KEY` | empty | `x-api-key` auth; empty = open (local dev) |
| `RATE_LIMIT_PER_SEC` | `60` | Max requests per IP per second |

## Code structure

```
src/
├── main.rs         # entry (startup + dotenv)
├── lib.rs          # module declarations & public exports
├── config.rs       # env-based config
├── api.rs          # axum routes
├── middleware.rs   # rate limiting + API-key auth
├── error.rs        # ApiError / BackendError
├── model.rs        # domain models & request/response
├── store.rs        # AppState + SQLite storage + scan worker
├── image_meta.rs   # dimensions / EXIF capture time / camera / GPS extraction
├── perception.rs   # perceptual hash / sharpness / dominant color
├── thumb.rs        # JPEG thumbnail generation
└── organizer.rs    # classification heuristics + organize plan build/apply
```

## Related Articles
- [Local Photo Indexing: 4 Design Decisions That Turn a File Pile into a Queryable Dataset](https://erishen.cn/photo_library-en/)
