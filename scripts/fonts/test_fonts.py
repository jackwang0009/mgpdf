"""内置字体脚本的测试。用现造的小字体，不需要下载原字体；在装好的虚拟环境里跑：

    target\\fonts-build\\venv\\Scripts\\python.exe -I -X utf8 -m unittest discover -s scripts\\fonts -v
"""

import io
import json
import re
import shutil
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.t2CharStringPen import T2CharStringPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

import font_charset
from build_fonts import record_outputs
from font_check import check_names, check_style, outline, reserved_hits
from font_recipe import (
    FontSpec,
    Source,
    copyright_only,
    load_manifest,
    make_font,
    rename,
    rename_cff,
    save,
)

REPO = Path(__file__).resolve().parents[2]
ASSETS = REPO / 'assets' / 'fonts'
TGH = ASSETS / 'tgh-2013.txt'

RESERVED = ('霞鹜', 'LXGW')
# CFF 里的字符串只能是西文，版权行也就用西文写
COPYRIGHT = "Copyright 2021 LXGW (https://example.invalid/lxgw), with Reserved Font Name 'LXGW'."
CHARACTERS = 'AB中国'


def spec(weight=400, modified=True, reserved=RESERVED, file='MagPDFKai-Regular.ttf'):
    source = Source(
        id='test',
        name='测试字体',
        version='v1.530',
        url='',
        file='',
        sha256='',
        size=0,
        license='OFL-1.1',
        license_file='',
        copyright=COPYRIGHT,
        reserved_names=reserved,
        homepage='',
    )
    return FontSpec(
        file=file,
        source=source,
        member='',
        modified=modified,
        family='MagPDF Kai',
        family_zh='MagPDF 楷体',
        style='Bold' if weight >= 600 else 'Regular',
        weight=weight,
        kind='kai',
        preview=False,
        size=0,
        sha256='',
        subset_revision=1,
    )


def square(pen, offset):
    pen.moveTo((offset, 0))
    pen.lineTo((offset, 500))
    pen.lineTo((offset + 400, 500))
    pen.lineTo((offset + 400, 0))
    pen.closePath()


def build_source(cff=False, weight=400):
    """一款带保留名、厂商标记也是保留名的小字体：A B 中 国 四个字，每个字一个方块。"""
    bold = weight >= 600
    order = ['.notdef'] + [f'uni{ord(c):04X}' for c in CHARACTERS]
    builder = FontBuilder(1000, isTTF=not cff)
    builder.setupGlyphOrder(order)
    builder.setupCharacterMap({ord(c): f'uni{ord(c):04X}' for c in CHARACTERS})
    if cff:
        charstrings = {}
        for index, name in enumerate(order):
            pen = T2CharStringPen(1000, None)
            square(pen, 20 * index)
            charstrings[name] = pen.getCharString()
        builder.setupCFF(
            'LXGWTest-Regular',
            {
                'FullName': 'LXGW Test',
                'FamilyName': 'LXGW Test',
                'Notice': f'{COPYRIGHT} LXGW is a trademark of LXGW.',
            },
            charstrings,
            {},
        )
    else:
        glyphs = {}
        for index, name in enumerate(order):
            pen = TTGlyphPen(None)
            square(pen, 20 * index)
            glyphs[name] = pen.glyph()
        builder.setupGlyf(glyphs)
    builder.setupHorizontalMetrics({name: (1000, 20 * i) for i, name in enumerate(order)})
    builder.setupHorizontalHeader(ascent=928, descent=-256)
    builder.setupNameTable(
        {
            'copyright': COPYRIGHT,
            'familyName': 'LXGW WenKai',
            'styleName': 'Bold' if bold else 'Regular',
            'uniqueFontIdentifier': 'LXGW WenKai:Version 1.530',
            'fullName': 'LXGW WenKai',
            'version': 'Version 1.530',
            'psName': 'LXGWWenKai-Regular',
            'manufacturer': 'LXGW / Fontworks Inc.',
            'designer': 'Fontworks Inc.',
            'vendorURL': 'https://example.invalid/lxgw',
            'licenseDescription': 'This Font Software is licensed under the SIL Open Font License, Version 1.1.',
            'licenseInfoURL': 'https://openfontlicense.org',
            'sampleText': '落霞与孤鹜齐飞',
        },
        mac=False,
    )
    # FontBuilder 加不了中文名，直接往名字表里写
    builder.font['name'].setName('霞鹜文楷', 1, 3, 1, 0x804)
    builder.setupOS2(
        sTypoAscender=880,
        sTypoDescender=-120,
        usWinAscent=1032,
        usWinDescent=285,
        usWeightClass=weight,
        fsType=0,
        fsSelection=0x20 if bold else 0x40,
        achVendID='LXGW',
    )
    builder.setupPost()
    builder.font['head'].macStyle = 1 if bold else 0
    builder.font['head'].created = builder.font['head'].modified = 3_800_000_000
    builder.font.recalcTimestamp = False
    buffer = io.BytesIO()
    builder.save(buffer)
    return buffer.getvalue()


def load(data):
    return TTFont(io.BytesIO(data))


def codes(text):
    return {ord(c) for c in text}


class CharsetTest(unittest.TestCase):
    def test_tgh_list_is_complete(self):
        table = font_charset.read_tgh(TGH)
        self.assertEqual(len(table), 8105)
        self.assertEqual(chr(table[0]), '一')
        for character in '䶮喆堃𨱔':
            self.assertIn(ord(character), table)

    def test_all_21003_gbk_hanzi_are_included(self):
        areas = [  # GBK/2、GBK/3、GBK/4
            (range(0xB0, 0xF8), range(0xA1, 0xFF)),
            (range(0x81, 0xA1), [t for t in range(0x40, 0xFF) if t != 0x7F]),
            (range(0xAA, 0xFF), [t for t in range(0x40, 0xA1) if t != 0x7F]),
        ]
        found = {0x9FB4, 0x9FB5, 0x9FB6, 0x9FB7, 0x9FB8, 0x9FB9, 0x9FBA, 0x9FBB}
        found |= {0x20087, 0x20089, 0x200CC, 0x215D7, 0x2298F, 0x241FE}
        for leads, trails in areas:
            for lead in leads:
                for trail in trails:
                    text = bytes([lead, trail]).decode('gb18030', errors='ignore')
                    if len(text) == 1 and not 0xE000 <= ord(text) <= 0xF8FF:
                        found.add(ord(text))
        self.assertEqual(len(found), 21003)
        self.assertLessEqual(found, font_charset.gbk())

    def test_symbols_latin_and_punctuation_are_included(self):
        charset = font_charset.charset(TGH)
        for character in ' ÿŁſ·・—―…“”‘’〇々￥€℃№①⒈Ⅰ←√±×÷（），。、：ａＡ０':
            self.assertIn(ord(character), charset, character)
        self.assertNotIn(0x7F, charset)
        self.assertNotIn(0xE000, charset)


class RenameTest(unittest.TestCase):
    def rename(self, cff):
        font = load(build_source(cff=cff))
        rename(font, spec())
        data = save(font)
        return data, load(data)

    def test_reserved_names_only_remain_in_the_copyright_line(self):
        for cff in (False, True):
            data, font = self.rename(cff)
            self.assertEqual(check_names(data, font, spec()), [])
            allowed = [r.toUnicode() for r in font['name'].names if r.nameID == 0]
            if cff:
                allowed.append(font['CFF '].cff.topDictIndex[0].Notice)
            self.assertEqual(reserved_hits(data, RESERVED, allowed), [])
            self.assertEqual(font['name'].getName(0, 3, 1, 0x409).toUnicode(), COPYRIGHT)

    def test_family_style_and_postscript_names_follow_the_manifest(self):
        _, font = self.rename(cff=False)
        names = font['name']
        self.assertEqual(names.getName(1, 3, 1, 0x409).toUnicode(), 'MagPDF Kai')
        self.assertEqual(names.getName(1, 3, 1, 0x804).toUnicode(), 'MagPDF 楷体')
        self.assertEqual(names.getName(6, 3, 1, 0x409).toUnicode(), 'MagPDFKai-Regular')
        self.assertEqual(names.getName(5, 3, 1, 0x409).toUnicode(), 'Version 1.530; MagPDF subset 1')
        self.assertIsNone(names.getName(8, 3, 1, 0x409), '带保留名的厂商名要去掉')
        self.assertEqual(names.getName(9, 3, 1, 0x409).toUnicode(), 'Fontworks Inc.')
        self.assertIsNone(names.getName(19, 3, 1, 0x409), '样例文字不带')
        self.assertEqual(font['OS/2'].achVendID, 'NONE')

    def test_cff_notice_keeps_only_the_copyright_line(self):
        _, font = self.rename(cff=True)
        top = font['CFF '].cff.topDictIndex[0]
        self.assertEqual(top.Notice, COPYRIGHT)
        self.assertEqual(font['CFF '].cff.fontNames, ['MagPDFKai-Regular'])
        self.assertEqual(top.FullName, 'MagPDF Kai')

    def test_trademark_sentence_is_removed_from_adobe_notice(self):
        line = "Copyright 2017-2024 Adobe (http://www.adobe.com/), with Reserved Font Name 'Source'."
        notice = f'{line} Source is a trademark of Adobe in the United States and/or other countries.'
        self.assertEqual(copyright_only(notice), line)
        self.assertEqual(copyright_only(line), line)

    def test_cid_font_dict_names_are_renamed(self):
        entries = [SimpleNamespace(FontName=f'SourceHanSansCN-Regular-{part}') for part in ('Kana', 'Ideographs')]
        top = SimpleNamespace(FullName='', FamilyName='', Notice='Copyright x', FDArray=entries)
        cff = SimpleNamespace(fontNames=['SourceHanSansCN-Regular'], topDictIndex=[top])
        rename_cff({'CFF ': SimpleNamespace(cff=cff)}, spec(reserved=('Source',)))
        self.assertEqual(
            [entry.FontName for entry in entries],
            ['MagPDFKai-Regular-Kana', 'MagPDFKai-Regular-Ideographs'],
        )
        self.assertEqual(cff.fontNames, ['MagPDFKai-Regular'])


class CheckTest(unittest.TestCase):
    def test_reserved_name_is_found_in_either_encoding(self):
        for data in (b'xx' + 'lxgw'.encode('utf-16-be'), 'a霞鹜b'.encode('utf-8')):
            self.assertEqual(len(reserved_hits(data, RESERVED, [])), 1)
        line = 'Copyright LXGW'
        self.assertEqual(reserved_hits(line.encode('utf-16-be'), RESERVED, [line]), [])

    def test_bold_style_bits_and_line_metrics_are_checked(self):
        source = load(build_source(weight=700))
        self.assertEqual(check_style(load(build_source(weight=700)), source, spec(weight=700)), [])
        wrong = load(build_source(weight=700))
        wrong['OS/2'].fsSelection = 0x40
        wrong['hhea'].ascent = 900
        errors = check_style(wrong, source, spec(weight=700))
        self.assertTrue(any('BOLD' in e for e in errors), errors)
        self.assertTrue(any('ascent' in e for e in errors), errors)


class MakeTest(unittest.TestCase):
    def test_two_runs_give_identical_bytes(self):
        for cff in (False, True):
            source = build_source(cff=cff)
            self.assertEqual(
                make_font(spec(), source, codes('A中')), make_font(spec(), source, codes('A中'))
            )

    def test_subsetting_keeps_outlines_and_drops_other_characters(self):
        for cff in (False, True):
            source = build_source(cff=cff)
            font = load(make_font(spec(), source, codes('A中')))
            self.assertEqual(set(font.getBestCmap()), codes('A中'))
            before = load(source)
            for code in codes('A中'):
                self.assertEqual(
                    outline(font, font.getGlyphSet(), font.getBestCmap()[code]),
                    outline(before, before.getGlyphSet(), before.getBestCmap()[code]),
                )

    def test_unmodified_font_is_copied_byte_for_byte(self):
        source = build_source()
        self.assertEqual(make_font(spec(modified=False), source, codes('A')), source)


class ManifestTest(unittest.TestCase):
    def test_manifest_is_consistent(self):
        manifest = load_manifest(ASSETS / 'manifest.json')
        self.assertEqual(len(manifest.fonts), 6)
        self.assertGreaterEqual(manifest.subset_revision, 1)
        for font in manifest.fonts:
            with self.subTest(font.file):
                self.assertTrue((ASSETS / font.source.license_file).is_file())
                self.assertRegex(font.sha256, r'^[0-9a-f]{64}$')
                self.assertGreater(font.size, 1_000_000)
                self.assertIn(font.kind, ('hei', 'song', 'kai', 'fangsong'))
                self.assertEqual(font.preview, font.kind == 'fangsong')
                if font.modified:
                    self.assertTrue(font.file.startswith(font.postscript_name + '.'))
                    self.assertNotIn('Source', font.family)
                    for name in font.source.reserved_names:
                        self.assertNotIn(name.lower(), (font.family + font.family_zh).lower())
        names = [font.file for font in manifest.fonts]
        self.assertEqual(len(names), len(set(names)))

    def test_recording_outputs_changes_only_size_and_sha(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'manifest.json'
            shutil.copyfile(ASSETS / 'manifest.json', path)
            before = path.read_bytes()
            target = load_manifest(path).fonts[1]
            record_outputs(path, [SimpleNamespace(file=target.file, size=123, sha256='ab' * 32)])
            after = load_manifest(path)
            self.assertEqual((after.fonts[1].size, after.fonts[1].sha256), (123, 'ab' * 32))
            self.assertEqual(after.fonts[0].size, load_manifest(ASSETS / 'manifest.json').fonts[0].size)
            strip = lambda data: re.sub(rb'"(size|sha256)": [^,\n]*', b'', data)
            self.assertEqual(strip(before), strip(path.read_bytes()))
            json.loads(path.read_text(encoding='utf-8'))


if __name__ == '__main__':
    unittest.main()
