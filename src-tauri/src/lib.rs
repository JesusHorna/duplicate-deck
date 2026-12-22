mod analyzer;

use analyzer::{
    generate_thumbnail_data_uri, has_ffmpeg, load_config, pick_folder_dialog, reveal_in_explorer,
    run_full_scan, save_config, send_paths_to_trash, AppConfig, ScanMemory, ScanReport,
    TrashResult,
};
use std::sync::{Arc, Mutex};
use tauri::State;

struct SharedState {
    config: Arc<Mutex<AppConfig>>,
    memory: Arc<Mutex<ScanMemory>>,
}

#[tauri::command]
async fn get_config(state: State<'_, SharedState>) -> Result<AppConfig, String> {
    let guard = state.config.lock().map_err(|e| e.to_string())?;
    Ok(guard.clone())
}

#[tauri::command]
async fn check_capabilities() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(has_ffmpeg)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_theme(
    state: State<'_, SharedState>,
    theme: String,
    crt_scanlines: Option<bool>,
) -> Result<AppConfig, String> {
    let allowed = ["balatro", "tsushima", "dune", "pandemonium"];
    if !allowed.contains(&theme.as_str()) {
        return Err("Tema no válido".to_string());
    }
    let config_arc = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut cfg = config_arc.lock().map_err(|e| e.to_string())?;
        cfg.theme = theme;
        if let Some(crt) = crt_scanlines {
            cfg.crt_scanlines = crt;
        }
        save_config(&cfg)?;
        Ok(cfg.clone())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn pick_folder(state: State<'_, SharedState>) -> Result<Option<String>, String> {
    let initial = state
        .config
        .lock()
        .map_err(|e| e.to_string())?
        .last_folder
        .clone();

    tauri::async_runtime::spawn_blocking(move || pick_folder_dialog(&initial))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn scan_folder(
    state: State<'_, SharedState>,
    folder: String,
    similarity_pct: u8,
    include_videos: bool,
    hide_variants: Option<bool>,
) -> Result<ScanReport, String> {
    let mem_arc = state.memory.clone();
    let cfg_arc = state.config.clone();
    let folder_clean = folder.trim().to_string();
    let hide_v = hide_variants.unwrap_or(true);

    tauri::async_runtime::spawn_blocking(move || {
        let mem = run_full_scan(&folder_clean, include_videos)?;
        let report = mem.build_report(similarity_pct, hide_v);

        if let Ok(mut guard) = mem_arc.lock() {
            *guard = mem;
        }
        if let Ok(mut cfg) = cfg_arc.lock() {
            cfg.last_folder = folder_clean;
            cfg.similarity_pct = similarity_pct;
            cfg.include_videos = include_videos;
            cfg.hide_variants = hide_v;
            let _ = save_config(&cfg);
        }
        Ok(report)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn recluster_visual(
    state: State<'_, SharedState>,
    similarity_pct: u8,
    hide_variants: Option<bool>,
) -> Result<ScanReport, String> {
    let mem_arc = state.memory.clone();
    let cfg_arc = state.config.clone();

    tauri::async_runtime::spawn_blocking(move || {
        let hide_v = if let Ok(mut cfg) = cfg_arc.lock() {
            cfg.similarity_pct = similarity_pct;
            if let Some(hv) = hide_variants {
                cfg.hide_variants = hv;
            }
            let _ = save_config(&cfg);
            cfg.hide_variants
        } else {
            hide_variants.unwrap_or(true)
        };
        let guard = mem_arc.lock().map_err(|e| e.to_string())?;
        if guard.folder.is_empty() {
            return Err("Primero escanea una carpeta".to_string());
        }
        Ok(guard.build_report(similarity_pct, hide_v))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_thumbnail(state: State<'_, SharedState>, path: String) -> Result<String, String> {
    let mem_arc = state.memory.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Ok(guard) = mem_arc.lock() {
            if let Some(hit) = guard.thumb_cache.get(&path) {
                return Ok(hit.clone());
            }
        }
        let data_uri = generate_thumbnail_data_uri(&path)?;
        if let Ok(mut guard) = mem_arc.lock() {
            if guard.thumb_cache.len() > 260 {
                guard.thumb_cache.clear();
            }
            guard.thumb_cache.insert(path, data_uri.clone());
        }
        Ok(data_uri)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn trash_selected(
    state: State<'_, SharedState>,
    paths: Vec<String>,
    similarity_pct: u8,
    hide_variants: bool,
) -> Result<TrashResult, String> {
    let mem_arc = state.memory.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = mem_arc.lock().map_err(|e| e.to_string())?;
        send_paths_to_trash(&mut guard, &paths, similarity_pct, hide_variants)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn reveal_path(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || reveal_in_explorer(&path))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let cfg = load_config();
    let shared = SharedState {
        config: Arc::new(Mutex::new(cfg)),
        memory: Arc::new(Mutex::new(ScanMemory::empty())),
    };

    tauri::Builder::default()
        .manage(shared)
        .invoke_handler(tauri::generate_handler![
            get_config,
            check_capabilities,
            set_theme,
            pick_folder,
            scan_folder,
            recluster_visual,
            get_thumbnail,
            trash_selected,
            reveal_path
        ])
        .run(tauri::generate_context!())
        .expect("error while running Duplicate Deck");
}
