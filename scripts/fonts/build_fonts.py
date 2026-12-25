"""按清单做出全部内置字体：裁字、改名、核对，大小和 SHA-256 对得上清单才写到输出目录。

一般经 scripts\\build-fonts.ps1 跑（它先下载原字体、装好虚拟环境）。直接跑：

    python -I -X utf8 scripts\\fonts\\build_fonts.py --manifest assets\\fonts\\manifest.json ^
        --tgh assets\\fonts\\tgh-2013.txt --downloads target\\fonts-build\\download --out assets\\fonts
"""

import argparse
import os
import re
import sys
import time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import font_charset
from font_check import check_font, describe
from font_recipe import load_manifest, make_font, read_source

# 机器上常常同时在编译别的东西，最多开 4 个进程
MAX_JOBS = 4
FONT_SUFFIXES = ('.ttf', '.otf', '.ttc')


def build_one(job):
    spec, downloads, out, codepoints = job
    started = time.monotonic()
    source = read_source(spec, downloads)
    data = make_font(spec, source, codepoints)
    report = check_font(spec, data, source, codepoints)
    (out / f'{spec.file}.part').write_bytes(data)
    return report, time.monotonic() - started


def record_outputs(path: Path, reports):
    """把大小和 SHA-256 记回清单：只换那两个值，别的排版不动。"""
    text = path.read_text(encoding='utf-8')
    for report in reports:
        start = text.index(f'"file": "{report.file}"', text.index('"fonts"'))
        end = text.index('}', start)
        block = text[start:end]
        block = re.sub(r'"size": \d+', f'"size": {report.size}', block)
        block = re.sub(r'"sha256": "[0-9a-f]*"', f'"sha256": "{report.sha256}"', block)
        text = text[:start] + block + text[end:]
    path.write_bytes(text.encode('utf-8'))


def stray_fonts(out: Path, manifest):
    """输出目录里清单以外的字体文件：引擎会扫这个目录，多出来的要让人知道。"""
    listed = {spec.file for spec in manifest.fonts}
    return sorted(
        p.name for p in out.iterdir() if p.suffix.lower() in FONT_SUFFIXES and p.name not in listed
    )


def main():
    parser = argparse.ArgumentParser(description='裁字、改名做出内置字体')
    parser.add_argument('--manifest', type=Path, required=True)
    parser.add_argument('--tgh', type=Path, required=True)
    parser.add_argument('--downloads', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--jobs', type=int, default=MAX_JOBS)
    parser.add_argument('--update-manifest', action='store_true')
    args = parser.parse_args()

    manifest = load_manifest(args.manifest)
    codepoints = font_charset.charset(args.tgh)
    args.out.mkdir(parents=True, exist_ok=True)
    jobs = max(1, min(args.jobs, MAX_JOBS, os.cpu_count() or 1))
    print(f'字集 {len(codepoints)} 个码点；{len(manifest.fonts)} 个字体，{jobs} 个进程')

    with ProcessPoolExecutor(jobs) as pool:
        results = list(
            pool.map(
                build_one,
                [(spec, args.downloads, args.out, codepoints) for spec in manifest.fonts],
            )
        )

    failed = False
    for spec, (report, seconds) in zip(manifest.fonts, results):
        if not args.update_manifest and (report.size, report.sha256) != (spec.size, spec.sha256):
            report.errors.append(
                f'大小或 SHA-256 和清单里的不一样（清单 {spec.size} 字节 {spec.sha256}）。'
                '改了裁字做法或换了原字体的话，用 -UpdateManifest 重记'
            )
        print(describe(report))
        print(f'    用时 {seconds:.0f} 秒')
        failed = failed or bool(report.errors)

    parts = [args.out / f'{spec.file}.part' for spec in manifest.fonts]
    if failed:
        for part in parts:
            part.unlink(missing_ok=True)
        print('有字体没通过核对，什么也没写出', file=sys.stderr)
        return 1
    for spec, part in zip(manifest.fonts, parts):
        part.replace(args.out / spec.file)
    if args.update_manifest:
        record_outputs(args.manifest, [report for report, _ in results])
        print(f'已把大小和 SHA-256 记进 {args.manifest}')
    for name in stray_fonts(args.out, manifest):
        print(f'提醒：{args.out} 里有清单以外的字体 {name}，引擎也会扫到它', file=sys.stderr)
    return 0


if __name__ == '__main__':
    sys.exit(main())
