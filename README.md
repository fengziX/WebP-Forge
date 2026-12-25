# WebP Forge

**A focused, benchmark-tuned batch WebP compressor for Windows.**

Add folders or files, pick an output folder, press **Start** — WebP Forge shrinks your image library with fixed, sensible settings, never touches your originals, and stays out of your way while it works.

> 中文说明见文末 [中文简介](#中文简介)。界面目前为中文。

---

## Features

- **Folders or files, multi-select** — pick several folders at once in the native Windows dialog (Ctrl/Shift), or select many files; folders keep their original directory structure in the output.
- **Compressed-folder marker + run summary (v1.7.0)** — for manga/comic collections (each chapter is a folder of images), every folder in the output tree that directly contains images gets a human-readable **`已压缩.txt`** once all of its images are processed and verified. The file states completion time, WebP count, original-kept count, sizes and savings, plus an embedded machine-checkable manifest digest. On re-runs the software reads and verifies the marker against the source/output manifest (new/changed/removed source images or a tampered marker are detected and refreshed). Directories that fail or are cancelled before completion are not marked (and any stale marker from an older state is removed). A brief **`任务完成说明.txt`** summary is also written in the root of the chosen output folder at the end of every run (including all-done resume runs and cancellations).
- **Fixed presets tuned on real data** (200-image benchmark):

  | Input | What happens |
  |---|---|
  | JPG / JPEG / TIFF | `cwebp -q 82 -m 6 -sharp_yuv`, metadata stripped |
  | PNG | `cwebp -q 85`; if the result is still > 30% of the original (dense screentone/noise), it also tries `-near_lossless 60` and keeps the smaller one |
  | GIF | `gif2webp` **lossless** with `-min_size`: pixel-identical, timing and loop preserved, duplicate frames merged |
  | BMP | Decoded to a temporary PNG, then the PNG preset |
  | JPG / PNG / TIFF / BMP that would get **bigger** as WebP | Compressed result is discarded and the **original file is copied as-is** (same name/extension, `name (2).jpg` on collision) — the output folder stays a complete replacement for the source |
| Anything else (incl. existing `.webp`) | Copied to the output **as-is**, byte for byte — nothing is lost |

- **Safe by default** — originals are never modified or deleted; if an image wouldn't get smaller as WebP, the original is copied to the output as-is (so the output folder is a complete replacement for the source); a name collision (e.g. `a.jpg` + existing `a.webp`) is resolved by naming the converted file `a (2).webp`.
- **Fast without freezing your PC** — parallel encoder processes (default: CPU threads − 2, adjustable 1–N in the app), all running at *below-normal* priority. Idle cores are fully used; foreground apps still win.
- **Cancel + resume, with saved progress** — stop anytime or just close the app: finished outputs are already safely written. Your sources, destination and progress are saved automatically (`%LOCALAPPDATA%\WebPForge\session.json`); reopen the app and just press **Start** to continue. Completed outputs (both `.webp` results and copied originals for images that didn't shrink) are verified in parallel and skipped (~9 s for 80k files on an HDD), stale hidden temp files are cleaned up, and changed sources are reconverted.
- **Single-file exe, no install, no network** — everything (encoders included) is bundled in one ~32 MB executable.

> Note on GPU: WebP encoding via libwebp is CPU-only; there is no GPU encoding path, so the app deliberately uses none. Performance comes from multi-process CPU parallelism.

---

## Download & use

1. Download **`WebP-Forge-v1.7.0.exe`** from [Releases](https://github.com/fengziX/WebP-Forge/releases/latest).
2. Double-click it (Windows 10/11, 64-bit). The first launch takes 1–3 seconds to unpack.
   The exe is unsigned, so SmartScreen may show *"Windows protected your PC"* → **More info → Run anyway**.
3. Add folders/files → choose an output folder → **Start**.

During a run you get a progress bar, speed, ETA and a log. Press **Cancel** at any time; completed files stay valid and the next run resumes automatically. After each run, check `任务完成说明.txt` in the output root, or look for `已压缩.txt` inside each chapter folder.

---

## Command line (optional)

The GUI is built on a single-file CLI with the same defaults:

```powershell
# mirror a folder tree into a separate output folder (originals untouched)
python convert_to_webp.py --src "D:\pictures" --out "D:\pictures_webp" --workers 12

# convert in place: delete the original only after a smaller, valid output is written
python convert_to_webp.py --src "D:\pictures" --replace --workers 12
```

Useful options: `--jpg-quality 85`, `--png-quality 90`, `--effort 4` (faster), `--keep-icc`,
`--gif-mode mixed|lossy|avif|skip` (GIF experiments: `mixed` is lossy WebP, `avif` writes animated AVIF and is much smaller but needs a player that supports it).

---

## Run from source

Requires **Python 3.10+** (tested on 3.12/3.14) on Windows x64.

```powershell
pip install pillow customtkinter
python scripts/fetch_tools.py     # downloads official libwebp 1.6.0 cwebp.exe + gif2webp.exe into tools/
python webp_gui.py
```

`fetch_tools.py` pulls the official Windows x64 zip from Google's libwebp release storage and extracts only the two encoder tools into `tools/`. (They are not committed to this repo.)

## Build the single exe

```powershell
pip install pyinstaller pillow customtkinter
python scripts/fetch_tools.py
pyinstaller --noconfirm --clean --onefile --windowed --name "WebP-Forge" --icon app_icon.ico ^
  --collect-all customtkinter --add-data "tools;tools" --add-data "app_icon.ico;." ^
  --hidden-import PIL.Image --hidden-import PIL.PngImagePlugin webp_gui.py
```

The result is `dist/WebP-Forge.exe`. (The released exe additionally hides unused console windows and runs encoders at below-normal priority, which the source already does.)

---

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

- If an external drive is disconnected or a saved source path is missing, the app keeps the saved task, marks unavailable sources in the list, and tells you exactly which source path or which drive (`X:\`) is missing instead of showing a raw `WinError 3`.
- Windows 10/11 x64 only; the UI text is currently Chinese.
- EXIF orientation is not applied (metadata is stripped) — rotate photos with orientation ≠ 1 beforehand.
- TIFF is routed through cwebp but wasn't present in the test library; 16-bit PNG / multi-page TIFF are untested.
- Upgrading from v1.6.1 or earlier: re-run the same task once — for any images that didn't shrink, the original will be copied to the output folder at that time (source files must still be in place). Upgrading from any earlier version to v1.7.0 also writes `已压缩.txt` markers for already-finished folders on the next run (no recompression needed for outputs that already pass the resume check).
- Third-party components: [libwebp](https://developers.google.com/speed/webp/) (`cwebp`, `gif2webp`; BSD-3-Clause), CustomTkinter (MIT), Pillow (HPND), PyInstaller bootloader (GPL-2.0 with bundling exception). The release exe bundles the libwebp tools; their license terms apply.

## License

[MIT](LICENSE)

---

## 中文简介

- 从 [Releases](https://github.com/fengziX/WebP-Forge/releases/latest) 下载 `WebP-Forge-v1.7.0.exe`，双击即用（Windows 10/11 64 位；首次启动约 1–3 秒解压；未签名，SmartScreen 选「更多信息 → 仍要运行」）。
- 「添加文件夹」支持系统原生多选（Ctrl/Shift）；支持同时添加多个文件。
- 固定规则：JPG/JPEG/TIFF → q82；PNG → q85（有损不划算时自动改用 near-lossless 60 取更小者）；GIF → 无损动图 WebP（保留时长与循环）；BMP → q85；其他格式（含已有 `.webp`）原样复制到输出目录；支持的图片若压缩后反而没变小，则把原图原样复制到输出目录（保持原名/扩展名），不丢图。
- 原文件永不修改；压缩后没变小的原图会被原样复制到输出目录（输出目录可完整替代源目录，压缩完可放心删除待压缩）；同名冲突时原文件保留原名，转换结果自动加 `(2)`。
- **v1.7.0 漫画目录标记与任务说明**：输出树中每个直接含图片的文件夹全部完成并核对后写入 `已压缩.txt`（人可读摘要 + 机器核对清单），重跑可自动核对并随源更新；每次运行结束在输出位置根目录写入 `任务完成说明.txt`。未完成或有失败的目录不写标记。
- 并行进程数可在界面 1–CPU 线程数之间调整（默认 CPU−2，低优先级运行，不卡前台）。
- 「取消压缩」或关窗口都安全，进度自动保存；下次打开会自动恢复上次的来源列表、输出目录与进度，直接点「开始压缩」即可续传（已完成的 .webp 与未变小原图副本都会跳过）。
- 想用源码运行：`pip install pillow customtkinter` → `python scripts/fetch_tools.py` → `python webp_gui.py`。
