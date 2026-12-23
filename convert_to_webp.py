# -*- coding: utf-8 -*-
"""批量图片转 WebP 的最佳实践脚本（官方 cwebp / gif2webp，纯标准库；仅 BMP 需要 Pillow）。

策略（基于两批共 200 张样本实测，详见 report.html / SAMPLE2_report.html）:
  - JPG/JPEG/TIFF : cwebp 有损 q=82（默认）、method=6、-sharp_yuv、去元数据
  - PNG           : cwebp 有损 q=85（默认）、method=6、-sharp_yuv、去元数据
                    若输出 > 原 PNG 的 30%（网点/噪点密集、有损不划算的图），
                    自动再编码一次 near-lossless 60 并取两者较小者
  - GIF（动图/静图）: 默认 gif2webp 无损 -min_size（自动合并重复帧，像素无损，保留时长与循环），
                    仅在输出比原 GIF 更小时采用，否则保留原 GIF；
                    --gif-mode 可选: lossless（默认）/ mixed（有损+无损逐帧，体积约再省 26%）
                    / avif（动画 AVIF q60 4:4:4，体积仅约原 GIF 的 16%，需播放器支持 AVIF 动画）
                    / lossy（不推荐长动图）/ skip
                    注: avif 模式用 Pillow 编码，输出固定无限循环（Pillow 无法指定 loop 次数），
                    且比 gif2webp 慢；另外 GIF 全部不透明时按 RGB 编码体积更小
  - BMP           : 用 Pillow 解码为临时 PNG 后走 PNG 流程（cwebp 不直接支持 BMP 输入）
  - 已为 WebP 的文件：跳过并在日志中记录
  - 输出比原文件还大时：保留原图（不写更大的文件），除非加 --keep-larger

用法示例:
  # 只演练，不写文件
  python convert_to_webp.py --src "I:\\" --out "D:\\images_webp" --dry-run

  # 转换到镜像目录（保留原图，最安全）
  python convert_to_webp.py --src "I:\\" --out "D:\\images_webp"

  # 就地转换：成功后删除原文件（校验通过且新文件更小才删）
  python convert_to_webp.py --src "I:\\" --replace --workers 12
"""
import argparse
import concurrent.futures as cf
import csv
import os
import shutil
import subprocess
import sys
import threading
import time

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
SRC_EXTS = {".jpg", ".jpeg", ".png", ".tif", ".tiff", ".gif", ".bmp"}
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0) | 0x4000  # CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
LOG_LOCK = threading.Lock()
_ACTIVE_PROCS = set()
_ACTIVE_LOCK = threading.Lock()


def terminate_active():
    """Terminate currently running converter child processes (used by GUI cancel)."""
    with _ACTIVE_LOCK:
        procs = list(_ACTIVE_PROCS)
    for p in procs:
        try:
            p.terminate()
        except OSError:
            pass


def find_exe(explicit, name, dirs):
    cands = []
    if explicit:
        cands.append(explicit)
    for d in dirs:
        if d:
            cands.append(os.path.join(d, name))
    w = shutil.which(name)
    if w:
        cands.append(w)
    for c in cands:
        if c and os.path.isfile(c):
            return os.path.abspath(c)
    return None


def is_webp_file(path):
    try:
        with open(path, "rb") as f:
            head = f.read(12)
        return len(head) == 12 and head[:4] == b"RIFF" and head[8:12] == b"WEBP"
    except OSError:
        return False


def is_avif_file(path):
    try:
        with open(path, "rb") as f:
            head = f.read(64)
        return len(head) >= 12 and head[4:8] == b"ftyp" and (b"avif" in head[:32] or b"avis" in head[:32])
    except OSError:
        return False


def _cleanup(*paths):
    for p in paths:
        try:
            if p and os.path.exists(p):
                os.remove(p)
        except OSError:
            pass


def run_cmd(args, timeout=1800):
    """Run a converter process at below-normal priority. Returns (ok, ms, err)."""
    t0 = time.perf_counter()
    try:
        p = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, creationflags=NO_WINDOW)
    except OSError as e:
        return False, (time.perf_counter() - t0) * 1000, str(e)[:160]
    with _ACTIVE_LOCK:
        _ACTIVE_PROCS.add(p)
    try:
        try:
            _, err_b = p.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                p.kill()
                p.communicate(timeout=5)
            except Exception:  # noqa
                pass
            return False, (time.perf_counter() - t0) * 1000, "timeout"
    finally:
        with _ACTIVE_LOCK:
            _ACTIVE_PROCS.discard(p)
    ms = (time.perf_counter() - t0) * 1000
    if p.returncode != 0:
        err = (err_b or b"").decode("utf-8", "replace").strip().replace("\r", " ").replace("\n", " ")[:180]
        return False, ms, err or f"rc={p.returncode}"
    return True, ms, ""


def convert_one(task):
    """返回结果 dict；不抛异常。"""
    (idx, src, dst, a) = task
    ext = os.path.splitext(src)[1].lower()
    src_size = os.path.getsize(src)
    rec = {"idx": idx, "src": src, "dst": dst, "ext": ext, "src_bytes": src_size,
           "out_bytes": 0, "mode": "", "status": "", "ms": 0, "err": ""}
    if a.dry_run:
        rec["status"] = "dry-run"
        return rec
    dst_dir = os.path.dirname(dst)
    try:
        os.makedirs(dst_dir, exist_ok=True)
    except OSError as e:
        rec["status"] = "error"
        rec["err"] = f"mkdir: {e}"
        return rec
    if os.path.exists(dst) and not a.overwrite:
        rec["status"] = "skip-exists"
        rec["out_bytes"] = os.path.getsize(dst)
        return rec

    base = os.path.join(dst_dir, f".{os.path.basename(dst)}.{os.getpid()}.{threading.get_ident()}")
    meta = [] if a.keep_icc else ["-metadata", "none"]
    sharp = [] if a.no_sharp_yuv else ["-sharp_yuv"]

    # ---------- GIF ----------
    if ext == ".gif":
        if a.gif_mode == "skip":
            rec["status"] = "skip-gif"
            return rec
        # 动画 AVIF（Pillow+libavif）：q60 + 4:4:4，先按 RGBA 收集帧，全不透明则转 RGB 再编码
        if a.gif_mode == "avif":
            try:
                from PIL import Image
            except Exception:
                rec["status"] = "error"
                rec["err"] = "GIF->AVIF needs Pillow (pip install pillow)"
                return rec
            tmp = base + ".gif.tmp.avif"
            t0 = time.perf_counter()
            try:
                frames = []
                durs = []
                need_rgba = False
                loop = 0
                with Image.open(src) as im:
                    loop = im.info.get("loop", 0)
                    for i in range(im.n_frames):
                        im.seek(i)
                        im.load()
                        durs.append(int(im.info.get("duration", 0) or 0))
                        fr = im.convert("RGBA")
                        ext_a = fr.getchannel("A").getextrema()
                        if ext_a and ext_a[0] < 255:
                            need_rgba = True
                        frames.append(fr)
                if not need_rgba:
                    frames = [f.convert("RGB") for f in frames]
                frames[0].save(tmp, "AVIF", save_all=True, append_images=frames[1:],
                               duration=durs, quality=a.avif_quality, subsampling="4:4:4", speed=6)
                ms = (time.perf_counter() - t0) * 1000
            except Exception as e:  # noqa
                _cleanup(tmp)
                rec["status"] = "error"
                rec["err"] = f"gif->avif: {e}"[:160]
                return rec
            if not os.path.isfile(tmp) or os.path.getsize(tmp) == 0:
                _cleanup(tmp)
                rec["status"] = "error"
                rec["err"] = "gif->avif produced no output"
                return rec
            mode = f"gif-avif-q{a.avif_quality}" + ("-rgba" if need_rgba else "")
            if loop not in (0, None):
                mode += "(loop->inf)"
            rec["ms"] = round(ms, 1)
            return _finalize(rec, src, dst, src_size, tmp, os.path.getsize(tmp), mode, [tmp], a)

        if not a.gif2webp:
            rec["status"] = "skip-no-gif2webp"
            return rec
        tmp = base + ".gif.tmp.webp"
        if a.gif_mode == "lossy":
            args = [a.gif2webp, "-lossy", "-q", str(a.gif_quality), "-m", "4", "-sharp_yuv",
                    "-min_size", *meta, "-quiet", src, "-o", tmp]
            mode = f"gif-lossy-q{a.gif_quality}"
        elif a.gif_mode == "mixed":
            args = [a.gif2webp, "-mixed", "-q", str(a.gif_quality), "-m", "4", "-sharp_yuv",
                    "-min_size", *meta, "-quiet", src, "-o", tmp]
            mode = f"gif-mixed-q{a.gif_quality}"
        else:
            args = [a.gif2webp, "-min_size", "-m", "4", *meta, "-quiet", src, "-o", tmp]
            mode = "gif-lossless"
        ok, ms, err = run_cmd(args)
        if not ok or not os.path.isfile(tmp) or os.path.getsize(tmp) == 0:
            _cleanup(tmp)
            rec["status"] = "error"
            rec["err"] = err or "gif2webp produced no output"
            return rec
        chosen_tmp, chosen_size = tmp, os.path.getsize(tmp)
        rec["ms"] = round(ms, 1)
        return _finalize(rec, src, dst, src_size, chosen_tmp, chosen_size, mode, [tmp], a)

    # ---------- BMP: Pillow -> temp PNG -> cwebp ----------
    if ext == ".bmp":
        try:
            from PIL import Image
        except Exception:
            rec["status"] = "error"
            rec["err"] = "BMP needs Pillow (pip install pillow)"
            return rec
        tmp_png = base + ".src.png"
        tmp_out = base + ".bmp.tmp.webp"
        try:
            with Image.open(src) as im:
                im.load()
                im.save(tmp_png, "PNG")
        except Exception as e:  # noqa
            _cleanup(tmp_png, tmp_out)
            rec["status"] = "error"
            rec["err"] = f"bmp decode: {e}"[:160]
            return rec
        args = [a.cwebp, "-q", str(a.png_quality), "-m", str(a.effort), *sharp, *meta, "-quiet", tmp_png, "-o", tmp_out]
        ok, ms, err = run_cmd(args)
        _cleanup(tmp_png)
        if not ok or not os.path.isfile(tmp_out) or os.path.getsize(tmp_out) == 0:
            _cleanup(tmp_out)
            rec["status"] = "error"
            rec["err"] = err or "cwebp produced no output"
            return rec
        rec["ms"] = round(ms, 1)
        return _finalize(rec, src, dst, src_size, tmp_out, os.path.getsize(tmp_out), f"bmp-q{a.png_quality}", [tmp_out], a)

    # ---------- JPG / PNG / TIFF: cwebp ----------
    tmp_lossy = base + ".lossy.tmp.webp"
    tmp_nl = base + ".nl.tmp.webp"
    q = a.jpg_quality if ext in (".jpg", ".jpeg") else a.png_quality
    args_lossy = ["-q", str(q), "-m", str(a.effort), *sharp, *meta, "-quiet", src, "-o", tmp_lossy]
    ok, ms1, err = run_cmd([a.cwebp, *args_lossy])
    if not ok or not os.path.isfile(tmp_lossy) or os.path.getsize(tmp_lossy) == 0:
        _cleanup(tmp_lossy, tmp_nl)
        rec["status"] = "error"
        rec["err"] = err or "cwebp produced no output"
        return rec
    lossy_size = os.path.getsize(tmp_lossy)
    chosen_tmp, chosen_size, mode, ms_total = tmp_lossy, lossy_size, f"lossy-q{q}", ms1

    # PNG 自适应：有损压缩率不佳时，再试 near-lossless，取更小者
    if ext == ".png" and a.nl_level >= 0 and lossy_size > a.nl_ratio * src_size:
        args_nl = ["-near_lossless", str(a.nl_level), "-z", "6", *meta, "-quiet", src, "-o", tmp_nl]
        ok2, ms2, _ = run_cmd([a.cwebp, *args_nl])
        ms_total += ms2
        if ok2 and os.path.isfile(tmp_nl):
            nl_size = os.path.getsize(tmp_nl)
            if nl_size < chosen_size:
                chosen_tmp, chosen_size, mode = tmp_nl, nl_size, f"near-lossless-{a.nl_level}"
    rec["ms"] = round(ms_total, 1)
    return _finalize(rec, src, dst, src_size, chosen_tmp, chosen_size, mode, [tmp_lossy, tmp_nl], a)


def _finalize(rec, src, dst, src_size, chosen_tmp, chosen_size, mode, tmps, a):
    """Apply size guard, atomic move, header validation, optional delete-original."""
    others = [p for p in tmps if p != chosen_tmp]
    if chosen_size >= src_size and not a.keep_larger:
        _cleanup(chosen_tmp, *others)
        rec["status"] = "skip-larger"
        rec["out_bytes"] = chosen_size
        rec["mode"] = mode
        return rec
    try:
        os.replace(chosen_tmp, dst)
    except OSError as e:
        _cleanup(chosen_tmp, *others)
        rec["status"] = "error"
        rec["err"] = f"replace: {e}"
        return rec
    _cleanup(*others)
    valid = is_avif_file(dst) if dst.lower().endswith(".avif") else is_webp_file(dst)
    if not valid:
        _cleanup(dst)
        rec["status"] = "error"
        rec["err"] = "output is not valid WEBP/AVIF"
        return rec
    rec["out_bytes"] = chosen_size
    rec["mode"] = mode
    if a.replace:
        try:
            os.remove(src)
        except OSError as e:
            rec["status"] = "error"
            rec["err"] = f"output ok but delete failed: {e}"
            return rec
    rec["status"] = "ok"
    return rec


def main():
    ap = argparse.ArgumentParser(description="批量图片转 WebP（cwebp 并发池 + PNG 近无损兜底 + GIF 无损动图）")
    ap.add_argument("--src", required=True, help="源目录（递归扫描）")
    g = ap.add_mutually_exclusive_group(required=True)
    g.add_argument("--out", help="输出镜像目录（保留原图）")
    g.add_argument("--replace", action="store_true", help="就地转换：输出到原目录，校验成功后删除原文件")
    ap.add_argument("--workers", type=int, default=max(1, (os.cpu_count() or 4) - 2))
    ap.add_argument("--jpg-quality", type=int, default=82)
    ap.add_argument("--png-quality", type=int, default=85)
    ap.add_argument("--effort", type=int, default=6, help="cwebp -m，0..6，默认 6")
    ap.add_argument("--no-sharp-yuv", action="store_true")
    ap.add_argument("--nl-level", type=int, default=60, help="near-lossless 级别（0..100，-1 关闭自适应）")
    ap.add_argument("--nl-ratio", type=float, default=0.30, help="有损输出 > 原PNG该比例时触发近无损对比")
    ap.add_argument("--gif-mode", choices=["lossless", "mixed", "lossy", "avif", "skip"], default="lossless",
                    help="GIF 处理：lossless（默认，像素无损 -min_size）/ mixed（有损+无损逐帧）/ "
                         "avif（动画 AVIF，体积最小，需播放器支持）/ lossy（不推荐长动图）/ skip")
    ap.add_argument("--gif-quality", type=int, default=82, help="--gif-mode mixed/lossy 时使用")
    ap.add_argument("--avif-quality", type=int, default=60, help="--gif-mode avif 时使用（固定 4:4:4 色度）")
    ap.add_argument("--keep-icc", action="store_true", help="保留 ICC 色彩配置（默认全部元数据剥离）")
    ap.add_argument("--keep-larger", action="store_true", help="允许输出比原文件更大的 WebP")
    ap.add_argument("--overwrite", action="store_true", help="输出已存在时也重新转换（默认跳过=可断点续跑）")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--log", default="")
    ap.add_argument("--cwebp", default="")
    ap.add_argument("--gif2webp", default="")
    a = ap.parse_args()

    dirs = [os.path.join(SCRIPT_DIR, "tools"), os.path.join(SCRIPT_DIR, "work", "bin")]
    a.cwebp = find_exe(a.cwebp, "cwebp.exe", dirs)
    if not a.cwebp:
        raise SystemExit("找不到 cwebp.exe：请用 --cwebp 指定路径，或放到脚本同目录的 tools\\cwebp.exe")
    a.gif2webp = find_exe(a.gif2webp, "gif2webp.exe", dirs + [os.path.dirname(a.cwebp)])

    src_root = os.path.abspath(a.src)
    if not os.path.isdir(src_root):
        raise SystemExit(f"源目录不存在: {src_root}")
    out_root = os.path.abspath(a.out) if a.out else src_root
    log_path = a.log or os.path.join(out_root if a.out else os.getcwd(), "convert_log.csv")
    if a.dry_run:
        print("[dry-run] 不写任何文件")

    print(f"cwebp   : {a.cwebp}")
    print(f"gif2webp: {a.gif2webp or '（未找到，GIF 将被跳过）'}")
    print(f"源目录  : {src_root}")
    print(f"输出方式: {'就地替换(删除原图)' if a.replace else '镜像到 ' + out_root}")
    gif_note = ""
    if a.gif_mode in ("lossy", "mixed"):
        gif_note = f"(q={a.gif_quality})"
    elif a.gif_mode == "avif":
        gif_note = f"(q={a.avif_quality}, 4:4:4)"
    print(f"参数    : JPG q={a.jpg_quality} / PNG q={a.png_quality} / method={a.effort} / sharp_yuv={'关' if a.no_sharp_yuv else '开'} / "
          f"PNG自适应近无损={'关' if a.nl_level < 0 else f'开(>{a.nl_ratio:.0%}时 nl={a.nl_level})'} / "
          f"GIF={a.gif_mode}{gif_note} / workers={a.workers}", flush=True)

    # 扫描
    t_scan = time.time()
    tasks = []
    skipped = {"webp": 0}
    total_src_bytes = 0
    idx = 0
    for dirpath, dirnames, filenames in os.walk(src_root):
        dirnames.sort()
        for fn in sorted(filenames):
            ext = os.path.splitext(fn)[1].lower()
            full = os.path.join(dirpath, fn)
            if ext == ".webp":
                skipped["webp"] += 1
                continue
            if ext not in SRC_EXTS:
                continue
            idx += 1
            total_src_bytes += os.path.getsize(full)
            new_ext = ".avif" if (ext == ".gif" and a.gif_mode == "avif") else ".webp"
            if a.replace:
                dst = os.path.splitext(full)[0] + new_ext
            else:
                rel = os.path.relpath(full, src_root)
                dst = os.path.join(out_root, os.path.splitext(rel)[0] + new_ext)
            tasks.append((idx, full, dst, a))
    total = len(tasks)
    if a.limit > 0:
        tasks = tasks[:a.limit]
    print(f"扫描完成: 待转换 {len(tasks)} 张 ({total_src_bytes/1048576:.1f} MB)；跳过已有webp {skipped['webp']}；"
          f"用时 {time.time()-t_scan:.1f}s", flush=True)
    if total == 0:
        return

    t0 = time.time()
    done = 0
    stats = {}
    out_bytes = 0
    ok_src_bytes = 0
    modes = {}
    errors = []
    log_f = None
    log_w = None
    if not a.dry_run:
        os.makedirs(os.path.dirname(log_path) or ".", exist_ok=True)
        log_f = open(log_path, "a", encoding="utf-8-sig", newline="")
        log_w = csv.writer(log_f)
        if log_f.tell() == 0:
            log_w.writerow(["idx", "status", "mode", "src", "dst", "src_bytes", "out_bytes", "ratio", "ms", "err"])
    # 先提交大文件（按体积降序）避免长尾
    tasks.sort(key=lambda t: -os.path.getsize(t[1]))
    try:
        with cf.ThreadPoolExecutor(max_workers=max(1, a.workers)) as ex:
            futs = [ex.submit(convert_one, t) for t in tasks]
            for fut in cf.as_completed(futs):
                rec = fut.result()
                done += 1
                st = rec["status"]
                stats[st] = stats.get(st, 0) + 1
                if st == "ok":
                    out_bytes += rec["out_bytes"]
                    ok_src_bytes += rec["src_bytes"]
                    modes[rec["mode"]] = modes.get(rec["mode"], 0) + 1
                elif st == "error":
                    errors.append(rec)
                if log_w:
                    with LOG_LOCK:
                        ratio = (rec["out_bytes"] / rec["src_bytes"]) if rec["src_bytes"] and rec["out_bytes"] else ""
                        log_w.writerow([rec["idx"], st, rec["mode"], rec["src"], rec["dst"], rec["src_bytes"],
                                        rec["out_bytes"], f"{ratio:.4f}" if ratio != "" else "", rec["ms"], rec["err"]])
                        if done % 20 == 0:
                            log_f.flush()
                if done % 25 == 0 or done == len(tasks):
                    el = time.time() - t0
                    rate = done / el if el > 0 else 0
                    eta = (len(tasks) - done) / rate if rate > 0 else 0
                    print(f"  {done}/{len(tasks)}  {rate:.2f} 张/s  已用 {el:.0f}s  预计剩余 {eta:.0f}s  ok={stats.get('ok', 0)} err={stats.get('error', 0)}", flush=True)
    finally:
        if log_f:
            log_f.close()

    el = time.time() - t0
    print("\n=== 完成 ===")
    print(f"状态统计: {stats}")
    if modes:
        print(f"编码模式: {modes}")
    if a.dry_run:
        print(f"dry-run 扫描 {len(tasks)} 张 / {total_src_bytes/1048576:.1f} MB，用时 {el:.1f}s")
    else:
        saved = 100.0 * (1 - out_bytes / ok_src_bytes) if ok_src_bytes else 0.0
        print(f"成功 {stats.get('ok', 0)} 张：输入 {ok_src_bytes/1048576:.1f} MB -> 输出 {out_bytes/1048576:.1f} MB（体积 {saved:.1f}% 节省）")
        print(f"耗时 {el:.1f}s（{len(tasks)/el:.2f} 张/s）；日志: {log_path}")
    if errors:
        print(f"失败 {len(errors)} 张，前几条：")
        for e in errors[:8]:
            print(f"  [{e['status']}] {e['err']} :: {e['src']}")


if __name__ == "__main__":
    main()
