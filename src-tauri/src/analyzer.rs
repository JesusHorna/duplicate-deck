use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use image::imageops::FilterType;
use image::GenericImageView;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Instant, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x08000000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub theme: String,
    pub crt_scanlines: bool,
    pub last_folder: String,
    pub similarity_pct: u8,
    pub include_videos: bool,
    #[serde(default = "default_hide_variants")]
    pub hide_variants: bool,
}

fn default_hide_variants() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: "balatro".to_string(),
            crt_scanlines: true,
            last_folder: "E:\\".to_string(),
            similarity_pct: 90,
            include_videos: false,
            hide_variants: true,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScannedFileItem {
    pub path: String,
    pub name: String,
    pub ext: String,
    pub category: String,
    pub size_bytes: u64,
    pub modified_year: u32,
    pub modified_secs: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<f64>,
    pub sha256_short: Option<String>,
    pub is_best: bool,
    pub quality_note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DuplicateGroup {
    pub id: String,
    pub kind: String, // "exact" | "image" | "video"
    pub similarity_pct: u8,
    pub wasted_bytes: u64,
    pub summary: String,
    pub is_variant: bool,
    pub local_delta: Option<f32>,
    pub items: Vec<ScannedFileItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BucketStat {
    pub label: String,
    pub count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OrganizerSummary {
    pub by_category: Vec<BucketStat>,
    pub by_resolution: Vec<BucketStat>,
    pub by_year: Vec<BucketStat>,
    pub by_ext: Vec<BucketStat>,
    pub sample_files: Vec<ScannedFileItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    pub folder: String,
    pub scan_ms: u64,
    pub total_files: usize,
    pub total_bytes: u64,
    pub images_hashed: usize,
    pub videos_hashed: usize,
    pub ffmpeg_available: bool,
    pub similarity_pct: u8,
    pub hide_variants: bool,
    pub hidden_variant_groups: usize,
    pub exact_groups: Vec<DuplicateGroup>,
    pub image_groups: Vec<DuplicateGroup>,
    pub video_groups: Vec<DuplicateGroup>,
    pub organizer: OrganizerSummary,
    pub exact_wasted_bytes: u64,
    pub visual_wasted_bytes: u64,
}

#[derive(Debug, Clone)]
struct RawFileRec {
    path: String,
    name: String,
    ext: String,
    category: String,
    size_bytes: u64,
    modified_secs: u64,
    modified_year: u32,
}

#[derive(Debug, Clone)]
pub struct ImageFingerprint {
    rec: RawFileRec,
    width: u32,
    height: u32,
    dhash: u64,
    ahash: u64,
    rgb32: Vec<u8>, // 32x32x3 = 3072 bytes for 64-zone local patch verification
    exact_hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VideoFingerprint {
    rec: RawFileRec,
    width: u32,
    height: u32,
    duration_secs: f64,
    frames: [u64; 3],
    exact_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrashResult {
    pub trashed_count: usize,
    pub freed_bytes: u64,
    pub failed_count: usize,
    pub errors: Vec<String>,
    pub report: ScanReport,
}

pub struct ScanMemory {
    pub folder: String,
    pub scan_ms: u64,
    pub total_files: usize,
    pub total_bytes: u64,
    pub ffmpeg_available: bool,
    pub exact_groups: Vec<DuplicateGroup>,
    pub image_fps: Vec<ImageFingerprint>,
    pub video_fps: Vec<VideoFingerprint>,
    pub organizer: OrganizerSummary,
    pub thumb_cache: HashMap<String, String>,
}

impl ScanMemory {
    pub fn empty() -> Self {
        Self {
            folder: String::new(),
            scan_ms: 0,
            total_files: 0,
            total_bytes: 0,
            ffmpeg_available: has_ffmpeg(),
            exact_groups: Vec::new(),
            image_fps: Vec::new(),
            video_fps: Vec::new(),
            organizer: OrganizerSummary {
                by_category: Vec::new(),
                by_resolution: Vec::new(),
                by_year: Vec::new(),
                by_ext: Vec::new(),
                sample_files: Vec::new(),
            },
            thumb_cache: HashMap::new(),
        }
    }

    pub fn build_report(&self, similarity_pct: u8, hide_variants: bool) -> ScanReport {
        let clamped = similarity_pct.clamp(78, 99);
        let all_image_groups = cluster_similar_images(&self.image_fps, clamped);
        let hidden_variant_groups = if hide_variants {
            all_image_groups.iter().filter(|g| g.is_variant).count()
        } else {
            0
        };
        let image_groups: Vec<DuplicateGroup> = if hide_variants {
            all_image_groups.into_iter().filter(|g| !g.is_variant).collect()
        } else {
            all_image_groups
        };

        let video_groups = cluster_similar_videos(&self.video_fps, clamped);

        let exact_wasted_bytes: u64 = self.exact_groups.iter().map(|g| g.wasted_bytes).sum();
        let visual_wasted_bytes: u64 = image_groups.iter().map(|g| g.wasted_bytes).sum::<u64>()
            + video_groups.iter().map(|g| g.wasted_bytes).sum::<u64>();

        ScanReport {
            folder: self.folder.clone(),
            scan_ms: self.scan_ms,
            total_files: self.total_files,
            total_bytes: self.total_bytes,
            images_hashed: self.image_fps.len(),
            videos_hashed: self.video_fps.len(),
            ffmpeg_available: self.ffmpeg_available,
            similarity_pct: clamped,
            hide_variants,
            hidden_variant_groups,
            exact_groups: self.exact_groups.clone(),
            image_groups,
            video_groups,
            organizer: self.organizer.clone(),
            exact_wasted_bytes,
            visual_wasted_bytes,
        }
    }

    /// Removes recycled file paths from in-memory scan state so the UI updates
    /// instantly without needing to re-scan the entire drive.
    pub fn prune_trashed_paths(&mut self, removed: &std::collections::HashSet<String>) {
        // 1. Prune exact_groups and drop groups with < 2 remaining files
        for g in &mut self.exact_groups {
            g.items.retain(|it| !removed.contains(&it.path));
            if let Some(first) = g.items.first() {
                let sz = first.size_bytes;
                g.wasted_bytes = sz.saturating_mul(g.items.len().saturating_sub(1) as u64);
                g.summary = format!("{} copias idénticas bit a bit", g.items.len());
                for (i, it) in g.items.iter_mut().enumerate() {
                    it.is_best = i == 0;
                }
            }
        }
        self.exact_groups.retain(|g| g.items.len() >= 2);

        // 2. Prune perceptual image & video fingerprints
        self.image_fps.retain(|fp| !removed.contains(&fp.rec.path));
        self.video_fps.retain(|fp| !removed.contains(&fp.rec.path));

        // 3. Prune preview sample list & thumbnail cache
        self.organizer
            .sample_files
            .retain(|it| !removed.contains(&it.path));
        for p in removed {
            self.thumb_cache.remove(p);
        }
    }
}

pub fn send_paths_to_trash(
    mem: &mut ScanMemory,
    paths: &[String],
    similarity_pct: u8,
    hide_variants: bool,
) -> Result<TrashResult, String> {
    if mem.folder.is_empty() {
        return Err("No hay un escaneo activo".to_string());
    }
    let root_canon = fs::canonicalize(&mem.folder).unwrap_or_else(|_| PathBuf::from(&mem.folder));

    let mut valid_paths: Vec<PathBuf> = Vec::new();
    let mut valid_strings: Vec<(String, u64)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for raw in paths {
        let p = PathBuf::from(raw.trim());
        if !p.is_file() {
            errors.push(format!("Ya no existe: {}", raw));
            continue;
        }
        // Safety guard: only recycle files strictly inside the currently scanned folder
        if let Ok(canon) = fs::canonicalize(&p) {
            if !canon.starts_with(&root_canon) {
                errors.push(format!("Bloqueado por seguridad (fuera de carpeta escaneada): {}", raw));
                continue;
            }
        }
        let sz = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        valid_paths.push(p);
        valid_strings.push((raw.clone(), sz));
    }

    let mut trashed_set = std::collections::HashSet::new();
    let mut freed_bytes = 0u64;

    if !valid_paths.is_empty() {
        // Try fast batch recycle first; fallback per-file if any single file is locked
        match trash::delete_all(&valid_paths) {
            Ok(()) => {
                for (s, sz) in &valid_strings {
                    trashed_set.insert(s.clone());
                    freed_bytes = freed_bytes.saturating_add(*sz);
                }
            }
            Err(_) => {
                for (p, (s, sz)) in valid_paths.iter().zip(valid_strings.iter()) {
                    match trash::delete(p) {
                        Ok(()) => {
                            trashed_set.insert(s.clone());
                            freed_bytes = freed_bytes.saturating_add(*sz);
                        }
                        Err(e) => {
                            if errors.len() < 20 {
                                errors.push(format!("{}: {}", s, e));
                            }
                        }
                    }
                }
            }
        }
    }

    if !trashed_set.is_empty() {
        mem.total_files = mem.total_files.saturating_sub(trashed_set.len());
        mem.total_bytes = mem.total_bytes.saturating_sub(freed_bytes);
        mem.prune_trashed_paths(&trashed_set);
    }

    let report = mem.build_report(similarity_pct, hide_variants);
    Ok(TrashResult {
        trashed_count: trashed_set.len(),
        freed_bytes,
        failed_count: errors.len(),
        errors,
        report,
    })
}

pub fn has_ffmpeg() -> bool {
    let ok1 = Command::new("ffmpeg.exe")
        .arg("-version")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let ok2 = Command::new("ffprobe.exe")
        .arg("-version")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    ok1 && ok2
}

fn classify_ext(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "avif" | "jfif" | "tif" | "tiff" => "Imágenes",
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "wmv" | "flv" => "Videos",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "csv" | "epub" => "Documentos",
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "opus" => "Audio",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "iso" => "Comprimidos",
        _ => "Otros",
    }
}

fn is_hashable_image(ext: &str) -> bool {
    matches!(ext, "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "jfif")
}

fn is_hashable_video(ext: &str) -> bool {
    matches!(ext, "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "wmv")
}

fn is_lossless_image(ext: &str) -> bool {
    matches!(ext, "png" | "bmp" | "tif" | "tiff")
}

fn approx_year_from_unix(secs: u64) -> u32 {
    if secs == 0 {
        return 0;
    }
    // Accurate enough civil year calculation from Unix epoch
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if m <= 2 { 1 } else { 0 }) as u32
}

fn collect_files(root: &Path, max_files: usize) -> Vec<RawFileRec> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry_res in rd {
            if out.len() >= max_files {
                return out;
            }
            let Ok(entry) = entry_res else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let low = name.to_ascii_lowercase();
            if meta.is_dir() {
                if matches!(
                    low.as_str(),
                    "$recycle.bin" | "system volume information" | "$extend" | "windows" | "node_modules" | ".git"
                ) {
                    continue;
                }
                stack.push(path);
            } else if meta.is_file() {
                let size_bytes = meta.len();
                if size_bytes == 0 {
                    continue;
                }
                let ext = path
                    .extension()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                let modified_secs = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                out.push(RawFileRec {
                    path: path.to_string_lossy().to_string(),
                    name,
                    category: classify_ext(&ext).to_string(),
                    ext,
                    size_bytes,
                    modified_secs,
                    modified_year: approx_year_from_unix(modified_secs),
                });
            }
        }
    }
    out
}

// ============================================================================
// LEVEL 1: EXACT SHA-256 DUPLICATES (SIZE -> PARTIAL 32KB -> FULL SHA-256)
// ============================================================================

fn partial_sha256(path: &str, size: u64) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let chunk: usize = 16_384;
    let mut buf = vec![0u8; chunk];

    let n = f.read(&mut buf).ok()?;
    hasher.update(&buf[..n]);

    if size > (chunk as u64) * 2 {
        let _ = f.seek(SeekFrom::End(-(chunk as i64)));
        let n2 = f.read(&mut buf).ok()?;
        hasher.update(&buf[..n2]);
    }
    hasher.update(size.to_le_bytes());
    Some(hex_short(&hasher.finalize(), 16))
}

fn full_sha256(path: &str) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hex_short(&hasher.finalize(), 32))
}

fn hex_short(bytes: &[u8], hex_chars: usize) -> String {
    let mut s = String::with_capacity(hex_chars);
    for b in bytes.iter().take(hex_chars / 2) {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn find_exact_duplicates(files: &[RawFileRec]) -> (Vec<DuplicateGroup>, HashMap<String, String>) {
    // 1. Group by exact byte size
    let mut by_size: HashMap<u64, Vec<&RawFileRec>> = HashMap::new();
    for f in files {
        by_size.entry(f.size_bytes).or_default().push(f);
    }

    let candidates: Vec<&RawFileRec> = by_size
        .into_values()
        .filter(|v| v.len() >= 2)
        .flatten()
        .collect();

    // 2. Partial hash (first 16KB + last 16KB)
    let mut by_partial: HashMap<(u64, String), Vec<&RawFileRec>> = HashMap::new();
    for f in candidates {
        if let Some(ph) = partial_sha256(&f.path, f.size_bytes) {
            by_partial.entry((f.size_bytes, ph)).or_default().push(f);
        }
    }

    let full_targets: Vec<&RawFileRec> = by_partial
        .into_values()
        .filter(|v| v.len() >= 2)
        .flatten()
        .collect();

    // 3. Full SHA-256 in parallel (up to 4 threads)
    let queue = Mutex::new(full_targets);
    let hashed: Mutex<Vec<(&RawFileRec, String)>> = Mutex::new(Vec::new());

    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| loop {
                let item = {
                    let mut q = queue.lock().unwrap();
                    q.pop()
                };
                let Some(rec) = item else {
                    break;
                };
                if let Some(h) = full_sha256(&rec.path) {
                    hashed.lock().unwrap().push((rec, h));
                }
            });
        }
    });

    let mut by_full: HashMap<String, Vec<&RawFileRec>> = HashMap::new();
    let mut path_to_hash: HashMap<String, String> = HashMap::new();
    for (rec, h) in hashed.into_inner().unwrap() {
        path_to_hash.insert(rec.path.clone(), h.clone());
        by_full.entry(h).or_default().push(rec);
    }

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    for (idx, (hash, mut list)) in by_full.into_iter().filter(|(_, v)| v.len() >= 2).enumerate() {
        // Keep shortest/oldest path as reference ("Original sugerido")
        list.sort_by(|a, b| a.modified_secs.cmp(&b.modified_secs).then(a.path.len().cmp(&b.path.len())));
        let file_size = list[0].size_bytes;
        let wasted_bytes = file_size.saturating_mul((list.len() - 1) as u64);

        let items: Vec<ScannedFileItem> = list
            .into_iter()
            .enumerate()
            .map(|(i, r)| ScannedFileItem {
                path: r.path.clone(),
                name: r.name.clone(),
                ext: r.ext.clone(),
                category: r.category.clone(),
                size_bytes: r.size_bytes,
                modified_year: r.modified_year,
                modified_secs: r.modified_secs,
                width: None,
                height: None,
                duration_secs: None,
                sha256_short: Some(hash[..12.min(hash.len())].to_string()),
                is_best: i == 0,
                quality_note: if i == 0 {
                    "Referencia (más antiguo)".to_string()
                } else {
                    "Copia 100% idéntica".to_string()
                },
            })
            .collect();

        groups.push(DuplicateGroup {
            id: format!("exact-{}", idx + 1),
            kind: "exact".to_string(),
            similarity_pct: 100,
            wasted_bytes,
            summary: format!("{} copias idénticas bit a bit", items.len()),
            is_variant: false,
            local_delta: Some(0.0),
            items,
        });
    }

    groups.sort_by(|a, b| b.wasted_bytes.cmp(&a.wasted_bytes));
    (groups, path_to_hash)
}

// ============================================================================
// LEVEL 2: PERCEPTUAL IMAGE HASHING (dHash 64b + aHash 64b = 128-bit)
// Invariant to resolution (720p vs 4K) and compression (JPG vs PNG vs WEBP)
// ============================================================================

fn compute_dhash_from_9x8(gray9x8: &[u8]) -> u64 {
    let mut hash: u64 = 0;
    let mut bit = 0;
    for y in 0..8 {
        for x in 0..8 {
            let left = gray9x8[y * 9 + x];
            let right = gray9x8[y * 9 + x + 1];
            if left > right {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

fn compute_ahash_from_8x8(gray8x8: &[u8]) -> u64 {
    let sum: u64 = gray8x8.iter().map(|&v| v as u64).sum();
    let avg = (sum / 64) as u8;
    let mut hash: u64 = 0;
    for (i, &v) in gray8x8.iter().take(64).enumerate() {
        if v >= avg {
            hash |= 1u64 << i;
        }
    }
    hash
}

fn fingerprint_images(
    files: &[RawFileRec],
    exact_map: &HashMap<String, String>,
) -> Vec<ImageFingerprint> {
    // Limit huge accidental scans while easily covering large image folders
    let imgs: Vec<&RawFileRec> = files
        .iter()
        .filter(|f| is_hashable_image(&f.ext) && f.size_bytes >= 2_048 && f.size_bytes <= 120 * 1024 * 1024)
        .take(50_000)
        .collect();

    let queue = Mutex::new(imgs);
    let out: Mutex<Vec<ImageFingerprint>> = Mutex::new(Vec::new());

    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| loop {
                let item = {
                    let mut q = queue.lock().unwrap();
                    q.pop()
                };
                let Some(rec) = item else {
                    break;
                };
                let Ok(img) = image::open(&rec.path) else {
                    continue;
                };
                let (w, h) = img.dimensions();
                if w < 16 || h < 16 {
                    continue;
                }
                let g9 = img
                    .resize_exact(9, 8, FilterType::Triangle)
                    .to_luma8();
                let g8 = img
                    .resize_exact(8, 8, FilterType::Triangle)
                    .to_luma8();
                let rgb32 = img
                    .resize_exact(32, 32, FilterType::Triangle)
                    .to_rgb8()
                    .into_raw();
                let dhash = compute_dhash_from_9x8(g9.as_raw());
                let ahash = compute_ahash_from_8x8(g8.as_raw());

                out.lock().unwrap().push(ImageFingerprint {
                    rec: rec.clone(),
                    width: w,
                    height: h,
                    dhash,
                    ahash,
                    rgb32,
                    exact_hash: exact_map.get(&rec.path).cloned(),
                });
            });
        }
    });

    out.into_inner().unwrap()
}

struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }
    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

/// Stage 2 local patch verifier: splits 32x32 RGB into 8x8 = 64 blocks (4x4 px each).
/// Returns (global_mean_diff, top3_blocks_mean_diff) on a 0..255 scale.
/// Same image at 720p JPG vs 4K PNG has low global_diff (<10) AND low top3_block_diff (<20).
/// Scene sequences / expression / pose / outfit edits spike top3_block_diff (>22..90)!
fn local_patch_diff(rgb_a: &[u8], rgb_b: &[u8]) -> (f32, f32) {
    if rgb_a.len() < 3072 || rgb_b.len() < 3072 {
        return (0.0, 0.0);
    }
    let mut block_diffs = [0.0f32; 64];
    let mut total_diff: f32 = 0.0;

    for by in 0..8 {
        for bx in 0..8 {
            let mut bsum: u32 = 0;
            for py in 0..4 {
                let y = by * 4 + py;
                for px in 0..4 {
                    let x = bx * 4 + px;
                    let idx = (y * 32 + x) * 3;
                    let dr = (rgb_a[idx] as i32 - rgb_b[idx] as i32).unsigned_abs();
                    let dg = (rgb_a[idx + 1] as i32 - rgb_b[idx + 1] as i32).unsigned_abs();
                    let db = (rgb_a[idx + 2] as i32 - rgb_b[idx + 2] as i32).unsigned_abs();
                    bsum += dr + dg + db;
                }
            }
            // 16 pixels * 3 channels = 48 values per block
            let bmean = (bsum as f32) / 48.0;
            block_diffs[by * 8 + bx] = bmean;
            total_diff += bmean;
        }
    }

    block_diffs.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let top3 = (block_diffs[0] + block_diffs[1] + block_diffs[2]) / 3.0;
    let global = total_diff / 64.0;
    (global, top3)
}

fn image_quality_score(fp: &ImageFingerprint) -> u64 {
    let pixels = (fp.width as u64).saturating_mul(fp.height as u64);
    let lossless_bonus: u64 = if is_lossless_image(&fp.rec.ext) { 120_000 } else { 0 };
    pixels.saturating_mul(10).saturating_add(lossless_bonus).saturating_add(fp.rec.size_bytes / 1024)
}

pub fn cluster_similar_images(fps: &[ImageFingerprint], min_similarity_pct: u8) -> Vec<DuplicateGroup> {
    let n = fps.len();
    if n < 2 {
        return Vec::new();
    }

    // 128 total bits (64 dHash + 64 aHash)
    let max_dist: u32 = (((100u32.saturating_sub(min_similarity_pct as u32)) * 128) + 50) / 100;
    let mut dsu = DisjointSet::new(n);
    let mut pair_best_sim: HashMap<usize, u8> = HashMap::new();

    // Aspect ratios precomputed
    let aspects: Vec<f32> = fps
        .iter()
        .map(|f| (f.width as f32) / (f.height.max(1) as f32))
        .collect();

    for i in 0..n {
        let a = &fps[i];
        let ar_a = aspects[i];
        for j in (i + 1)..n {
            let ar_b = aspects[j];
            let ar_ratio = if ar_a > ar_b { ar_a / ar_b } else { ar_b / ar_a };
            if ar_ratio > 1.22 {
                continue;
            }
            let b = &fps[j];
            let d_dist = (a.dhash ^ b.dhash).count_ones();
            // Fast early reject on dHash alone
            if d_dist > max_dist {
                continue;
            }
            let a_dist = (a.ahash ^ b.ahash).count_ones();
            let total_dist = d_dist + a_dist;
            if total_dist <= max_dist {
                let sim = (100.0 - (total_dist as f64 / 128.0) * 100.0).round() as u8;
                dsu.union(i, j);
                pair_best_sim
                    .entry(i)
                    .and_modify(|v| *v = (*v).max(sim))
                    .or_insert(sim);
                pair_best_sim
                    .entry(j)
                    .and_modify(|v| *v = (*v).max(sim))
                    .or_insert(sim);
            }
        }
    }

    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let root = dsu.find(i);
        clusters.entry(root).or_default().push(i);
    }

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    for (idx, idxs) in clusters.into_values().filter(|v| v.len() >= 2).enumerate() {
        let mut members: Vec<&ImageFingerprint> = idxs.iter().map(|&i| &fps[i]).collect();

        // Skip groups where EVERY file already has the exact same SHA-256 (already shown in Exact tab!)
        let first_h = members[0].exact_hash.as_deref();
        let all_byte_identical = first_h.is_some()
            && members.iter().all(|m| m.exact_hash.as_deref() == first_h);
        if all_byte_identical {
            continue;
        }

        members.sort_by(|a, b| image_quality_score(b).cmp(&image_quality_score(a)));

        let best = members[0];
        let best_px = (best.width as u64) * (best.height as u64);
        let sim_pct = idxs
            .iter()
            .filter_map(|i| pair_best_sim.get(i).copied())
            .min()
            .unwrap_or(min_similarity_pct);

        // Stage 2: compute worst local patch delta against the best-quality image in the group
        let mut worst_global: f32 = 0.0;
        let mut worst_top3: f32 = 0.0;
        let mut item_deltas: Vec<(f32, f32)> = Vec::with_capacity(members.len());
        for (i, m) in members.iter().enumerate() {
            if i == 0 {
                item_deltas.push((0.0, 0.0));
            } else {
                let (g, t3) = local_patch_diff(&best.rgb32, &m.rgb32);
                if g > worst_global {
                    worst_global = g;
                }
                if t3 > worst_top3 {
                    worst_top3 = t3;
                }
                item_deltas.push((g, t3));
            }
        }
        // Thresholds calibrated to keep 720p JPG vs 4K PNG as real duplicates,
        // while flagging scene/expression/action sequences as variants!
        let is_variant = worst_top3 > 21.0 || worst_global > 11.5;
        let rounded_delta = (worst_top3 * 10.0).round() / 10.0;

        let wasted_bytes: u64 = members.iter().skip(1).map(|m| m.rec.size_bytes).sum();

        let items: Vec<ScannedFileItem> = members
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let m_px = ((m.width as u64) * (m.height as u64)).max(1);
                let (_, item_t3) = item_deltas[i];
                let note = if i == 0 {
                    format!("Mejor calidad ({}×{})", m.width, m.height)
                } else if item_t3 > 21.0 {
                    format!("Cambio localizado (Δ {:.1}), posible variante o secuencia", item_t3)
                } else if best_px > m_px.saturating_mul(12) / 10 {
                    let ratio = (best_px as f64) / (m_px as f64);
                    format!("Misma imagen en menor resolución ({:.1}× menos píxeles, Δ {:.1})", ratio, item_t3)
                } else if m.rec.ext != best.rec.ext {
                    format!("Misma imagen en .{} (Δ {:.1})", m.rec.ext, item_t3)
                } else {
                    format!("Misma imagen recomprimida (Δ {:.1})", item_t3)
                };

                ScannedFileItem {
                    path: m.rec.path.clone(),
                    name: m.rec.name.clone(),
                    ext: m.rec.ext.clone(),
                    category: m.rec.category.clone(),
                    size_bytes: m.rec.size_bytes,
                    modified_year: m.rec.modified_year,
                    modified_secs: m.rec.modified_secs,
                    width: Some(m.width),
                    height: Some(m.height),
                    duration_secs: None,
                    sha256_short: m.exact_hash.as_ref().map(|h| h[..10.min(h.len())].to_string()),
                    is_best: i == 0,
                    quality_note: note,
                }
            })
            .collect();

        let worst = members.last().unwrap();
        let summary = if is_variant {
            format!("{} variantes de una misma escena ({}×{})", items.len(), best.width, best.height)
        } else if best.width != worst.width || best.height != worst.height {
            format!(
                "{} duplicados reales ({}×{} vs {}×{})",
                items.len(),
                best.width,
                best.height,
                worst.width,
                worst.height
            )
        } else {
            format!("{} duplicados reales ({}×{})", items.len(), best.width, best.height)
        };

        groups.push(DuplicateGroup {
            id: format!("img-{}", idx + 1),
            kind: "image".to_string(),
            similarity_pct: sim_pct,
            wasted_bytes,
            summary,
            is_variant,
            local_delta: Some(rounded_delta),
            items,
        });
    }

    groups.sort_by(|a, b| b.wasted_bytes.cmp(&a.wasted_bytes));
    groups
}

// ============================================================================
// LEVEL 3: VIDEO FINGERPRINTING VIA LOCAL FFPROBE + FFMPEG (3 FRAMES 9x8)
// ============================================================================

fn probe_video_meta(path: &str) -> Option<(u32, u32, f64)> {
    let out = Command::new("ffprobe.exe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height:format=duration",
            "-of",
            "csv=p=0:s=|",
            path,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut w = 0u32;
    let mut h = 0u32;
    let mut dur = 0f64;

    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t.contains('|') {
            let parts: Vec<&str> = t.split('|').collect();
            if parts.len() >= 2 {
                w = parts[0].trim().parse().unwrap_or(0);
                h = parts[1].trim().parse().unwrap_or(0);
            }
        } else if let Ok(d) = t.parse::<f64>() {
            dur = d;
        }
    }
    if dur > 0.5 {
        Some((w, h, dur))
    } else {
        None
    }
}

fn extract_video_frame_dhash(path: &str, timestamp_secs: f64) -> Option<u64> {
    let ts = format!("{:.2}", timestamp_secs.max(0.1));
    let out = Command::new("ffmpeg.exe")
        .args([
            "-ss",
            &ts,
            "-i",
            path,
            "-frames:v",
            "1",
            "-vf",
            "scale=9:8,format=gray",
            "-f",
            "rawvideo",
            "-loglevel",
            "error",
            "pipe:1",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.len() < 72 {
        return None;
    }
    Some(compute_dhash_from_9x8(&out.stdout[..72]))
}

fn fingerprint_videos(
    files: &[RawFileRec],
    exact_map: &HashMap<String, String>,
) -> Vec<VideoFingerprint> {
    let vids: Vec<&RawFileRec> = files
        .iter()
        .filter(|f| is_hashable_video(&f.ext) && f.size_bytes >= 50_000)
        .take(2_000)
        .collect();

    let queue = Mutex::new(vids);
    let out: Mutex<Vec<VideoFingerprint>> = Mutex::new(Vec::new());

    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| loop {
                let item = {
                    let mut q = queue.lock().unwrap();
                    q.pop()
                };
                let Some(rec) = item else {
                    break;
                };
                let Some((w, h, dur)) = probe_video_meta(&rec.path) else {
                    continue;
                };
                let f1 = extract_video_frame_dhash(&rec.path, dur * 0.20);
                let f2 = extract_video_frame_dhash(&rec.path, dur * 0.50);
                let f3 = extract_video_frame_dhash(&rec.path, dur * 0.80);
                let (Some(h1), Some(h2), Some(h3)) = (f1, f2, f3) else {
                    continue;
                };
                out.lock().unwrap().push(VideoFingerprint {
                    rec: rec.clone(),
                    width: w,
                    height: h,
                    duration_secs: dur,
                    frames: [h1, h2, h3],
                    exact_hash: exact_map.get(&rec.path).cloned(),
                });
            });
        }
    });

    out.into_inner().unwrap()
}

pub fn cluster_similar_videos(fps: &[VideoFingerprint], min_similarity_pct: u8) -> Vec<DuplicateGroup> {
    let n = fps.len();
    if n < 2 {
        return Vec::new();
    }

    let max_dist: u32 = (((100u32.saturating_sub(min_similarity_pct as u32)) * 192) + 50) / 100;
    let mut dsu = DisjointSet::new(n);
    let mut best_sim: HashMap<usize, u8> = HashMap::new();

    for i in 0..n {
        let a = &fps[i];
        for j in (i + 1)..n {
            let b = &fps[j];
            let dur_tol = (a.duration_secs * 0.06).max(3.5);
            if (a.duration_secs - b.duration_secs).abs() > dur_tol {
                continue;
            }
            let dist = (a.frames[0] ^ b.frames[0]).count_ones()
                + (a.frames[1] ^ b.frames[1]).count_ones()
                + (a.frames[2] ^ b.frames[2]).count_ones();
            if dist <= max_dist {
                let sim = (100.0 - (dist as f64 / 192.0) * 100.0).round() as u8;
                dsu.union(i, j);
                best_sim.entry(i).and_modify(|v| *v = (*v).max(sim)).or_insert(sim);
                best_sim.entry(j).and_modify(|v| *v = (*v).max(sim)).or_insert(sim);
            }
        }
    }

    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let root = dsu.find(i);
        clusters.entry(root).or_default().push(i);
    }

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    for (idx, idxs) in clusters.into_values().filter(|v| v.len() >= 2).enumerate() {
        let mut members: Vec<&VideoFingerprint> = idxs.iter().map(|&i| &fps[i]).collect();

        let first_h = members[0].exact_hash.as_deref();
        if first_h.is_some() && members.iter().all(|m| m.exact_hash.as_deref() == first_h) {
            continue;
        }

        members.sort_by(|a, b| {
            let pa = (a.width as u64) * (a.height as u64);
            let pb = (b.width as u64) * (b.height as u64);
            pb.cmp(&pa).then(b.rec.size_bytes.cmp(&a.rec.size_bytes))
        });

        let best = members[0];
        let wasted_bytes: u64 = members.iter().skip(1).map(|m| m.rec.size_bytes).sum();
        let sim_pct = idxs
            .iter()
            .filter_map(|i| best_sim.get(i).copied())
            .min()
            .unwrap_or(min_similarity_pct);

        let items: Vec<ScannedFileItem> = members
            .iter()
            .enumerate()
            .map(|(i, m)| ScannedFileItem {
                path: m.rec.path.clone(),
                name: m.rec.name.clone(),
                ext: m.rec.ext.clone(),
                category: m.rec.category.clone(),
                size_bytes: m.rec.size_bytes,
                modified_year: m.rec.modified_year,
                modified_secs: m.rec.modified_secs,
                width: Some(m.width),
                height: Some(m.height),
                duration_secs: Some((m.duration_secs * 10.0).round() / 10.0),
                sha256_short: m.exact_hash.as_ref().map(|h| h[..10.min(h.len())].to_string()),
                is_best: i == 0,
                quality_note: if i == 0 {
                    format!("Mejor calidad ({}×{})", m.width, m.height)
                } else {
                    format!("Copia/recompresión ({}×{})", m.width, m.height)
                },
            })
            .collect();

        groups.push(DuplicateGroup {
            id: format!("vid-{}", idx + 1),
            kind: "video".to_string(),
            similarity_pct: sim_pct,
            wasted_bytes,
            summary: format!("{} videos similares (~{:.0} s)", items.len(), best.duration_secs),
            is_variant: false,
            local_delta: None,
            items,
        });
    }

    groups.sort_by(|a, b| b.wasted_bytes.cmp(&a.wasted_bytes));
    groups
}

// ============================================================================
// LEVEL 4: ORGANIZER PREVIEW (100% READ-ONLY CLASSIFICATION MAP)
// ============================================================================

fn build_organizer_summary(
    files: &[RawFileRec],
    img_fps: &[ImageFingerprint],
) -> OrganizerSummary {
    let mut cat_map: HashMap<String, (usize, u64)> = HashMap::new();
    let mut year_map: HashMap<String, (usize, u64)> = HashMap::new();
    let mut ext_map: HashMap<String, (usize, u64)> = HashMap::new();

    for f in files {
        let e = cat_map.entry(f.category.clone()).or_insert((0, 0));
        e.0 += 1;
        e.1 += f.size_bytes;

        let yr = if f.modified_year > 0 {
            f.modified_year.to_string()
        } else {
            "Sin fecha".to_string()
        };
        let ey = year_map.entry(yr).or_insert((0, 0));
        ey.0 += 1;
        ey.1 += f.size_bytes;

        let ext_label = if f.ext.is_empty() {
            "sin extensión".to_string()
        } else {
            format!(".{}", f.ext)
        };
        let ee = ext_map.entry(ext_label).or_insert((0, 0));
        ee.0 += 1;
        ee.1 += f.size_bytes;
    }

    let mut res_map: HashMap<&'static str, (usize, u64)> = HashMap::new();
    let mut dims_by_path: HashMap<&str, (u32, u32)> = HashMap::new();
    for img in img_fps {
        dims_by_path.insert(&img.rec.path, (img.width, img.height));
        let max_side = img.width.max(img.height);
        let bucket = if max_side >= 3840 {
            "4K o superior (>= 3840 px)"
        } else if max_side >= 2000 {
            "2K / QHD (2000 a 3839 px)"
        } else if max_side >= 1080 {
            "Full HD (1080 a 1999 px)"
        } else if max_side >= 720 {
            "HD (720 a 1079 px)"
        } else {
            "Pequeñas (< 720 px)"
        };
        let er = res_map.entry(bucket).or_insert((0, 0));
        er.0 += 1;
        er.1 += img.rec.size_bytes;
    }

    let to_sorted_buckets = |m: HashMap<String, (usize, u64)>| -> Vec<BucketStat> {
        let mut v: Vec<BucketStat> = m
            .into_iter()
            .map(|(label, (count, total_bytes))| BucketStat {
                label,
                count,
                total_bytes,
            })
            .collect();
        v.sort_by(|a, b| b.total_bytes.cmp(&a.total_bytes));
        v
    };

    let mut by_resolution: Vec<BucketStat> = res_map
        .into_iter()
        .map(|(label, (count, total_bytes))| BucketStat {
            label: label.to_string(),
            count,
            total_bytes,
        })
        .collect();
    by_resolution.sort_by(|a, b| b.count.cmp(&a.count));

    let mut by_ext = to_sorted_buckets(ext_map);
    by_ext.truncate(12);

    let mut by_year = to_sorted_buckets(year_map);
    by_year.sort_by(|a, b| b.label.cmp(&a.label));

    let mut sorted_files: Vec<&RawFileRec> = files.iter().collect();
    sorted_files.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    let sample_files: Vec<ScannedFileItem> = sorted_files
        .into_iter()
        .take(120)
        .map(|r| {
            let dims = dims_by_path.get(r.path.as_str()).copied();
            ScannedFileItem {
                path: r.path.clone(),
                name: r.name.clone(),
                ext: r.ext.clone(),
                category: r.category.clone(),
                size_bytes: r.size_bytes,
                modified_year: r.modified_year,
                modified_secs: r.modified_secs,
                width: dims.map(|d| d.0),
                height: dims.map(|d| d.1),
                duration_secs: None,
                sha256_short: None,
                is_best: false,
                quality_note: format!("Carpeta sugerida: {}/{}", r.category, r.modified_year),
            }
        })
        .collect();

    OrganizerSummary {
        by_category: to_sorted_buckets(cat_map),
        by_resolution,
        by_year,
        by_ext,
        sample_files,
    }
}

// ============================================================================
// MAIN SCAN ENTRYPOINT (100% READ-ONLY)
// ============================================================================

pub fn run_full_scan(
    folder: &str,
    include_videos: bool,
) -> Result<ScanMemory, String> {
    let trimmed = folder.trim();
    let root = PathBuf::from(trimmed);
    if !root.is_absolute() || !root.exists() || !root.is_dir() {
        return Err("La carpeta seleccionada no existe".to_string());
    }

    let start = Instant::now();
    let files = collect_files(&root, 150_000);
    let total_files = files.len();
    let total_bytes: u64 = files.iter().map(|f| f.size_bytes).sum();

    let (exact_groups, exact_map) = find_exact_duplicates(&files);
    let image_fps = fingerprint_images(&files, &exact_map);
    let ffmpeg_ok = has_ffmpeg();
    let video_fps = if include_videos && ffmpeg_ok {
        fingerprint_videos(&files, &exact_map)
    } else {
        Vec::new()
    };

    let organizer = build_organizer_summary(&files, &image_fps);

    Ok(ScanMemory {
        folder: root.to_string_lossy().to_string(),
        scan_ms: start.elapsed().as_millis() as u64,
        total_files,
        total_bytes,
        ffmpeg_available: ffmpeg_ok,
        exact_groups,
        image_fps,
        video_fps,
        organizer,
        thumb_cache: HashMap::new(),
    })
}

// ============================================================================
// ON-DEMAND LOCAL THUMBNAILS (BASE64 DATA URI, ZERO NETWORK)
// ============================================================================

pub fn generate_thumbnail_data_uri(path: &str) -> Result<String, String> {
    let p = Path::new(path);
    if !p.is_file() {
        return Err("Archivo no encontrado".to_string());
    }
    let ext = p
        .extension()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if is_hashable_image(&ext) {
        let img = image::open(p).map_err(|e| e.to_string())?;
        let thumb = img.thumbnail(260, 260);
        let mut buf = Cursor::new(Vec::new());
        thumb
            .write_to(&mut buf, image::ImageFormat::Jpeg)
            .map_err(|e| e.to_string())?;
        return Ok(format!("data:image/jpeg;base64,{}", B64.encode(buf.into_inner())));
    }

    if is_hashable_video(&ext) {
        let out = Command::new("ffmpeg.exe")
            .args([
                "-ss",
                "2",
                "-i",
                path,
                "-frames:v",
                "1",
                "-vf",
                "scale=260:-2",
                "-f",
                "image2pipe",
                "-vcodec",
                "mjpeg",
                "-loglevel",
                "error",
                "pipe:1",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() && !out.stdout.is_empty() {
            return Ok(format!("data:image/jpeg;base64,{}", B64.encode(&out.stdout)));
        }
    }

    Err("Sin vista previa disponible".to_string())
}

// ============================================================================
// NATIVE WINDOWS FOLDER PICKER & EXPLORER REVEAL (READ-ONLY)
// ============================================================================

pub fn pick_folder_dialog(initial: &str) -> Result<Option<String>, String> {
    let escaped = initial.replace('\'', "''");
    let script = format!(
        r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.FolderBrowserDialog
$dlg.Description = 'Selecciona la carpeta a analizar (modo solo lectura)'
$dlg.UseDescriptionForTitle = $true
if (Test-Path '{0}') {{ $dlg.SelectedPath = '{0}' }}
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$res = $dlg.ShowDialog($owner)
$owner.Dispose()
if ($res -eq [System.Windows.Forms.DialogResult]::OK) {{
  Write-Output $dlg.SelectedPath
}}
"#,
        escaped
    );

    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-STA", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;

    let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if chosen.is_empty() {
        Ok(None)
    } else {
        Ok(Some(chosen))
    }
}

pub fn reveal_in_explorer(path: &str) -> Result<String, String> {
    let clean = path.trim();
    let p = Path::new(clean);
    if !p.is_absolute() || !p.exists() {
        return Err("La ruta ya no existe".to_string());
    }
    if p.is_file() {
        // CRITICAL: explorer.exe requires /select,"C:\path with spaces\file.jpg" via raw_arg!
        Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", clean))
            .spawn()
            .map_err(|e| e.to_string())?;
    } else {
        Command::new("explorer.exe")
            .arg(clean)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok("Abierto en Explorador".to_string())
}

// ============================================================================
// CONFIG PERSISTENCE (%APPDATA%\duplicate-deck\config.json)
// ============================================================================

fn config_path() -> PathBuf {
    let appdata = env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(appdata).join("duplicate-deck").join("config.json")
}

pub fn load_config() -> AppConfig {
    let path = config_path();
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(cfg) = serde_json::from_str::<AppConfig>(&text) {
            return cfg;
        }
    }
    let def = AppConfig::default();
    let _ = save_config(&def);
    def
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())
}
