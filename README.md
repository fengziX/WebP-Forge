# WebP Forge

**A focused, benchmark-tuned batch WebP compressor for Windows.**

Add folders or files, pick an output folder, press **Start** — WebP Forge shrinks your image library with fixed, sensible settings, never touches your originals, and stays out of your way while it works.

> 中文说明见文末 [中文简介](#中文简介)。界面目前为中文。

---

## Features

- **Folders or files, multi-select** — pick several folders at once in the native Windows dialog (Ctrl/Shift), or select many files; folders keep their original directory structure in the output.
- **Two compression presets** — a **压缩预设 (Compression preset)** selector next to the output options:
  - **标准压缩 (Standard, default)** — JPG `q82 -m 6 -sharp_yuv` for original photo/image libraries, best compression ratio.
  - **温和二压 (Gentle 2nd-pass)** — JPG `q88 -m 6 -sharp_yuv`, intended for JPGs that were *already manually compressed* to avoid heavy generational quality loss on a second lossy encode (output is somewhat larger than Standard).
  - PNG (`q85` + near-lossless fallback), lossless GIF, BMP, non-image copying and "copy original if WebP isn't smaller" are identical across both presets. The selected preset is saved in `session.json` and restored on next launch (fresh default is always **标准压缩**). Note: resume skips unchanged existing outputs — to re-encode with a different preset, use a fresh/empty output folder.
- **CBZ comic packaging output (optional — off by default)** — tick **输出成 CBZ（每个漫画目录打一本，Store 仅存储、不再二次压缩）**:
  - Every folder in the output tree that **directly contains images** is packed into one `.cbz` named after that folder, placed at its corresponding location in the output tree (e.g. `<out>\ComicSeries\Chapter01.cbz`). Folders with only non-image files are still mirrored by plain copy, not turned into empty CBZs.
  - **ZIP Store only (`ZIP_STORED`)** — WebP is already compressed, so no deflate pass is wasted. Entries are stored **flat** (no inner folders), sorted by filename: converted `.webp` results (or original-image copies when WebP wouldn't shrink) plus the folder's non-image files (notes etc.); marker files are never put inside the CBZ.
  - After the CBZ passes full CRC verification, intermediate scattered files produced by this run are cleaned up so only **`<name>.cbz` + `<name>.已压缩.txt`** remain beside each other (the human- and machine-readable completion marker). If the folder contains other unrelated user files, it is kept rather than force-deleted.
  - **Resume & repair** — on re-run the app verifies each existing `.cbz` (all entries Store, `testzip` CRC check, source file manifest digest). Valid chapters are skipped; only chapters with added/removed/changed source images or a corrupted `.cbz` are re-packed.
  - `任务完成说明.txt` is written at the root of the output folder after every run.
- **Compressed-folder marker (non-CBZ mode)** — when CBZ mode is off, every folder in the output tree that directly contains images gets a human-readable **`已压缩.txt`** (UTF-8 with BOM) once all of its images are processed and verified, with an embedded manifest digest checked and refreshed on re-runs. A brief **`任务完成说明.txt`** is written in the output root after every run.
- **Fixed presets tuned on real data** (200-image benchmark):

  | Input | Standard (标准压缩) | Gentle 2nd-pass (温和二压) |
  |---|---|---|
  | JPG / JPEG / TIFF | `cwebp -q 82 -m 6 -sharp_yuv`, metadata stripped | `cwebp -q 88 -m 6 -sharp_yuv`, metadata stripped |
  | PNG | `cwebp -q 85`; if output > 30% of original, also try `-near_lossless 60` and keep smaller | Same |
  | GIF | `gif2webp` **lossless** `-min_size` (timing/loop preserved, duplicate frames merged) | Same |
  | BMP | Decoded via Pillow to PNG, then PNG preset | Same |
  | Result wouldn't get smaller | Original copied as-is (same name/extension, ` (2)` on conflict) | Same |
  | Anything else (incl. `.webp`) | Copied as-is byte-for-byte | Same |

- **Safe by default** — originals are never modified or deleted; name collisions are resolved with ` (2)`.
- **Fast without freezing your PC** — parallel encoder processes (default: CPU threads − 2, adjustable 1–N), all at *below-normal* priority.
- **Cancel + resume, with saved progress** — session and progress saved automatically (`%LOCALAPPDATA%\WebPForge\session.json`); reopen and press **Start** to continue.
- **Single-file exe, no install, no network** — encoders bundled inside one ~30 MB executable.

---

## Download & use

1. Download **`WebP-Forge-v1.3.exe`** from [Releases](https://github.com/fengziX/WebP-Forge/releases/latest).
2. Double-click it (Windows 10/11, 64-bit). First launch unpacks in ~1–3 seconds.
   The exe is unsigned — on SmartScreen choose **More info → Run anyway**.
3. Add folders/files → choose an output folder → pick **压缩预设** (standard for fresh libraries, 温和二压 for already-compressed JPGs) → optionally tick **输出成 CBZ** → **Start**.

---

## Command line (optional)

The bundled CLI (`convert_to_webp.py`) keeps its own flags (its default JPG quality remains 82; CBZ output is a GUI feature):

```powershell
python convert_to_webp.py --src "D:\pictures" --out "D:\pictures_webp" --workers 12
```

## Run from source

Requires **Python 3.10+** on Windows x64.

```powershell
pip install pillow customtkinter
python scripts/fetch_tools.py
python webp_gui.py
```

## Build the single exe

```powershell
pip install pyinstaller pillow customtkinter
python scripts/fetch_tools.py
pyinstaller --noconfirm --clean --onefile --windowed --name "WebP-Forge" --icon app_icon.ico ^
  --collect-all customtkinter --add-data "tools;tools" --add-data "app_icon.ico;." ^
  --hidden-import PIL.Image --hidden-import PIL.PngImagePlugin webp_gui.py
```

## Project layout

```
webp_gui.py             Windows GUI (CustomTkinter, Chinese UI)
convert_to_webp.py      converter core + CLI (cwebp / gif2webp / Pillow for BMP)
win_folder_dialog.py    native multi-select folder dialog (Windows COM, pure ctypes)
scripts/fetch_tools.py  downloads official cwebp.exe / gif2webp.exe into tools/
app_icon.ico            application icon
LICENSE                 MIT
```

`tools/` is created by `fetch_tools.py` and ignored by git.

---

## Notes & limitations

- External drive missing: saved sources are kept and marked unavailable, with clear drive (`X:\`) prompts.
- Windows 10/11 x64 only; UI text is Chinese.
- EXIF orientation is stripped, not applied. TIFF / 16-bit PNG / multi-page TIFF untested on real libraries.
- Switching presets or toggling CBZ on an already-populated output folder does not delete old outputs from the other mode; use a clean output folder when switching output format.
- Third-party components: [libwebp](https://developers.google.com/speed/webp/) (`cwebp`, `gif2webp`; BSD-3-Clause), CustomTkinter (MIT), Pillow (HPND), PyInstaller bootloader (GPL-2.0 with bundling exception).

## License

[MIT](LICENSE)

---

## Versioning

Since v1.3 the project uses a four-part counter (trailing .0 omitted): major update +1 in part 2 (1.3 → 1.4), minor update +1 in part 3 (1.3 → 1.3.1, resets part 4), patch/fix +1 in part 4 (1.3 → 1.3.0.1). Historical releases were renumbered onto this scale (old tags/Release entries were removed; current release corresponds to former v1.9.0).

## 中文简介

- 从 [Releases](https://github.com/fengziX/WebP-Forge/releases/latest) 下载 `WebP-Forge-v1.3.exe`，双击即用（Windows 10/11 64 位）。
- 固定规则与双预设：**标准压缩**（默认，JPG q82，适合原图）与 **温和二压**（JPG q88，适合以前已手动压缩过的 JPG 减少二次损失），选择自动保存恢复；PNG q85+近无损兜底、GIF 无损、其他格式原样复制、未变小保留原图不变。
- **输出成 CBZ（默认不勾选）**：勾选后每个直接含图片的目录打包成同名 `.cbz`（Store 仅存储不二次压缩，包含本目录图片结果与非图片文件、平铺不套子目录），CRC 校验通过后清理中间散图，只留 `.cbz` 和旁边的 `.已压缩.txt` 标记；断点续传直接核对 CBZ 完整性与源清单，只重打变动或损坏的本。
- 非 CBZ 模式下每个直接含图片的输出目录仍写 `已压缩.txt`；每次运行结束都在输出根目录写 `任务完成说明.txt`。
- 原文件永不修改或删除；子进程低于正常优先级，不卡前台；支持断点续传与会话自动恢复。
