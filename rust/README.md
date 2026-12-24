# WebP Forge — Rust + GPUI 重写版

把「WebP批量压缩工具」（Python / CustomTkinter v1.6.1，原 Windows 单 exe）的功能用
**Rust + GPUI 0.3** 重写：GUI 与命令行同源核心、固定压缩规则、断点续传、会话自动保存、
低优先级多进程、原子落盘、原文件永不修改。

原始需求与行为基线见仓库快照 `../temp_20261223_04/`（`docs/PROJECT.md`、`docs/HANDOVER.md`、
`WebP批量压缩工具/使用说明.txt`、界面预览图等）。

## 构建与运行

```bash
cd /data/rust/webp-forge
cargo build                 # 或 cargo build --release
./target/debug/webp-forge                 # GUI（headless 环境用 ~/.local/bin/gpui-display run）
./target/debug/webp-forge convert --src 源目录 --out 输出目录 [--workers N ...]   # 命令行
```

### 编码器获取

- **Windows**：在仓库根目录运行 `python scripts/fetch_tools.py`（下载官方 libwebp
  Windows x64 包并解出 cwebp.exe / gif2webp.exe 到根目录 `tools/`），再把这两个
  exe 拷到 `rust/tools/`（开发期）或 exe 同目录的 `tools/`（运行期）。
- **Linux**：`apt install webp`（系统 PATH）或沿用本地 `tools/` 内的官方
  Linux x64 静态二进制（libwebp 1.6.0）。
- 程序查找顺序：exe 同目录 `tools/` → 源码目录 `tools/`（开发期）→ `PATH`。
- avifenc（仅 CLI `--gif-mode avif`）不随包提供，需 PATH 中有 libavif 工具。

编码器（与原版同版本 libwebp **1.6.0**，官方 Linux x64 静态二进制，解包自 Google 官方存储）：

```
tools/cwebp      tools/gif2webp      tools/avif/avifenc   tools/lib/*.so（avifenc 运行库）
```

查找顺序：`--cwebp/--gif2webp` 显式指定 → 可执行目录 `tools/` → 源码目录 `tools/`（开发期）→ `PATH`。
自带 avifenc 时自动注入 `tools/lib` 到 `LD_LIBRARY_PATH`。

## 功能对照（与 v1.6.1 一致）

- 固定规则：JPG/JPEG/TIFF `cwebp -q82 -m6 -sharp_yuv -metadata none`；PNG `q85` +
  输出 > 原图 30% 时 `-near_lossless 60 -z 6` 取小；GIF `gif2webp -min_size -m4` 无损；
  BMP 解码为临时 PNG 后走 PNG 规则；其他格式（含已有 .webp）原样复制保持镜像结构；
  压缩后不小于原图则跳过（GUI 记为「跳过（未变小）」并记忆）。
- 同名冲突 `" (2)"` 命名保护；文件夹扫描跳过 `$RECYCLE.BIN` / `System Volume Information`。
- 断点续传：并行 stat 核对（chunk 128）、WebP 头校验、mtime 判断源是否更新、
  「未变小」记忆（size+mtime 匹配直接跳过）、残留隐藏临时文件清理（原版正则等价实现）。
- 会话自动保存/恢复：来源列表（含不可用条目保留）、输出目录、并行数、last_run 进度、
  skipped_larger 记忆；身份（dest+来源）变化才重置记忆。
  路径：`$WEBPFORGE_STATE_DIR` > `$XDG_DATA_HOME/WebPForge` > `~/.local/share/WebPForge`/session.json。
- 调度：压缩进程池默认 CPU-2（1..CPU，上限 16）、大文件优先、子进程 nice +10
  （Linux 等价于 BELOW_NORMAL_PRIORITY_CLASS）；复制 ≤8 线程；取消即 kill 子进程。
- 落盘：隐藏临时文件（`.name.pid.tid.*.tmp.*` / `.part.pid.tid`）→ 校验（RIFF/WEBP、
  ftyp avif/avis）→ 原子 rename；`--replace` 校验成功且更小后删原图。
- GUI：三卡片布局（来源列表 / 输出+并行数 / 执行进度+日志 200 行）、状态/速度/ETA、
  取消确认、掉盘/路径失效明确提示、打开输出文件夹（xdg-open）。
- CLI 参数全量对齐：`--src --out --replace --workers --jpg-quality --png-quality --effort
  --no-sharp-yuv --nl-level --nl-ratio --gif-mode(lossless|mixed|lossy|avif|skip)
  --gif-quality --avif-quality --keep-icc --keep-larger --overwrite --dry-run --limit
  --log --cwebp --gif2webp`；CSV 日志 utf-8-sig BOM、每 20 条 flush、每 25 条进度。

## 与原版（Windows/Python）的差异

| 项 | 原版 | 本重写 |
| --- | --- | --- |
| 平台 | Windows 单 exe | Linux（GPUI wayland/x11） |
| 子进程优先级 | BELOW_NORMAL_PRIORITY_CLASS | nice +10（fork/exec 间设置） |
| 文件夹多选对话框 | COM `IFileOpenDialog` | 应用内懒加载选择器（一次只列一层，大目录不卡）；headless 可测 |
| GIF→AVIF | Pillow + libavif | `avifenc`（libavif 1.0.4）；循环次数为 avifenc 默认（原版为无限循环） |
| BMP 解码 | Pillow | 内置极简解码器（BI_RGB 24/32bit + 8bit 调色板） |
| 会话文件 | `%LOCALAPPDATA%\WebPForge` | XDG 数据目录（见上） |
| 窗口标题/最小尺寸 | Windows 窗口属性 | GPUI 0.3 Linux 未暴露设置接口，保持默认 |

## 测试钩子（仅测试用）

- `WEBPFORGE_AUTORUN=1`：启动后自动点「开始压缩」（headless 端到端验证）。
- `WEBPFORGE_OPEN_PICKER=folders|files|dest`：启动时打开对应选择器（截图验证）。
- `WEBPFORGE_STATE_DIR`：会话目录重定向（原版同名变量）。

## 验证记录（2026-12-24，hp / 10.0.8.22）

- TEST 样本 813 张转换：jpg 631 → 123.3 MB、png 182 → 32.1 MB，与原版审计数字一致；
  0 错误、0 残留临时文件、原文件 1244 个不变；续跑 813 全 skip-exists。
- GIF 无损 / AVIF（avifenc）/ 1x1 GIF / BMP 路径 / 单测 8 个（临时名模式、扩展名分类、
  norm_key、human_size、fmt_secs、gif_mode、walk、prev_skip 记忆）全过。
- GUI headless（sway）截图验证：初始恢复、完成态、续传全跳过、选择器模态。