"""每个内置字体画一张样张（常用句子、金额大写、繁体、生僻的人名地名用字、西文和符号），给人看字形对不对。

    python -I -X utf8 scripts\\fonts\\samples.py --manifest assets\\fonts\\manifest.json ^
        --fonts assets\\fonts --out target\\fonts-build\\out\\samples

缺的字画出来是方框（朱雀仿宋是预览版，本来就缺一些）。
"""

import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from PIL import Image, ImageDraw, ImageFont

from font_recipe import load_manifest

LINES = (
    ('常用', '进仓编号、托运人、收货人、件数、毛重、体积，请核对无误后签字盖章。'),
    ('常用', '货物名称：塑料制品；目的港：汉堡；航次：2612E；箱号：MSKU 123456 5'),
    ('金额', '人民币（大写）壹佰贰拾叁万肆仟伍佰陆拾柒元捌角玖分整　￥1,234,567.89'),
    ('繁体', '繁體字：臺灣、香港、澳門；龍鳳呈祥，學習愛國，體驗變遷，鑫磊淼焱垚，齉齾龘。'),
    ('人名', '喆堃玥珺琤瑄暹昫瓛甯邨濮阚郄亓仉厍逄妫佘乜覃仝𨱔𬱖'),
    ('地名', '邳郫邛崮岜岽峁圩垌塱埗氹漯泸涪婺亳歙黟郴衢郯郓鄄鄠'),
    ('西文', 'The quick brown fox jumps over the lazy dog. 0123456789 12:30 AB-CD/EF #(+-)*=%'),
    ('符号', '，。、；：？！“”‘’《》〈〉【】（）——……·※℃№①②③⑴⒈ⅠⅡⅢ←↑→↓√×÷±≤≥￥€'),
)

WIDTH, MARGIN, LINE_HEIGHT, TEXT_SIZE, LABEL_SIZE = 2000, 40, 76, 40, 24


def draw(font_path: Path, title: str, out: Path):
    text_font = ImageFont.truetype(str(font_path), TEXT_SIZE, layout_engine=ImageFont.Layout.BASIC)
    small = ImageFont.truetype(str(font_path), LABEL_SIZE, layout_engine=ImageFont.Layout.BASIC)
    height = MARGIN * 2 + LINE_HEIGHT * (len(LINES) + 1)
    image = Image.new('L', (WIDTH, height), 255)
    pen = ImageDraw.Draw(image)
    pen.text((MARGIN, MARGIN), title, font=text_font, fill=0)
    for index, (label, text) in enumerate(LINES, 1):
        y = MARGIN + LINE_HEIGHT * index
        pen.text((MARGIN, y + 10), label, font=small, fill=110)
        pen.text((MARGIN + 80, y), text, font=text_font, fill=0)
    image.save(out, optimize=True)


def main():
    parser = argparse.ArgumentParser(description='画内置字体的样张')
    parser.add_argument('--manifest', type=Path, required=True)
    parser.add_argument('--fonts', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    for spec in load_manifest(args.manifest).fonts:
        target = args.out / f'{Path(spec.file).stem}.png'
        title = f'{spec.full_name(spec.family_zh)}　{spec.full_name(spec.family)}　{spec.file}'
        draw(args.fonts / spec.file, title, target)
        print(f'写出 {target}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
