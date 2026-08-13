import { useCallback, useEffect, useRef, useState } from "react";

const TAB_IDS = [
  { id: "scan", label: "扫描任务" },
  { id: "gallery", label: "图库浏览" },
  { id: "duplicates", label: "完全重复" },
  { id: "similar", label: "相似图片" },
  { id: "organize", label: "图库统计" }
];

const categoryLabel = { photo: "照片", screenshot: "截图", graphic: "图形素材", other: "其他" };
const categoryColor = {
  photo: "#34d399",
  screenshot: "#60a5fa",
  graphic: "#c084fc",
  other: "#94a3b8"
};
const categoryOptions = ["photo", "screenshot", "graphic", "other"];

const colorLabel = {
  red: "红",
  orange: "橙",
  yellow: "黄",
  green: "绿",
  cyan: "青",
  blue: "蓝",
  purple: "紫",
  pink: "粉",
  white: "白",
  gray: "灰",
  black: "黑"
};
const colorOptions = Object.keys(colorLabel);

const scanStatusLabel = { pending: "待开始", running: "扫描中", done: "已完成", failed: "失败", cancelled: "已取消" };
const scanStatusClass = {
  pending: "badge-neutral",
  running: "badge-blue",
  done: "badge-green",
  failed: "badge-red",
  cancelled: "badge-neutral"
};

const API = import.meta.env.VITE_API_BASE ?? "";

// 构建时由 vite.config.js 通过 define 注入（取自根目录 .env 的 API_KEY）。
// 后端设了 API_KEY 时，前端所有 /api 请求附带 x-api-key；留空则本地免鉴权。
const API_KEY = __VL_API_KEY__;

// 429 是瞬时限流（per-IP 令牌桶）。本地轮询/取消偶发 429 时应自动退避重试，
// 而不是立刻把「请求失败（429）」抛给 UI（否则连「取消」按钮都会被 429 卡住报错）。
async function request(path, options = {}, attempt = 0) {
  const response = await fetch(`${API}${path}`, {
    ...options,
    headers: {
      ...(options.body ? { "content-type": "application/json" } : {}),
      ...(API_KEY ? { "x-api-key": API_KEY } : {}),
      ...options.headers
    }
  });
  if (response.status === 204) return null;
  if (response.status === 429 && attempt < 3) {
    const wait = Math.min(1600, 400 * 2 ** attempt); // 400/800/1600ms 指数退避
    await new Promise((r) => setTimeout(r, wait));
    return request(path, options, attempt + 1);
  }
  const payload = await response.json().catch(() => null);
  if (!response.ok) {
    const base = payload?.message ?? `请求失败（${response.status}）`;
    const error = new Error(
      response.status === 429 ? `${base}：请求过于频繁，已重试仍失败，请稍后再试` : base
    );
    error.status = response.status;
    throw error;
  }
  return payload;
}

function formatSize(bytes) {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${(bytes / 1e6).toFixed(1)} MB`;
  if (bytes >= 1e3) return `${(bytes / 1e3).toFixed(0)} KB`;
  return `${bytes} B`;
}

function formatDate(unixSeconds) {
  if (!unixSeconds) return "未知";
  const date = new Date(unixSeconds * 1000);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(
    date.getDate()
  ).padStart(2, "0")}`;
}

export default function App() {
  // 默认 Tab 由图库是否已有照片决定：有图 -> 图库浏览，无图 -> 扫描任务。
  // 首次挂载先取一次 stats 再定 Tab；若用户已手动切换则不覆盖。
  const [activeTab, setActiveTab] = useState(null);
  const userSwitchedRef = useRef(false);

  useEffect(() => {
    request("/api/stats")
      .then((stats) => {
        if (userSwitchedRef.current) return;
        setActiveTab(stats?.total_images > 0 ? "gallery" : "scan");
      })
      .catch(() => {
        if (!userSwitchedRef.current) setActiveTab("scan");
      });
  }, []);

  const switchTab = (id) => {
    userSwitchedRef.current = true;
    setActiveTab(id);
  };

  return (
    <main className="app-shell">
      <header className="hero">
        <div>
          <p className="eyebrow">AXUM · TOKIO · REACT · SQLITE</p>
          <h1>图片整理助手</h1>
          <p className="subtitle">本地图片的扫描、分类、查重与统计分析。</p>
        </div>
        <nav className="tab-bar" role="tablist" aria-label="功能导航">
          {TAB_IDS.map((tab) => (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={activeTab === tab.id}
              className={`tab-button${activeTab === tab.id ? " active" : ""}`}
              onClick={() => switchTab(tab.id)}
            >
              {tab.label}
            </button>
          ))}
        </nav>
      </header>

      {activeTab === "gallery" && <Gallery />}
      {activeTab === "duplicates" && <Duplicates />}
      {activeTab === "similar" && <Similar />}
      {activeTab === "organize" && <StatsDashboard onGotoDuplicates={() => switchTab("duplicates")} onGotoSimilar={() => switchTab("similar")} />}
      {activeTab === "scan" && <ScanPanel />}
      {activeTab === null && <p className="empty">加载中…</p>}
    </main>
  );
}

/**
 * 缩放时以可视区中心为锚点：调整滚动位置，使缩放前后中心点的图片内容保持居中。
 * 否则默认锚点在左上角，放大后只能看到图片左上区域，「从中间放大」体验很差。
 */
function useCenterAnchoredZoom(stageRef, zoom) {
  const lastZoomRef = useRef(zoom);
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const prev = lastZoomRef.current;
    lastZoomRef.current = zoom;
    const ratio = zoom / prev;
    if (ratio === 1) return;
    const centerX = el.scrollLeft + el.clientWidth / 2;
    const centerY = el.scrollTop + el.clientHeight / 2;
    el.scrollLeft = centerX * ratio - el.clientWidth / 2;
    el.scrollTop = centerY * ratio - el.clientHeight / 2;
  }, [zoom, stageRef]);
}

/* ---------------- 图库浏览 ---------------- */

// 选中「所有」时使用滚动加载，每滚动一屏追加加载这么多张
const ALL_MODE_CHUNK = 240;

function Gallery() {
  const [images, setImages] = useState([]);
  const [total, setTotal] = useState(0);
  const [stats, setStats] = useState(null);
  const [offset, setOffset] = useState(0);
  const [q, setQ] = useState("");
  const [category, setCategory] = useState("photo");
  const [minSharpness, setMinSharpness] = useState("");
  const [color, setColor] = useState("");
  const [hasCamera, setHasCamera] = useState(true);
  const [root, setRootDir] = useState("");
  const [roots, setRoots] = useState([]);
  const [sort, setSort] = useState("ratio_group_desc");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [previewIndex, setPreviewIndex] = useState(null);
  // 默认「所有」滚动加载（pageSize=0）；用户可切到分页模式另选每页张数。
  const [pageSize, setPageSize] = useState(0);
  const allMode = pageSize === 0;
  const sentinelRef = useRef(null);
  // 记录最后一次触发加载的 offset，避免 observer 重复触发同一 chunk
  const loadedUpToRef = useRef(0);
  // 滚动位置记忆（all-mode 下刷新页面后恢复），key 固定不变
  const SCROLL_KEY = "gallery-scroll-pos";

  const load = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const params = new URLSearchParams();
      if (q.trim()) params.set("q", q.trim());
      if (category) params.set("category", category);
      params.set("hide_duplicates", "true");
      const sharpness = Number(minSharpness);
      if (sharpness > 0) params.set("min_sharpness", String(sharpness));
      if (color) params.set("color", color);
      if (hasCamera) params.set("has_camera", "true");
      if (root) params.set("root", root);
      if (sort !== "ratio_group_desc") params.set("sort", sort);
      params.set("offset", String(offset));
      params.set("limit", String(allMode ? ALL_MODE_CHUNK : pageSize));
      const page = await request(`/api/images?${params}`);
      setTotal(page.total ?? 0);
      // 滚动加载模式下 offset > 0 表示追加到列表尾部，其余情况整页替换
      setImages((prev) => (allMode && offset > 0 ? [...prev, ...(page.items ?? [])] : (page.items ?? [])));
    } catch (cause) {
      setError(cause.message);
    } finally {
      setLoading(false);
    }
  }, [q, category, minSharpness, color, hasCamera, root, sort, offset, pageSize, allMode]);

  const loadStats = useCallback(async () => {
    try {
      const s = await request("/api/stats");
      setStats(s);
    } catch {
      // 统计为辅助信息，失败不阻塞浏览
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    void loadStats();
  }, [loadStats]);

  useEffect(() => {
    void request("/api/roots")
      .then((data) => setRoots(data.roots ?? []))
      .catch(() => setRoots([]));
  }, []);

  // 滚动加载：仅「所有」模式下生效，滚动到列表底部附近自动追加下一页
  useEffect(() => {
    if (!allMode) return;
    loadedUpToRef.current = offset;
    const el = sentinelRef.current;
    if (!el) return;
    const io = new IntersectionObserver((entries) => {
      if (!entries[0]?.isIntersecting) return;
      if (loading) return;
      if (offset + ALL_MODE_CHUNK >= total) return;
      // 防重复触发：只有当前 offset 还没被加过才触发
      if (loadedUpToRef.current !== offset) return;
      // 触发前保存当前位置（用户滚到此处时的 scrollY）
      sessionStorage.setItem(SCROLL_KEY, String(window.scrollY));
      setOffset((o) => o + ALL_MODE_CHUNK);
    }, { rootMargin: "400px" });
    io.observe(el);
    return () => io.disconnect();
  }, [allMode, loading, total]); // 仅在模式/加载状态/总数变化时重建 observer

  // 进入「所有」模式时一次性恢复上次滚动位置。
  // 关键：恢复完成后必须立即拆除监听，否则后续滚动加载新分片会让 gallery-root
  // 持续 resize，ResizeObserver 会把滚动位置反复拉回旧的 y（表现为「滚动加载时
  // 页面跳回顶部」）。这里用「到达目标即停 + 用户主动滚动即放弃 + 超时兜底」三重退出。
  useEffect(() => {
    if (!allMode) return;
    const saved = sessionStorage.getItem(SCROLL_KEY);
    if (!saved) return;
    const y = Number(saved);
    if (y <= 0 || !isFinite(y)) return;

    const el = document.getElementById("gallery-root");
    if (!el) return;

    let done = false;
    let lastSetAt = 0;
    let fallback = 0;
    const stop = () => {
      if (done) return;
      done = true;
      ro.disconnect();
      window.removeEventListener("scroll", onUserScroll);
      window.clearTimeout(fallback);
    };
    const tryRestore = () => {
      if (done) return;
      // 已落到目标附近（图片高度回正后可能差几像素）即视为成功，停止干预。
      if (Math.abs(window.scrollY - y) <= 2) {
        stop();
        return;
      }
      lastSetAt = performance.now();
      window.scrollTo(0, y);
    };
    // 用户主动滚动（非我们刚发的 scrollTo）则放弃还原，交还控制权。
    const onUserScroll = () => {
      if (done || performance.now() - lastSetAt < 120) return;
      stop();
    };
    const ro = new ResizeObserver(tryRestore);
    ro.observe(el);
    window.addEventListener("scroll", onUserScroll);
    tryRestore(); // 立即尝试一次；图片懒加载导致高度不足时由 RO 继续重试
    fallback = window.setTimeout(stop, 2500); // 兜底：避免长期与用户滚动打架
    return stop;
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [allMode]);

  async function deleteImage(image) {
    if (!window.confirm(`确定删除索引「${image.name}」？\n\n仅从索引移除，不删除磁盘文件。`)) return;
    try {
      await request(`/api/images/${image.id}`, { method: "DELETE" });
      await load();
      await loadStats();
    } catch (cause) {
      setError(cause.message);
    }
  }

  return (
    <section className="panel">
      <div className="section-heading">
        <div>
          <h2>图库浏览</h2>
          <p>共 {total} 张图片。点击图片可预览大图，支持改名、改分类与移除索引。</p>
        </div>
      </div>

      <div className="stat-strip">
        <div className="stat">
          <span>图片总数</span>
          <strong>{stats?.unique_images ?? "–"}</strong>
          {stats && stats.total_images !== stats.unique_images && (
            <small>共 {stats.total_images}（含重复）</small>
          )}
        </div>
        <div className="stat">
          <span>总占用</span>
          <strong>{stats?.total_bytes ? formatSize(stats.total_bytes) : "–"}</strong>
        </div>
        <div className="stat">
          <span>重复组</span>
          <strong>{stats?.duplicate_groups ?? "–"}</strong>
        </div>
        <div className="stat">
          <span>重复图片</span>
          <strong>{stats?.duplicate_images ?? "–"}</strong>
        </div>
      </div>

      <form
        className="filter-bar"
        onSubmit={(event) => {
          event.preventDefault();
          setOffset(0);
          void load();
        }}
      >
        <input
          value={q}
          onChange={(event) => { setQ(event.target.value); setOffset(0); }}
          placeholder="按文件名搜索…"
          aria-label="按文件名搜索"
        />
        <select value={category} onChange={(event) => { setCategory(event.target.value); setOffset(0); }} aria-label="按类别筛选">
          <option value="">全部类别</option>
          {categoryOptions.map((c) => (
            <option key={c} value={c}>{categoryLabel[c]}</option>
          ))}
        </select>
        <select value={root} onChange={(event) => { setRootDir(event.target.value); setOffset(0); }} aria-label="按扫描目录筛选">
          <option value="">全部目录</option>
          {roots.map((r) => (
            <option key={r.path} value={r.path}>{r.path}（{r.count}）</option>
          ))}
        </select>
        <input
          type="number"
          min="0"
          step="500"
          value={minSharpness}
          onChange={(event) => { setMinSharpness(event.target.value); setOffset(0); }}
          placeholder="最低锐度"
          aria-label="最低锐度"
          className="filter-num"
        />
        <select value={color} onChange={(event) => { setColor(event.target.value); setOffset(0); }} aria-label="按主色调筛选">
          <option value="">全部颜色</option>
          {colorOptions.map((c) => (
            <option key={c} value={c}>{colorLabel[c]}</option>
          ))}
        </select>
        <label className="filter-checkbox">
          <input
            type="checkbox"
            checked={hasCamera}
            onChange={(event) => { setHasCamera(event.target.checked); setOffset(0); }}
          />
          仅显示有相机信息
        </label>
        <select value={sort} onChange={(event) => { setSort(event.target.value); setOffset(0); }} aria-label="排序方式">
          <option value="ratio_group_desc">同比例 大→小</option>
          <option value="ratio_group_asc">同比例 小→大</option>
          <option value="area_desc">分辨率 大→小</option>
          <option value="area_asc">分辨率 小→大</option>
        </select>
        <select value={pageSize} onChange={(event) => { setPageSize(Number(event.target.value)); setOffset(0); }} aria-label="每页张数">
          <option value={0}>所有（滚动加载）</option>
          {[12, 24, 48, 96, 240].map((n) => (
            <option key={n} value={n}>{n} /页</option>
          ))}
        </select>
        <button type="submit">搜索</button>
      </form>

      {error && <p className="error" role="alert">{error}</p>}

      {/* 滚动加载（所有模式）时必须保留已挂载的图库：否则 loading 一变 true 就把
          gallery 整块卸载，文档高度塌陷，滚动位置被钳到顶部 —— 表现为「拉到下面
          更新时跳回顶部」。故仅在分页模式或首次加载（尚无图片）时才用「加载中…」整块替换。 */}
      {loading && (!allMode || images.length === 0) ? (
        <p className="empty">加载中…</p>
      ) : images.length === 0 ? (
        <p className="empty">还没有图片，去「扫描任务」发起一次扫描试试。</p>
      ) : (
        <>
          <div className="gallery" id="gallery-root">
            {images.map((image, index) => (
              <div key={image.id} className="gallery-card">
                <button
                  type="button"
                  className="thumb"
                  onClick={() => setPreviewIndex(index)}
                  aria-label={`预览 ${image.name}`}
                >
                  <img src={`${image.file_url}${image.file_url.includes("?") ? "&" : "?"}size=thumb`} alt={image.name} loading="lazy" />
                </button>
                <div className="card-body">
                  <span className="gallery-name" title={image.name}>{image.name}</span>
                  <div className="card-meta">
                    <span className={`badge category-${image.category}`}>
                      {categoryLabel[image.category] ?? image.category}
                    </span>
                    {image.width > 0 && <span>{image.width}×{image.height}</span>}
                    <span>{formatSize(image.size_bytes)}</span>
                  </div>
                  {image.note && <p className="card-note" title={image.note}>{image.note}</p>}
                  <div className="card-actions">
                    <button type="button" className="link-btn" onClick={() => setPreviewIndex(index)}>详情</button>
                    <button type="button" className="link-btn danger" onClick={() => deleteImage(image)}>移除</button>
                  </div>
                </div>
              </div>
            ))}
          </div>
          {allMode ? (
            <div ref={sentinelRef} className="pager sentinel">
              {loading
                ? <span>加载中…</span>
                : (images.length >= total
                    ? <span>已加载全部 {total} 张</span>
                    : <span>滚动加载更多…</span>)}
            </div>
          ) : (
          <div className="pager">
            <button type="button" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - pageSize))}>
              上一页
            </button>
            <span>第 {Math.floor(offset / pageSize) + 1} 页 · 共 {Math.max(1, Math.ceil(total / pageSize))} 页</span>
            <button type="button" disabled={offset + pageSize >= total} onClick={() => setOffset(offset + pageSize)}>
              下一页
            </button>
          </div>
          )}
        </>
      )}

      {previewIndex !== null && (
        <PreviewDialog
          images={images}
          index={previewIndex}
          setIndex={setPreviewIndex}
          onClose={() => setPreviewIndex(null)}
          onChanged={() => { void load(); void loadStats(); }}
          onRotate={(id, deg) => setImages((prev) => prev.map((i) => (i.id === id ? { ...i, rotation: deg } : i)))}
        />
      )}
    </section>
  );
}

function PreviewDialog({ images, index, setIndex, onClose, onChanged, onRotate }) {
  const image = images[index];
  const [name, setName] = useState(image.name);
  const [category, setCategory] = useState(image.category);
  const [note, setNote] = useState(image.note ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [zoom, setZoom] = useState(1);
  const stageRef = useRef(null);
  const dragRef = useRef(null);
  const modalRef = useRef(null);
  const [dragging, setDragging] = useState(false);
  const [slideshow, setSlideshow] = useState(false);
  const [intervalSec, setIntervalSec] = useState(3);
  // 旋转：仅视图变换，不触碰原图；角度持久化到后端，下次打开按保存值展示。
  const [rotation, setRotation] = useState(image.rotation ?? 0);
  // 原图加载失败（文件缺失/移动）时，回退到缩略图。
  const [useThumb, setUseThumb] = useState(false);

  function rotate(dir) {
    const next = (rotation + dir * 90 + 360) % 360;
    setRotation(next);
    // 立即写入后端，刷新/重开都按此角度展示；失败静默（视图已更新）。
    void request(`/api/images/${image.id}`, {
      method: "PATCH",
      body: JSON.stringify({ rotation: next }),
    }).catch(() => {});
    onRotate?.(image.id, next);
  }

  useEffect(() => {
    if (!slideshow) return;
    if (images.length <= 1) return;
    const timer = window.setInterval(() => {
      setIndex((i) => (i + 1) % images.length);
    }, Math.max(1, intervalSec) * 1000);
    return () => window.clearInterval(timer);
  }, [slideshow, intervalSec, images.length, setIndex]);

  // 按 Esc 退出全屏时停止自动播放
  useEffect(() => {
    function onFullscreenChange() {
      if (!document.fullscreenElement) setSlideshow(false);
    }
    document.addEventListener("fullscreenchange", onFullscreenChange);
    return () => document.removeEventListener("fullscreenchange", onFullscreenChange);
  }, []);

  useEffect(() => {
    setName(image.name);
    setCategory(image.category);
    setNote(image.note ?? "");
    setError("");
    setZoom(1);
    setRotation(image.rotation ?? 0);
    setUseThumb(false);
  }, [image]);

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    function onWheel(event) {
      event.preventDefault();
      setZoom((z) => Math.min(8, Math.max(1, z * (event.deltaY < 0 ? 1.1 : 0.9))));
    }
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  useCenterAnchoredZoom(stageRef, zoom);

  useEffect(() => {
    function onKeyDown(event) {
      if (event.key === "Escape") onClose();
      else if (event.key === "ArrowLeft" && index > 0) setIndex(index - 1);
      else if (event.key === "ArrowRight" && index < images.length - 1) setIndex(index + 1);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [index, images.length, onClose, setIndex]);

  function onMouseDown(event) {
    if (zoom <= 1 || event.button !== 0) return;
    event.preventDefault();
    dragRef.current = {
      startX: event.clientX,
      startY: event.clientY,
      scrollLeft: stageRef.current.scrollLeft,
      scrollTop: stageRef.current.scrollTop,
    };
    setDragging(true);
  }

  function onMouseMove(event) {
    const drag = dragRef.current;
    if (!drag) return;
    const el = stageRef.current;
    el.scrollLeft = drag.scrollLeft - (event.clientX - drag.startX);
    el.scrollTop = drag.scrollTop - (event.clientY - drag.startY);
  }

  function endDrag() {
    if (!dragRef.current) return;
    dragRef.current = null;
    setDragging(false);
  }

  async function save() {
    setBusy(true);
    setError("");
    try {
      const body = {};
      if (name.trim() !== image.name) body.name = name.trim();
      if (category !== image.category) body.category = category;
      if (note !== (image.note ?? "")) body.note = note;
      if (Object.keys(body).length === 0) {
        onClose();
        return;
      }
      await request(`/api/images/${image.id}`, { method: "PATCH", body: JSON.stringify(body) });
      onChanged();
      onClose();
    } catch (cause) {
      setError(cause.message);
    } finally {
      setBusy(false);
    }
  }

  async function toggleFullscreen() {
    const el = modalRef.current;
    if (!el) return;
    try {
      if (document.fullscreenElement) {
        await document.exitFullscreen();
        setSlideshow(false);
      } else {
        await el.requestFullscreen?.();
        if (images.length > 1) setSlideshow(true);
      }
    } catch {
      // 全屏被浏览器拦截时静默
    }
  }

  return (
    <div className="modal-backdrop">
      <div className="modal" ref={modalRef} onClick={(event) => event.stopPropagation()}>
        <button type="button" className="modal-close" onClick={onClose} aria-label="关闭">×</button>
        <div className="modal-body">
          <div className="modal-frame">
            <button
              type="button"
              className="modal-nav"
              disabled={index === 0}
              onClick={() => setIndex(index - 1)}
              aria-label="上一张"
            >‹</button>
            <div
              className={`modal-stage${zoom > 1 ? " pan" : ""}${dragging ? " panning" : ""}`}
              ref={stageRef}
              onMouseDown={onMouseDown}
              onMouseMove={onMouseMove}
              onMouseUp={endDrag}
              onMouseLeave={endDrag}
            >
              <img
                src={useThumb ? `${image.file_url}${image.file_url.includes("?") ? "&" : "?"}size=thumb` : image.file_url}
                alt={image.name}
                className="modal-img"
                draggable={false}
                onError={() => { if (!useThumb) setUseThumb(true); }}
                style={{ width: zoom > 1 ? `${zoom * 100}%` : "auto", maxWidth: zoom > 1 ? "none" : "100%", maxHeight: zoom > 1 ? "none" : "100%", transform: `rotate(${rotation}deg)` }}
              />
            </div>
            <button
              type="button"
              className="modal-nav"
              disabled={index === images.length - 1}
              onClick={() => setIndex(index + 1)}
              aria-label="下一张"
            >›</button>
          </div>
          <div className="modal-info">
            <div className="meta-row">
              <span>
                {index + 1} / {images.length}
              </span>
              <div className="zoom-actions">
                <button type="button" onClick={() => rotate(-1)} aria-label="向左旋转 90°">⟲</button>
                <button type="button" disabled={zoom <= 1} onClick={() => setZoom((z) => Math.max(1, z - 0.25))} aria-label="缩小">−</button>
                <span>{zoom.toFixed(2)}×</span>
                <button type="button" disabled={zoom >= 8} onClick={() => setZoom((z) => Math.min(8, z + 0.25))} aria-label="放大">+</button>
                <button type="button" disabled={zoom === 1} onClick={() => setZoom(1)}>重置</button>
                <button type="button" onClick={() => rotate(1)} aria-label="向右旋转 90°">⟳</button>
                <button className="fullscreen" type="button" onClick={() => void toggleFullscreen()}>全屏</button>
              </div>
            </div>
            <div className="slideshow-row">
              <button
                type="button"
                disabled={images.length <= 1}
                onClick={() => setSlideshow((s) => !s)}
                aria-label={slideshow ? "暂停自动播放" : "开始自动播放"}
              >
                {slideshow ? "暂停" : "播放"}
              </button>
              <label className="slideshow-interval">
                <span>间隔</span>
                <input
                  type="number"
                  min="1"
                  max="60"
                  step="1"
                  value={intervalSec}
                  onChange={(event) => setIntervalSec(Math.max(1, Number(event.target.value) || 1))}
                  aria-label="自动播放间隔（秒）"
                />
                <span>秒</span>
              </label>
            </div>
            <label>
              文件名
              <input value={name} onChange={(event) => setName(event.target.value)} />
            </label>
            <label>
              类别
              <select value={category} onChange={(event) => setCategory(event.target.value)}>
                {categoryOptions.map((c) => (
                  <option key={c} value={c}>{categoryLabel[c]}</option>
                ))}
              </select>
            </label>
            <label className="note-field">
              备注
              <textarea value={note} onChange={(event) => setNote(event.target.value)} rows={3} placeholder="给这张照片写点备注…" />
            </label>
            <dl className="meta-list">
              <div><dt>路径</dt><dd>{image.relative_path}</dd></div>
              <div><dt>拍摄/修改时间</dt><dd>{formatDate(image.taken_at)}</dd></div>
              <div><dt>尺寸</dt><dd>{image.width > 0 ? `${image.width}×${image.height}` : "未知"}</dd></div>
              <div><dt>大小</dt><dd>{formatSize(image.size_bytes)}</dd></div>
              {image.camera && <div><dt>相机</dt><dd>{image.camera}</dd></div>}
              {image.gps_lat != null && image.gps_lon != null && (
                <div><dt>位置</dt><dd className="mono">{image.gps_lat.toFixed(4)}, {image.gps_lon.toFixed(4)}</dd></div>
              )}
              {image.sharpness != null && <div><dt>锐度</dt><dd>{Math.round(image.sharpness)}</dd></div>}
              {image.dominant_color && (
                <div><dt>主色</dt><dd><span className={`color-dot color-${image.dominant_color}`} />{colorLabel[image.dominant_color] ?? image.dominant_color}</dd></div>
              )}
              <div><dt>内容哈希</dt><dd className="mono">{image.content_hash.slice(0, 16)}…</dd></div>
            </dl>
            {error && <p className="error" role="alert">{error}</p>}
            <div className="modal-actions">
              <button className="secondary" type="button" onClick={onClose}>取消</button>
              <button type="button" disabled={busy} onClick={save}>{busy ? "保存中…" : "保存"}</button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

/* ---------------- 重复检测 ---------------- */

function Duplicates() {
  const [groups, setGroups] = useState([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [preview, setPreview] = useState(null);

  async function load() {
    setLoading(true);
    setError("");
    try {
      const dupPage = await request("/api/duplicates");
      setGroups(dupPage.items ?? []);
    } catch (cause) {
      setError(cause.message);
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    void load();
  }, []);

  // 完全相同组：保留指定张（其余标待删除），或整组标为非重复（全部保留）。
  async function dupKeep(hash, keepId) {
    try {
      await request(`/api/duplicates/${encodeURIComponent(hash)}/keep`, {
        method: "POST",
        body: JSON.stringify({ keep_id: keepId }),
      });
      setGroups((gs) =>
        gs.map((g) =>
          g.content_hash === hash
            ? { ...g, items: g.items.map((it) => ({ ...it, disposition: it.id === keepId ? "keep" : "remove" })) }
            : g,
        ),
      );
    } catch (cause) {
      setError(cause.message);
    }
  }
  async function dupDismiss(hash) {
    try {
      await request(`/api/duplicates/${encodeURIComponent(hash)}/dismiss`, { method: "POST", body: "{}" });
      setGroups((gs) =>
        gs.map((g) =>
          g.content_hash === hash ? { ...g, items: g.items.map((it) => ({ ...it, disposition: "keep" })) } : g,
        ),
      );
    } catch (cause) {
      setError(cause.message);
    }
  }

  // 应用清理：仅删除被人工标记为「待删除」的索引，磁盘文件保留。
  async function applyDecisions() {
    const pending = groups.reduce(
      (n, g) => n + g.items.filter((it) => it.disposition === "remove").length,
      0,
    );
    if (pending === 0) {
      setError("没有已标记为「待删除」的图片，先在各组里点选要保留的那张。");
      return;
    }
    if (
      !window.confirm(
        `确认从索引移除 ${pending} 张已标记的图片？\n\n仅删除索引，磁盘文件保留，随时可重扫恢复。`,
      )
    ) {
      return;
    }
    setError("");
    try {
      const result = await request("/api/cleanup/decisions", { method: "POST", body: "{}" });
      setError(`已移除 ${result.removed_images} 张重复索引（磁盘文件保留）`);
      await load();
    } catch (cause) {
      setError(cause.message);
    }
  }

  return (
    <section className="panel">
      <div className="section-heading">
        <div>
          <h2>完全重复</h2>
          <p>按内容哈希（blake3）归并的字节级完全相同图片。请逐组确认保留哪一张，其余标为待删除。</p>
        </div>
        <div className="heading-actions">
          <button
            type="button"
            onClick={() => void applyDecisions()}
            disabled={loading || groups.length === 0}
          >
            应用清理（仅已标记项）
          </button>
          <button className="secondary" type="button" onClick={() => void load()} disabled={loading}>
            刷新
          </button>
        </div>
      </div>

      {error && <p className="error" role="alert">{error}</p>}
      {loading ? (
        <p className="empty">加载中…</p>
      ) : (
        <>
          <h3 className="sub-block">完全相同（{groups.length} 组）</h3>
          {groups.length === 0 ? (
            <p className="empty">没有检测到完全相同的重复图片 🎉</p>
          ) : (
            <ul className="dup-list">
              {groups.map((group, index) => (
                <li key={group.content_hash} className="dup-group">
                  <div className="dup-head">
                    <span className="dup-index">组 {index + 1}</span>
                    <span className="mono">{group.content_hash.slice(0, 12)}…</span>
                    <span>{group.count} 张 · {formatSize(group.size_bytes)}</span>
                    <button className="link-danger" type="button" onClick={() => void dupDismiss(group.content_hash)}>
                      标记为非重复
                    </button>
                  </div>
                  <div className="dup-row">
                    {group.items.map((item) => (
                      <div
                        key={item.id}
                        className={`dup-item${item.disposition === "remove" ? " to-remove" : ""}${item.disposition === "keep" ? " kept" : ""}`}
                      >
                        <button
                          type="button"
                          className="thumb"
                          onClick={() => setPreview({ items: group.items, index: group.items.indexOf(item) })}
                        >
                          <img src={`${item.file_url}${item.file_url.includes("?") ? "&" : "?"}size=thumb`} alt={item.relative_path} loading="lazy" />
                        </button>
                        <span className="disp-badge">
                          {item.disposition === "remove" ? "待删除" : item.disposition === "keep" ? "已保留" : ""}
                        </span>
                        <button
                          type="button"
                          className="keep-btn"
                          onClick={() => void dupKeep(group.content_hash, item.id)}
                        >
                          {item.disposition === "keep" ? "✓ 保留此张" : "保留此张"}
                        </button>
                        <span className="path" title={item.relative_path}>{item.relative_path}</span>
                      </div>
                    ))}
                  </div>
                </li>
              ))}
            </ul>
          )}
        </>
      )}
      {preview && (
        <ItemPreviewDialog
          items={preview.items}
          index={preview.index}
          setIndex={(index) => setPreview({ ...preview, index })}
          onClose={() => setPreview(null)}
          onRotate={(id, deg) => setPreview((p) => (p ? { ...p, items: p.items.map((i) => (i.id === id ? { ...i, rotation: deg } : i)) } : p))}
        />
      )}
    </section>
  );
}

function Similar() {
  const [similar, setSimilar] = useState([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [preview, setPreview] = useState(null);

  async function load() {
    setLoading(true);
    setError("");
    try {
      const similarPage = await request("/api/similar");
      setSimilar(similarPage.items ?? []);
    } catch (cause) {
      setError(cause.message);
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    void load();
  }, []);

  // 相似组：确认重复（保留指定张，其余标待删除），或忽略（整组标保留）。
  async function simConfirm(groupId, keepId) {
    try {
      await request(`/api/similar/${groupId}/confirm`, {
        method: "POST",
        body: JSON.stringify({ keep_id: keepId }),
      });
      setSimilar((ss) =>
        ss.map((g) =>
          g.group_id === groupId
            ? { ...g, items: g.items.map((it) => ({ ...it, disposition: it.id === keepId ? "keep" : "remove" })) }
            : g,
        ),
      );
    } catch (cause) {
      setError(cause.message);
    }
  }
  async function simDismiss(groupId) {
    try {
      await request(`/api/similar/${groupId}/dismiss`, { method: "POST", body: "{}" });
      setSimilar((ss) =>
        ss.map((g) =>
          g.group_id === groupId ? { ...g, items: g.items.map((it) => ({ ...it, disposition: "keep" })) } : g,
        ),
      );
    } catch (cause) {
      setError(cause.message);
    }
  }

  // 应用清理：仅删除被人工标记为「待删除」的索引，磁盘文件保留。
  async function applyDecisions() {
    const pending = similar.reduce(
      (n, g) => n + g.items.filter((it) => it.disposition === "remove").length,
      0,
    );
    if (pending === 0) {
      setError("没有已标记为「待删除」的图片，先在各组里点选要保留的那张。");
      return;
    }
    if (
      !window.confirm(
        `确认从索引移除 ${pending} 张已标记的图片？\n\n仅删除索引，磁盘文件保留，随时可重扫恢复。`,
      )
    ) {
      return;
    }
    setError("");
    try {
      const result = await request("/api/cleanup/decisions", { method: "POST", body: "{}" });
      setError(`已移除 ${result.removed_images} 张相似索引（磁盘文件保留）`);
      await load();
    } catch (cause) {
      setError(cause.message);
    }
  }

  return (
    <section className="panel">
      <div className="section-heading">
        <div>
          <h2>相似图片</h2>
          <p>按感知哈希（phash）找出的近邻：重压缩 / 重采样 / 轻微裁切等。这些不一定重复，请逐组判断保留哪一张。</p>
        </div>
        <div className="heading-actions">
          <button
            type="button"
            onClick={() => void applyDecisions()}
            disabled={loading || similar.length === 0}
          >
            应用清理（仅已标记项）
          </button>
          <button className="secondary" type="button" onClick={() => void load()} disabled={loading}>
            刷新
          </button>
        </div>
      </div>

      {error && <p className="error" role="alert">{error}</p>}
      {loading ? (
        <p className="empty">加载中…</p>
      ) : (
        <>
          <h3 className="sub-block">相似图片（重压缩 / 重采样 / 轻微裁切）（{similar.length} 组）</h3>
          {similar.length === 0 ? (
            <p className="empty">没有检测到相似图片。</p>
          ) : (
            <ul className="dup-list">
              {similar.map((group, index) => (
                <li key={`similar-${group.group_id}`} className="dup-group">
                  <div className="dup-head">
                    <span className="dup-index">相似组 {index + 1}</span>
                    <span>{group.count} 张 · {formatSize(group.size_bytes)}</span>
                    <button className="link-danger" type="button" onClick={() => void simDismiss(group.group_id)}>
                      忽略（非重复）
                    </button>
                  </div>
                  <div className="dup-row">
                    {group.items.map((item) => (
                      <div
                        key={item.id}
                        className={`dup-item${item.disposition === "remove" ? " to-remove" : ""}${item.disposition === "keep" ? " kept" : ""}`}
                      >
                        <button
                          type="button"
                          className="thumb"
                          onClick={() => setPreview({ items: group.items, index: group.items.indexOf(item) })}
                        >
                          <img src={`${item.file_url}${item.file_url.includes("?") ? "&" : "?"}size=thumb`} alt={item.name} loading="lazy" />
                        </button>
                        <span className="disp-badge">
                          {item.disposition === "remove" ? "待删除" : item.disposition === "keep" ? "已保留" : ""}
                        </span>
                        <button
                          type="button"
                          className="keep-btn"
                          onClick={() => void simConfirm(group.group_id, item.id)}
                        >
                          {item.disposition === "keep" ? "✓ 保留此张" : "保留此张"}
                        </button>
                        <span className="path" title={item.name}>{item.name}</span>
                      </div>
                    ))}
                  </div>
                </li>
              ))}
            </ul>
          )}
        </>
      )}
      {preview && (
        <ItemPreviewDialog
          items={preview.items}
          index={preview.index}
          setIndex={(index) => setPreview({ ...preview, index })}
          onClose={() => setPreview(null)}
          onRotate={(id, deg) => setPreview((p) => (p ? { ...p, items: p.items.map((i) => (i.id === id ? { ...i, rotation: deg } : i)) } : p))}
        />
      )}
    </section>
  );
}

function ItemPreviewDialog({ items, index, setIndex, onClose, onRotate }) {
  const item = items[index];
  const [zoom, setZoom] = useState(1);
  const stageRef = useRef(null);
  const dragRef = useRef(null);
  const modalRef = useRef(null);
  const [dragging, setDragging] = useState(false);
  // 旋转：仅视图变换，不触碰原图；角度持久化到后端，下次打开按保存值展示。
  const [rotation, setRotation] = useState(item.rotation ?? 0);
  // 原图加载失败（文件缺失/移动）时，回退到缩略图。
  const [useThumb, setUseThumb] = useState(false);

  function rotate(dir) {
    const next = (rotation + dir * 90 + 360) % 360;
    setRotation(next);
    void request(`/api/images/${item.id}`, {
      method: "PATCH",
      body: JSON.stringify({ rotation: next }),
    }).catch(() => {});
    onRotate?.(item.id, next);
  }

  async function toggleFullscreen() {
    const el = modalRef.current;
    if (!el) return;
    try {
      if (document.fullscreenElement) {
        await document.exitFullscreen();
      } else {
        await el.requestFullscreen?.();
      }
    } catch {
      // 全屏被浏览器拦截时静默
    }
  }

  useEffect(() => {
    setZoom(1);
    setRotation(item.rotation ?? 0);
    setUseThumb(false);
  }, [item]);

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    function onWheel(event) {
      event.preventDefault();
      setZoom((z) => Math.min(8, Math.max(1, z * (event.deltaY < 0 ? 1.1 : 0.9))));
    }
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  useCenterAnchoredZoom(stageRef, zoom);

  useEffect(() => {
    function onKeyDown(event) {
      if (event.key === "Escape") onClose();
      else if (event.key === "ArrowLeft" && index > 0) setIndex(index - 1);
      else if (event.key === "ArrowRight" && index < items.length - 1) setIndex(index + 1);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [index, items.length, onClose, setIndex]);

  function onMouseDown(event) {
    if (zoom <= 1 || event.button !== 0) return;
    event.preventDefault();
    dragRef.current = {
      startX: event.clientX,
      startY: event.clientY,
      scrollLeft: stageRef.current.scrollLeft,
      scrollTop: stageRef.current.scrollTop,
    };
    setDragging(true);
  }

  function onMouseMove(event) {
    const drag = dragRef.current;
    if (!drag) return;
    const el = stageRef.current;
    el.scrollLeft = drag.scrollLeft - (event.clientX - drag.startX);
    el.scrollTop = drag.scrollTop - (event.clientY - drag.startY);
  }

  function endDrag() {
    if (!dragRef.current) return;
    dragRef.current = null;
    setDragging(false);
  }

  const label = item.name || item.relative_path;

  return (
    <div className="modal-backdrop">
      <div className="modal modal-compact" ref={modalRef} onClick={(event) => event.stopPropagation()}>
        <button type="button" className="modal-close" onClick={onClose} aria-label="关闭">×</button>
        <div className="modal-body">
          <div className="modal-frame">
            <button
              type="button"
              className="modal-nav"
              disabled={index === 0}
              onClick={() => setIndex(index - 1)}
              aria-label="上一张"
            >‹</button>
            <div
              className={`modal-stage${zoom > 1 ? " pan" : ""}${dragging ? " panning" : ""}`}
              ref={stageRef}
              onMouseDown={onMouseDown}
              onMouseMove={onMouseMove}
              onMouseUp={endDrag}
              onMouseLeave={endDrag}
            >
              <img
                src={useThumb ? `${item.file_url}${item.file_url.includes("?") ? "&" : "?"}size=thumb` : item.file_url}
                alt={label}
                className="modal-img"
                draggable={false}
                onError={() => { if (!useThumb) setUseThumb(true); }}
                style={{ width: zoom > 1 ? `${zoom * 100}%` : "auto", maxWidth: zoom > 1 ? "none" : "100%", maxHeight: zoom > 1 ? "none" : "100%", transform: `rotate(${rotation}deg)` }}
              />
            </div>
            <button
              type="button"
              className="modal-nav"
              disabled={index === items.length - 1}
              onClick={() => setIndex(index + 1)}
              aria-label="下一张"
            >›</button>
          </div>
          <div className="modal-info">
            <div className="meta-row">
              <span>
                {index + 1} / {items.length}
              </span>
              <div className="zoom-actions">
                <button type="button" onClick={() => rotate(-1)} aria-label="向左旋转 90°">⟲</button>
                <button type="button" disabled={zoom <= 1} onClick={() => setZoom((z) => Math.max(1, z - 0.25))} aria-label="缩小">−</button>
                <span>{zoom.toFixed(2)}×</span>
                <button type="button" disabled={zoom >= 8} onClick={() => setZoom((z) => Math.min(8, z + 0.25))} aria-label="放大">+</button>
                <button type="button" disabled={zoom === 1} onClick={() => setZoom(1)}>重置</button>
                <button type="button" onClick={() => rotate(1)} aria-label="向右旋转 90°">⟳</button>
                <button className="fullscreen" type="button" onClick={() => void toggleFullscreen()}>全屏</button>
              </div>
            </div>
            <p className="modal-path" title={label}>{label}</p>
            <div className="modal-actions">
              <button className="secondary" type="button" onClick={onClose}>关闭</button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

/* ---------------- 图库统计 ---------------- */

function StatsDashboard({ onGotoDuplicates, onGotoSimilar }) {
  const [stats, setStats] = useState(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);

  const load = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      setStats(await request("/api/stats"));
    } catch (cause) {
      setError(cause.message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  if (loading) return <section className="panel"><p className="empty">加载中…</p></section>;
  if (error) return <section className="panel"><p className="error" role="alert">{error}</p></section>;
  if (!stats) return null;

  const removableDupes = stats.duplicate_images > stats.duplicate_groups
    ? stats.duplicate_images - stats.duplicate_groups
    : 0;
  const catTotal = stats.by_category.reduce((s, c) => s + c.count, 0) || 1;
  const extTotal = stats.by_extension.reduce((s, e) => s + e.count, 0) || 1;
  const camTotal = stats.by_camera.reduce((s, c) => s + c.count, 0) || 1;
  const sz = stats.size_buckets;

  return (
    <section className="panel">
      <div className="section-heading">
        <div>
          <h2>图库统计</h2>
          <p>图库整体概览与多维分布，只读、不改动任何文件。</p>
        </div>
        <button className="secondary" type="button" onClick={() => void load()}>刷新</button>
      </div>

      <div className="stat-strip">
        <div className="stat"><span>图片总数</span><strong>{stats.total_images}</strong><small>{formatSize(stats.total_bytes)}</small></div>
        <div className="stat"><span>去重后</span><strong>{stats.unique_images}</strong><small>按内容哈希</small></div>
        <div className="stat"><span>重复组</span><strong>{stats.duplicate_groups}</strong><small>{stats.duplicate_images} 张重复</small></div>
        <div className="stat"><span>相似组</span><strong>{stats.similar_groups}</strong><small>{stats.similar_images} 张相似</small></div>
        <div className="stat"><span>低锐度候选</span><strong>{stats.blurry_count}</strong><small>锐度 &lt; 1000</small></div>
      </div>

      {stats.duplicate_groups > 0 && (
        <div className="stat-callout">
          <div>
            <strong>重复与清理</strong>
            <p>检测到 {stats.duplicate_groups} 组完全相同、共 {stats.duplicate_images} 张；仅保留每组一份约可清理 {removableDupes} 张。</p>
          </div>
          <button type="button" onClick={onGotoDuplicates}>去处理重复 →</button>
        </div>
      )}

      {stats.similar_groups > 0 && (
        <div className="stat-callout">
          <div>
            <strong>相似图片</strong>
            <p>检测到 {stats.similar_groups} 组感知哈希近邻（重压缩 / 重采样 / 轻微裁切等），共 {stats.similar_images} 张；这些不一定重复，请逐组判断保留哪一张。</p>
          </div>
          <button type="button" onClick={onGotoSimilar}>去查看相似图片 →</button>
        </div>
      )}

      <h3 className="sub-block">类别分布</h3>
      <BarList rows={stats.by_category.map((c) => ({
        label: categoryLabel[c.category] ?? c.category,
        value: c.count,
        sub: formatSize(c.size_bytes),
        color: categoryColor[c.category],
      }))} total={catTotal} />

      <h3 className="sub-block">格式分布</h3>
      <BarList rows={stats.by_extension.map((e) => ({
        label: e.key,
        value: e.count,
        sub: formatSize(e.size_bytes),
      }))} total={extTotal} />

      <h3 className="sub-block">拍摄时间线（按月）</h3>
      <Timeline months={stats.by_month} />

      <h3 className="sub-block">相机型号 Top</h3>
      {stats.by_camera.length === 0
        ? <p className="empty">暂无相机信息</p>
        : <BarList rows={stats.by_camera.map((c) => ({ label: c.camera, value: c.count }))} total={camTotal} />}

      <h3 className="sub-block">尺寸分布（最长边）</h3>
      <div className="size-grid">
        <SizeCell label="小图 (<800)" value={sz.small} />
        <SizeCell label="中图 (800–1920)" value={sz.medium} />
        <SizeCell label="大图 (≥1920)" value={sz.large} />
        <SizeCell label="未知" value={sz.unknown} />
      </div>
    </section>
  );
}

function BarList({ rows, total }) {
  if (!rows.length) return <p className="empty">暂无数据</p>;
  return (
    <ul className="bar-list">
      {rows.map((r, i) => (
        <li key={`${r.label}-${i}`} className="bar-row">
          <span className="bar-label" title={r.label}>{r.label}</span>
          <span className="bar-track">
            <span className="bar-fill" style={{ width: `${total ? (r.value / total) * 100 : 0}%`, background: r.color }} />
          </span>
          <span className="bar-value">{r.value}{r.sub ? <small> · {r.sub}</small> : null}</span>
        </li>
      ))}
    </ul>
  );
}

function Timeline({ months }) {
  if (!months.length) return <p className="empty">暂无拍摄时间数据</p>;
  const max = Math.max(...months.map((m) => m.count), 1);
  return (
    <div className="timeline">
      {months.map((m) => (
        <div key={m.key} className="tl-col" title={`${m.key} · ${m.count} 张`}>
          <div className="tl-bar-wrap">
            <div className="tl-bar" style={{ height: `${(m.count / max) * 100}%` }} />
          </div>
          <span className="tl-label">{m.key === "未知" ? "?" : m.key.slice(2)}</span>
        </div>
      ))}
    </div>
  );
}

function SizeCell({ label, value }) {
  return (
    <div className="size-cell">
      <strong>{value}</strong>
      <span>{label}</span>
    </div>
  );
}

/* ---------------- 扫描任务 ---------------- */

function ScanPanel() {
  const [tasks, setTasks] = useState([]);
  const [stats, setStats] = useState(null);
  const [root, setRoot] = useState("");
  const [volumes, setVolumes] = useState([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pollRef = useRef(null);
  const folderRef = useRef(null);

  const load = useCallback(async () => {
    try {
      const page = await request("/api/scan");
      setTasks(page.items ?? []);
    } catch (cause) {
      setError(cause.message);
    }
    try {
      setStats(await request("/api/stats"));
    } catch {
      // 统计失败不阻塞任务列表
    }
    try {
      setVolumes(await request("/api/volumes"));
    } catch {
      // 卷列表失败不阻塞
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // 有任务在跑时轮询，完成后停止。
  useEffect(() => {
    const hasRunning = tasks.some((t) => t.status === "running" || t.status === "pending");
    if (!hasRunning) {
      clearInterval(pollRef.current);
      return undefined;
    }
    pollRef.current = setInterval(() => void load(), 1500);
    return () => clearInterval(pollRef.current);
  }, [tasks, load]);

  async function startScan() {
    setBusy(true);
    setError("");
    try {
      const body = root.trim() ? JSON.stringify({ file: root.trim() }) : "{}";
      await request("/api/scan", { method: "POST", body });
      setRoot("");
      await load();
    } catch (cause) {
      setError(cause.message);
    } finally {
      setBusy(false);
    }
  }

  async function cancelScan(id) {
    try {
      await request(`/api/scan/${id}/cancel`, { method: "POST", body: "{}" });
      await load();
    } catch (cause) {
      setError(cause.message);
    }
  }

  async function deleteScan(task) {
    const message = task.root
      ? `删除扫描任务 #${task.id}「${task.root}」？\n\n将同时移除该任务扫描目录下的全部图片索引（磁盘文件不受影响）。`
      : `删除扫描任务 #${task.id}？\n\n将同时移除该任务扫描产生的图片索引（磁盘文件不受影响）。`;
    if (!window.confirm(message)) return;
    try {
      const result = await request(`/api/scan/${task.id}`, { method: "DELETE" });
      setError(result?.removed_images > 0 ? `已删除任务并清理 ${result.removed_images} 张图片索引` : "已删除任务");
      await load();
    } catch (cause) {
      setError(cause.message);
    }
  }

  async function pickFolder(event) {
    const files = Array.from(event.target.files ?? []);
    event.target.value = "";
    if (files.length === 0) return;
    // 浏览器不暴露绝对路径，只能从 webkitRelativePath（如 "2025/01/a.jpg"）
    // 取首段文件夹名；拿它去后端在挂载盘里反查真实绝对路径（移动硬盘可用），
    // 反查不到再退回「LIBRARY_ROOT 子目录」语义。
    const rel = files[0].webkitRelativePath || "";
    const name = rel ? rel.split("/")[0] : "";
    if (!name) return;
    try {
      const res = await request("/api/scan/resolve", {
        method: "POST",
        body: JSON.stringify({ name }),
      });
      if (res?.path) {
        setRoot(res.path);
        return;
      }
    } catch {
      // 解析端点不可用则退回相对路径语义
    }
    setRoot(name);
  }

  async function clearAll() {
    const count = stats?.total_images ?? 0;
    if (!window.confirm("清空全部图片索引？")) return;
    if (!window.confirm(`再次确认：将移除索引库中全部 ${count} 条记录和所有扫描任务，并清空图库/重复页。\n\n磁盘文件不会被删除，重新扫描即可恢复。`)) return;
    try {
      const result = await request("/api/cleanup/all", { method: "POST", body: "{}" });
      setError(`已清空 ${result.removed_images} 条索引，可重新发起扫描`);
      await load();
    } catch (cause) {
      setError(cause.message);
    }
  }

  return (
    <section className="panel">
      <div className="section-heading">
        <div>
          <h2>扫描任务</h2>
          <p>递归扫描图片库目录并建立索引。最近任务会在此列出。</p>
        </div>
        <div className="heading-actions">
          <span className="muted">{stats?.total_images ?? 0} 张已索引</span>
          <button type="button" className="btn-danger" onClick={() => void clearAll()} disabled={busy || (stats?.total_images ?? 0) === 0}>
            清空全部索引
          </button>
        </div>
      </div>

      {error && <p className="error" role="alert">{error}</p>}

      <div className="scan-form">
        <select
          className="volume-select"
          value=""
          onChange={(event) => {
            if (event.target.value) setRoot(event.target.value);
          }}
        >
          <option value="">选择磁盘 / 挂载点…</option>
          {volumes.map((v) => (
            <option key={v.path} value={v.path}>{v.label}（{v.path}）</option>
          ))}
        </select>
        <input ref={folderRef} type="file" webkitdirectory="" directory="" multiple className="hidden-folder-input" onChange={pickFolder} />
        <input
          value={root}
          onChange={(event) => setRoot(event.target.value)}
          placeholder="file：扫描目录（绝对路径，或相对 LIBRARY_ROOT）；留空扫 LIBRARY_ROOT"
          aria-label="扫描目录（file）"
        />
        <button type="button" className="secondary" onClick={() => folderRef.current?.click()}>
          选择本库子目录…
        </button>
        <button type="button" disabled={busy} onClick={startScan}>
          {busy ? "发起中…" : "发起扫描"}
        </button>
        <p className="muted scan-hint">
          扫描移动硬盘等 <code>LIBRARY_ROOT</code> 外的目录：先在上方「选择磁盘」自动填入挂载点绝对路径，再补子目录即可。
          浏览器限制无法读取所选文件夹的绝对路径，「选择本库子目录」仅适用于 <code>LIBRARY_ROOT</code> 内子目录。
        </p>
      </div>

      {tasks.length === 0 ? (
        <p className="empty">还没有扫描任务。点击「发起扫描」扫描图库。</p>
      ) : (
        <ul className="scan-list">
          {tasks.map((task) => {
            const pct = task.total_files > 0
              ? Math.min(100, Math.round((task.processed / task.total_files) * 100))
              : 0;
            return (
              <li key={task.id} className={`scan-item ${task.status}`}>
                <div className="scan-head">
                  <strong title={task.root}>{task.root}</strong>
                  <span className={`badge ${scanStatusClass[task.status]}`}>
                    {scanStatusLabel[task.status] ?? task.status}
                  </span>
                </div>
                <div className="progress"><div className="progress-bar" style={{ width: `${pct}%` }} /></div>
                <div className="scan-meta">
                  <span>{task.processed}/{task.total_files} 已处理</span>
                  <span>新增 {task.added}</span>
                  <span>重复 {task.duplicates}</span>
                  <span>失败 {task.failed}</span>
                  {(task.status === "running" || task.status === "pending") && (
                    <button type="button" className="link-btn" onClick={() => cancelScan(task.id)}>取消</button>
                  )}
                  {["done", "failed", "cancelled"].includes(task.status) && (
                    <button type="button" className="link-btn danger" onClick={() => deleteScan(task)}>删除</button>
                  )}
                </div>
                {task.error && <span className="doc-error">失败：{task.error}</span>}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}