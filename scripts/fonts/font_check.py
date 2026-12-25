"""核对做出来的字体：保留名、字集、样式标记和行高、抽 200 个字比轮廓。

build_fonts.py 每做一个就核对一遍。想单独核对一个目录里现成的文件：

    python -I -X utf8 scripts\\fonts\\font_check.py --manifest assets\\fonts\\manifest.json ^
        --tgh assets\\fonts\\tgh-2013.txt --downloads target\\fonts-build\\download --fonts assets\\fonts
"""

import argparse
import io
import random
import sys
from dataclasses import dataclass, field
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.ttLib import TTFont

import font_charset
from font_recipe import contains_reserved, load_manifest, read_source, sha256_of

SAMPLE_SIZE = 200
SAMPLE_SEED = 20261225
# 抽查时一定要看的几个字：最常用的、笔画多的、扩展区的、数字和标点
ALWAYS_SAMPLED = '一的中国人名地标签货运龘齉䶮喆𠀾0123456789Aag，。（）￥'
DROPPED_TABLES = ('vhea', 'vmtx', 'VORG', 'DSIG', 'fpgm', 'prep', 'cvt ')
METRICS = (
    ('head', ('unitsPerEm',)),
    ('hhea', ('ascent', 'descent', 'lineGap')),
    (
        'OS/2',
        ('sTypoAscender', 'sTypoDescender', 'sTypoLineGap', 'usWinAscent', 'usWinDescent'),
    ),
)


@dataclass
class Report:
    file: str
    size: int
    sha256: str
    glyphs: int = 0
    characters: int = 0
    covered: int = 0
    missing_in_source: list = field(default_factory=list)
    sampled: int = 0
    errors: list = field(default_factory=list)


def allowed_texts(font: TTFont):
    """可以带保留名的只有版权行：名字表的 nameID 0 和 CFF 的 Notice、Copyright。"""
    texts = [record.toUnicode() for record in font['name'].names if record.nameID == 0]
    if 'CFF ' in font:
        top = font['CFF '].cff.topDictIndex[0]
        texts += [getattr(top, a) for a in ('Notice', 'Copyright') if hasattr(top, a)]
    return texts


def table_at(data: bytes, offset: int) -> str:
    """文件里某个位置属于哪张表（报告用）。"""
    reader = TTFont(io.BytesIO(data), lazy=True).reader
    for tag, entry in reader.tables.items():
        if entry.offset <= offset < entry.offset + entry.length:
            return str(tag)
    return '表目录'


def reserved_hits(data: bytes, reserved_names, allowed):
    """在整个文件里找保留名（UTF-16BE、UTF-8 两种写法，西文不分大小写），版权行本身先抹掉。"""
    masked = bytearray(data)
    for text in allowed:
        for encoding in ('utf-16-be', 'utf-8', 'latin-1'):
            try:
                needle = text.encode(encoding)
            except UnicodeEncodeError:
                continue
            start = masked.find(needle) if needle else -1
            while start >= 0:
                masked[start : start + len(needle)] = bytes(len(needle))
                start = masked.find(needle, start + len(needle))
    lowered = bytes(masked).lower()
    hits = []
    for name in reserved_names:
        for encoding in ('utf-16-be', 'utf-8'):
            start = lowered.find(name.encode(encoding).lower())
            if start >= 0:
                hits.append((name, encoding, start))
    return hits


def check_names(data: bytes, font: TTFont, spec) -> list:
    errors = []
    reserved = spec.source.reserved_names
    for name, encoding, offset in reserved_hits(data, reserved, allowed_texts(font)):
        errors.append(
            f'版权行以外还有保留名“{name}”（{encoding}，位置 {offset}，{table_at(data, offset)}）'
        )
    for record in font['name'].names:
        if record.nameID != 0 and contains_reserved(record.toUnicode(), reserved):
            errors.append(f'名字表 nameID {record.nameID} 里有保留名：{record.toUnicode()}')

    def name_of(name_id, language):
        record = font['name'].getName(name_id, 3, 1, language)
        return record.toUnicode() if record else None

    expected = {
        (1, 0x409): spec.family,
        (2, 0x409): spec.style,
        (4, 0x409): spec.full_name(spec.family),
        (6, 0x409): spec.postscript_name,
        (5, 0x409): spec.version_string,
        (1, 0x804): spec.family_zh,
        (4, 0x804): spec.full_name(spec.family_zh),
    }
    for (name_id, language), value in expected.items():
        if name_of(name_id, language) != value:
            errors.append(f'名字表 nameID {name_id}（{language:#x}）应该是“{value}”')
    license_text = name_of(13, 0x409) or ''
    if 'Open Font License' not in license_text or not name_of(14, 0x409):
        errors.append('名字表里的许可说明（13）、许可网址（14）应该写 OFL')
    if 'CFF ' in font:
        cff = font['CFF '].cff
        top = cff.topDictIndex[0]
        names = [cff.fontNames[0], top.FullName, top.FamilyName]
        names += [entry.FontName for entry in getattr(top, 'FDArray', [])]
        for value in names:
            if not value.startswith((spec.postscript_name, spec.family)):
                errors.append(f'CFF 里的名字没改：{value}')
    return errors


def check_copyright(font: TTFont, source: TTFont) -> list:
    """版权行原样：名字表 nameID 0 逐条一样。"""

    def lines(f):
        return sorted(
            (r.platformID, r.platEncID, r.langID, r.toUnicode())
            for r in f['name'].names
            if r.nameID == 0
        )

    return [] if lines(font) == lines(source) else ['版权行（nameID 0）和原字体不一样']


def check_style(font: TTFont, source: TTFont, spec) -> list:
    errors = []
    os2, head = font['OS/2'], font['head']
    bold = spec.bold
    checks = (
        ('OS/2 fsType', os2.fsType, 0),
        ('OS/2 usWeightClass', os2.usWeightClass, spec.weight),
        ('OS/2 fsSelection 的 BOLD', bool(os2.fsSelection & 0x20), bold),
        ('OS/2 fsSelection 的 REGULAR', bool(os2.fsSelection & 0x40), not bold),
        ('head macStyle 的 BOLD', bool(head.macStyle & 1), bold),
        ('OS/2 fsSelection 的 ITALIC', bool(os2.fsSelection & 0x01), False),
    )
    for what, actual, expected in checks:
        if actual != expected:
            errors.append(f'{what} 是 {actual}，应该是 {expected}')
    for tag, attributes in METRICS:
        for attribute in attributes:
            ours, theirs = getattr(font[tag], attribute), getattr(source[tag], attribute)
            if ours != theirs:
                errors.append(f'{tag} 的 {attribute}（行高）是 {ours}，原字体是 {theirs}')
    errors += [f'不该带的表：{tag}' for tag in DROPPED_TABLES if tag in font]
    return errors


def check_coverage(font: TTFont, source: TTFont, codepoints, report: Report):
    ours, theirs = font.getBestCmap(), source.getBestCmap()
    report.characters = len(codepoints)
    report.covered = sum(1 for code in codepoints if code in ours)
    report.missing_in_source = sorted(code for code in codepoints if code not in theirs)
    lost = [code for code in codepoints if code in theirs and code not in ours]
    if lost:
        shown = ''.join(map(chr, sorted(lost)[:30]))
        report.errors.append(f'原字体有、裁出来没有的字 {len(lost)} 个：{shown}')


def sample_codepoints(codes, size=SAMPLE_SIZE):
    """抽查哪些字：固定的几个加随机的（种子固定，每次一样）。"""
    available = sorted(codes)
    always = [ord(c) for c in ALWAYS_SAMPLED if ord(c) in codes]
    rest = [code for code in available if code not in set(always)]
    picked = random.Random(SAMPLE_SEED).sample(rest, min(size - len(always), len(rest)))
    return always + picked


def outline(font: TTFont, glyph_set, name):
    pen = DecomposingRecordingPen(glyph_set)
    glyph_set[name].draw(pen)
    return pen.value, font['hmtx'][name]


def check_outlines(font: TTFont, source: TTFont, codepoints, report: Report):
    ours, theirs = font.getBestCmap(), source.getBestCmap()
    our_set, their_set = font.getGlyphSet(), source.getGlyphSet()
    codes = sample_codepoints([c for c in codepoints if c in theirs and c in ours])
    different = [
        chr(code)
        for code in codes
        if outline(font, our_set, ours[code]) != outline(source, their_set, theirs[code])
    ]
    report.sampled = len(codes)
    if different:
        report.errors.append(f'抽查的 {len(codes)} 个字里轮廓或进距不一样的：{"".join(different[:30])}')


def check_font(spec, data: bytes, source_data: bytes, codepoints) -> Report:
    report = Report(spec.file, len(data), sha256_of(data))
    font = TTFont(io.BytesIO(data))
    source = TTFont(io.BytesIO(source_data))
    report.glyphs = font['maxp'].numGlyphs
    if not spec.modified:
        if data != source_data:
            report.errors.append('应该原样带，但内容和原文件不一样')
        check_coverage(font, source, codepoints, report)
        return report
    report.errors += check_names(data, font, spec)
    report.errors += check_copyright(font, source)
    report.errors += check_style(font, source, spec)
    check_coverage(font, source, codepoints, report)
    check_outlines(font, source, codepoints, report)
    return report


def describe(report: Report) -> str:
    text = (
        f'{report.file}: {report.size} 字节，SHA-256 {report.sha256}\n'
        f'    字形 {report.glyphs}，字集 {report.characters} 个码点里有 {report.covered} 个'
    )
    if report.missing_in_source:
        shown = ''.join(chr(c) for c in report.missing_in_source[:20])
        text += f'（原字体缺 {len(report.missing_in_source)} 个：{shown}…）'
    if report.sampled:
        text += f'\n    抽查 {report.sampled} 个字，轮廓和进距与原字体比对'
    for error in report.errors:
        text += f'\n    错误：{error}'
    return text


def main():
    parser = argparse.ArgumentParser(description='核对做好的内置字体')
    parser.add_argument('--manifest', type=Path, required=True)
    parser.add_argument('--tgh', type=Path, required=True)
    parser.add_argument('--downloads', type=Path, required=True)
    parser.add_argument('--fonts', type=Path, required=True)
    args = parser.parse_args()
    manifest = load_manifest(args.manifest)
    codepoints = font_charset.charset(args.tgh)
    failed = False
    for spec in manifest.fonts:
        data = (args.fonts / spec.file).read_bytes()
        report = check_font(spec, data, read_source(spec, args.downloads), codepoints)
        if report.size != spec.size or report.sha256 != spec.sha256:
            report.errors.append('大小或 SHA-256 和清单里的不一样')
        print(describe(report))
        failed = failed or bool(report.errors)
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
