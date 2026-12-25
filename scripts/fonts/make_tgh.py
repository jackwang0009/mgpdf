"""从 Unicode 的 Unihan.zip 生成《通用规范汉字表》字表（assets/fonts/tgh-2013.txt）。

字表已经入库，做字体用不着再跑这个脚本；只有要换 Unicode 版本、或者核对字表时才跑：

    python -I -X utf8 scripts\\fonts\\make_tgh.py --unihan Unihan.zip --out assets\\fonts\\tgh-2013.txt

Unihan.zip 从 https://www.unicode.org/Public/<版本>/ucd/Unihan.zip 下载。
"""

import argparse
import hashlib
import re
import sys
import zipfile
from pathlib import Path

LINE = re.compile(r'^U\+([0-9A-F]+)\tkTGH\t2013:(\d+)$')
VERSION = re.compile(r'^# Unicode Version ([0-9.]+)', re.MULTILINE)
COPYRIGHT = re.compile(r'^# (©.*)$', re.MULTILINE)
EXPECTED = 8105


def read_tgh(unihan: Path):
    """返回（序号 → 码点，Unicode 版本，版权行）。"""
    table, version, copyright_line = {}, '', ''
    with zipfile.ZipFile(unihan) as archive:
        for name in archive.namelist():
            text = archive.read(name).decode('utf-8')
            found = False
            for line in text.splitlines():
                match = LINE.match(line)
                if not match:
                    continue
                code, index = int(match.group(1), 16), int(match.group(2))
                if index in table:
                    raise SystemExit(f'序号 {index} 出现了两次')
                table[index] = code
                found = True
            if found:
                version = VERSION.search(text).group(1)
                copyright_line = COPYRIGHT.search(text).group(1)
    return table, version, copyright_line


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--unihan', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()

    table, version, copyright_line = read_tgh(args.unihan)
    if sorted(table) != list(range(1, EXPECTED + 1)) or len(set(table.values())) != EXPECTED:
        raise SystemExit(f'字表应该是 1–{EXPECTED} 号、{EXPECTED} 个不同的字，读到 {len(table)} 个')
    digest = hashlib.sha256(args.unihan.read_bytes()).hexdigest()
    lines = [
        '# 《通用规范汉字表》（2013 年国务院公布）全部 8105 字，内置字体的字集之一（scripts/fonts/font_charset.py）。',
        f'# 来源：Unicode {version} 的 Unihan 数据库（Unihan.zip 里的 kTGH 字段），按表里的序号排列。',
        f'# 下载：https://www.unicode.org/Public/{version}/ucd/Unihan.zip',
        f'# SHA-256：{digest}',
        f'# 版权：{copyright_line}',
        '# 按 Unicode License v3 使用和分发，全文见 assets/fonts/licenses/Unicode-3.0.txt。',
        '# 本文件由 scripts/fonts/make_tgh.py 生成，不要手改。',
        '# 每行一个字：序号<Tab>U+码点<Tab>字',
    ]
    lines += [f'{i}\tU+{table[i]:04X}\t{chr(table[i])}' for i in range(1, EXPECTED + 1)]
    args.out.write_bytes(('\n'.join(lines) + '\n').encode('utf-8'))
    print(f'写出 {args.out}：{len(table)} 字（Unicode {version}）')


if __name__ == '__main__':
    sys.exit(main())
