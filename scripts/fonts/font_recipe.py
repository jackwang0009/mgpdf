"""内置字体的做法：按清单（assets/fonts/manifest.json）读原字体、裁字、改名。

做法里每一样为什么这么定，写在 assets/fonts/README.md。改了这里的做法，要把清单里的 subsetRevision 加一，
再用 build-fonts.ps1 -UpdateManifest 重记大小和校验值。
"""

import hashlib
import io
import json
import re
import zipfile
from dataclasses import dataclass
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

# 只留排版默认会用、这几款字体里确实有用的版面特性：
# ccmp（组合字符，“——”连成一根）、locl（按语言换字形）、calt（文楷的数字之间冒号抬高）、kern、mark、mkmk。
# 不留 liga（只有拉丁字母的 ff、fi 连字，改字时一个字一个字形更好）、竖排的几个、可选的全角半角和变体。
LAYOUT_FEATURES = ['ccmp', 'locl', 'calt', 'kern', 'mark', 'mkmk']

# 不做竖排（《方案》4.4、5.5，P4 再说），竖排度量的表也不带。
DROP_TABLES = ['vhea', 'vmtx', 'VORG']

# 名字表里原样带过来的项（含保留名的除外）：版权行另算；作者、设计者、厂商和它们的网址、许可说明和许可网址。
KEPT_NAME_IDS = (8, 9, 10, 11, 12, 13, 14)

ENGLISH = 0x0409
CHINESE = 0x0804


@dataclass(frozen=True)
class Source:
    id: str
    name: str
    version: str
    url: str
    file: str
    sha256: str
    size: int
    license: str
    license_file: str
    copyright: str
    reserved_names: tuple
    homepage: str

    @property
    def number(self):
        """名字表版本号里写的上游版本：2.005R → 2.005，v1.530 → 1.530。"""
        return re.search(r'\d+(\.\d+)+', self.version).group(0)


@dataclass(frozen=True)
class FontSpec:
    file: str
    source: Source
    member: str
    modified: bool
    family: str
    family_zh: str
    style: str
    weight: int
    kind: str
    preview: bool
    size: int
    sha256: str
    subset_revision: int

    @property
    def bold(self):
        return self.weight >= 600

    @property
    def postscript_name(self):
        return f'{self.family.replace(" ", "")}-{self.style}'

    def full_name(self, family):
        return family if self.style == 'Regular' else f'{family} {self.style}'

    @property
    def version_string(self):
        return f'Version {self.source.number}; MagPDF subset {self.subset_revision}'

    @property
    def unique_id(self):
        return f'{self.source.number};MagPDF subset {self.subset_revision};{self.postscript_name}'


@dataclass(frozen=True)
class Manifest:
    path: Path
    sources: dict
    fonts: list
    subset_revision: int


def load_manifest(path: Path) -> Manifest:
    raw = json.loads(path.read_text(encoding='utf-8'))
    if raw.get('fmt') != 1:
        raise ValueError(f'{path}：不认识的清单版本 {raw.get("fmt")}')
    sources = {}
    for item in raw['sources']:
        sources[item['id']] = Source(
            id=item['id'],
            name=item['name'],
            version=item['version'],
            url=item['url'],
            file=item['file'],
            sha256=item['sha256'],
            size=item['size'],
            license=item['license'],
            license_file=item['licenseFile'],
            copyright=item['copyright'],
            reserved_names=tuple(item['reservedNames']),
            homepage=item['homepage'],
        )
    fonts = [
        FontSpec(
            file=item['file'],
            source=sources[item['source']],
            member=item.get('member', ''),
            modified=item['modified'],
            family=item['family'],
            family_zh=item['familyZh'],
            style=item['style'],
            weight=item['weight'],
            kind=item['kind'],
            preview=item['preview'],
            size=item['size'],
            sha256=item['sha256'],
            subset_revision=raw['subsetRevision'],
        )
        for item in raw['fonts']
    ]
    return Manifest(path, sources, fonts, raw['subsetRevision'])


def sha256_of(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def read_source(spec: FontSpec, downloads: Path) -> bytes:
    """读出原字体的字节。压缩包里的文件直接在内存里读，不解到磁盘上。"""
    path = downloads / spec.source.file
    data = path.read_bytes()
    if len(data) != spec.source.size or sha256_of(data) != spec.source.sha256:
        raise ValueError(f'{path} 的大小或 SHA-256 和清单里的不一样')
    if not spec.member:
        return data
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        return archive.read(spec.member)


def subset_font(data: bytes, codepoints) -> TTFont:
    """按字集裁字。轮廓一点不动，只去掉字形提示（hinting）和用不着的表、版面特性。"""
    font = TTFont(io.BytesIO(data), recalcTimestamp=False)
    options = subset.Options()
    options.layout_features = list(LAYOUT_FEATURES)
    options.drop_tables += DROP_TABLES
    options.hinting = False
    options.notdef_outline = True
    options.name_IDs = ['*']
    options.name_languages = ['*']
    options.recalc_timestamp = False
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=sorted(codepoints))
    subsetter.subset(font)
    return font


def contains_reserved(text: str, reserved_names) -> bool:
    lowered = text.lower()
    return any(name.lower() in lowered for name in reserved_names)


def copyright_only(notice: str) -> str:
    """CFF 的 Notice 里版权行后面还跟着一句商标声明（“Source is a trademark of …”），只留版权行。"""
    return re.sub(r'\s+\S+ is a trademark of [^.]*\.\s*$', '', notice)


def rename(font: TTFont, spec: FontSpec):
    """按 OFL 改名：名字表、CFF 里的名字、厂商标记。版权行原样留着。"""
    reserved = spec.source.reserved_names
    table = font['name']
    kept = [record for record in table.names if record.nameID == 0]
    kept += [
        record
        for record in table.names
        if record.nameID in KEPT_NAME_IDS
        and record.platformID == 3
        and record.langID == ENGLISH
        and not contains_reserved(record.toUnicode(), reserved)
    ]
    table.names = kept
    english = {
        1: spec.family,
        2: spec.style,
        3: spec.unique_id,
        4: spec.full_name(spec.family),
        5: spec.version_string,
        6: spec.postscript_name,
    }
    chinese = {1: spec.family_zh, 2: spec.style, 4: spec.full_name(spec.family_zh)}
    for language, names in ((ENGLISH, english), (CHINESE, chinese)):
        for name_id, value in names.items():
            table.setName(value, name_id, 3, 1, language)
    present = {record.nameID for record in table.names}
    if 13 not in present or 14 not in present:
        raise ValueError(f'{spec.file}：原字体的名字表里没有许可说明或许可网址（nameID 13、14）')

    if 'CFF ' in font:
        rename_cff(font, spec)
    if contains_reserved(font['OS/2'].achVendID, reserved):
        font['OS/2'].achVendID = 'NONE'


def rename_cff(font: TTFont, spec: FontSpec):
    """CID 字体里除了字体名、全名、族名，FDArray 的每一项还有自己的名字。"""
    cff = font['CFF '].cff
    if len(cff.fontNames) != 1:
        raise ValueError(f'{spec.file}：CFF 里应该只有一个字体')
    old = cff.fontNames[0]
    top = cff.topDictIndex[0]
    cff.fontNames[0] = spec.postscript_name
    top.FullName = spec.full_name(spec.family)
    top.FamilyName = spec.family
    for attribute in ('Notice', 'Copyright'):
        if hasattr(top, attribute):
            setattr(top, attribute, copyright_only(getattr(top, attribute)))
    for entry in getattr(top, 'FDArray', []):
        if not entry.FontName.startswith(old):
            raise ValueError(f'{spec.file}：FDArray 里的名字“{entry.FontName}”不以“{old}”开头')
        entry.FontName = spec.postscript_name + entry.FontName[len(old):]


def save(font: TTFont) -> bytes:
    buffer = io.BytesIO()
    font.save(buffer, reorderTables=True)
    return buffer.getvalue()


def make_font(spec: FontSpec, source: bytes, codepoints) -> bytes:
    """做出一个输出文件。不改的字体（朱雀仿宋）一个字节都不动。"""
    if not spec.modified:
        return source
    font = subset_font(source, codepoints)
    rename(font, spec)
    return save(font)
