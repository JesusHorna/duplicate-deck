# Duplicate Deck

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Stack: Rust + Tauri v2](https://img.shields.io/badge/Stack-Rust_%2B_Tauri_v2-orange.svg)](#compilar-desde-el-código-fuente)
[![Privacy: 100% Offline](https://img.shields.io/badge/Privacy-100%25_Offline-2ea44f.svg)](#privacidad)

Comparador local de archivos duplicados en **Rust + Tauri v2** (sin LLM, sin GPU y 100% offline) diseñado para detectar tanto copias **100% idénticas** como la **misma imagen en distinta resolución o formato** (por ejemplo `720p JPG` vs `4K PNG`), distinguir secuencias de una misma escena y limpiar lotes de forma segura enviando únicamente a la **Papelera de reciclaje**.

## Cómo funciona (Embudo de 3 niveles + Filtro de 64 zonas)

1. **Exactos (100% — Cualquier archivo):** agrupa por tamaño exacto al byte → hash parcial de 32 KB (inicio + fin) → **SHA-256 completo** en paralelo. Ignora nombres: atrapa `foto1.jpg` y `0a981sdfd.jpg` al instante.
2. **Imágenes similares (`dHash` + `aHash` 128 bits + Verificador Local de 64 zonas):**
   - Invariante a resolución y formato (`720p` vs `4K`, `.jpg` vs `.png`/`.webp`).
   - **Etapa 2 anti-secuencias:** divide cada imagen en **64 bloques locales (`32×32` RGB en cuadrícula `8×8`)** y calcula el pico de cambio localizado (`Δ`), separando **duplicados reales** de **variantes/secuencias de una misma escena**.
   - **Calibración en vivo:** deslizador de sensibilidad (`80%–98%`) y casilla `Ocultar variantes de escena` que re-agrupan en milisegundos desde memoria sin volver a leer el disco.
   - Marca automáticamente la versión de **`✓ Mejor calidad`** (resolución + formato sin pérdida + peso).
3. **Videos similares (opcional vía `ffmpeg` / `ffprobe` local):** extrae 3 fotogramas crudos en memoria al 20%, 50% y 80% de la duración (sin archivos temporales) y compara huellas visuales + duración.
4. **Preview de biblioteca:** resumen visual por categoría, resolución (`4K+`, `2K`, `1080p`, `720p`), año y extensiones.
5. **Selección múltiple + Papelera segura (`trash`):** marca por archivo, por grupo o toda la pestaña dejando siempre protegidas las **`✓ Mejor calidad`**, envía solo a la Papelera del sistema (Windows Recycle Bin / Linux Freedesktop Trash) y actualiza la lista al instante sin re-escanear.

## Privacidad

- **100% offline y agnóstico del contenido:** tus archivos nunca salen de tu PC.
- Nunca borra permanentemente: solo envía a la Papelera archivos verificados dentro de la carpeta escaneada.

## Compilar desde el código fuente

### Windows 11
```bash
npm install
npm run build
cd src-tauri
cargo build --release
```

### Linux / CachyOS (Arch)
```bash
sudo pacman -S webkit2gtk-4.1 base-devel openssl librsvg ffmpeg
npm install
npm run build
cd src-tauri
cargo build --release
```

## Parte de la Deck Suite

| App | Descripción |
|---|---|
| **Universe Switcher** | Sincronizador de temas de escritorio, VS Code, Terminal y Wallpaper Engine |
| **EcoWatt Tracker** | Monitor local de consumo eléctrico en Watts y Soles (`S/`) con tributo RTX 2080 SUPER FE |
| **Homelab Deck** | Dashboard local con alma Balatro para discos, Zima, Syncthing, ZeroTier/VPN y Mazo de Apps |
| **Duplicate Deck** | Comparador de duplicados exactos (SHA-256), visuales (`720p vs 4K`), videos y Papelera segura |
| **Merge Deck** | Organizador y fusionador seguro (0 borrado, Dry-Run, separación de notas de voz y Undo total) |
| **Music Deck** | Reproductor local Hi-Fi (Rust `symphonia`+`cpal`), EQ 10 bandas, Modo DJ DSP, letras `.lrc` y Wrapped privado |

## Contribuciones

¿Encontraste un bug o tienes una idea para mejorarlo? Los **Issues** y **Pull Requests** son siempre bienvenidos.

## Licencia

Distribuido bajo la licencia **[GNU General Public License v3.0](LICENSE)** (`GPL-3.0-or-later`).  
Copyright (c) 2026 JHT (DJCUCARACHA).


