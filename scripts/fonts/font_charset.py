"""内置字体收哪些字（《方案》5.4、12.1）。

一共四部分，合起来两万两千多个码点：

1. GBK 双字节区能对上 Unicode 的全部字符：汉字 21003 个，加上 GBK 的符号；
2. 《通用规范汉字表》8105 字（assets/fonts/tgh-2013.txt，有两百多个字 GBK 里没有，多在扩展 B 区）；
3. GB 2312 的符号区（A1–A9 区；和 GBK 对法不同的 U+30FB、U+2015 也收）；
4. 拉丁字母 U+0020–007E、U+00A0–017F，和常用标点、单位符号、全角形式。

字体里本来没有的字，裁出来的字体里也没有（朱雀仿宋缺一万个左右）。
"""

from pathlib import Path

TGH_COUNT = 8105

# Python 的 gbk 编解码器（Windows 代码页 936）对不上、但 GBK 有的字符：
# 前面 81 个是 GB 18030 里对到正式码位的（€、ǹ、表意文字描述符、部首和扩展 A 的字），
# 后面 14 个是 GB 18030-2000 里对到私用区的部件，这里收它们现在对应的 Unicode 字（U+9FB4–9FBB 和扩展 B 的六个）。
GBK_EXTRA = tuple(
    int(code, 16)
    for code in """
    20AC 01F9 303E 2FF0 2FF1 2FF2 2FF3 2FF4 2FF5 2FF6 2FF7 2FF8 2FF9 2FFA 2FFB
    2E81 2E84 3473 3447 2E88 2E8B 359E 361A 360E 2E8C 2E97 396E 3918 39CF 39DF 3A73 39D0 3B4E
    3C6E 3CE0 2EA7 2EAA 4056 415F 2EAE 4337 2EB3 2EB6 2EB7 43B1 43AC 2EBB 43DD 44D6 4661 464C
    4723 4729 477C 478D 2ECA 4947 497A 497D 4982 4983 4985 4986 499F 499B 49B7 49B6 4CA3 4C9F
    4CA0 4CA1 4C77 4CA2 4D13 4D14 4D15 4D16 4D17 4D18 4D19 4DAE
    9FB4 9FB5 9FB6 9FB7 9FB8 9FB9 9FBA 9FBB 20087 20089 200CC 215D7 2298F 241FE
    """.split()
)

LATIN = ((0x0020, 0x007E), (0x00A0, 0x017F))

PUNCTUATION = (
    (0x2002, 0x2003),  # 几种空格
    (0x2009, 0x2009),
    (0x2010, 0x2027),  # 连字符、破折号、引号、省略号
    (0x2030, 0x2030),  # ‰
    (0x2032, 0x2033),  # ′ ″
    (0x2035, 0x2035),
    (0x2039, 0x203B),  # ‹ › ※
    (0x20AC, 0x20AC),  # €
    (0x2103, 0x2103),  # ℃
    (0x2105, 0x2105),
    (0x2109, 0x2109),  # ℉
    (0x2116, 0x2116),  # №
    (0x2121, 0x2122),  # ℡ ™
    (0x2212, 0x2212),  # 减号
    (0x3000, 0x303F),  # 中文标点（含 〇、々）
    (0xFF01, 0xFF5E),  # 全角字母、数字、标点
    (0xFFE0, 0xFFE6),  # 全角货币符号
)


def _ranges(ranges):
    return {code for first, last in ranges for code in range(first, last + 1)}


def _decode_pairs(codec, leads, trails):
    """一种双字节编码里，给定首字节、次字节范围内能对上 Unicode 的字符。"""
    out = set()
    for lead in leads:
        for trail in trails:
            try:
                text = bytes([lead, trail]).decode(codec)
            except UnicodeDecodeError:
                continue
            if len(text) == 1:
                out.add(ord(text))
    return out


def gbk():
    trails = [t for t in range(0x40, 0xFF) if t != 0x7F]
    return _decode_pairs('gbk', range(0x81, 0xFF), trails) | set(GBK_EXTRA)


def gb2312_symbols():
    return _decode_pairs('gb2312', range(0xA1, 0xAA), range(0xA1, 0xFF))


def read_tgh(path: Path):
    """读字表文件；格式不对或数目不对就报错。返回按表里序号排列的码点列表。"""
    codes = []
    for number, line in enumerate(path.read_text(encoding='utf-8').splitlines(), 1):
        if not line or line.startswith('#'):
            continue
        fields = line.split('\t')
        if len(fields) != 3 or not fields[1].startswith('U+'):
            raise ValueError(f'{path} 第 {number} 行的格式不对')
        index, code = int(fields[0]), int(fields[1][2:], 16)
        if index != len(codes) + 1 or fields[2] != chr(code):
            raise ValueError(f'{path} 第 {number} 行：序号不连续，或者字和码点对不上')
        codes.append(code)
    if len(codes) != TGH_COUNT or len(set(codes)) != TGH_COUNT:
        raise ValueError(f'{path} 应该有 {TGH_COUNT} 个不同的字，实际 {len(codes)} 个')
    return codes


def parts(tgh_path: Path):
    """分部分给出，报告和测试用。"""
    return {
        'GBK': gbk(),
        '通用规范汉字表': set(read_tgh(tgh_path)),
        'GB 2312 符号': gb2312_symbols(),
        '拉丁字母': _ranges(LATIN),
        '标点符号': _ranges(PUNCTUATION),
    }


def charset(tgh_path: Path):
    return set().union(*parts(tgh_path).values())
