import './styles.css';
import { invoke } from '@tauri-apps/api/core';

const BRAND_SPRITE = `<svg width="28" height="32" viewBox="0 0 16 18" shape-rendering="crispEdges" aria-hidden="true" xmlns="http://www.w3.org/2000/svg">
  <rect x="2" y="2" width="9" height="12" fill="#f5f2e8"/>
  <rect x="3" y="3" width="7" height="10" fill="#17202a"/>
  <rect x="5" y="1" width="9" height="12" fill="#ffbe3b"/>
  <rect x="6" y="2" width="7" height="10" fill="#f5f2e8"/>
  <rect x="8" y="4" width="3" height="2" fill="#ff4757"/>
  <rect x="7" y="6" width="5" height="2" fill="#ff4757"/>
  <rect x="8" y="8" width="3" height="2" fill="#ff4757"/>
  <rect x="9" y="10" width="1" height="1" fill="#ff4757"/>
</svg>`;

const VIEW_META = {
  exactos: {
    title: 'Duplicados exactos (100%)',
    subtitle: 'Archivos idénticos bit a bit por SHA-256 sin importar el nombre',
  },
  imagenes: {
    title: 'Imágenes visualmente similares',
    subtitle: 'Comparación perceptual dHash + aHash (atrapa 720p vs 4K, JPG vs PNG/WEBP)',
  },
  videos: {
    title: 'Videos similares (ffmpeg)',
    subtitle: 'Huella de 3 fotogramas (20%, 50%, 80%) y duración aproximada',
  },
  preview: {
    title: 'Preview de biblioteca',
    subtitle: 'Resumen de categorías, resoluciones, años y extensiones (usa Merge Deck para ordenar)',
  },
};

let sfxEnabled = true;
let audioCtx = null;
let currentView = 'exactos';
let lastReport = null;
let thumbObserver = null;
let reclusterTimer = null;
const PAGE_STEP = 60;
const pageLimits = {
  'exact-groups-list': PAGE_STEP,
  'image-groups-list': PAGE_STEP,
  'video-groups-list': PAGE_STEP,
};
// path -> { size_bytes, is_best }
const selectedFiles = new Map();

function playSfx(kind = 'click') {
  if (!sfxEnabled) return;
  try {
    if (!audioCtx) {
      const Ctx = window.AudioContext || window.webkitAudioContext;
      audioCtx = new Ctx();
    }
    const now = audioCtx.currentTime;
    const osc = audioCtx.createOscillator();
    const gain = audioCtx.createGain();
    osc.type = 'square';
    osc.connect(gain);
    gain.connect(audioCtx.destination);
    if (kind === 'ok') {
      osc.frequency.setValueAtTime(440, now);
      osc.frequency.setValueAtTime(660, now + 0.05);
      osc.frequency.setValueAtTime(880, now + 0.1);
      gain.gain.setValueAtTime(0.035, now);
      gain.gain.exponentialRampToValueAtTime(0.001, now + 0.16);
      osc.start(now);
      osc.stop(now + 0.17);
    } else if (kind === 'err') {
      osc.frequency.setValueAtTime(200, now);
      osc.frequency.linearRampToValueAtTime(120, now + 0.12);
      gain.gain.setValueAtTime(0.04, now);
      gain.gain.exponentialRampToValueAtTime(0.001, now + 0.13);
      osc.start(now);
      osc.stop(now + 0.14);
    } else {
      osc.frequency.setValueAtTime(520, now);
      osc.frequency.exponentialRampToValueAtTime(760, now + 0.04);
      gain.gain.setValueAtTime(0.03, now);
      gain.gain.exponentialRampToValueAtTime(0.001, now + 0.05);
      osc.start(now);
      osc.stop(now + 0.055);
    }
  } catch {
    // ignore
  }
}

function escapeHtml(str) {
  return String(str ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function formatBytes(bytes) {
  if (!bytes) return '0 B';
  if (bytes >= 1_073_741_824) return `${(bytes / 1_073_741_824).toFixed(2)} GB`;
  if (bytes >= 1_048_576) return `${(bytes / 1_048_576).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${bytes} B`;
}

function setStatus(msg, isError = false) {
  const el = document.getElementById('status-msg');
  el.textContent = msg;
  el.style.color = isError ? 'var(--accent-mult)' : 'var(--text-secondary)';
}

function getViewFromHash() {
  const raw = (window.location.hash || '#exactos').replace('#', '').trim();
  return VIEW_META[raw] ? raw : 'exactos';
}

function setActiveView(viewId) {
  currentView = VIEW_META[viewId] ? viewId : 'exactos';
  const meta = VIEW_META[currentView];
  document.getElementById('view-title').textContent = meta.title;
  document.getElementById('view-subtitle').textContent = meta.subtitle;

  document.querySelectorAll('.nav-link').forEach((link) => {
    const active = link.dataset.view === currentView;
    link.classList.toggle('active', active);
    if (active) link.setAttribute('aria-current', 'page');
    else link.removeAttribute('aria-current');
  });

  document.querySelectorAll('.view-panel').forEach((panel) => {
    panel.classList.toggle('hidden', panel.dataset.panel !== currentView);
  });

  if (lastReport) {
    updateViewCounter(lastReport);
    updateSelectionBar();
    observeThumbnails();
  } else {
    document.getElementById('selection-bar').classList.add('hidden');
  }
}

function getActiveTabGroups() {
  if (!lastReport) return [];
  if (currentView === 'exactos') return lastReport.exact_groups;
  if (currentView === 'imagenes') return lastReport.image_groups;
  if (currentView === 'videos') return lastReport.video_groups;
  return [];
}

function getActiveContainerId() {
  if (currentView === 'exactos') return 'exact-groups-list';
  if (currentView === 'imagenes') return 'image-groups-list';
  if (currentView === 'videos') return 'video-groups-list';
  return null;
}

function updateSelectionBar() {
  const bar = document.getElementById('selection-bar');
  const groups = getActiveTabGroups();
  if (!lastReport || currentView === 'preview' || !groups.length) {
    bar.classList.add('hidden');
    return;
  }
  bar.classList.remove('hidden');

  let totalBytes = 0;
  for (const meta of selectedFiles.values()) {
    totalBytes += meta.size_bytes || 0;
  }
  const count = selectedFiles.size;
  document.getElementById('sel-summary').textContent = `${count} seleccionados (${formatBytes(totalBytes)})`;

  const trashBtn = document.getElementById('btn-trash-selected');
  trashBtn.textContent = `Enviar a Papelera (${count})`;
  trashBtn.disabled = count === 0;
  document.getElementById('btn-sel-clear').disabled = count === 0;

  const totalDupesInTab = groups.reduce((acc, g) => acc + g.items.filter((i) => !i.is_best).length, 0);
  document.getElementById('btn-sel-all-tab').textContent = `Marcar todos los duplicados (${totalDupesInTab})`;
}

function syncCheckboxesInDOM() {
  document.querySelectorAll('[data-select-path]').forEach((chk) => {
    const p = chk.dataset.selectPath;
    const isSel = selectedFiles.has(p);
    chk.checked = isSel;
    const card = chk.closest('.compare-item');
    if (card) card.classList.toggle('selected-item', isSel);
  });
  updateSelectionBar();
}

function updateViewCounter(r) {
  const el = document.getElementById('view-counter');
  if (currentView === 'exactos') el.textContent = `${r.exact_groups.length} grupos exactos`;
  else if (currentView === 'imagenes') el.textContent = `${r.image_groups.length} grupos visuales (${r.similarity_pct}%)`;
  else if (currentView === 'videos') el.textContent = `${r.video_groups.length} grupos de video`;
  else el.textContent = `${r.total_files.toLocaleString('es-PE')} archivos clasificados`;
}

// ============================================================================
// LAZY THUMBNAIL LOADER (INTERSECTION OBSERVER, ZERO RAM SPIKES)
// ============================================================================
function observeThumbnails() {
  if (thumbObserver) thumbObserver.disconnect();
  const boxes = document.querySelectorAll('.thumb-box[data-thumb-path]:not([data-loaded="1"])');
  if (!boxes.length) return;

  thumbObserver = new IntersectionObserver(
    (entries) => {
      entries.forEach((entry) => {
        if (!entry.isIntersecting) return;
        const box = entry.target;
        if (box.dataset.loaded === '1') return;
        box.dataset.loaded = '1';
        thumbObserver.unobserve(box);
        const path = box.dataset.thumbPath;
        invoke('get_thumbnail', { path })
          .then((dataUri) => {
            box.innerHTML = `<img src="${dataUri}" alt="Vista previa de ${escapeHtml(box.dataset.thumbName || 'archivo')}" />`;
          })
          .catch(() => {
            box.innerHTML = `<span class="thumb-placeholder">Sin vista previa (${escapeHtml(box.dataset.thumbExt || 'archivo')})</span>`;
          });
      });
    },
    { rootMargin: '140px' }
  );

  boxes.forEach((b) => thumbObserver.observe(b));
}

// ============================================================================
// RENDER REPORT
// ============================================================================
function renderReport(r) {
  lastReport = r;

  const totalGroups = r.exact_groups.length + r.image_groups.length + r.video_groups.length;
  const totalWasted = r.exact_wasted_bytes + r.visual_wasted_bytes;

  document.getElementById('nav-count-exactos').textContent = r.exact_groups.length;
  document.getElementById('nav-count-imagenes').textContent = r.image_groups.length;
  document.getElementById('nav-count-videos').textContent = r.video_groups.length;
  document.getElementById('nav-count-preview').textContent = r.total_files;

  document.getElementById('hand-label').textContent = totalGroups > 0 ? `${totalGroups} grupos hallados` : 'Carpeta limpia';
  document.getElementById('hud-files').textContent = r.total_files;
  document.getElementById('hud-groups').textContent = totalGroups;
  document.getElementById('hud-wasted').textContent = formatBytes(totalWasted);

  const kpis = document.getElementById('summary-kpis');
  kpis.classList.remove('hidden');
  kpis.innerHTML = `
    <div class="kpi-cell">
      <span class="kpi-label">Archivos analizados</span>
      <span class="kpi-value gold">${r.total_files.toLocaleString('es-PE')}</span>
      <span class="kpi-detail">${formatBytes(r.total_bytes)} en ${(r.scan_ms / 1000).toFixed(1)} s</span>
    </div>
    <div class="kpi-cell">
      <span class="kpi-label">Copias exactas (100%)</span>
      <span class="kpi-value ${r.exact_groups.length ? 'fail' : 'ok'}">${r.exact_groups.length} grupos</span>
      <span class="kpi-detail">${formatBytes(r.exact_wasted_bytes)} duplicados exactos</span>
    </div>
    <div class="kpi-cell">
      <span class="kpi-label">Imágenes similares</span>
      <span class="kpi-value blue">${r.image_groups.length} grupos</span>
      <span class="kpi-detail">${r.images_hashed.toLocaleString('es-PE')} fotos con huella visual</span>
    </div>
    <div class="kpi-cell">
      <span class="kpi-label">Videos analizados</span>
      <span class="kpi-value ok">${r.video_groups.length} grupos</span>
      <span class="kpi-detail">${r.videos_hashed} videos con huella ffmpeg</span>
    </div>
  `;

  document.getElementById('scan-meta').textContent = `Último escaneo: ${r.folder} (${(r.scan_ms / 1000).toFixed(1)} s)`;

  const lblVariants = document.getElementById('lbl-hide-variants');
  if (lblVariants) {
    lblVariants.textContent =
      r.hidden_variant_groups > 0
        ? `Ocultar variantes y secuencias de escena (${r.hidden_variant_groups} grupos filtrados)`
        : 'Ocultar variantes y secuencias de escena (filtro de 64 zonas locales)';
  }

  renderGroupList(
    'exact-groups-list',
    r.exact_groups,
    'No se encontraron copias 100% idénticas en esta carpeta.'
  );
  renderGroupList(
    'image-groups-list',
    r.image_groups,
    `No se encontraron imágenes visualmente similares al ${r.similarity_pct}%. Prueba bajar un poco el deslizador de sensibilidad si buscas variantes con recorte o filtros.`
  );
  renderGroupList(
    'video-groups-list',
    r.video_groups,
    r.videos_hashed > 0
      ? `Se analizaron ${r.videos_hashed} videos con ffmpeg y no hubo duplicados visuales al ${r.similarity_pct}%.`
      : 'Activa la casilla "Comparar videos visualmente con ffmpeg" y vuelve a escanear si quieres comparar videos recomprimidos.'
  );

  renderOrganizer(r);
  updateViewCounter(r);
  updateSelectionBar();
  observeThumbnails();
}

function renderGroupList(containerId, groups, emptyMsg) {
  const el = document.getElementById(containerId);
  if (!groups.length) {
    el.innerHTML = `<div class="surface-block empty-box"><p>${escapeHtml(emptyMsg)}</p></div>`;
    return;
  }

  const limit = pageLimits[containerId] || PAGE_STEP;
  const visible = groups.slice(0, limit);
  const remaining = Math.max(0, groups.length - visible.length);

  const pagerHtml =
    remaining > 0
      ? `
      <div class="surface-block empty-box" style="flex-direction:row;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:12px;">
        <p>Mostrando <strong>${visible.length}</strong> de <strong>${groups.length}</strong> grupos encontrados (${remaining} pendientes).</p>
        <div style="display:flex;gap:8px;flex-wrap:wrap;">
          <button type="button" class="px-btn sm accent-gold" data-load-more="${escapeHtml(containerId)}">Mostrar ${Math.min(PAGE_STEP, remaining)} más</button>
          <button type="button" class="px-btn sm" data-load-all="${escapeHtml(containerId)}">Mostrar todos (${groups.length})</button>
        </div>
      </div>`
      : '';

  el.innerHTML =
    visible
      .map(
        (g) => `
      <article class="dup-group" data-group-id="${escapeHtml(g.id)}">
        <div class="dup-group-head">
          <span class="dup-group-title">${escapeHtml(g.summary)}</span>
          <div class="dup-group-badges">
            <button type="button" class="px-btn sm" data-mark-group="${escapeHtml(g.id)}">Marcar duplicados</button>
            ${
              g.kind === 'image' && g.local_delta != null
                ? `<span class="state-tag ${g.is_variant ? '' : 'ok'}">${g.is_variant ? `Variante (Δ ${g.local_delta})` : `✓ Duplicado real (Δ ${g.local_delta})`}</span>`
                : ''
            }
            <span class="state-tag blue">${g.similarity_pct}% similitud</span>
            <span class="state-tag gold">Ahorro potencial: ${formatBytes(g.wasted_bytes)}</span>
          </div>
        </div>
        <div class="compare-grid">
          ${g.items
            .map((item) => {
              const isMedia = item.category === 'Imágenes' || item.category === 'Videos';
              const dims = item.width && item.height ? `${item.width}×${item.height}` : null;
              const dur = item.duration_secs ? `${item.duration_secs.toFixed(1)} s` : null;
              const isChecked = selectedFiles.has(item.path);
              return `
              <div class="compare-item ${item.is_best ? 'best-item' : ''} ${isChecked ? 'selected-item' : ''}">
                <div class="select-row">
                  <label class="select-check">
                    <input
                      type="checkbox"
                      data-select-path="${escapeHtml(item.path)}"
                      data-select-size="${item.size_bytes}"
                      data-select-best="${item.is_best ? '1' : '0'}"
                      ${isChecked ? 'checked' : ''}
                    />
                    <span>${item.is_best ? 'Original / Mejor' : 'Papelera'}</span>
                  </label>
                  <span class="state-tag ${item.is_best ? 'ok' : ''}">${item.is_best ? '✓ Mejor calidad' : `.${escapeHtml(item.ext || 'file')}`}</span>
                </div>
                ${
                  isMedia
                    ? `<div class="thumb-box" data-thumb-path="${escapeHtml(item.path)}" data-thumb-name="${escapeHtml(item.name)}" data-thumb-ext="${escapeHtml(item.ext)}"><span class="thumb-placeholder">Cargando vista previa...</span></div>`
                    : ''
                }
                <span class="item-name">${escapeHtml(item.name)}</span>
                <div class="item-specs">
                  <span>${formatBytes(item.size_bytes)}</span>
                  ${dims ? `<span>${dims}</span>` : ''}
                  ${dur ? `<span>${dur}</span>` : ''}
                  ${item.modified_year ? `<span>${item.modified_year}</span>` : ''}
                </div>
                <span class="item-note">${escapeHtml(item.quality_note)}</span>
                <span class="item-path">${escapeHtml(item.path)}</span>
                <button type="button" class="px-btn sm accent-blue" data-reveal="${escapeHtml(item.path)}" style="margin-top:auto;">Mostrar en Explorador</button>
              </div>
            `;
            })
            .join('')}
        </div>
      </article>
    `
      )
      .join('') + pagerHtml;

  bindRevealButtons(el);

  el.querySelectorAll('[data-select-path]').forEach((chk) => {
    chk.addEventListener('change', () => {
      playSfx('click');
      const p = chk.dataset.selectPath;
      if (chk.checked) {
        selectedFiles.set(p, {
          size_bytes: parseInt(chk.dataset.selectSize, 10) || 0,
          is_best: chk.dataset.selectBest === '1',
        });
      } else {
        selectedFiles.delete(p);
      }
      const card = chk.closest('.compare-item');
      if (card) card.classList.toggle('selected-item', chk.checked);
      updateSelectionBar();
    });
  });

  el.querySelectorAll('[data-mark-group]').forEach((btn) => {
    btn.addEventListener('click', () => {
      playSfx('click');
      const gid = btn.dataset.markGroup;
      const g = groups.find((x) => x.id === gid);
      if (!g) return;
      const dupes = g.items.filter((i) => !i.is_best);
      const allMarked = dupes.every((i) => selectedFiles.has(i.path));
      if (allMarked) {
        dupes.forEach((i) => selectedFiles.delete(i.path));
      } else {
        dupes.forEach((i) => selectedFiles.set(i.path, { size_bytes: i.size_bytes, is_best: false }));
      }
      syncCheckboxesInDOM();
    });
  });

  el.querySelector('[data-load-more]')?.addEventListener('click', () => {
    playSfx('click');
    pageLimits[containerId] = (pageLimits[containerId] || PAGE_STEP) + PAGE_STEP;
    renderGroupList(containerId, groups, emptyMsg);
    observeThumbnails();
  });

  el.querySelector('[data-load-all]')?.addEventListener('click', () => {
    playSfx('click');
    pageLimits[containerId] = groups.length;
    renderGroupList(containerId, groups, emptyMsg);
    observeThumbnails();
  });
}

function renderOrganizer(r) {
  const org = r.organizer;
  const bucketsEl = document.getElementById('org-buckets');

  const renderBucketCard = (title, items) => {
    const maxBytes = Math.max(1, ...items.map((i) => i.total_bytes));
    const rows = items.length
      ? items
          .map((b) => {
            const scale = Math.min(1, Math.max(0.03, b.total_bytes / maxBytes));
            return `
              <div class="data-row">
                <div>
                  <span class="row-title">${escapeHtml(b.label)}</span>
                  <span class="row-meta">${b.count.toLocaleString('es-PE')} archivos</span>
                </div>
                <div class="row-right">
                  <div class="px-bar"><div class="px-bar-fill" style="transform:scaleX(${scale})"></div></div>
                  <span class="block-meta" style="min-width:72px;text-align:right;">${formatBytes(b.total_bytes)}</span>
                </div>
              </div>
            `;
          })
          .join('')
      : '<div class="data-row"><span class="row-meta">Sin datos en esta categoría.</span></div>';

    return `
      <div class="surface-block">
        <div class="block-head"><h3>${escapeHtml(title)}</h3></div>
        <div class="data-list">${rows}</div>
      </div>
    `;
  };

  bucketsEl.innerHTML =
    renderBucketCard('Por categoría de archivo', org.by_category) +
    renderBucketCard('Por resolución de imagen', org.by_resolution) +
    renderBucketCard('Por año de modificación', org.by_year) +
    renderBucketCard('Extensiones principales', org.by_ext);

  renderOrganizerFiles();
}

function renderOrganizerFiles() {
  if (!lastReport) return;
  const cat = document.getElementById('org-cat-filter').value;
  const all = lastReport.organizer.sample_files;
  const filtered = cat === 'all' ? all : all.filter((f) => f.category === cat);

  const list = document.getElementById('org-files-list');
  if (!filtered.length) {
    list.innerHTML = '<div class="data-row"><span class="row-meta">No hay archivos en esta categoría dentro de la muestra principal.</span></div>';
    return;
  }

  list.innerHTML = filtered
    .map((f) => {
      const dims = f.width && f.height ? ` (${f.width}×${f.height})` : '';
      return `
        <div class="data-row">
          <div style="min-width:0;flex:1;">
            <span class="row-title">${escapeHtml(f.name)}${dims}</span>
            <span class="row-meta">${escapeHtml(f.quality_note)} | ${escapeHtml(f.path)}</span>
          </div>
          <div class="row-right">
            <span class="state-tag">${escapeHtml(f.category)}</span>
            <span class="block-meta" style="min-width:70px;text-align:right;">${formatBytes(f.size_bytes)}</span>
            <button type="button" class="px-btn sm accent-blue" data-reveal="${escapeHtml(f.path)}">Mostrar</button>
          </div>
        </div>
      `;
    })
    .join('');

  bindRevealButtons(list);
}

function bindRevealButtons(root) {
  root.querySelectorAll('[data-reveal]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      playSfx('click');
      try {
        await invoke('reveal_path', { path: btn.dataset.reveal });
        setStatus(`Mostrando en Explorador: ${btn.dataset.reveal}`);
      } catch (err) {
        playSfx('err');
        setStatus(`No se pudo abrir: ${err}`, true);
      }
    });
  });
}

// ============================================================================
// ACTIONS & BOOTSTRAP
// ============================================================================
function applyThemeUI(theme, crt) {
  document.documentElement.setAttribute('data-theme', theme);
  document.documentElement.setAttribute('data-crt', crt ? 'on' : 'off');
  document.getElementById('theme-select').value = theme;
  const btn = document.getElementById('btn-crt');
  btn.textContent = `CRT: ${crt ? 'Sí' : 'No'}`;
  btn.setAttribute('aria-pressed', crt ? 'true' : 'false');
}

async function triggerRecluster(pct) {
  document.getElementById('sim-value').textContent = `${pct}%`;
  document.getElementById('sim-slider').value = String(pct);
  const hideVariants = document.getElementById('chk-hide-variants').checked;
  if (!lastReport) return;

  try {
    const updated = await invoke('recluster_visual', { similarityPct: pct, hideVariants });
    renderReport(updated);
    setStatus(
      `Calibrado a ${pct}% (${hideVariants ? `variantes ocultas: ${updated.hidden_variant_groups}` : 'mostrando también variantes de escena'})`
    );
  } catch (err) {
    setStatus(`Error recalibrando: ${err}`, true);
  }
}

async function init() {
  document.getElementById('brand-sprite').innerHTML = BRAND_SPRITE;

  try {
    const cfg = await invoke('get_config');
    applyThemeUI(cfg.theme || 'balatro', cfg.crt_scanlines !== false);
    document.getElementById('folder-input').value = cfg.last_folder || 'E:\\';
    document.getElementById('sim-slider').value = String(cfg.similarity_pct || 90);
    document.getElementById('sim-value').textContent = `${cfg.similarity_pct || 90}%`;
    document.getElementById('chk-videos').checked = !!cfg.include_videos;
    document.getElementById('chk-hide-variants').checked = cfg.hide_variants !== false;
  } catch {
    applyThemeUI('balatro', true);
  }

  try {
    const hasFf = await invoke('check_capabilities');
    if (!hasFf) {
      document.getElementById('chk-videos').disabled = true;
      document.getElementById('lbl-ffmpeg').textContent = 'ffmpeg no encontrado en el PATH (solo imágenes y exactos)';
    }
  } catch {
    // ignore
  }

  window.addEventListener('hashchange', () => setActiveView(getViewFromHash()));
  setActiveView(getViewFromHash());

  // Theme & toggles
  document.getElementById('theme-select').addEventListener('change', async (e) => {
    playSfx('click');
    const theme = e.target.value;
    const crt = document.documentElement.getAttribute('data-crt') === 'on';
    applyThemeUI(theme, crt);
    try {
      await invoke('set_theme', { theme, crtScanlines: crt });
    } catch {
      // ignore
    }
  });

  document.getElementById('btn-crt').addEventListener('click', async () => {
    playSfx('click');
    const nextCrt = document.documentElement.getAttribute('data-crt') !== 'on';
    const theme = document.documentElement.getAttribute('data-theme') || 'balatro';
    applyThemeUI(theme, nextCrt);
    try {
      await invoke('set_theme', { theme, crtScanlines: nextCrt });
    } catch {
      // ignore
    }
  });

  document.getElementById('btn-sfx').addEventListener('click', () => {
    sfxEnabled = !sfxEnabled;
    const btn = document.getElementById('btn-sfx');
    btn.textContent = `SFX: ${sfxEnabled ? 'Sí' : 'No'}`;
    btn.setAttribute('aria-pressed', sfxEnabled ? 'true' : 'false');
    if (sfxEnabled) playSfx('ok');
  });

  // Native folder picker
  document.getElementById('btn-pick-folder').addEventListener('click', async () => {
    playSfx('click');
    try {
      const picked = await invoke('pick_folder');
      if (picked) {
        document.getElementById('folder-input').value = picked;
        setStatus(`Carpeta seleccionada: ${picked}`);
      }
    } catch (err) {
      playSfx('err');
      setStatus(`No se pudo abrir el selector: ${err}`, true);
    }
  });

  // Run scan
  const scanBtn = document.getElementById('btn-scan');
  document.getElementById('scan-form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const folder = document.getElementById('folder-input').value.trim();
    if (!folder) {
      setStatus('Escribe o elige una carpeta primero', true);
      return;
    }
    const similarityPct = parseInt(document.getElementById('sim-slider').value, 10) || 90;
    const includeVideos = document.getElementById('chk-videos').checked;
    const hideVariants = document.getElementById('chk-hide-variants').checked;

    playSfx('click');
    scanBtn.disabled = true;
    scanBtn.textContent = 'Escaneando...';
    setStatus(`Escaneando ${folder} en modo solo lectura...`);

    try {
      const report = await invoke('scan_folder', {
        folder,
        similarityPct,
        includeVideos,
        hideVariants,
      });
      selectedFiles.clear();
      pageLimits['exact-groups-list'] = PAGE_STEP;
      pageLimits['image-groups-list'] = PAGE_STEP;
      pageLimits['video-groups-list'] = PAGE_STEP;
      renderReport(report);
      playSfx('ok');
      setStatus(
        `Escaneo completado en ${(report.scan_ms / 1000).toFixed(1)} s: ${report.exact_groups.length} exactos, ${report.image_groups.length} visuales, ${report.video_groups.length} videos`
      );
    } catch (err) {
      playSfx('err');
      setStatus(`Error al escanear: ${err}`, true);
    } finally {
      scanBtn.disabled = false;
      scanBtn.textContent = 'Escanear ahora';
    }
  });

  // Live sensitivity slider (debounced 150ms, instant in-memory reclustering!)
  const slider = document.getElementById('sim-slider');
  slider.addEventListener('input', () => {
    const val = parseInt(slider.value, 10);
    document.getElementById('sim-value').textContent = `${val}%`;
    if (reclusterTimer) clearTimeout(reclusterTimer);
    reclusterTimer = setTimeout(() => triggerRecluster(val), 150);
  });

  document.querySelectorAll('[data-preset]').forEach((btn) => {
    btn.addEventListener('click', () => {
      playSfx('click');
      triggerRecluster(parseInt(btn.dataset.preset, 10));
    });
  });

  document.getElementById('chk-hide-variants').addEventListener('change', () => {
    playSfx('click');
    const val = parseInt(slider.value, 10) || 90;
    triggerRecluster(val);
  });

  document.getElementById('org-cat-filter').addEventListener('change', renderOrganizerFiles);

  // Batch Selection & Safe Recycle Bin Dialog
  document.getElementById('btn-sel-visible').addEventListener('click', () => {
    playSfx('click');
    const cid = getActiveContainerId();
    const groups = getActiveTabGroups();
    const limit = cid ? pageLimits[cid] || PAGE_STEP : PAGE_STEP;
    groups.slice(0, limit).forEach((g) => {
      g.items.filter((i) => !i.is_best).forEach((i) => {
        selectedFiles.set(i.path, { size_bytes: i.size_bytes, is_best: false });
      });
    });
    syncCheckboxesInDOM();
  });

  document.getElementById('btn-sel-all-tab').addEventListener('click', () => {
    playSfx('click');
    const groups = getActiveTabGroups();
    groups.forEach((g) => {
      g.items.filter((i) => !i.is_best).forEach((i) => {
        selectedFiles.set(i.path, { size_bytes: i.size_bytes, is_best: false });
      });
    });
    syncCheckboxesInDOM();
  });

  document.getElementById('btn-sel-clear').addEventListener('click', () => {
    playSfx('click');
    selectedFiles.clear();
    syncCheckboxesInDOM();
  });

  const trashDlg = document.getElementById('trash-dialog');
  document.getElementById('btn-trash-selected').addEventListener('click', () => {
    if (!selectedFiles.size) return;
    playSfx('click');
    let totalBytes = 0;
    let bestCount = 0;
    for (const meta of selectedFiles.values()) {
      totalBytes += meta.size_bytes || 0;
      if (meta.is_best) bestCount++;
    }
    document.getElementById('trash-dialog-text').textContent =
      `Se enviarán ${selectedFiles.size} archivos (${formatBytes(totalBytes)}) a la Papelera de reciclaje. Podrás restaurarlos desde la Papelera del sistema si te equivocas.`;

    const warnEl = document.getElementById('trash-dialog-warn');
    if (bestCount > 0) {
      warnEl.textContent = `Atención: marcaste manualmente ${bestCount} archivo(s) marcados como "Mejor calidad / Original".`;
      warnEl.classList.remove('hidden');
    } else {
      warnEl.textContent = '';
      warnEl.classList.add('hidden');
    }
    trashDlg.showModal();
  });

  document.getElementById('btn-trash-cancel').addEventListener('click', () => {
    playSfx('click');
    trashDlg.close();
  });

  document.getElementById('btn-trash-confirm').addEventListener('click', async () => {
    const confirmBtn = document.getElementById('btn-trash-confirm');
    const paths = Array.from(selectedFiles.keys());
    const similarityPct = parseInt(document.getElementById('sim-slider').value, 10) || 90;
    const hideVariants = document.getElementById('chk-hide-variants').checked;

    playSfx('click');
    confirmBtn.disabled = true;
    confirmBtn.textContent = 'Enviando...';

    try {
      const res = await invoke('trash_selected', { paths, similarityPct, hideVariants });
      selectedFiles.clear();
      trashDlg.close();
      renderReport(res.report);
      playSfx('ok');
      setStatus(
        `Enviados a Papelera: ${res.trashed_count} archivos (${formatBytes(res.freed_bytes)} liberados)${res.failed_count ? `, ${res.failed_count} no se pudieron mover` : ''}`
      );
    } catch (err) {
      playSfx('err');
      setStatus(`Error enviando a Papelera: ${err}`, true);
      trashDlg.close();
    } finally {
      confirmBtn.disabled = false;
      confirmBtn.textContent = 'Sí, enviar a Papelera';
    }
  });
}

window.addEventListener('DOMContentLoaded', init);
