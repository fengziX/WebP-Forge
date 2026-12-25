# -*- coding: utf-8 -*-
"""WebP 批量压缩工具（GUI） v1.7.0

功能：添加文件夹（系统原生对话框，可多选）/ 添加文件（可多选）→ 选择输出文件夹 → 开始压缩（无预览）。
固定压缩规则（与 convert_to_webp.py 默认值一致）：
  JPG/JPEG/TIFF : cwebp -q 82 -m 6 -sharp_yuv -metadata none
  PNG           : cwebp -q 85 -m 6 -sharp_yuv -metadata none；若输出 > 原图 30% 再用 near-lossless 60 取较小者
  GIF           : gif2webp 无损 -min_size -m 4（保留时长与循环）
  BMP           : Pillow 解码为临时 PNG 后走 PNG 流程（q85）
  非支持格式（含已有 .webp 与其他任意文件）：不压缩，原样复制一份到输出目录（保持镜像结构）。
  输出不比原文件小则自动跳过压缩，并把原文件原样复制到输出目录（保留原文件名/扩展名）；
  原文件永不修改/删除。这样输出目录可直接替代源目录（压缩完成后可安全删除源目录）。
  断点续传/进度保存：同一输出目录再次开始时会跳过已存在且完整的输出（按修改时间判断是否过期），
            并自动清理上次中断遗留的隐藏临时文件；已变化的源文件会重新处理。
            会话与进度自动保存到 %LOCALAPPDATA%\\WebPForge\\session.json，重开程序自动恢复
            上次的来源列表、输出目录、并行数与进度统计。续传核对采用并行 stat：压缩输出（.webp）
            或“未变小而原样复制的原图”存在且完整时跳过，并在界面显示核对进度。
  v1.6.1: 磁盘未连接/路径失效时给出明确提示；自动恢复会话时保留暂不可访问的来源条目，
          避免外接盘临时离线导致已保存的任务配置被清空。
  v1.6.2: 压缩后没变小的图片不再丢弃——原图原样复制到输出目录（同名同扩展名），
          输出目录成为源目录的完整替代，可放心删除源目录。
  v1.7.0: 漫画目录完成标记与任务完成说明——输出树中每个直接含图片的文件夹全部完成
          且无失败后，写入 UTF-8(含BOM) 的「已压缩.txt」（人可读摘要 + 文件清单指纹）；
          重跑时软件读取标记并核对文件清单，源有增删改动则自动更新。每次任务结束在
          输出位置根目录写入「任务完成说明.txt」。取消或未完整完成的目录不写标记。
性能策略：并行进程数可在界面调整（1..CPU 逻辑线程，默认 CPU线程-2，上限 16）；
        所有编码子进程以“低于正常”优先级运行（BELOW_NORMAL_PRIORITY_CLASS），
        空闲时可吃满 CPU，有前台程序时自动让路，不会把整机拖死。
"""
import concurrent.futures as cf
import hashlib
import json
import os
import re
import stat
import shutil
import sys
import threading
import time
from types import SimpleNamespace

import customtkinter as ctk
from tkinter import filedialog, messagebox

APP_DIR = os.path.dirname(os.path.abspath(sys.executable)) if getattr(sys, "frozen", False) else os.path.dirname(os.path.abspath(__file__))
RES_DIR = getattr(sys, "_MEIPASS", APP_DIR)
if APP_DIR not in sys.path:
    sys.path.insert(0, APP_DIR)

import ctypes

import convert_to_webp as core  # noqa: E402

try:
    from win_folder_dialog import pick_folders_native
except Exception:  # noqa
    pick_folders_native = None

# ---------- 主题（Windows 11 Fluent 浅色） ----------
BG = "#F3F3F3"
CARD = "#FFFFFF"
ACCENT = "#0067C0"
ACCENT_HOVER = "#005AAB"
TEXT = "#1A1A1A"
SUB = "#6B6B6B"
LINE = "#E5E5E5"
SOFT = "#F7F9FB"
WARN = "#C2571A"
FONT_FAMILY = "Microsoft YaHei UI"
FIXED_RULE_TEXT = "JPG q82 · PNG q85(+近无损兜底) · GIF 无损 · BMP q85 · 其他格式原样复制"
CPU_THREADS = os.cpu_count() or 4
DEFAULT_WORKERS = max(1, min(16, CPU_THREADS - 2))
MAX_WORKERS = max(1, CPU_THREADS)
APP_VERSION = "1.7.0"
MARKER_FILENAME = "已压缩.txt"
TASK_REPORT_FILENAME = "任务完成说明.txt"
_MARKER_BEGIN = "[WEBPFORGE-MARKER-V1]"
_MARKER_END = "[/WEBPFORGE-MARKER-V1]"


def find_tool(name):
    dirs = [os.path.join(RES_DIR, "tools"), os.path.join(APP_DIR, "tools"), os.path.join(APP_DIR, "work", "bin")]
    return core.find_exe(None, name, dirs)


def human_size(n):
    if n >= 1073741824:
        return f"{n / 1073741824:.2f} GB"
    if n >= 1048576:
        return f"{n / 1048576:.1f} MB"
    if n >= 1024:
        return f"{n / 1024:.0f} KB"
    return f"{int(n)} B"


def fmt_secs(s):
    s = int(max(0, s))
    if s < 60:
        return f"{s}s"
    if s < 3600:
        return f"{s // 60}分{s % 60}秒"
    return f"{s // 3600}时{(s % 3600) // 60}分"


_TEMP_RE = re.compile(
    r"^(?:\..+\.\d+\.\d+\.(?:lossy\.tmp|nl\.tmp|gif\.tmp|bmp\.tmp)\.(?:webp|avif)"
    r"|\..+\.\d+\.\d+\.src\.png"
    r"|.+\.part\.\d+\.\d+)$"
)


def cleanup_stale_temps(dirs):
    """删除上次异常中断遗留的隐藏临时文件（只匹配本工具生成的文件名模式）。"""
    removed = 0
    for d in dirs:
        try:
            with os.scandir(d) as it:
                for e in it:
                    try:
                        if e.is_file() and _TEMP_RE.match(e.name):
                            os.remove(e.path)
                            removed += 1
                    except OSError:
                        pass
        except OSError:
            pass
    return removed


STATE_VERSION = 1


def _state_dir():
    d = os.environ.get("WEBPFORGE_STATE_DIR")
    if not d:
        base = os.environ.get("LOCALAPPDATA") or os.path.join(os.path.expanduser("~"), "AppData", "Local")
        d = os.path.join(base, "WebPForge")
    return d


def state_path():
    return os.path.join(_state_dir(), "session.json")


def load_state():
    try:
        with open(state_path(), "r", encoding="utf-8") as f:
            data = json.load(f)
        return data if isinstance(data, dict) else {}
    except Exception:
        return {}


def save_state(data):
    try:
        d = _state_dir()
        os.makedirs(d, exist_ok=True)
        path = state_path()
        tmp = path + f".{os.getpid()}.{threading.get_ident()}.tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(data, f, ensure_ascii=False, separators=(",", ":"))
        os.replace(tmp, path)
    except Exception:
        pass


def norm_key(path):
    try:
        return os.path.normcase(os.path.normpath(os.path.abspath(path)))
    except Exception:
        return os.path.normcase(path)


def job_identity(dest, sources):
    dest_str = (dest or "").strip().strip('"')
    dest_norm = norm_key(dest_str) if dest_str else ""
    paths = [norm_key(s["path"]) for s in sources]
    return dest_norm, paths


def prefilter_resume(tasks, copies, fallback_map, progress_cb=None, threads=None):
    """续传预检查（并行 stat）：返回 (rem_tasks, rem_copies, stats)。

    stats: done_comp / done_copy / done_orig / checked / total
    fallback_map: {normcase(dst_webp): 原图回退副本路径} —— 压缩后没变小时原图被复制到的位置。
    """
    if threads is None:
        threads = min(16, max(4, os.cpu_count() or 4))
    fallback_map = fallback_map or {}
    stats = {"done_comp": 0, "done_copy": 0, "done_orig": 0, "checked": 0, "total": len(tasks) + len(copies)}
    rem_tasks = []
    rem_copies = []
    if not tasks and not copies:
        return rem_tasks, rem_copies, stats

    def check_task(t):
        _, src_f, dst_f, _ = t
        try:
            sd = os.stat(dst_f)
        except OSError:
            sd = None
        if sd is not None:
            try:
                ss = os.stat(src_f)
            except OSError:
                return t, "todo"
            if (stat.S_ISREG(sd.st_mode) and sd.st_size > 0
                    and sd.st_mtime >= ss.st_mtime - 1 and core.is_webp_file(dst_f)):
                return t, "done_comp"
            return t, "todo"
        # 没有 .webp：检查是否上次压缩没变小、原图已原样复制到输出目录
        orig_f = fallback_map.get(os.path.normcase(dst_f))
        if orig_f:
            try:
                so = os.stat(orig_f)
                ss = os.stat(src_f)
                if stat.S_ISREG(so.st_mode) and so.st_size == ss.st_size and so.st_mtime >= ss.st_mtime - 1:
                    return t, "done_orig"
            except OSError:
                pass
        return t, "todo"

    def check_copy(t):
        _, src_f, dst_f = t
        try:
            sd = os.stat(dst_f)
            ss = os.stat(src_f)
        except OSError:
            return t, "todo"
        if stat.S_ISREG(sd.st_mode) and sd.st_size == ss.st_size and sd.st_mtime >= ss.st_mtime - 1:
            return t, "done_copy"
        return t, "todo"

    counter = [0]
    last_cb = [0.0]

    def tick(n):
        counter[0] += n
        stats["checked"] = counter[0]
        if progress_cb:
            now = time.time()
            if now - last_cb[0] >= 0.25 or counter[0] >= stats["total"]:
                last_cb[0] = now
                try:
                    progress_cb(counter[0], stats["total"])
                except Exception:
                    pass

    for fn, items, is_task in ((check_task, tasks, True), (check_copy, copies, False)):
        if not items:
            continue
        chunk_size = 128
        chunks = [items[i:i + chunk_size] for i in range(0, len(items), chunk_size)]
        if len(items) <= 32 or threads <= 1:
            for ch in chunks:
                for t in ch:
                    tt, st = fn(t)
                    if st == "todo":
                        (rem_tasks if is_task else rem_copies).append(tt)
                    else:
                        stats[st] += 1
                tick(len(ch))
            continue
        with cf.ThreadPoolExecutor(max_workers=threads) as ex:
            futs = {ex.submit(lambda ch=ch, fn=fn: [fn(t) for t in ch]): len(ch) for ch in chunks}
            for fut in cf.as_completed(futs):
                try:
                    res = fut.result()
                except Exception:
                    res = []
                for tt, st in res:
                    if st == "todo":
                        (rem_tasks if is_task else rem_copies).append(tt)
                    else:
                        stats[st] += 1
                tick(futs[fut])
    return rem_tasks, rem_copies, stats


def copy_one(task):
    """原样复制一个文件到输出目录（写临时文件后原子改名）。"""
    (idx, src, dst) = task
    t0 = time.perf_counter()
    rec = {"idx": idx, "src": src, "dst": dst, "src_bytes": 0, "out_bytes": 0, "status": "", "err": "", "ms": 0}
    tmp = None
    try:
        rec["src_bytes"] = os.path.getsize(src)
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        if os.path.normcase(os.path.abspath(src)) == os.path.normcase(os.path.abspath(dst)):
            rec["status"] = "copied"
            rec["out_bytes"] = rec["src_bytes"]
            rec["mode"] = "copy(same)"
            return rec
        tmp = dst + f".part.{os.getpid()}.{threading.get_ident()}"
        shutil.copy2(src, tmp)
        os.replace(tmp, dst)
        rec["status"] = "copied"
        rec["out_bytes"] = os.path.getsize(dst)
        rec["mode"] = "copy"
    except Exception as e:  # noqa
        try:
            if os.path.exists(tmp):
                os.remove(tmp)
        except Exception:  # noqa
            pass
        rec["status"] = "error"
        rec["err"] = f"copy failed: {e}"[:160]
    rec["ms"] = round((time.perf_counter() - t0) * 1000, 1)
    return rec


def _atomic_write_utf8(path, text):
    """原子写入 UTF-8(含 BOM) + CRLF 文本，方便 Windows 记事本直接阅读。"""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + f".part.{os.getpid()}.{threading.get_ident()}"
    try:
        with open(tmp, "w", encoding="utf-8-sig", newline="\r\n") as f:
            f.write(text.replace("\r\n", "\n"))
        os.replace(tmp, path)
    finally:
        try:
            if os.path.exists(tmp):
                os.remove(tmp)
        except OSError:
            pass


def _entries_digest(files):
    raw = json.dumps(files, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()


def collect_image_groups(copies, tasks, fallbacks, folder_sources):
    """按「输出树中直接含图片的文件夹」归组任务（按源文件所在直接目录归组）。

    folder_sources: [(src_root_real, src_root_norm, out_base)] 来自本次文件夹来源的映射
    返回 [{src_dir, out_dir, items:[(src, dst_webp, dst_orig, is_comp)]}]，仅含直接有支持图片的目录。
    """
    groups = {}
    norms = sorted(folder_sources, key=lambda r: -len(r[1]))

    def mapped_out_dir(src_dir):
        s_abs = norm_key(src_dir)
        for src_real, src_norm, out_base in norms:
            if s_abs == src_norm or s_abs.startswith(src_norm + os.sep):
                rel = os.path.relpath(src_dir, src_real)
                return out_base if rel == "." else os.path.join(out_base, rel)
        return None

    for _, src, dst, _ in tasks:
        out_dir = mapped_out_dir(os.path.dirname(src))
        if out_dir is None:
            continue
        key = norm_key(out_dir)
        g = groups.setdefault(key, {"out_dir": out_dir, "src_dir": os.path.dirname(src), "items": []})
        fb = fallbacks.get(os.path.normcase(dst))
        g["items"].append((src, dst, fb, True))
    for _, src, dst in copies:
        out_dir = mapped_out_dir(os.path.dirname(src))
        if out_dir is None:
            continue
        key = norm_key(out_dir)
        if key not in groups:
            continue
        groups[key]["items"].append((src, dst, None, False))
    return [g for g in groups.values() if any(it[3] for it in g["items"])]


def verify_group_entries(g):
    """核对组内每个源文件与输出文件，返回 (entries, src_bytes, out_bytes, reason)。"""
    entries = []
    src_sum = 0
    out_sum = 0
    for src, dst, fb, is_comp in g["items"]:
        try:
            ss = os.stat(src)
        except OSError:
            return [], 0, 0, "源文件不可访问"
        if is_comp:
            out_path = None
            kind = None
            if os.path.isfile(dst) and os.path.getsize(dst) > 0 and core.is_webp_file(dst):
                out_path = dst
                kind = "webp"
            elif fb and os.path.isfile(fb):
                try:
                    if os.path.getsize(fb) == ss.st_size:
                        out_path = fb
                        kind = "orig"
                except OSError:
                    pass
            if out_path is None:
                return [], 0, 0, f"输出缺失或不完整: {os.path.basename(src)}"
        else:
            try:
                if not os.path.isfile(dst) or os.path.getsize(dst) != ss.st_size:
                    return [], 0, 0, f"复制文件缺失或大小不符: {os.path.basename(src)}"
            except OSError:
                return [], 0, 0, f"复制文件不可访问: {os.path.basename(src)}"
            out_path = dst
            kind = "copy"
        oz = os.path.getsize(out_path)
        src_sum += ss.st_size
        out_sum += oz
        entries.append({"s": os.path.basename(src), "d": os.path.basename(out_path), "t": kind,
                        "z": ss.st_size, "oz": oz, "m": int(ss.st_mtime)})
    entries.sort(key=lambda e: os.path.normcase(e["s"]))
    return entries, src_sum, out_sum, ""


def write_folder_marker(g, version=APP_VERSION, now=None):
    """为核对通过的目录写/保留 已压缩.txt。返回 (status, path_or_reason)。"""
    path = os.path.join(g["out_dir"], MARKER_FILENAME)
    entries, src_sum, out_sum, reason = verify_group_entries(g)
    if not entries:
        return "invalid", reason or "目录为空"
    digest = _entries_digest(entries)
    existing = read_folder_marker(g["out_dir"])
    if existing and existing.get("digest") == digest and existing.get("version") == version:
        return "kept", path
    n_webp = sum(1 for e in entries if e["t"] == "webp")
    n_orig = sum(1 for e in entries if e["t"] == "orig")
    n_copy = sum(1 for e in entries if e["t"] == "copy")
    n_img = n_webp + n_orig
    pct = (1 - out_sum / src_sum) * 100 if src_sum else 0.0
    ts = time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(now or time.time()))
    payload = {
        "kind": "webp-forge-compressed-folder", "version": version,
        "completed_at": ts, "digest": digest, "files": entries,
    }
    name = os.path.basename(g["out_dir"].rstrip("\\/")) or g["out_dir"]
    text = (
        f"已压缩 — {name}\n"
        "================================================\n"
        f"状态：已压缩完成（本目录 {n_img} 张图片已全部处理并核对通过）\n"
        f"完成时间：{ts}\n"
        f"生成工具：WebP Forge v{version}\n"
        f"图片统计：转 WebP {n_webp} 张"
        + (f" · 未变小保留原图 {n_orig} 张" if n_orig else "")
        + (f" · 其他文件原样复制 {n_copy} 个" if n_copy else "") + "\n"
        f"目录体积：{human_size(src_sum)} → {human_size(out_sum)}（节省 {pct:.1f}%）\n"
        "说明：本文件由软件自动生成。看到本文件且内容未被改动，即表示本文件夹图片已全部完成转换；\n"
        "      软件重跑时会读取下方数据块核对文件清单与大小，源图片有增删改动会自动更新。\n\n"
        f"{_MARKER_BEGIN}\n"
        + json.dumps(payload, ensure_ascii=False, indent=2)
        + f"\n{_MARKER_END}\n"
    )
    try:
        _atomic_write_utf8(path, text)
    except OSError as e:
        return "invalid", f"标记写入失败: {e}"
    return ("refreshed" if existing else "written"), path


def read_folder_marker(out_dir):
    path = os.path.join(out_dir, MARKER_FILENAME)
    try:
        with open(path, "r", encoding="utf-8-sig") as f:
            text = f.read()
        a = text.index(_MARKER_BEGIN) + len(_MARKER_BEGIN)
        b = text.index(_MARKER_END, a)
        data = json.loads(text[a:b].strip())
        if (not isinstance(data, dict) or data.get("kind") != "webp-forge-compressed-folder"
                or not isinstance(data.get("files"), list)):
            return None
        if _entries_digest(data["files"]) != data.get("digest"):
            return None
        return data
    except Exception:
        return None


def check_folder_marker(out_dir, g=None):
    """读取并核对 已压缩.txt；传入 g 时额外比对当前源清单与输出文件是否一致。"""
    data = read_folder_marker(out_dir)
    if not data:
        return False, "标记不存在或格式/校验值损坏"
    if g is not None:
        entries, _, _, reason = verify_group_entries(g)
        if not entries:
            return False, reason
        old = [(os.path.normcase(e["s"]), e["z"], int(e["m"]), e["d"], e["t"]) for e in data["files"]]
        cur = [(os.path.normcase(e["s"]), e["z"], int(e["m"]), e["d"], e["t"]) for e in entries]
        if old != cur:
            return False, "标记清单与当前源文件或输出不一致（源有增删/改动或输出变动）"
    return True, data


def build_task_report(dest, run_sources, result, group_results):
    """生成输出根目录的 任务完成说明.txt 文本。"""
    ts = time.strftime("%Y-%m-%d %H:%M:%S")
    if result.get("cancelled"):
        status = "已取消（已完整完成的目录已写标记；未完整完成的目录不写标记）"
    elif result.get("err"):
        status = "已完成但有失败（仅完整且无失败的目录写已压缩标记）"
    else:
        status = "全部完成"
    ok = result.get("ok", 0)
    copied = result.get("copied", 0)
    orig = result.get("skip_larger", 0)
    err = result.get("err", 0)
    done_ex = result.get("done_existing", 0)
    src_b = result.get("ok_src_bytes", 0) + result.get("copied_bytes", 0) + result.get("skip_bytes", 0)
    out_b = result.get("ok_out_bytes", 0) + result.get("copied_bytes", 0) + result.get("skip_bytes", 0)
    pct = (1 - out_b / src_b) * 100 if src_b else 0.0
    n_groups = len(group_results)
    n_ok_groups = sum(1 for r in group_results if r["ok"])
    lines = [
        "WebP Forge 任务完成说明",
        "================================================",
        f"状态：{status}",
        f"完成时间：{ts}",
        f"软件版本：v{APP_VERSION}",
        f"本次用时：{fmt_secs(result.get('elapsed', 0))}",
        f"输出位置：{dest}",
        "来源：",
        *[f"  - {s.get('path', '')}" for s in run_sources],
        "",
        "一、数量与体积",
        f"本次处理（不含续传已跳过）：压缩成功 {ok} 张 · 原样复制 {copied} 个 · 未变小存原图 {orig} 张 · 失败 {err} 个",
        f"断点续传跳过已完成：{done_ex} 个（压缩 {result.get('done_comp', 0)} · 原样复制 {result.get('done_copy', 0)} · 未变小原图 {result.get('done_orig', 0)}）",
        f"本次处理部分体积：{human_size(src_b)} → {human_size(out_b)}（节省 {pct:.1f}%）",
        "",
        "二、漫画目录「已压缩.txt」标记核对",
        f"含图片目录共 {n_groups} 个：标记已写入/已核对通过 {n_ok_groups} 个，未标记或未通过 {n_groups - n_ok_groups} 个。",
        "判别方法：目录下有可正常打开、内容正常的 已压缩.txt，即代表该目录图片已整批完成。",
    ]
    bad_groups = [r for r in group_results if not r["ok"]]
    if bad_groups:
        lines.append("未标记/未通过的目录：")
        for r in bad_groups[:30]:
            lines.append(f"  - {r['out_dir']}（{r['reason']}）")
        if len(bad_groups) > 30:
            lines.append(f"  ……另有 {len(bad_groups) - 30} 个，详见软件内日志")
    errors = result.get("errors") or []
    if errors:
        lines += ["", "三、错误明细（最多列出前 8 条）"]
        lines += [f"  - {e.get('src', '')}：{e.get('err', '')}" for e in errors]
    lines += ["", "备注：直接以单文件添加、输出在根目录的文件计入上方统计；已压缩.txt 针对文件夹中直接含图片的目录生成。"]
    return "\n".join(lines) + "\n"


def finalize_markers_and_report(dest, run_sources, groups, result, write_markers=True):
    """核对各图片目录并写 已压缩.txt，再在输出根目录写 任务完成说明.txt。返回标记统计。"""
    stats = {"groups": len(groups), "ok_groups": 0, "written": 0, "refreshed": 0, "kept": 0,
             "verified_before": result.get("marker_verified", 0), "removed_stale": 0}
    group_results = []
    for g in groups:
        # 目录内本身没有任何源文件变更、且所有输出均核对完整时才可写标记
        marker_ok_now, _ = check_folder_marker(g["out_dir"], g)
        st, info = write_folder_marker(g) if write_markers else ("skip", "")
        if st in ("written", "refreshed", "kept"):
            stats["ok_groups"] += 1
            stats[st] += 1
            group_results.append({"out_dir": g["out_dir"], "ok": True, "reason": st})
        else:
            # 目录未完整完成：若留有旧标记且已与当前源清单不符，移除过期标记以免人工误判
            mp = os.path.join(g["out_dir"], MARKER_FILENAME)
            if os.path.isfile(mp) and read_folder_marker(g["out_dir"]) and not marker_ok_now:
                try:
                    os.remove(mp)
                    stats["removed_stale"] += 1
                except OSError:
                    pass
            reason = info if st != "skip" else "本次运行被取消，目录未确认完整"
            group_results.append({"out_dir": g["out_dir"], "ok": False, "reason": reason})
    stats["results"] = group_results
    try:
        report_text = build_task_report(dest, run_sources, result, group_results)
        report_path = os.path.join(dest, TASK_REPORT_FILENAME)
        _atomic_write_utf8(report_path, report_text)
        stats["report_path"] = report_path
    except OSError as e:
        stats["report_error"] = str(e)
    return stats


class App(ctk.CTk):
    def __init__(self):
        super().__init__()
        ctk.set_appearance_mode("light")
        self.title("WebP 批量压缩工具")
        self.geometry("1240x960")
        self.minsize(1080, 860)
        self.configure(fg_color=BG)
        ico = os.path.join(RES_DIR, "app_icon.ico")
        if os.path.isfile(ico):
            try:
                self.iconbitmap(ico)
            except Exception:  # noqa
                pass

        # 运行状态
        self.sources = []            # [{path, kind, n_files, copy_files, bytes}]
        self._source_keys = set()
        self.running = False
        self.cancel_event = threading.Event()
        self._last_ui = 0.0
        self.output_dir = ""
        self._last_dir = os.path.expanduser("~")
        self._state_lock = threading.Lock()
        self._ui_ready = False
        saved = load_state()
        self._job = saved.get("job") if isinstance(saved.get("job"), dict) else {}
        self._last_run = saved.get("last_run") if isinstance(saved.get("last_run"), dict) else None
        init_workers = DEFAULT_WORKERS
        try:
            init_workers = max(1, min(MAX_WORKERS, int(saved.get("workers", DEFAULT_WORKERS))))
        except Exception:  # noqa
            pass
        self.workers = init_workers
        self.workers_var = ctk.StringVar(value=str(init_workers))
        self.lock_label_var = ctk.StringVar(value="")
        self._run_sources = []
        self._run_dest = ""
        self._run_workers = init_workers
        self._build_ui()
        self.protocol("WM_DELETE_WINDOW", self._on_close)
        self._restore_session(saved)
        self._ui_ready = True

    # ------------------------------------------------------------------ UI
    def _build_ui(self):
        f_title = ctk.CTkFont(family=FONT_FAMILY, size=24, weight="bold")
        f_body = ctk.CTkFont(family=FONT_FAMILY, size=14)
        f_body_b = ctk.CTkFont(family=FONT_FAMILY, size=15, weight="bold")
        f_small = ctk.CTkFont(family=FONT_FAMILY, size=12)
        f_small13 = ctk.CTkFont(family=FONT_FAMILY, size=13)
        f_btn = ctk.CTkFont(family=FONT_FAMILY, size=13)
        f_primary = ctk.CTkFont(family=FONT_FAMILY, size=15, weight="bold")
        f_mono = ctk.CTkFont(family="Consolas", size=13)

        self.grid_columnconfigure(0, weight=1)
        self.grid_rowconfigure(1, weight=1)

        # 顶部标题栏
        top = ctk.CTkFrame(self, height=56, fg_color=BG, corner_radius=0)
        top.grid(row=0, column=0, sticky="ew", padx=32, pady=(20, 12))
        top.grid_columnconfigure(0, weight=1)
        ctk.CTkLabel(top, text="WebP 批量压缩工具", font=f_title, text_color=TEXT).grid(row=0, column=0, sticky="w")
        ctk.CTkLabel(top, text=FIXED_RULE_TEXT, font=f_small, text_color=SUB).grid(row=1, column=0, sticky="w", pady=(6, 0))
        ctk.CTkLabel(top, textvariable=self.lock_label_var, font=f_small13, text_color=SUB).grid(row=0, column=1, rowspan=2, sticky="e")

        body = ctk.CTkFrame(self, fg_color=BG, corner_radius=0)
        body.grid(row=1, column=0, sticky="nsew", padx=32, pady=(0, 20))
        body.grid_columnconfigure(0, weight=1)
        body.grid_rowconfigure(0, weight=1)
        body.grid_rowconfigure(1, weight=0)
        body.grid_rowconfigure(2, weight=1)

        # ---------- 卡片 1：添加文件（标题与按钮同一行，列表占满剩余高度） ----------
        card1 = ctk.CTkFrame(body, fg_color=CARD, corner_radius=12, border_width=1, border_color=LINE)
        card1.grid(row=0, column=0, sticky="nsew")
        card1.grid_columnconfigure(0, weight=1)
        card1.grid_rowconfigure(1, weight=1)

        hrow = ctk.CTkFrame(card1, fg_color="transparent")
        hrow.grid(row=0, column=0, sticky="ew", padx=24, pady=(16, 10))
        hrow.grid_columnconfigure(1, weight=1)
        ctk.CTkLabel(hrow, text="① 添加要压缩的文件或文件夹（均可多选）", font=f_body_b, text_color=TEXT).grid(row=0, column=0, sticky="w")
        self.lbl_summary = ctk.CTkLabel(hrow, text="", font=f_small13, text_color=SUB, anchor="e")
        self.lbl_summary.grid(row=0, column=1, sticky="e", padx=(12, 16))
        self.btn_add_dir = ctk.CTkButton(hrow, text="添加文件夹", width=122, height=36, corner_radius=8, font=f_btn,
                                         fg_color=SOFT, text_color=TEXT, hover_color="#EAF2FB", border_width=1, border_color=LINE,
                                         command=self._pick_folder)
        self.btn_add_dir.grid(row=0, column=2, padx=(0, 10))
        self.btn_add_files = ctk.CTkButton(hrow, text="添加文件", width=104, height=36, corner_radius=8, font=f_btn,
                                           fg_color=SOFT, text_color=TEXT, hover_color="#EAF2FB", border_width=1, border_color=LINE,
                                           command=self._pick_files)
        self.btn_add_files.grid(row=0, column=3, padx=(0, 10))
        self.btn_clear = ctk.CTkButton(hrow, text="清空列表", width=92, height=36, corner_radius=8, font=f_btn,
                                       fg_color="transparent", text_color=SUB, hover_color="#F0F0F0", border_width=0,
                                       command=self._clear_sources)
        self.btn_clear.grid(row=0, column=4)

        self.list_frame = ctk.CTkScrollableFrame(card1, width=300, height=360, fg_color="#FAFBFC", corner_radius=10,
                                                 border_width=1, border_color=LINE)
        self.list_frame.grid(row=1, column=0, sticky="nsew", padx=24, pady=(0, 12))
        self.list_frame.grid_columnconfigure(0, weight=1)
        self._empty_label = ctk.CTkLabel(self.list_frame, text="还没有添加内容。点「添加文件夹」弹出系统原生对话框（Ctrl/Shift 可一次多选多个文件夹）；「添加文件」同样支持多选。",
                                         font=f_small13, text_color=SUB, wraplength=900)
        self._empty_label.grid(row=0, column=0, pady=120)
        ctk.CTkLabel(card1, text="提示：文件夹按原目录结构镜像到输出文件夹；支持的图片压缩为 WebP，其他格式（含已有 .webp）原样复制一份。原文件不会被修改或删除；同一输出目录再次开始会自动跳过已完成文件（断点续传）。",
                     font=f_small, text_color=SUB).grid(row=2, column=0, sticky="w", padx=24, pady=(0, 14))

        # ---------- 卡片 2：输出位置 + 并行进程数（单行紧凑） ----------
        card2 = ctk.CTkFrame(body, fg_color=CARD, corner_radius=12, border_width=1, border_color=LINE)
        card2.grid(row=1, column=0, sticky="ew", pady=(14, 0))
        card2.grid_columnconfigure(1, weight=1)
        ctk.CTkLabel(card2, text="② 输出位置：", font=f_body_b, text_color=TEXT).grid(row=0, column=0, sticky="w", padx=(24, 4), pady=14)
        self.dest_var = ctk.StringVar(value="")
        self.entry_dest = ctk.CTkEntry(card2, textvariable=self.dest_var, height=38, corner_radius=8, font=f_body,
                                       fg_color="#FFFFFF", border_color=LINE, text_color=TEXT,
                                       placeholder_text="选择压缩后的输出文件夹…")
        self.entry_dest.grid(row=0, column=1, sticky="ew", padx=(4, 10), pady=14)
        self.entry_dest.bind("<FocusOut>", lambda _e: self._save_session())
        self.entry_dest.bind("<Return>", lambda _e: self._save_session())
        ctk.CTkButton(card2, text="选择文件夹", width=108, height=38, corner_radius=8, font=f_btn,
                      fg_color=SOFT, text_color=TEXT, hover_color="#EAF2FB", border_width=1, border_color=LINE,
                      command=self._pick_dest).grid(row=0, column=2, padx=(0, 24), pady=14)
        ctk.CTkFrame(card2, width=1, height=26, fg_color=LINE).grid(row=0, column=3, sticky="ns", pady=22)
        ctk.CTkLabel(card2, text="并行进程数：", font=f_body, text_color=TEXT).grid(row=0, column=4, sticky="w", padx=(20, 4), pady=14)
        self.opt_workers = ctk.CTkOptionMenu(card2, values=[str(i) for i in range(1, MAX_WORKERS + 1)], variable=self.workers_var,
                                             width=84, height=34, corner_radius=8, font=f_btn,
                                             fg_color=SOFT, button_color=SOFT, button_hover_color="#EAF2FB",
                                             text_color=TEXT, dropdown_fg_color="#FFFFFF", dropdown_text_color=TEXT,
                                             dropdown_hover_color="#EAF2FB", command=self._on_workers_change)
        self.opt_workers.grid(row=0, column=5, padx=(4, 10), pady=14)
        ctk.CTkLabel(card2, text=f"1–{MAX_WORKERS}，默认 {DEFAULT_WORKERS}（本机 {CPU_THREADS} 线程，低优先级不卡前台）",
                     font=f_small, text_color=SUB).grid(row=0, column=6, sticky="w", padx=(0, 24), pady=14)
        self._on_workers_change(self.workers_var.get())

        # ---------- 卡片 3：执行与进度（日志区随窗口拉伸） ----------
        card3 = ctk.CTkFrame(body, fg_color=CARD, corner_radius=12, border_width=1, border_color=LINE)
        card3.grid(row=2, column=0, sticky="nsew", pady=(14, 0))
        card3.grid_columnconfigure(0, weight=1)
        card3.grid_rowconfigure(2, weight=1)
        rowb = ctk.CTkFrame(card3, fg_color="transparent")
        rowb.grid(row=0, column=0, sticky="ew", padx=24, pady=(16, 8))
        rowb.grid_columnconfigure(1, weight=1)
        self.btn_primary = ctk.CTkButton(rowb, text="开始压缩", width=168, height=46, corner_radius=8, font=f_primary,
                                         fg_color=ACCENT, hover_color=ACCENT_HOVER, text_color="#FFFFFF",
                                         command=self._on_primary)
        self.btn_primary.grid(row=0, column=0, rowspan=2, padx=(0, 16))
        self.status_var = ctk.StringVar(value="等待添加文件")
        self.detail_var = ctk.StringVar(value="")
        ctk.CTkLabel(rowb, textvariable=self.status_var, font=f_body_b, text_color=TEXT, anchor="w").grid(row=0, column=1, sticky="w")
        ctk.CTkLabel(rowb, textvariable=self.detail_var, font=f_small13, text_color=SUB, anchor="w").grid(row=1, column=1, sticky="w", pady=(2, 0))
        self.btn_open = ctk.CTkButton(rowb, text="打开输出文件夹", width=128, height=36, corner_radius=8, font=f_btn,
                                      fg_color=SOFT, text_color=TEXT, hover_color="#EAF2FB", border_width=1, border_color=LINE,
                                      command=self._open_output, state="disabled")
        self.btn_open.grid(row=0, column=2, rowspan=2, sticky="e")
        self.progress = ctk.CTkProgressBar(card3, height=12, corner_radius=6, fg_color="#E8ECF0", progress_color=ACCENT)
        self.progress.grid(row=1, column=0, sticky="ew", padx=24, pady=(0, 12))
        self.progress.set(0)

        self.log_box = ctk.CTkTextbox(card3, height=150, corner_radius=10, border_width=1, border_color=LINE, fg_color="#FAFBFC",
                                      text_color="#444444", font=f_mono, state="disabled", wrap="none")
        self.log_box.grid(row=2, column=0, sticky="nsew", padx=24, pady=(0, 18))

    def _on_workers_change(self, value):
        try:
            n = int(value)
        except Exception:  # noqa
            n = DEFAULT_WORKERS
        self.workers = max(1, min(MAX_WORKERS, n))
        self.lock_label_var.set(f"并行 {self.workers} 进程 · 子进程低优先级")
        if getattr(self, "_ui_ready", False):
            self._save_session()

    # -------------------------------------------------------- 列表/日志工具
    def _append_log(self, msg):
        ts = time.strftime("%H:%M:%S")
        self.log_box.configure(state="normal")
        self.log_box.insert("end", f"[{ts}] {msg}\n")
        try:
            lines = int(self.log_box.index("end-1c").split(".")[0])
            if lines > 200:
                self.log_box.delete("1.0", f"{lines - 200}.0")
        except Exception:  # noqa
            pass
        self.log_box.see("end")
        self.log_box.configure(state="disabled")

    def _refresh_list(self):
        for w in self.list_frame.winfo_children():
            w.destroy()
        if not self.sources:
            self._empty_label = ctk.CTkLabel(self.list_frame, text="还没有添加内容。点「添加文件夹」弹出系统原生对话框（Ctrl/Shift 可一次多选多个文件夹）；「添加文件」同样支持多选。",
                                             font=ctk.CTkFont(family=FONT_FAMILY, size=13), text_color=SUB, wraplength=900)
            self._empty_label.grid(row=0, column=0, pady=120)
            self.lbl_summary.configure(text="")
            return
        total_compress = sum(s["n_files"] for s in self.sources)
        total_copy = sum(s["copy_files"] for s in self.sources)
        total_bytes = sum(s["bytes"] for s in self.sources)
        self.lbl_summary.configure(text=f"{len(self.sources)} 项 · {total_compress} 个压缩 · {total_copy} 个原样复制 · {human_size(total_bytes)}")
        for i, s in enumerate(self.sources):
            row = ctk.CTkFrame(self.list_frame, fg_color="#FFFFFF", corner_radius=8, border_width=1, border_color=LINE)
            row.grid(row=i, column=0, sticky="ew", padx=4, pady=4)
            row.grid_columnconfigure(1, weight=1)
            is_missing = ((s["kind"] == "folder" and not os.path.isdir(s["path"]))
                          or (s["kind"] == "file" and not os.path.isfile(s["path"])))
            if is_missing:
                badge, bgc, fgc = "不可用", "#FDF0E6", "#A2460F"
                meta = "路径当前不可访问（磁盘未连接或已移动）· 接回磁盘后可直接续传"
            elif s["kind"] == "folder":
                badge, bgc, fgc = "文件夹", "#E8F1FB", "#0B4F8A"
                meta = f'{s["n_files"]} 个压缩 · {s["copy_files"]} 个原样复制 · {human_size(s["bytes"])}'
            elif s["n_files"]:
                badge, bgc, fgc = "文件", "#E3F5EF", "#0B6B5B"
                meta = f'1 个待压缩文件 · {human_size(s["bytes"])}'
            else:
                badge, bgc, fgc = "复制", "#FDF0E6", "#A2460F"
                meta = f'非压缩格式，原样复制 · {human_size(s["bytes"])}'
            ctk.CTkLabel(row, text=badge, width=60, height=26, corner_radius=6, font=ctk.CTkFont(family=FONT_FAMILY, size=12, weight="bold"),
                         fg_color=bgc, text_color=fgc).grid(row=0, column=0, rowspan=2, padx=(12, 12), pady=9)
            ctk.CTkLabel(row, text=s["path"], font=ctk.CTkFont(family=FONT_FAMILY, size=14), text_color=TEXT, anchor="w").grid(row=0, column=1, sticky="w", pady=(8, 0), padx=(0, 10))
            ctk.CTkLabel(row, text=meta, font=ctk.CTkFont(family=FONT_FAMILY, size=12), text_color=SUB, anchor="w").grid(row=1, column=1, sticky="w", pady=(1, 8), padx=(0, 10))
            btn = ctk.CTkButton(row, text="移除", width=64, height=28, corner_radius=6, font=ctk.CTkFont(family=FONT_FAMILY, size=12),
                                fg_color="transparent", text_color=SUB, hover_color="#F0F0F0", border_width=0,
                                command=lambda idx=i: self._remove_source(idx))
            btn.grid(row=0, column=2, rowspan=2, padx=(10, 12))
            if self.running:
                btn.configure(state="disabled")

    def _set_controls_running(self, running):
        state = "disabled" if running else "normal"
        for b in (self.btn_add_dir, self.btn_add_files, self.btn_clear, self.entry_dest, self.opt_workers):
            try:
                b.configure(state=state)
            except Exception:  # noqa
                pass
        if running:
            self.btn_primary.configure(text="取消压缩", fg_color=WARN, hover_color="#A3460F")
        else:
            self.btn_primary.configure(text="开始压缩", fg_color=ACCENT, hover_color=ACCENT_HOVER)

    # ------------------------------------------------------------ 添加来源
    def _pick_folder(self):
        if self.running:
            return
        try:
            if pick_folders_native is None:
                raise RuntimeError("原生对话框模块未加载")
            try:
                owner = ctypes.windll.user32.GetParent(self.winfo_id())
            except Exception:  # noqa
                owner = None
            paths = pick_folders_native(owner_hwnd=owner, title="选择文件夹（可多选，按住 Ctrl 或 Shift 可选多个）",
                                        initial_dir=self._last_dir if os.path.isdir(self._last_dir) else None)
        except Exception as e:  # noqa
            self._append_log(f"系统多选文件夹对话框不可用（{e}），改用单文件夹选择")
            d = filedialog.askdirectory(parent=self, title="选择要压缩的文件夹",
                                        initialdir=self._last_dir if os.path.isdir(self._last_dir) else None)
            paths = [d] if d else []
        if paths:
            self._last_dir = os.path.dirname(paths[0]) if os.path.dirname(paths[0]) else paths[0]
            self.add_folders(paths)

    def _pick_files(self):
        if self.running:
            return
        init = self._last_dir if os.path.isdir(self._last_dir) else os.path.expanduser("~")
        files = filedialog.askopenfilenames(parent=self, title="选择要压缩的图片/文件（可按住 Ctrl 或 Shift 多选）", initialdir=init,
                                            filetypes=[("支持的图片", "*.jpg *.jpeg *.png *.tif *.tiff *.gif *.bmp"),
                                                       ("所有文件（非图片将原样复制）", "*.*")])
        if files:
            self._last_dir = os.path.dirname(files[0])
            self.add_files(list(files))

    def _pick_dest(self):
        if self.running:
            return
        d = filedialog.askdirectory(parent=self, title="选择输出文件夹", initialdir=self._last_dir if os.path.isdir(self._last_dir) else None)
        if d:
            d = os.path.normpath(d)
            self.dest_var.set(d)
            self._append_log(f"输出文件夹：{d}")
            self._save_session()

    def _is_under(self, path, folder):
        try:
            p = os.path.normcase(os.path.abspath(path))
            f = os.path.normcase(os.path.abspath(folder))
            return os.path.commonpath([p, f]) == f
        except ValueError:
            return False

    @staticmethod
    def _scan_folder(path):
        """返回 (压缩文件数, 压缩字节, 复制文件数, 复制字节)。"""
        cn = cb = pn = pb = 0
        for dp, dn, fns in os.walk(path):
            dn[:] = [d for d in dn if d not in ("$RECYCLE.BIN", "System Volume Information")]
            for fn in fns:
                full = os.path.join(dp, fn)
                try:
                    sz = os.path.getsize(full)
                except OSError:
                    continue
                ext = os.path.splitext(fn)[1].lower()
                if ext in core.SRC_EXTS:
                    cn += 1; cb += sz
                else:
                    pn += 1; pb += sz
        return cn, cb, pn, pb

    def add_folder(self, path):
        self.add_folders([path])

    def add_folders(self, paths):
        added = 0
        skipped = 0
        # 浅层路径优先，父目录已选时自动跳过其子目录
        for path in sorted([os.path.abspath(p) for p in paths], key=lambda s: (s.count(os.sep), s.casefold())):
            if not os.path.isdir(path):
                skipped += 1
                continue
            key = os.path.normcase(path)
            if key in self._source_keys or any(s["kind"] == "folder" and self._is_under(path, s["path"]) for s in self.sources):
                skipped += 1
                continue
            cn, cb, pn, pb = self._scan_folder(path)
            if cn == 0 and pn == 0:
                skipped += 1
                continue
            self.sources.append({"path": path, "kind": "folder", "n_files": cn, "copy_files": pn, "bytes": cb + pb})
            self._source_keys.add(key)
            added += 1
            self._append_log(f"添加文件夹：{path}（压缩 {cn} 个 · 原样复制 {pn} 个 · {human_size(cb + pb)}）")
        if skipped:
            self._append_log(f"已忽略 {skipped} 个重复/已包含/空文件夹")
        self._refresh_list()
        self._save_session()

    def add_files(self, paths):
        added = 0
        comp = cp = 0
        for p in paths:
            p = os.path.abspath(p)
            key = os.path.normcase(p)
            if key in self._source_keys:
                continue
            if any(s["kind"] == "folder" and self._is_under(p, s["path"]) for s in self.sources):
                continue
            try:
                size = os.path.getsize(p)
            except OSError:
                continue
            ext = os.path.splitext(p)[1].lower()
            is_compress = ext in core.SRC_EXTS
            self.sources.append({"path": p, "kind": "file", "n_files": 1 if is_compress else 0,
                                 "copy_files": 0 if is_compress else 1, "bytes": size})
            self._source_keys.add(key)
            added += 1
            if is_compress:
                comp += 1
            else:
                cp += 1
        if added:
            self._append_log(f"添加文件：{added} 个（待压缩 {comp} 个 · 原样复制 {cp} 个）")
        self._refresh_list()
        self._save_session()

    def _remove_source(self, idx):
        if self.running or idx < 0 or idx >= len(self.sources):
            return
        s = self.sources.pop(idx)
        self._source_keys.discard(os.path.normcase(s["path"]))
        self._append_log(f"移除：{s['path']}")
        self._refresh_list()
        self._save_session()

    def _clear_sources(self):
        if self.running:
            return
        self.sources.clear()
        self._source_keys.clear()
        self._refresh_list()
        self._append_log("已清空列表")
        self._save_session()

    # ------------------------------------------------------------- 构建任务
    def build_tasks(self, args, dest):
        """返回 (copies, compress_tasks, fallback_map)。

        copies: [(idx, src, dst)]；compress_tasks: [(idx, src, dst, args)]；
        fallback_map: {normcase(dst_webp): 原图回退副本路径}（压缩后没变小时把原图原样复制到这里）。
        """
        copies = []
        tasks = []
        fallbacks = {}
        c_idx = 0
        t_idx = 0

        def unique_dst(dst, used):
            if os.path.normcase(dst) not in used:
                used.add(os.path.normcase(dst))
                return dst
            stem, ext = os.path.splitext(dst)
            k = 2
            while True:
                cand = f"{stem} ({k}){ext}"
                if os.path.normcase(cand) not in used:
                    used.add(os.path.normcase(cand))
                    return cand
                k += 1

        used_dirs = set()
        used_paths = set()
        self._folder_bases = []
        for s in self.sources:
            if s["kind"] == "folder":
                base = os.path.basename(s["path"].rstrip("\\/")) or "root"
                name = base
                k = 2
                while os.path.normcase(name) in used_dirs:
                    name = f"{base} ({k})"
                    k += 1
                used_dirs.add(os.path.normcase(name))
                out_base = os.path.join(dest, name)
                self._folder_bases.append((os.path.normpath(os.path.abspath(s["path"])),
                                           norm_key(s["path"]), out_base))
                entries = []
                for dp, dn, fns in os.walk(s["path"]):
                    dn[:] = [d for d in dn if d not in ("$RECYCLE.BIN", "System Volume Information")]
                    dn.sort()
                    for fn in sorted(fns):
                        full = os.path.join(dp, fn)
                        entries.append((full, os.path.relpath(full, s["path"])))
                # 第一遍：非支持格式原样复制，保留原始文件名（优先占位）
                for full, rel in entries:
                    ext = os.path.splitext(full)[1].lower()
                    if ext not in core.SRC_EXTS:
                        dst = os.path.join(out_base, rel)
                        if os.path.normcase(dst) not in used_paths:
                            used_paths.add(os.path.normcase(dst))
                            c_idx += 1
                            copies.append((c_idx, full, dst))
                # 第二遍：支持格式压缩为 .webp，避开已复制的同名文件；同时预留原图回退副本路径
                for full, rel in entries:
                    ext = os.path.splitext(full)[1].lower()
                    if ext in core.SRC_EXTS:
                        orig_dst = unique_dst(os.path.join(out_base, rel), used_paths)
                        cand = os.path.join(out_base, os.path.splitext(rel)[0] + ".webp")
                        dst = unique_dst(cand, used_paths)
                        fallbacks[os.path.normcase(dst)] = orig_dst
                        t_idx += 1
                        tasks.append((t_idx, full, dst, args))
            else:
                if s["n_files"]:
                    orig_dst = unique_dst(os.path.join(dest, os.path.basename(s["path"])), used_paths)
                    stem = os.path.splitext(os.path.basename(s["path"]))[0]
                    dst = unique_dst(os.path.join(dest, stem + ".webp"), used_paths)
                    fallbacks[os.path.normcase(dst)] = orig_dst
                    t_idx += 1
                    tasks.append((t_idx, s["path"], dst, args))
                else:
                    dst = unique_dst(os.path.join(dest, os.path.basename(s["path"])), used_paths)
                    c_idx += 1
                    copies.append((c_idx, s["path"], dst))

        def _sz(t):
            try:
                return -os.path.getsize(t[1])
            except OSError:
                return 0
        tasks.sort(key=_sz)
        return copies, tasks, fallbacks

    # ------------------------------------------------------------ 进度保存
    def _restore_session(self, saved):
        """启动时恢复上次任务（来源列表、输出目录、进度提示），不重新扫描文件。"""
        restored = 0
        missing = 0
        for s in (saved.get("sources") or []):
            if not isinstance(s, dict) or not s.get("path"):
                continue
            p = s["path"]
            kind = s.get("kind", "folder")
            try:
                entry = {"path": p, "kind": kind, "n_files": int(s.get("n_files", 0)),
                         "copy_files": int(s.get("copy_files", 0)), "bytes": int(s.get("bytes", 0))}
            except Exception:  # noqa
                continue
            # 路径暂不可访问也保留在列表里（外接盘未连接时不清空任务；接回后可继续，也可手动移除）
            if kind == "folder" and not os.path.isdir(p):
                missing += 1
            elif kind == "file" and not os.path.isfile(p):
                missing += 1
            key = os.path.normcase(p)
            if key in self._source_keys:
                continue
            self.sources.append(entry)
            self._source_keys.add(key)
            restored += 1
        saved_dest = saved.get("dest") if isinstance(saved.get("dest"), str) else ""
        if saved_dest:
            self.dest_var.set(saved_dest)
        if restored:
            self._refresh_list()
        if restored or saved_dest:
            msg = f"已恢复上次任务：{len(self.sources)} 项来源"
            if saved_dest:
                msg += f" → {saved_dest}"
            if missing:
                msg += f"（其中 {missing} 项路径当前不可访问，可能磁盘未连接或已移动）"
            self._append_log(msg)
        lr = saved.get("last_run") if isinstance(saved.get("last_run"), dict) else None
        if missing:
            self.status_var.set(f"已恢复上次任务：{len(self.sources)} 项中有 {missing} 项当前不可访问（磁盘未连接？）")
            self.detail_var.set("请接回对应磁盘后直接点「开始压缩」续传，或移除不可用条目")
        elif lr and lr.get("all_total"):
            st = lr.get("status", "")
            st_cn = {"completed": "已完成", "cancelled": "上次已取消", "running": "上次运行中断"}.get(st, st or "已保存")
            self.status_var.set(f"已恢复上次任务：{st_cn} {lr.get('processed', 0)} / {lr.get('all_total', 0)}，点「开始压缩」继续")
            self.detail_var.set("进度已保存，再次开始会直接跳过已完成的输出与已判定未变小的文件")

    def _save_session(self):
        if not getattr(self, "_ui_ready", False):
            return
        dest_str = self.dest_var.get().strip().strip('"')
        dest_norm, paths = job_identity(dest_str, self.sources)
        with self._state_lock:
            job = self._job if isinstance(self._job, dict) else {}
            if not (dest_norm and paths and job.get("dest") == dest_norm and job.get("source_paths") == paths):
                job = {"dest": dest_norm, "source_paths": paths, "skipped_larger": {}}
                self._job = job
                self._last_run = None
            data = {"version": STATE_VERSION, "saved_at": time.time(),
                    "sources": [dict(s) for s in self.sources],
                    "dest": dest_str, "workers": self.workers,
                    "job": job, "last_run": getattr(self, "_last_run", None)}
            save_state(data)

    def _save_run_progress(self, job, last_run):
        """工作线程保存任务进度（含上次未变小记录）；节流由调用方控制。"""
        with self._state_lock:
            self._job = job
            self._last_run = last_run
            data = {"version": STATE_VERSION, "saved_at": time.time(),
                    "sources": getattr(self, "_run_sources", [dict(s) for s in self.sources]),
                    "dest": getattr(self, "_run_dest", self.dest_var.get()),
                    "workers": getattr(self, "_run_workers", self.workers),
                    "job": job, "last_run": last_run}
            save_state(data)

    def _ui_checking(self, checked, total):
        if not self.running or not total:
            return
        self.status_var.set(f"正在核对已有进度 {checked} / {total}…")
        self.detail_var.set("已完成的输出与上次判定未变小的文件会直接跳过，不会重新压缩")
        try:
            self.progress.set(min(0.999, checked / total))
        except Exception:  # noqa
            pass

    # --------------------------------------------------------------- 主流程
    def _on_primary(self):
        if self.running:
            if not self.cancel_event.is_set():
                self.cancel_event.set()
                self.status_var.set("正在取消…")
                self._append_log("收到取消指令，正在终止编码进程…")
                core.terminate_active()
            return
        if not self.sources:
            messagebox.showinfo("提示", "请先添加要压缩的文件夹或文件。")
            return
        missing_src = []
        for s in self.sources:
            p = s["path"]
            if (s["kind"] == "folder" and not os.path.isdir(p)) or (s["kind"] == "file" and not os.path.isfile(p)):
                missing_src.append(p)
        if missing_src:
            shown = "\n".join(missing_src[:5])
            if len(missing_src) > 5:
                shown += f"\n…（共 {len(missing_src)} 项）"
            msg = f"以下来源路径当前不可用（磁盘未连接或路径已改变）：\n{shown}\n\n请接回对应的磁盘/设备后重试，或移除这些条目。"
            self.status_var.set("未开始：来源路径不可用（磁盘未连接？）")
            self.detail_var.set("")
            self._append_log(f"错误：{len(missing_src)} 项来源路径当前不可用（磁盘未连接？）")
            messagebox.showerror("来源路径不可用", msg)
            return
        dest = self.dest_var.get().strip().strip('"')
        if not dest:
            messagebox.showinfo("提示", "请先选择输出文件夹位置。")
            return
        dest = os.path.normpath(os.path.abspath(dest))
        drive = os.path.splitdrive(dest)[0]
        if drive:
            root = drive + "\\"
            if not os.path.isdir(root):
                msg = f"输出位置所在磁盘 {root} 不存在或未连接：\n{dest}\n\n请接回该磁盘/设备后重试，或重新选择输出文件夹。"
                self.status_var.set(f"未开始：磁盘 {root} 不存在或未连接")
                self.detail_var.set("")
                self._append_log(f"错误：输出位置所在磁盘 {root} 不存在或未连接")
                messagebox.showerror("输出文件夹不可用", msg)
                return
        try:
            os.makedirs(dest, exist_ok=True)
        except OSError as e:
            msg = f"无法创建或访问输出文件夹：\n{dest}\n\n{e}"
            self.status_var.set("未开始：输出文件夹不可用")
            self._append_log("错误：" + msg.replace("\n", " "))
            messagebox.showerror("输出文件夹不可用", msg)
            return
        if not os.path.isdir(dest):
            messagebox.showerror("输出文件夹不可用", "目标不是文件夹。")
            return
        cwebp = find_tool("cwebp.exe")
        if not cwebp:
            messagebox.showerror("缺少组件", "找不到 cwebp.exe（应位于程序目录的 tools 文件夹）。")
            return
        gif2webp = find_tool("gif2webp.exe")
        self._on_workers_change(self.workers_var.get())
        self.output_dir = dest
        self.cancel_event.clear()
        self.running = True
        self._last_ui = 0.0
        self._set_controls_running(True)
        self.btn_open.configure(state="disabled")
        self.progress.set(0)
        self.status_var.set("正在扫描待处理文件…")
        self.detail_var.set("")
        self._append_log(f"开始：{len(self.sources)} 项来源 → {dest}（并行 {self.workers} 进程）")
        self._save_session()
        self._run_sources = [dict(s) for s in self.sources]
        self._run_dest = self.dest_var.get().strip().strip('"')
        self._run_workers = self.workers
        args = SimpleNamespace(
            cwebp=cwebp, gif2webp=gif2webp, dry_run=False, overwrite=True, keep_icc=False, no_sharp_yuv=False,
            jpg_quality=82, png_quality=85, effort=6, nl_level=60, nl_ratio=0.30,
            gif_mode="lossless", gif_quality=82, avif_quality=60, keep_larger=False, replace=False,
        )
        threading.Thread(target=self._worker, args=(args, dest, self.workers), daemon=True).start()

    def _ui_progress(self, snap):
        self.progress.set(snap["frac"])
        el = max(0.001, snap["elapsed"])
        line1 = f"正在处理 {snap['done']} / {snap['total']}：{snap['current']}"
        rate = snap["done"] / el
        if snap["phase"] == "copy":
            line1 = f"正在复制未压缩格式文件 {snap['done']} / {snap['total']}：{snap['current']}"
        line2 = (f"压缩成功 {snap['ok']} · 原样复制 {snap['copied']} · 未变小存原图 {snap['skip']} · 失败 {snap['err']} · {rate:.1f} 文件/s · "
                 f"{human_size(snap['src_bytes'] / el)}/s · 已用 {fmt_secs(el)}")
        if snap["done"] > 0:
            eta = (snap["total"] - snap["done"]) / max(rate, 1e-9)
            line2 += f" · 预计剩余 {fmt_secs(eta)}"
        self.status_var.set(line1)
        self.detail_var.set(line2)

    def _worker(self, args, dest, workers):
        t_start = time.time()
        try:
            copies, tasks, fallbacks = self.build_tasks(args, dest)
        except Exception as e:  # noqa
            self.after(0, self._finish, {"fatal": str(e)})
            return

        job_data = {"dest": norm_key(dest),
                    "source_paths": [norm_key(s["path"]) for s in getattr(self, "_run_sources", self.sources)],
                    "skipped_larger": {}}
        self._job = job_data

        # ---------- 读取并核对已有「已压缩.txt」标记（源/输出未变的整目录后续直接复用核对结果） ----------
        folder_bases = getattr(self, "_folder_bases", [])
        groups_all = collect_image_groups(copies, tasks, fallbacks, folder_bases)
        preverified_keys = set()
        marker_verified = 0
        for g in groups_all:
            ok_m, _ = check_folder_marker(g["out_dir"], g)
            if ok_m:
                preverified_keys.add(norm_key(g["out_dir"]))
                marker_verified += 1
        if marker_verified:
            self.after(0, lambda n=marker_verified: self._append_log(
                f"已压缩标记核对：{n} 个漫画目录的「已压缩.txt」与当前源清单一致"))

        # ---------- 断点续传：并行核对已完成输出（.webp 或未变小原图副本） ----------
        rem_tasks, rem_copies, st_pf = prefilter_resume(
            tasks, copies, fallbacks,
            progress_cb=lambda c, t: self.after(0, self._ui_checking, c, t))
        tasks, copies = rem_tasks, rem_copies
        done_comp = st_pf["done_comp"]
        done_copy = st_pf["done_copy"]
        done_orig = st_pf["done_orig"]
        done_existing = done_comp + done_copy + done_orig
        pf_sec = time.time() - t_start

        # 清理上次中断遗留的隐藏临时文件（只扫本次涉及的目标目录）
        dst_dirs = {os.path.dirname(t[2]) for t in tasks} | {os.path.dirname(t[2]) for t in copies}
        cleaned = cleanup_stale_temps(dst_dirs)
        if cleaned:
            self.after(0, lambda n=cleaned: self._append_log(f"已清理上次中断遗留的临时文件 {n} 个"))

        total = len(copies) + len(tasks)
        all_total = done_existing + total
        if total == 0:
            last_run = {"started_at": t_start, "updated_at": time.time(),
                        "status": "completed" if done_existing else "empty",
                        "all_total": all_total, "processed": done_existing,
                        "ok": 0, "copied": 0, "skip_larger": 0, "err": 0,
                        "done_existing": done_existing, "done_comp": done_comp,
                        "done_copy": done_copy, "done_orig": done_orig}
            self._save_run_progress(job_data, last_run)
            if done_existing:
                result0 = {"all_done": True, "done_existing": done_existing, "done_comp": done_comp,
                           "done_copy": done_copy, "done_orig": done_orig, "elapsed": time.time() - t_start,
                           "err": 0, "marker_verified": marker_verified,
                           "run_sources": getattr(self, "_run_sources", self.sources)}
                run_sources0 = result0["run_sources"]
                mstats = finalize_markers_and_report(dest, run_sources0, groups_all, result0, write_markers=True)
                result0["marker_stats"] = mstats
                result0["dest"] = dest
                self.after(0, self._finish, result0)
            else:
                self.after(0, self._finish, {"fatal": "没有找到可处理的文件。"})
            return
        if done_existing:
            self.after(0, lambda de=done_existing, dc=done_comp, dcp=done_copy, do=done_orig: self._append_log(
                f"断点续传：跳过已完成 {de} 个（压缩 {dc} · 原样复制 {dcp} · 未变小原图 {do}），本次剩余 {total} 个，并行 {workers} 进程（核对耗时 {pf_sec:.1f}s）"))
        else:
            self.after(0, lambda: self._append_log(
                f"待处理 {total} 个文件（待压缩 {len(tasks)} · 原样复制 {len(copies)}），并行 {workers} 进程（核对耗时 {pf_sec:.1f}s）"))
        self.after(0, lambda: self.progress.set(0))

        done = ok = skip_larger = err = copied = 0
        copied_bytes = 0
        skip_bytes = 0
        ok_src_bytes = 0
        ok_out_bytes = 0
        out_bytes = 0
        modes = {}
        errors = []
        cancelled = False
        last_flush = [0.0]

        def make_last_run(status):
            return {"started_at": t_start, "updated_at": time.time(), "status": status,
                    "all_total": all_total,
                    "processed": done_existing + ok + copied + skip_larger + err,
                    "ok": ok, "copied": copied, "skip_larger": skip_larger, "err": err,
                    "done_existing": done_existing, "done_comp": done_comp,
                    "done_copy": done_copy, "done_orig": done_orig}

        def flush_progress(status="running", force=False):
            now = time.time()
            if not force and now - last_flush[0] < 3.0:
                return
            last_flush[0] = now
            self._save_run_progress(job_data, make_last_run(status))

        # ---------- 阶段 1：原样复制（非压缩格式） ----------
        if copies:
            copy_workers = min(8, max(2, workers))
            with cf.ThreadPoolExecutor(max_workers=copy_workers) as ex:
                it_c = iter(copies)
                pending_c = set()
                c_cancelled = False

                def fill_c():
                    while len(pending_c) < copy_workers * 4 and not self.cancel_event.is_set():
                        try:
                            t = next(it_c)
                        except StopIteration:
                            return
                        pending_c.add(ex.submit(copy_one, t))

                fill_c()
                while pending_c:
                    done_c, pending_c = cf.wait(pending_c, return_when=cf.FIRST_COMPLETED)
                    if self.cancel_event.is_set() and not c_cancelled:
                        c_cancelled = True
                        for f in list(pending_c):
                            f.cancel()
                    for fut in done_c:
                        if fut.cancelled():
                            continue
                        rec = fut.result()
                        if rec["status"] == "copied":
                            copied += 1
                            copied_bytes += rec["out_bytes"]
                            out_bytes += rec["out_bytes"]
                        elif not self.cancel_event.is_set():
                            err += 1
                            errors.append({"src": rec["src"], "err": rec["err"]})
                        done += 1
                        flush_progress()
                        now = time.time()
                        if now - self._last_ui >= 0.08 or done == total:
                            self._last_ui = now
                            snap = {"done": done, "total": total, "ok": ok, "copied": copied, "skip": skip_larger, "err": err,
                                    "current": os.path.basename(rec.get("src", "")), "elapsed": now - t_start,
                                    "frac": min(1.0, done / max(total, 1)), "src_bytes": ok_src_bytes + copied_bytes + skip_bytes, "phase": "copy"}
                            self.after(0, self._ui_progress, snap)
                        if self.cancel_event.is_set():
                            cancelled = True
                            break
                    if not self.cancel_event.is_set():
                        fill_c()
            if self.cancel_event.is_set():
                cancelled = True

        # ---------- 阶段 2：压缩（进程池 / 线程调度子进程） ----------
        pending = set()
        it = iter(tasks)

        def submit_more(ex):
            while len(pending) < workers * 2 and not self.cancel_event.is_set():
                try:
                    t = next(it)
                except StopIteration:
                    return
                pending.add(ex.submit(core.convert_one, t))

        if tasks and not self.cancel_event.is_set():
            with cf.ThreadPoolExecutor(max_workers=max(1, workers)) as ex:
                submit_more(ex)
                while pending:
                    done_set, pending = cf.wait(pending, return_when=cf.FIRST_COMPLETED)
                    if self.cancel_event.is_set() and not cancelled:
                        cancelled = True
                        for f in list(pending):
                            f.cancel()
                        core.terminate_active()
                    for fut in done_set:
                        if fut.cancelled():
                            continue
                        try:
                            rec = fut.result()
                        except Exception as e:  # noqa
                            err += 1
                            errors.append({"src": "(unknown)", "err": str(e)[:120]})
                            done += 1
                            continue
                        st = rec["status"]
                        if st == "ok":
                            ok += 1
                            out_bytes += rec["out_bytes"]
                            ok_src_bytes += rec["src_bytes"]
                            ok_out_bytes += rec["out_bytes"]
                            modes[rec["mode"]] = modes.get(rec["mode"], 0) + 1
                        elif st == "error":
                            if not cancelled:
                                err += 1
                                errors.append({"src": rec["src"], "err": rec["err"]})
                        else:
                            # 压缩后没变小（skip-larger 等）：把原图原样复制到输出目录，保证输出完整
                            orig_dst = fallbacks.get(os.path.normcase(rec["dst"])) if rec.get("dst") else None
                            if orig_dst:
                                crec = copy_one((0, rec["src"], orig_dst))
                                if crec["status"] == "copied":
                                    skip_larger += 1
                                    skip_bytes += rec["src_bytes"]
                                    out_bytes += crec["out_bytes"]
                                    modes["orig-copy"] = modes.get("orig-copy", 0) + 1
                                elif not cancelled:
                                    err += 1
                                    errors.append({"src": rec["src"], "err": "原图复制失败: " + str(crec.get("err", ""))[:120]})
                            else:
                                skip_larger += 1
                                skip_bytes += rec["src_bytes"]
                        done += 1
                        flush_progress()
                        now = time.time()
                        if now - self._last_ui >= 0.08 or done == total:
                            self._last_ui = now
                            snap = {"done": done, "total": total, "ok": ok, "copied": copied, "skip": skip_larger, "err": err,
                                    "current": os.path.basename(rec.get("src", "")), "elapsed": now - t_start,
                                    "frac": min(1.0, done / max(total, 1)), "src_bytes": ok_src_bytes + copied_bytes + skip_bytes, "phase": "compress"}
                            self.after(0, self._ui_progress, snap)
                    if not cancelled:
                        submit_more(ex)
        elif self.cancel_event.is_set():
            cancelled = True

        elapsed = time.time() - t_start
        flush_progress("cancelled" if cancelled else "completed", force=True)
        result = {"total": total, "ok": ok, "copied": copied, "copied_bytes": copied_bytes, "skip_larger": skip_larger,
                  "skip_bytes": skip_bytes, "err": err,
                  "errors": errors[:8], "elapsed": elapsed, "out_bytes": out_bytes, "ok_src_bytes": ok_src_bytes,
                  "ok_out_bytes": ok_out_bytes, "modes": modes, "cancelled": cancelled,
                  "done_existing": done_existing, "done_comp": done_comp, "done_copy": done_copy, "done_orig": done_orig,
                  "all_total": all_total, "marker_verified": marker_verified,
                  "run_sources": getattr(self, "_run_sources", self.sources), "dest": dest}
        mstats = finalize_markers_and_report(dest, result["run_sources"], groups_all, result, write_markers=True)
        result["marker_stats"] = mstats
        self.after(0, self._finish, result)

    def _finish(self, res):
        self.running = False
        self._set_controls_running(False)
        if res.get("fatal"):
            self.status_var.set("未开始：" + res["fatal"])
            self.detail_var.set("")
            self._append_log("错误：" + res["fatal"])
            messagebox.showerror("提示", res["fatal"])
            return
        if res.get("all_done"):
            de = res["done_existing"]
            self.progress.set(1.0)
            self.status_var.set(f"全部已完成：{de} 个输出已存在（断点续传），无需重新处理")
            self.detail_var.set("进度已保存；如需强制重压，可清空输出文件夹后重试")
            msg = (f"断点续传：已完成 {de} 个（压缩 {res['done_comp']} · 原样复制 {res['done_copy']} · "
                   f"未变小原图 {res.get('done_orig', 0)}），无需重新处理")
            self._append_log(msg)
            ms = res.get("marker_stats") or {}
            self._append_log(f"目录标记：核对通过 {ms.get('ok_groups', 0)}/{ms.get('groups', 0)} 个（本次新写/更新 {ms.get('written', 0) + ms.get('refreshed', 0)} 个）；任务完成说明：{TASK_REPORT_FILENAME}")
            if os.path.isdir(self.output_dir):
                self.btn_open.configure(state="normal")
            return
        ok = res["ok"]
        copied = res["copied"]
        skip_larger = res["skip_larger"]
        total = res["total"]
        el = res["elapsed"]
        skip_b = res.get("skip_bytes", 0)
        total_in = res["ok_src_bytes"] + res["copied_bytes"] + skip_b
        total_out = res["ok_out_bytes"] + res["copied_bytes"] + skip_b
        if res["cancelled"]:
            extra = f" · 未变小存原图 {skip_larger}" if skip_larger else ""
            self.status_var.set(f"已取消：已完成 {ok + copied + skip_larger} / {total}（压缩 {ok} · 复制 {copied}{extra}）")
            self.detail_var.set(f"输出 {human_size(res['out_bytes'])} · 用时 {fmt_secs(el)} · 进度已保存，下次自动续传")
            self._append_log(f"已取消：压缩 {ok} · 复制 {copied} / 共 {total}，输出 {human_size(res['out_bytes'])}，用时 {fmt_secs(el)}")
            self._append_log("进度已保存：下次打开会自动恢复任务，点「开始压缩」即可直接续传")
        else:
            pct = (1 - total_out / total_in) * 100 if total_in else 0.0
            self.progress.set(1.0)
            msg = f"完成：压缩成功 {ok} 张"
            if copied:
                msg += f" · 原样复制 {copied} 个"
            if skip_larger:
                msg += f" · 未变小存原图 {skip_larger} 张"
            if res.get("done_existing"):
                msg += f" · 已存在跳过 {res['done_existing']} 个（续传）"
            if res["err"]:
                msg += f" · 失败 {res['err']} 个"
            self.status_var.set(msg)
            detail = (f"{human_size(total_in)} → {human_size(total_out)}（-{pct:.1f}%）· "
                      f"用时 {fmt_secs(el)}（{(ok + copied + skip_larger) / max(el, 0.001):.1f} 文件/s）")
            self.detail_var.set(detail)
            self._append_log(msg)
            self._append_log(detail)
            if res["modes"]:
                self._append_log("编码模式：" + "，".join(f"{k}×{v}" for k, v in sorted(res["modes"].items())))
            for e in res["errors"]:
                self._append_log(f"失败：{os.path.basename(e['src'])} — {e['err']}")
        ms = res.get("marker_stats") or {}
        if ms:
            self._append_log(
                f"目录标记「{MARKER_FILENAME}」：{ms.get('ok_groups', 0)}/{ms.get('groups', 0)} 个含图片目录已标记"
                f"（新写 {ms.get('written', 0)} · 更新 {ms.get('refreshed', 0)} · 已存在保留 {ms.get('kept', 0)}"
                + (f" · 清理过期标记 {ms['removed_stale']}" if ms.get('removed_stale') else "") + "）")
        if ms.get("report_path"):
            self._append_log(f"已生成任务说明：{ms['report_path']}")
        elif ms.get("report_error"):
            self._append_log(f"任务说明写入失败：{ms['report_error']}")
        if os.path.isdir(self.output_dir):
            self.btn_open.configure(state="normal")

    def _open_output(self):
        if self.output_dir and os.path.isdir(self.output_dir):
            try:
                os.startfile(self.output_dir)
            except Exception as e:  # noqa
                self._append_log(f"无法打开输出文件夹：{e}")

    def _on_close(self):
        if self.running:
            if not messagebox.askyesno("正在压缩", "压缩仍在进行，确定退出吗？\n未完成的文件不会写入输出文件夹；已完成文件会保留，下次自动续传。"):
                return
            self.cancel_event.set()
            core.terminate_active()
        try:
            self._save_session()
        except Exception:  # noqa
            pass
        self.destroy()


def main():
    app = App()
    app.mainloop()


if __name__ == "__main__":
    main()
