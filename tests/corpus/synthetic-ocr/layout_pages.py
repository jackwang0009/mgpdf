#!/usr/bin/env python3
"""版面评测用的合成页（扫描件识别的后半部分：每个字的位置、接行断行、段落、表格、印章）。

由 `gen_synthetic.py --sets layout` 调用，出在 `out/layout/` 里：图、Label.txt 和 gt.json（每条文字每个字的
位置、属于哪一段、表格的行列和合并格、印章的框和形状颜色）。原来几套样本不受影响。

页的种类（名字里的序号分段，见 KINDS）：
  bl2        格子不规则的提单：合并格、一格几行，黑色表格线
  contract   多段的合同：长段落折行、首行缩进或悬挂缩进、段间不留空
  columns    两栏排的条款
  seals      各种印章：红蓝圆章（五角星、环形字）、椭圆章、方章、长方章，有的压在字上
  redhead    红头文件：红字标题、红色分隔线（反例，没有章）
  logo       彩色标志、色带、浅色表头（反例）
  signature  蓝色签字笔的签名、红笔划线（反例）

变体：clean、rot（300 和 200 dpi）、noise（200 dpi，灰度）、jpeg（200 dpi 彩色 JPEG）、up180 和 cw90
（200 dpi，整页倒置、顺时针转 90°）。
"""
from __future__ import annotations

import math
import random
from dataclasses import dataclass
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

from gen_synthetic import (
    ADDRS_EN,
    ADDRS_ZH,
    BANKS_EN,
    BANKS_ZH,
    BLACK,
    CJK_CLOSERS,
    CN_ORDINALS,
    COMPANIES_EN,
    COMPANIES_ZH,
    EN_SENTENCES,
    EN_SMALL,
    GOODS,
    GOODS_ZH,
    MARGIN_PT,
    MASTER_DPI,
    MASTER_H,
    MASTER_W,
    PEOPLE_EN,
    PORTS,
    PORTS_ZH,
    RED,
    U,
    ZH_CONTRACT,
    ZH_NOTICE,
    ZH_NOTICE_TITLES,
    ZH_SMALL,
    Emitted,
    Layout,
    PageSpec,
    annotations,
    degrade_scan,
    emit,
    font_at,
    ground_truth,
    rand_amount,
    rand_bl,
    rand_container,
    rand_date,
    rand_person,
    rand_phone_en,
    rand_phone_zh,
    rotate_point,
    rotated_then_scaled,
    scaled,
    tokenize,
)

# 种类：(第一个序号, 页数)
KINDS = {
    "bl2": (601, 12),
    "contract": (621, 12),
    "columns": (641, 8),
    "seals": (661, 24),
    "redhead": (701, 8),
    "logo": (721, 8),
    "signature": (741, 8),
}
LANGS = {"bl2": ["en", "mixed", "en"], "contract": ["zh", "en"], "columns": ["zh", "en"],
         "seals": ["zh", "en", "mixed"], "redhead": ["zh"], "logo": ["en", "zh"], "signature": ["en", "zh"]}

INK_RED = [(200, 30, 30), (215, 45, 55), (188, 24, 48), (205, 62, 58), (176, 30, 70)]
INK_BLUE = [(32, 56, 170), (44, 74, 198), (60, 46, 162), (30, 92, 180), (84, 52, 152)]


def page_name(seed: int, kind: str, index: int) -> tuple[str, str]:
    first, _ = KINDS[kind]
    lang = LANGS[kind][(index - first) % len(LANGS[kind])]
    return lang, f"{lang}_{index:03d}"


def tasks(out_dir: str, seed: int, limit: int | None) -> list[tuple[str, int, str, int]]:
    """每个底页一项：(输出目录, 种子, 种类, 序号)。limit 给了就每种最多这么多页。"""
    out: list[tuple[str, int, str, int]] = []
    for kind, (first, count) in KINDS.items():
        for i in range(count if limit is None else min(count, limit)):
            out.append((out_dir, seed, kind, first + i))
    return out


# ---------------------------------------------------------------------------------------------
# 排版
# ---------------------------------------------------------------------------------------------


def wrap_indent(text: str, font, first: float, rest: float, draw: ImageDraw.ImageDraw) -> list[str]:
    """按像素宽度折行，第一行和后面的行宽度可以不一样。"""
    out: list[str] = []
    cur = ""
    limit = first
    for tok, space in tokenize(text):
        cand = tok if not cur else cur + (" " if space else "") + tok
        if not cur or draw.textlength(cand, font=font) <= limit or tok in CJK_CLOSERS:
            cur = cand
        else:
            out.append(cur)
            cur = tok
            limit = rest
    if cur:
        out.append(cur)
    return out


class Page(Layout):
    """版面页：按坐标放字、折段落、画表格、盖章。坐标一律是母版像素。"""

    def __init__(self, spec: PageSpec) -> None:
        super().__init__(spec)
        # 章最后盖，盖在字上面
        self.pending_stamps: list[tuple] = []

    def line(self, x: float, y: float, text: str, font: str, size: float, color=BLACK, kind: str = "field") -> None:
        """单独一行，自成一段。"""
        self.new_para()
        self.put(x, y, text, font, size, kind, color)

    def fields(self, x: float, y: float, texts: list[str], gap: float, font: str, size: float) -> None:
        """同一行上并排的几个字段，各自成段。"""
        f = font_at(font, size)
        for t in texts:
            self.line(x, y, t, font, size)
            x += self.draw.textlength(t, font=f) + gap

    def paragraph(self, x: float, width: float, text: str, font: str, size: float, leading: float,
                  indent: float = 0.0, hanging: float = 0.0, color=BLACK, kind: str = "sentence") -> None:
        """一段折行的话：第一行缩进 indent，后面的行缩进 hanging。写完 self.y 到段落下面。"""
        f = font_at(font, size)
        pieces = wrap_indent(text, f, width - indent, width - hanging, self.draw)
        self.new_para()
        for i, piece in enumerate(pieces):
            self.put(x + (indent if i == 0 else hanging), self.y, piece, font, size, kind, color)
            self.y += size * leading * U

    def center(self, y: float, text: str, font: str, size: float, color=BLACK, kind: str = "title") -> None:
        f = font_at(font, size)
        self.line((MASTER_W - self.draw.textlength(text, font=f)) / 2, y, text, font, size, color, kind)

    def grid(self, x0: float, y0: float, widths: list[float], cells: list[dict], font: str, size: float,
             min_row: float = 14.0, line_w: float = 0.75) -> float:
        """不规则的格子。cells: {row, column, row_span, column_span, items: [(文字, 字体, 字号)]}，items 里
        的每一项是一段（太长了在格子里折行）。返回表格下边。"""
        xs = [x0]
        for w in widths:
            xs.append(xs[-1] + w)
        rows = max(c["row"] + c["row_span"] for c in cells)
        cols = len(widths)
        covered = set()
        for c in cells:
            for r in range(c["row"], c["row"] + c["row_span"]):
                for k in range(c["column"], c["column"] + c["column_span"]):
                    assert (r, k) not in covered, f"{self.spec.name}：格子重叠"
                    covered.add((r, k))
        assert len(covered) == rows * cols, f"{self.spec.name}：格子没铺满"
        pad = 2.5 * U
        leading = 1.3
        wrapped = []
        for c in cells:
            inner = xs[c["column"] + c["column_span"]] - xs[c["column"]] - 2 * pad
            out = []
            for text, fkey, fsize in c["items"]:
                if not text:
                    continue
                f = font_at(fkey, fsize)
                out.append((wrap_indent(text, f, inner, inner, self.draw), fkey, fsize))
            wrapped.append(out)
        heights = [min_row * U] * rows

        def need(k: int) -> float:
            return sum(len(p) * fs * leading * U for p, _, fs in wrapped[k]) + 2 * pad

        for k, c in enumerate(cells):
            if c["row_span"] == 1:
                heights[c["row"]] = max(heights[c["row"]], need(k))
        for k, c in enumerate(cells):
            if c["row_span"] > 1:
                have = sum(heights[c["row"]:c["row"] + c["row_span"]])
                if need(k) > have:
                    heights[c["row"] + c["row_span"] - 1] += need(k) - have
        ys = [y0]
        for h in heights:
            ys.append(ys[-1] + h)
        lw = max(1, int(round(line_w * U)))
        record = []
        for k, c in enumerate(cells):
            left, right = xs[c["column"]], xs[c["column"] + c["column_span"]]
            top, bottom = ys[c["row"]], ys[c["row"] + c["row_span"]]
            self.draw.rectangle((left, top, right, bottom), outline=BLACK, width=lw)
            lines: list[int] = []
            y = top + pad
            for pieces, fkey, fsize in wrapped[k]:
                self.new_para()
                for piece in pieces:
                    lines.append(len(self.lines))
                    self.put(left + pad, y, piece, fkey, fsize, "cell", BLACK)
                    y += fsize * leading * U
            record.append({"row": c["row"], "column": c["column"], "row_span": c["row_span"],
                           "column_span": c["column_span"], "lines": lines, "box": (left, top, right, bottom)})
        self.tables.append({"box": (xs[0], ys[0], xs[-1], ys[-1]), "rows": rows, "columns": cols, "cells": record})
        return ys[-1]

    def finish(self) -> None:
        if self.y > MASTER_H - 20 * U:
            raise ValueError(f"{self.spec.name}：内容超出页面（到了 {self.y / U:.0f} pt）")
        for stamp in self.pending_stamps:
            self.apply_stamp(*stamp)

    # -----------------------------------------------------------------------------------------
    # 印章
    # -----------------------------------------------------------------------------------------

    def add_stamp(self, shape: str, ink: str, cx: float, cy: float, layer: Image.Image, box_w: float,
                  box_h: float, angle: float, rng: random.Random) -> None:
        """记下一个章：layer 是白底上用印泥颜色画好的章（没转过），中心放在 (cx, cy)。"""
        self.pending_stamps.append((shape, ink, cx, cy, layer, box_w, box_h, angle, rng))

    def apply_stamp(self, shape: str, ink: str, cx: float, cy: float, layer: Image.Image, box_w: float,
                    box_h: float, angle: float, rng: random.Random) -> None:
        # 印泥不匀：低分辨率的噪声放大，亮的地方墨色变淡
        w, h = layer.size
        small = Image.frombytes("L", (max(2, w // 40), max(2, h // 40)), rng.randbytes(max(2, w // 40) * max(2, h // 40)))
        noise = small.resize((w, h), Image.Resampling.BICUBIC)
        strength = rng.uniform(0.25, 0.55)
        fade = noise.point([max(0, min(255, int((v - 140) * strength * 2.2))) for v in range(256)])
        white = Image.new("RGB", layer.size, (255, 255, 255))
        layer = Image.composite(white, layer, fade)
        if angle:
            layer = layer.rotate(angle, resample=Image.Resampling.BICUBIC, expand=True, fillcolor=(255, 255, 255))
        w, h = layer.size
        x0, y0 = int(round(cx - w / 2)), int(round(cy - h / 2))
        region = self.img.crop((x0, y0, x0 + w, y0 + h))
        self.img.paste(ImageChops.multiply(region, layer), (x0, y0))
        hw, hh = box_w / 2, box_h / 2
        corners = [(cx - hw, cy - hh), (cx + hw, cy - hh), (cx + hw, cy + hh), (cx - hw, cy + hh)]
        if shape != "round" and angle:
            corners = [tuple(rotate_point(x, y, cx, cy, angle)) for x, y in corners]
        self.stamps.append({"quad": [list(c) for c in corners], "shape": shape, "ink": ink})
        r = max(hw, hh)
        for line in self.lines:
            lx0, ly0, lx1, ly1 = line.box
            nx, ny = min(max(cx, lx0), lx1), min(max(cy, ly0), ly1)
            if math.hypot(nx - cx, ny - cy) < r:
                line.under_seal = True

    # -----------------------------------------------------------------------------------------

    def round_seal(self, rng: random.Random, cx: float, cy: float, r_pt: float, ink: str, arc: str,
                   bottom: str, star: bool = True) -> None:
        r = r_pt * U
        color = rng.choice(INK_RED if ink == "red" else INK_BLUE)
        size = int(2 * r + 16)
        layer = Image.new("RGB", (size, size), (255, 255, 255))
        d = ImageDraw.Draw(layer)
        c = size / 2
        ring = max(1, int(round(rng.uniform(1.5, 2.8) * U)))
        d.ellipse((c - r, c - r, c + r, c + r), outline=color, width=ring)
        if star:
            pts = []
            for k in range(10):
                a = -math.pi / 2 + k * math.pi / 5
                rr = r * (0.30 if k % 2 == 0 else 0.115)
                pts.append((c + rr * math.cos(a), c + rr * math.sin(a)))
            d.polygon(pts, fill=color)
        fsize = max(7.0, min(11.0, r_pt * 0.23))
        _arc_text(layer, arc, "simsun" if _has_cjk(arc) else "arial", fsize, c, c, r - ring - fsize * U * 0.65,
                  color)
        if bottom:
            f = font_at("simsun" if _has_cjk(bottom) else "arial", fsize * 0.9)
            tw = d.textlength(bottom, font=f)
            d.text((c - tw / 2, c + r * 0.40), bottom, font=f, fill=color)
        self.add_stamp("round", ink, cx, cy, layer, 2 * r, 2 * r, rng.uniform(-25, 25), rng)

    def oval_seal(self, rng: random.Random, cx: float, cy: float, w_pt: float, h_pt: float, ink: str,
                  arc: str, middle: str, bottom: str) -> None:
        rx, ry = w_pt * U / 2, h_pt * U / 2
        color = rng.choice(INK_RED if ink == "red" else INK_BLUE)
        size = (int(2 * rx + 16), int(2 * ry + 16))
        layer = Image.new("RGB", size, (255, 255, 255))
        d = ImageDraw.Draw(layer)
        x, y = size[0] / 2, size[1] / 2
        ring = max(1, int(round(rng.uniform(1.4, 2.4) * U)))
        d.ellipse((x - rx, y - ry, x + rx, y + ry), outline=color, width=ring)
        if rng.random() < 0.6:
            inner = 0.82
            d.ellipse((x - rx * inner, y - ry * inner, x + rx * inner, y + ry * inner), outline=color,
                      width=max(1, ring // 3))
        fsize = max(6.5, min(10.0, h_pt * 0.16))
        _arc_text(layer, arc, "simsun" if _has_cjk(arc) else "arial", fsize, x, y, rx - ring - fsize * U * 0.9,
                  color, ry - ring - fsize * U * 0.9)
        for text, dy, fs in ((middle, -0.05, fsize * 1.15), (bottom, 0.38, fsize * 0.85)):
            if text:
                f = font_at("simsun" if _has_cjk(text) else "arial", fs)
                tw = d.textlength(text, font=f)
                d.text((x - tw / 2, y + ry * dy - fs * U / 2), text, font=f, fill=color)
        self.add_stamp("oval", ink, cx, cy, layer, 2 * rx, 2 * ry, rng.uniform(-8, 8), rng)

    def square_seal(self, rng: random.Random, cx: float, cy: float, side_pt: float, ink: str, chars: str) -> None:
        s = side_pt * U
        color = rng.choice(INK_RED if ink == "red" else INK_BLUE)
        size = int(s + 16)
        layer = Image.new("RGB", (size, size), (255, 255, 255))
        d = ImageDraw.Draw(layer)
        x0 = y0 = 8
        border = max(1, int(round(rng.uniform(1.6, 3.2) * U)))
        d.rectangle((x0, y0, x0 + s, y0 + s), outline=color, width=border)
        fsize = side_pt * 0.34
        f = font_at("simhei", fsize)
        cell = (s - 2 * border) / 2
        # 从右往左、从上往下读
        for k, ch in enumerate(chars[:4]):
            col, row = 1 - k // 2, k % 2
            tx = x0 + border + col * cell + (cell - fsize * U) / 2
            ty = y0 + border + row * cell + (cell - fsize * U) / 2
            d.text((tx, ty), ch, font=f, fill=color)
        self.add_stamp("rectangle", ink, cx, cy, layer, s, s, rng.uniform(-7, 7), rng)

    def rect_stamp(self, rng: random.Random, cx: float, cy: float, w_pt: float, h_pt: float, ink: str,
                   texts: list[str]) -> None:
        w, h = w_pt * U, h_pt * U
        color = rng.choice(INK_RED if ink == "red" else INK_BLUE)
        size = (int(w + 16), int(h + 16))
        layer = Image.new("RGB", size, (255, 255, 255))
        d = ImageDraw.Draw(layer)
        border = max(1, int(round(rng.uniform(1.4, 2.6) * U)))
        d.rectangle((8, 8, 8 + w, 8 + h), outline=color, width=border)
        fsize = min(h_pt / (len(texts) + 0.8), 16.0)
        step = h / (len(texts) + 0.3)
        for i, text in enumerate(texts):
            f = font_at("simhei" if _has_cjk(text) else "arial", fsize)
            tw = d.textlength(text, font=f)
            d.text((8 + (w - tw) / 2, 8 + step * (i + 0.2)), text, font=f, fill=color)
        self.add_stamp("rectangle", ink, cx, cy, layer, w, h, rng.uniform(-6, 6), rng)

    # -----------------------------------------------------------------------------------------
    # 彩色的装饰（反例）
    # -----------------------------------------------------------------------------------------

    def signature(self, rng: random.Random, x: float, y: float, w: float, h: float, color=(30, 60, 170)) -> None:
        """几段连起来的弯线，像签字笔的签名。"""
        pts = []
        cx, cy = x, y + h / 2
        steps = rng.randint(5, 9)
        for i in range(steps):
            nx = x + w * (i + 1) / steps + rng.uniform(-w / 12, w / 12)
            ny = y + rng.uniform(0, h)
            c1 = (cx + rng.uniform(-w / 6, w / 4), cy + rng.uniform(-h, h))
            c2 = (nx + rng.uniform(-w / 4, w / 6), ny + rng.uniform(-h, h))
            for t in range(1, 25):
                u = t / 24
                v = 1 - u
                px = v ** 3 * cx + 3 * v * v * u * c1[0] + 3 * v * u * u * c2[0] + u ** 3 * nx
                py = v ** 3 * cy + 3 * v * v * u * c1[1] + 3 * v * u * u * c2[1] + u ** 3 * ny
                pts.append((px, py))
            cx, cy = nx, ny
        self.draw.line(pts, fill=color, width=max(1, int(round(rng.uniform(0.9, 1.6) * U))), joint="curve")


def _has_cjk(text: str) -> bool:
    return any("\u2e80" <= ch <= "\u9fff" for ch in text)


def _arc_text(layer: Image.Image, text: str, font_key: str, size: float, cx: float, cy: float, radius: float,
              color, radius_y: float | None = None) -> None:
    """沿上半圆弧排字，字头朝外。radius_y 给了就沿椭圆排。"""
    if not text:
        return
    ry = radius_y if radius_y is not None else radius
    f = font_at(font_key, size)
    spread = min(math.radians(250), len(text) * size * U * 1.25 / max(radius, 1))
    start = -math.pi / 2 - spread / 2
    for i, ch in enumerate(text):
        a = start + spread * (i + 0.5) / len(text)
        px, py = cx + radius * math.cos(a), cy + ry * math.sin(a)
        box = int(size * U * 1.6)
        glyph = Image.new("L", (box, box), 0)
        gd = ImageDraw.Draw(glyph)
        tw = gd.textlength(ch, font=f)
        gd.text(((box - tw) / 2, (box - size * U) / 2), ch, font=f, fill=255)
        glyph = glyph.rotate(-math.degrees(a + math.pi / 2), resample=Image.Resampling.BICUBIC)
        layer.paste(Image.new("RGB", (box, box), color), (int(px - box / 2), int(py - box / 2)), glyph)


# ---------------------------------------------------------------------------------------------
# 各种页
# ---------------------------------------------------------------------------------------------


def _left() -> float:
    return MARGIN_PT * U


def _width() -> float:
    return MASTER_W - 2 * MARGIN_PT * U


def bl2_page(p: Page, rng: random.Random, lang: str, zf: str, ef: str) -> None:
    mixed = lang == "mixed"
    font = zf if mixed else ef

    def t(en: str, zh: str) -> str:
        return f"{zh} {en}" if mixed else en

    p.center(40 * U, "BILL OF LADING" if not mixed else "海运提单 BILL OF LADING", font, 16)
    w = _width()
    widths = [w * f for f in (0.20, 0.16, 0.20, 0.14, 0.15, 0.15)]
    label = 7.0
    body = 8.5

    def cell(r, c, rs, cs, *items):
        return {"row": r, "column": c, "row_span": rs, "column_span": cs, "items": list(items)}

    def lab(text):
        return (text, font, label)

    def val(text, fkey=None, fs=body):
        return (text, fkey or (zf if _has_cjk(text) else ef), fs)

    company = rng.choice(COMPANIES_EN)
    consignee = rng.choice(COMPANIES_EN)
    notify = rng.choice(COMPANIES_EN)
    agent = rng.choice(COMPANIES_EN)
    goods = rng.sample(range(len(GOODS)), 2)
    cells = [
        cell(0, 0, 2, 3, lab(t("SHIPPER", "托运人")), val(company), val(rng.choice(ADDRS_EN), fs=7.5)),
        cell(0, 3, 1, 3, lab(t("B/L NO.", "提单号")), val(rand_bl(rng))),
        cell(1, 3, 1, 3, lab(t("BOOKING NO.", "订舱号")), val(str(rng.randint(10000000, 99999999)))),
        cell(2, 0, 1, 3, lab(t("CONSIGNEE", "收货人")), val(consignee), val(rng.choice(ADDRS_EN), fs=7.5)),
        cell(2, 3, 2, 3, lab(t("FOR DELIVERY OF GOODS APPLY TO", "提货联系")), val(agent),
             val(rng.choice(ADDRS_EN), fs=7.5), val(f"TEL: {rand_phone_en(rng)}")),
        cell(3, 0, 1, 3, lab(t("NOTIFY PARTY", "通知方")), val(notify), val(f"TEL: {rand_phone_en(rng)}", fs=7.5)),
        cell(4, 0, 1, 2, lab(t("PRE-CARRIAGE BY", "前程运输")), val(rng.choice(["TRUCK", "BARGE", "RAIL"]))),
        cell(4, 2, 1, 1, lab(t("PLACE OF RECEIPT", "收货地")), val(rng.choice(PORTS))),
        cell(4, 3, 1, 3, lab(t("PLACE OF DELIVERY", "交货地")), val(rng.choice(PORTS))),
        cell(5, 0, 1, 2, lab(t("VESSEL / VOYAGE", "船名航次")), val(f"EVER BRIGHT {rng.randint(10, 999)}E")),
        cell(5, 2, 1, 1, lab(t("PORT OF LOADING", "装货港")), val(rng.choice(PORTS))),
        cell(5, 3, 1, 3, lab(t("PORT OF DISCHARGE", "卸货港")), val(rng.choice(PORTS))),
        cell(6, 0, 1, 1, lab(t("MARKS & NOS.", "唛头"))),
        cell(6, 1, 1, 1, lab(t("NO. OF PKGS", "件数"))),
        cell(6, 2, 1, 2, lab(t("DESCRIPTION OF GOODS", "货名"))),
        cell(6, 4, 1, 1, lab(t("GROSS WEIGHT", "毛重"))),
        cell(6, 5, 1, 1, lab(t("MEASUREMENT", "体积"))),
        cell(7, 0, 1, 1, val("N/M"), val(rand_container(rng), "cour", 7.5), val(f"SL{rng.randint(100000, 999999)}")),
        cell(7, 1, 1, 1, val(f"{rng.randint(10, 999)} CTNS")),
        cell(7, 2, 1, 2, val(f"{GOODS[goods[0]]}"), val(f"HS CODE {rng.randint(1000, 9999)}.{rng.randint(10, 99)}"),
             val(f"{GOODS_ZH[goods[0]]}" if mixed else "SAID TO CONTAIN", zf if mixed else ef)),
        cell(7, 4, 1, 1, val(f"{rng.randint(100, 24000)}.{rng.randint(0, 99):02d} KGS")),
        cell(7, 5, 1, 1, val(f"{rng.randint(1, 67)}.{rng.randint(0, 99):02d} CBM")),
        cell(8, 0, 1, 6, val(t("TOTAL NUMBER OF CONTAINERS OR PACKAGES (IN WORDS):", "总件数") +
                             " SAY TWO CONTAINERS ONLY")),
        cell(9, 0, 1, 2, lab(t("FREIGHT & CHARGES", "运费"))),
        cell(9, 2, 1, 1, lab(t("PREPAID", "预付")), val(rand_amount(rng))),
        cell(9, 3, 1, 1, lab(t("COLLECT", "到付"))),
        cell(9, 4, 1, 2, lab(t("PAYABLE AT", "支付地点")), val(rng.choice(PORTS))),
        cell(10, 0, 2, 2, lab(t("PLACE AND DATE OF ISSUE", "签发地点日期")), val(rng.choice(PORTS)),
             val(rand_date(rng, False))),
        cell(10, 2, 1, 4, lab(t("SIGNED FOR THE CARRIER", "承运人签章"))),
        cell(11, 2, 1, 2, lab(t("NO. OF ORIGINAL B/L", "正本份数")), val(rng.choice(["THREE (3)", "ONE (1)"]))),
        cell(11, 4, 1, 2, lab(t("FREIGHT PAYABLE AT", "运费支付地")), val(rng.choice(PORTS))),
    ]
    bottom = p.grid(_left(), 68 * U, widths, cells, font, body, min_row=18.0)
    p.y = bottom + 10 * U
    for s in rng.sample(EN_SENTENCES, 2):
        p.paragraph(_left(), _width(), s, ef, 7.5, 1.35)
    if rng.random() < 0.6:
        ink = rng.choice(["red", "blue"])
        cx = _left() + _width() * rng.uniform(0.62, 0.8)
        cy = bottom - rng.uniform(10, 55) * U
        p.round_seal(rng, cx, cy, rng.uniform(36, 46), ink, rng.choice(COMPANIES_EN)[:24], "ORIGINAL")


def _long_sentence(rng: random.Random, pool: list[str], count: int, sep: str) -> str:
    return sep.join(rng.sample(pool, count))


def contract_page(p: Page, rng: random.Random, lang: str, zf: str, ef: str) -> None:
    left, width = _left(), _width()
    zh = lang == "zh"
    font = zf if zh else ef
    size = rng.choice([10.5, 11.0, 12.0])
    leading = rng.choice([1.4, 1.5, 1.7])
    p.center(52 * U, rng.choice(["货运代理合同", "仓储服务协议", "国际货物买卖合同"]) if zh else
             rng.choice(["FREIGHT FORWARDING AGREEMENT", "SERVICE CONTRACT", "SALES CONTRACT"]), font, 17)
    p.y = 82 * U
    if zh:
        number = f"合同编号：HT-{rng.randint(2021, 2026)}-{rng.randint(1, 99999):05d}"
    else:
        number = f"Contract No. SC-{rng.randint(10000, 99999)}"
    f = font_at(font, size)
    p.line(left + width - p.draw.textlength(number, font=f), p.y, number, font, size)
    p.y += size * 2 * U
    for name in (["甲方：", "乙方："] if zh else ["Seller: ", "Buyer: "]):
        company = rng.choice(COMPANIES_ZH if zh else COMPANIES_EN)
        p.line(left, p.y, name + company, font, size)
        p.y += size * leading * U
        address = ("地址：" + rng.choice(ADDRS_ZH)) if zh else ("Address: " + rng.choice(ADDRS_EN))
        p.line(left, p.y, address, font, size)
        p.y += size * leading * U
    p.y += 6 * U
    indent_chars = 2 * size * U
    style = rng.choice(["indent", "hanging", "block"])
    if zh:
        intro = "甲、乙双方本着平等自愿、诚实信用的原则，经协商一致，订立本合同，以资共同遵守。" + rng.choice(ZH_NOTICE[1:])
    else:
        intro = ("This Agreement is made and entered into by and between the Seller and the Buyer, whereby both "
                 "parties agree to the terms and conditions set forth below. " + rng.choice(EN_SENTENCES))
    p.paragraph(left, width, intro, font, size, leading, indent=indent_chars if style != "block" else 0.0)
    p.y += (4 if style == "block" else 0) * U
    count = rng.randint(4, 6)
    for i in range(count):
        if p.y > MASTER_H - 190 * U:
            break
        if zh:
            head = f"第{CN_ORDINALS[i]}条 "
            body = _long_sentence(rng, ZH_CONTRACT, rng.randint(2, 3), "")
        else:
            head = f"{i + 1}. "
            body = _long_sentence(rng, EN_SENTENCES, rng.randint(2, 3), " ")
        if style == "hanging":
            hang = p.draw.textlength(head, font=f)
            p.paragraph(left, width, head + body, font, size, leading, hanging=hang)
        elif style == "indent":
            p.paragraph(left, width, head + body, font, size, leading, indent=indent_chars)
        else:
            p.paragraph(left, width, head + body, font, size, leading)
            p.y += 5 * U
    for _ in range(rng.randint(0, 2)):
        if p.y > MASTER_H - 170 * U:
            break
        body = _long_sentence(rng, ZH_CONTRACT, 2, "") if zh else _long_sentence(rng, EN_SENTENCES, 2, " ")
        p.paragraph(left, width, body, font, size, leading, indent=indent_chars)
    p.y += 18 * U
    half = width / 2
    for a, b in ([("甲方（盖章）：", "乙方（盖章）："), (f"授权代表：{rand_person(rng)}", f"授权代表：{rand_person(rng)}"),
                  (f"日期：{rand_date(rng, True)}", f"日期：{rand_date(rng, True)}")] if zh else
                 [("Seller (stamp):", "Buyer (stamp):"), ("Signature:", "Signature:"),
                  (f"Date: {rand_date(rng, False)}", f"Date: {rand_date(rng, False)}")]):
        p.line(left, p.y, a, font, size)
        p.line(left + half, p.y, b, font, size)
        p.y += size * 1.9 * U
    if rng.random() < 0.6:
        cy = p.y - size * 3.4 * U + rng.uniform(-15, 15) * U
        cx = left + rng.choice([0.0, half]) + rng.uniform(70, 130) * U
        if zh:
            p.round_seal(rng, cx, min(cy, MASTER_H - 70 * U), rng.uniform(40, 50), "red",
                         rng.choice(COMPANIES_ZH), "合同专用章")
        else:
            p.round_seal(rng, cx, min(cy, MASTER_H - 70 * U), rng.uniform(40, 50), rng.choice(["red", "blue"]),
                         rng.choice(COMPANIES_EN)[:26], "")


def columns_page(p: Page, rng: random.Random, lang: str, zf: str, ef: str) -> None:
    zh = lang == "zh"
    font = zf if zh else ef
    size = rng.choice([8.0, 8.5, 9.0])
    leading = rng.choice([1.3, 1.45])
    p.center(46 * U, "运输条款" if zh else "TERMS AND CONDITIONS OF CARRIAGE", font, 15)
    gutter = rng.uniform(16, 26) * U
    column = (_width() - gutter) / 2
    f = font_at(font, size)
    number = 1
    for col in range(2):
        x = _left() + col * (column + gutter)
        p.y = 78 * U
        limit = MASTER_H - rng.uniform(90, 140) * U
        while p.y < limit:
            if zh:
                text = f"{number}. " + _long_sentence(rng, ZH_CONTRACT + ZH_SMALL, rng.randint(1, 3), "")
            else:
                text = f"{number}. " + _long_sentence(rng, EN_SENTENCES + EN_SMALL, rng.randint(1, 2), " ")
            height = len(wrap_indent(text, f, column, column, p.draw)) * size * leading * U
            if p.y + height > limit:
                break
            p.paragraph(x, column, text, font, size, leading)
            if rng.random() < 0.4:
                p.y += 3 * U
            number += 1
    p.y = MASTER_H - 70 * U
    if zh:
        p.fields(_left(), p.y, [f"签发地点：{rng.choice(PORTS_ZH)}", f"签发日期：{rand_date(rng, True)}"],
                 60 * U, font, size + 1)
    else:
        p.fields(_left(), p.y, [f"Place of Issue: {rng.choice(PORTS)}", f"Date: {rand_date(rng, False)}"],
                 60 * U, font, size + 1)


def seals_page(p: Page, rng: random.Random, lang: str, zf: str, ef: str, index: int) -> None:
    left, width = _left(), _width()
    zh = lang == "zh"
    mixed = lang == "mixed"
    font = zf if (zh or mixed) else ef
    size = 10.5
    p.center(50 * U, "收款确认函" if zh else ("货物签收单 DELIVERY NOTE" if mixed else "PAYMENT CONFIRMATION"),
             font, 17)
    p.y = 86 * U
    rows = []
    if zh or mixed:
        rows += [f"编号：{rng.randint(100000, 999999)}", f"日期：{rand_date(rng, True)}",
                 f"客户名称：{rng.choice(COMPANIES_ZH)}", f"金额：人民币 {rng.randint(1000, 999999)}.00 元",
                 f"开户行：{rng.choice(BANKS_ZH)}"]
    if not zh:
        rows += [f"Invoice No. INV-{rng.randint(10000, 99999)}", f"Bill To: {rng.choice(COMPANIES_EN)}",
                 f"Bank: {rng.choice(BANKS_EN)}", f"Amount: {rand_amount(rng)}",
                 f"Port of Loading: {rng.choice(PORTS)}"]
    for r in rows:
        p.line(left, p.y, r, font, size)
        p.y += size * 1.7 * U
    p.y += 6 * U
    for _ in range(3):
        if zh or mixed:
            body = _long_sentence(rng, ZH_CONTRACT + ZH_SMALL, 2, "")
        else:
            body = _long_sentence(rng, EN_SENTENCES, 2, " ")
        p.paragraph(left, width, body, font, size, 1.5, indent=2 * size * U)
        p.y += 4 * U
    p.y += 40 * U
    sign = []
    for k in range(3):
        if zh or mixed:
            sign.append(rng.choice([f"经办人：{rand_person(rng)}", "收货单位（盖章）：", f"日期：{rand_date(rng, True)}",
                                    f"复核：{rand_person(rng)}", "销售方（章）："]))
        else:
            sign.append(rng.choice(["Authorized Signature:", f"Date: {rand_date(rng, False)}",
                                    "For and on behalf of the Company", f"Name: {rng.choice(PEOPLE_EN)}"]))
    sign_y = []
    for s in sign:
        sign_y.append(p.y)
        p.line(left + rng.choice([0, 180]) * U, p.y, s, font, size)
        p.y += size * 2.4 * U

    seal_kind = (index - KINDS["seals"][0]) % 8
    names = COMPANIES_ZH if (zh or mixed) else COMPANIES_EN
    company = rng.choice(names)[:22]
    anchor_y = sign_y[rng.randrange(len(sign_y))]
    cx = left + rng.uniform(120, 320) * U
    cy = anchor_y + rng.uniform(-10, 20) * U
    # 有些盖在空白处
    if rng.random() < 0.3:
        cx = left + rng.uniform(360, 440) * U
        cy = p.y + rng.uniform(-20, 20) * U
    over_zh = "合同专用章" if zh or mixed else ""
    if seal_kind in (0, 4):
        p.round_seal(rng, cx, cy, rng.uniform(36, 56), "red", company, over_zh or "")
    elif seal_kind == 1:
        p.round_seal(rng, cx, cy, rng.uniform(36, 50), "blue", company, over_zh or "")
    elif seal_kind == 2:
        p.oval_seal(rng, cx, cy, rng.uniform(100, 125), rng.uniform(68, 84), "red", company,
                    "发票专用章" if zh or mixed else "PAID", str(rng.randint(10 ** 11, 10 ** 12 - 1)))
    elif seal_kind == 3:
        p.oval_seal(rng, cx, cy, rng.uniform(100, 130), rng.uniform(64, 80), "blue", company,
                    "业务专用章" if zh or mixed else "RECEIVED", "")
    elif seal_kind == 5:
        p.square_seal(rng, cx, cy, rng.uniform(48, 64), "red", rng.choice(["王建国印", "李秀英印", "张伟之印", "刘敏私章"]))
    elif seal_kind == 6:
        p.rect_stamp(rng, cx, cy, rng.uniform(96, 130), rng.uniform(40, 56), rng.choice(["blue", "red"]),
                     [rng.choice(["RECEIVED", "PAID", "COPY", "已收讫", "已审核"]), rand_date(rng, False)])
    else:
        p.round_seal(rng, cx, cy, rng.uniform(36, 48), "red", company, over_zh or "")
        p.square_seal(rng, cx + rng.uniform(95, 130) * U, cy + rng.uniform(-15, 15) * U, rng.uniform(46, 58), "red",
                      rng.choice(["王建国印", "李秀英印"]))


def redhead_page(p: Page, rng: random.Random, lang: str, zf: str, ef: str) -> None:
    left, width = _left(), _width()
    org = rng.choice(["滨海市港航管理局", "临江市口岸管理委员会", "东湾市交通运输局"])
    y = 70 * U
    if rng.random() < 0.5:
        p.line(left, y - 30 * U, "特急", "simhei", 14, RED)
    p.center(y, f"{org}文件", rng.choice(["simsun", "simhei"]), rng.choice([26, 30]), RED)
    p.y = y + 48 * U
    p.center(p.y, f"{org[:2]}〔{rng.randint(2021, 2026)}〕{rng.randint(1, 180)}号", zf, 13, BLACK, "field")
    p.y += 24 * U
    lw = max(1, int(round(rng.uniform(1.5, 2.5) * U)))
    if rng.random() < 0.5:
        # 中间一颗五角星的红线
        c = MASTER_W / 2
        p.draw.line([(left, p.y), (c - 16 * U, p.y)], fill=RED, width=lw)
        p.draw.line([(c + 16 * U, p.y), (left + width, p.y)], fill=RED, width=lw)
        pts = []
        for k in range(10):
            a = -math.pi / 2 + k * math.pi / 5
            rr = (9 if k % 2 == 0 else 3.6) * U
            pts.append((c + rr * math.cos(a), p.y + rr * math.sin(a)))
        p.draw.polygon(pts, fill=RED)
    else:
        p.draw.line([(left, p.y), (left + width, p.y)], fill=RED, width=lw)
        p.draw.line([(left, p.y + 4 * U), (left + width, p.y + 4 * U)], fill=RED, width=max(1, lw // 3))
    p.y += 26 * U
    p.center(p.y, rng.choice(ZH_NOTICE_TITLES), "simhei", 16)
    p.y += 34 * U
    p.line(left, p.y, "各船公司、货运代理企业、报关企业：", zf, 12)
    p.y += 12 * 1.8 * U
    for i in range(rng.randint(4, 6)):
        body = _long_sentence(rng, ZH_NOTICE, rng.randint(1, 3), "")
        if i:
            body = f"{CN_ORDINALS[i - 1]}、{body}"
        p.paragraph(left, width, body, zf, 12, 1.8, indent=24 * U)
        if p.y > MASTER_H - 180 * U:
            break
    p.y += 30 * U
    f = font_at(zf, 12)
    for text in (org, rand_date(rng, True)):
        p.line(left + width - p.draw.textlength(text, font=f), p.y, text, zf, 12)
        p.y += 12 * 1.8 * U
    p.y += 10 * U
    p.draw.line([(left, p.y), (left + width, p.y)], fill=RED if rng.random() < 0.5 else BLACK,
                width=max(1, int(round(1.0 * U))))


def logo_page(p: Page, rng: random.Random, lang: str, zf: str, ef: str) -> None:
    left, width = _left(), _width()
    zh = lang == "zh"
    font = zf if zh else ef
    brand = rng.choice([(20, 90, 190), (190, 40, 40), (10, 130, 90), (230, 120, 20), (110, 40, 140)])
    kind = rng.randrange(4)
    x, y = left, 46 * U
    d = p.draw
    if kind == 0:
        d.ellipse((x, y, x + 46 * U, y + 46 * U), fill=brand)
        f = font_at("arial", 18)
        d.text((x + 8 * U, y + 12 * U), rng.choice(["SR", "BH", "NW", "GB"]), font=f, fill=(255, 255, 255))
    elif kind == 1:
        d.rectangle((x, y, x + 50 * U, y + 50 * U), fill=brand)
        for k in range(1, 5):
            d.line([(x, y + k * 10 * U), (x + 50 * U, y + k * 10 * U - 14 * U)], fill=(255, 255, 255),
                   width=int(3 * U))
    elif kind == 2:
        d.ellipse((x, y, x + 50 * U, y + 50 * U), outline=brand, width=int(7 * U))
        d.polygon([(x + 25 * U, y + 10 * U), (x + 40 * U, y + 38 * U), (x + 10 * U, y + 38 * U)], fill=brand)
    else:
        d.rectangle((0, 0, MASTER_W, 40 * U), fill=brand)
        f = font_at("arial", 16)
        d.text((left, 10 * U), "WWW.EXAMPLE-LOGISTICS.COM", font=f, fill=(255, 255, 255))
        y = 56 * U
    name = rng.choice(COMPANIES_ZH if zh else COMPANIES_EN)
    p.line(left + 62 * U, y + 8 * U, name, "simhei" if zh else "arial", 16, brand, "title")
    p.line(left + 62 * U, y + 30 * U, (rng.choice(ADDRS_ZH) if zh else rng.choice(ADDRS_EN)), font, 8)
    p.y = y + 70 * U
    p.center(p.y, "形式发票" if zh else "PRO FORMA INVOICE", font, 15)
    p.y += 34 * U
    for r in ([f"客户：{rng.choice(COMPANIES_ZH)}", f"日期：{rand_date(rng, True)}",
               f"联系电话：{rand_phone_zh(rng)}"] if zh else
              [f"Bill To: {rng.choice(COMPANIES_EN)}", f"Date: {rand_date(rng, False)}",
               f"Tel: {rand_phone_en(rng)}"]):
        p.line(left, p.y, r, font, 10)
        p.y += 17 * U
    # 浅色表头的表格
    heads = ["项目", "数量", "单价", "金额"] if zh else ["Item", "Qty", "Unit Price", "Amount"]
    widths = [width * f for f in (0.46, 0.14, 0.2, 0.2)]
    tint = tuple(int(255 - (255 - c) * 0.22) for c in brand)
    row_h = 18 * U
    top = p.y + 8 * U
    d.rectangle((left, top, left + width, top + row_h), fill=tint)
    cells = [{"row": 0, "column": k, "row_span": 1, "column_span": 1, "items": [(h, font, 9)]}
             for k, h in enumerate(heads)]
    for r in range(1, rng.randint(4, 7)):
        item = rng.choice(GOODS_ZH if zh else GOODS)
        values = [item, str(rng.randint(1, 40)), f"{rng.randint(10, 999)}.00", f"{rng.randint(100, 9999)}.00"]
        cells += [{"row": r, "column": k, "row_span": 1, "column_span": 1, "items": [(v, font, 9)]}
                  for k, v in enumerate(values)]
    bottom = p.grid(left, top, widths, cells, font, 9, min_row=18.0, line_w=0.5)
    p.y = bottom + 16 * U
    for _ in range(3):
        body = _long_sentence(rng, ZH_SMALL, 2, "") if zh else _long_sentence(rng, EN_SENTENCES, 2, " ")
        p.paragraph(left, width, body, font, 9, 1.45)
        p.y += 4 * U
    link = "http://www.example.com/terms"
    p.line(left, p.y + 6 * U, link, "arial", 9, (30, 60, 200))
    f = font_at("arial", 9)
    d.line([(left, p.y + 17 * U), (left + d.textlength(link, font=f), p.y + 17 * U)], fill=(30, 60, 200),
           width=max(1, int(0.6 * U)))
    p.y += 30 * U


def signature_page(p: Page, rng: random.Random, lang: str, zf: str, ef: str) -> None:
    left, width = _left(), _width()
    zh = lang == "zh"
    font = zf if zh else ef
    p.center(52 * U, "确认书" if zh else "LETTER OF CONFIRMATION", font, 17)
    p.y = 88 * U
    for r in ([f"致：{rng.choice(COMPANIES_ZH)}", f"日期：{rand_date(rng, True)}"] if zh else
              [f"To: {rng.choice(COMPANIES_EN)}", f"Date: {rand_date(rng, False)}"]):
        p.line(left, p.y, r, font, 11)
        p.y += 20 * U
    for _ in range(rng.randint(3, 5)):
        body = _long_sentence(rng, ZH_CONTRACT, 2, "") if zh else _long_sentence(rng, EN_SENTENCES, 2, " ")
        p.paragraph(left, width, body, font, 11, 1.55, indent=22 * U if zh else 0.0)
        p.y += 6 * U
    p.y += 30 * U
    for k in range(3):
        label = (["经办人签字：", "部门负责人签字：", "客户签字："][k] if zh else
                 ["Signed by:", "Approved by:", "Customer:"][k])
        p.line(left, p.y, label, font, 11)
        f = font_at(font, 11)
        x = left + p.draw.textlength(label, font=f) + 14 * U
        color = rng.choice([(30, 60, 170), (40, 50, 140), (20, 40, 120), (15, 15, 15)])
        p.signature(rng, x, p.y - 8 * U, rng.uniform(70, 140) * U, rng.uniform(20, 34) * U, color)
        p.y += 44 * U
    if rng.random() < 0.5:
        # 红笔划线、打勾
        y = 100 * U + rng.uniform(0, 300) * U
        p.draw.line([(left, y), (left + rng.uniform(120, 300) * U, y + rng.uniform(-6, 6) * U)],
                    fill=(210, 40, 40), width=int(1.4 * U))
        x = left + width - 60 * U
        p.draw.line([(x, y), (x + 8 * U, y + 10 * U), (x + 30 * U, y - 16 * U)], fill=(210, 40, 40),
                    width=int(1.6 * U), joint="curve")


PAGES = {"bl2": bl2_page, "contract": contract_page, "columns": columns_page, "seals": seals_page,
         "redhead": redhead_page, "logo": logo_page, "signature": signature_page}
ZH_FONTS = ["msyh", "simsun", "simhei", "simfang", "simkai"]
EN_FONTS = ["arial", "times", "cour", "calibri"]


@dataclass
class Variant:
    name: str
    dpi: int


VARIANTS = [Variant("clean", 300), Variant("clean", 200), Variant("rot", 300), Variant("rot", 200),
            Variant("noise", 200), Variant("jpeg", 200), Variant("up180", 200), Variant("cw90", 200)]


def build(seed: int, kind: str, index: int) -> tuple[PageSpec, Page]:
    lang, _ = page_name(seed, kind, index)
    rng = random.Random(f"{seed}:layout:{kind}:{index}")
    zf = rng.choice(ZH_FONTS)
    # 版面页里英文不用等宽字（老几套样本里已经占一半了）
    ef = rng.choice(["arial", "times", "calibri", "arial"])
    angle = rng.choice([-2.2, -1.5, -1.0, -0.6, 0.6, 1.0, 1.5, 2.2])
    spec = PageSpec(lang, index, kind, zf if lang != "en" else ef, 1.5, True, None, "", angle, [])
    page = Page(spec)
    if kind == "seals":
        seals_page(page, rng, lang, zf, ef, index)
    else:
        PAGES[kind](page, rng, lang, zf, ef)
    page.finish()
    return spec, page


def render(args: tuple[str, int, str, int]) -> tuple[dict[str, object], list[Emitted]]:
    """画一个版面页的全部变体（在工作进程里执行）。"""
    out_dir, seed, kind, index = args
    out = Path(out_dir)
    spec, page = build(seed, kind, index)
    master, lines, seal_box = page.img, page.lines, None
    emitted: list[Emitted] = []
    rotated: Image.Image | None = None
    base = {"page": spec.name, "lang": spec.lang, "doc": kind}

    def add(stem: str, ext: str, img: Image.Image, mapper, variant: str, res: str, turn: int, **save) -> None:
        info = {**base, "variant": variant, "res": res}
        anns = annotations(lines, seal_box, mapper)
        for s in page.stamps:
            anns.append({"transcription": "", "points": [[round(v, 1) for v in mapper(x, y)] for x, y in s["quad"]],
                         "key_cls": "seal"})
        done = emit(out, "layout", stem, ext, img, anns, info, **save)
        done.truth = {**info, **ground_truth(page, mapper, turn, img.mode == "RGB")}
        emitted.append(done)

    reduced: dict[int, Image.Image] = {}

    def at(dpi: int) -> Image.Image:
        if dpi not in reduced:
            reduced[dpi] = master.reduce(MASTER_DPI // dpi)
        return reduced[dpi]

    for v in VARIANTS:
        k = MASTER_DPI // v.dpi
        stem = f"{spec.name}_{v.name}_{v.dpi}"
        noise_rng = random.Random(f"{seed}:{spec.name}:{v.name}:{v.dpi}")
        if v.name == "clean":
            add(stem, "png", at(v.dpi), scaled(k), v.name, str(v.dpi), 0, compress_level=3)
        elif v.name == "rot":
            if rotated is None:
                rotated = master.rotate(spec.angle, resample=Image.Resampling.BICUBIC, fillcolor=(255, 255, 255))
            add(stem, "png", rotated.reduce(k), rotated_then_scaled(spec.angle, k), v.name, str(v.dpi), 0,
                compress_level=3)
        elif v.name == "noise":
            add(stem, "png", degrade_scan(at(v.dpi), noise_rng), scaled(k), v.name, str(v.dpi), 0, compress_level=3)
        elif v.name == "jpeg":
            img = at(v.dpi).filter(ImageFilter.GaussianBlur(0.5))
            add(stem, "jpg", img, scaled(k), v.name, str(v.dpi), 0, quality=78)
        else:
            img = at(v.dpi)
            w, h = img.size
            if v.name == "up180":
                add(stem, "png", img.transpose(Image.Transpose.ROTATE_180), lambda x, y: [w - x / k, h - y / k],
                    v.name, str(v.dpi), 180, compress_level=3)
            else:
                add(stem, "png", img.transpose(Image.Transpose.ROTATE_270), lambda x, y: [h - y / k, x / k],
                    v.name, str(v.dpi), 270, compress_level=3)

    info: dict[str, object] = {"lang": spec.lang, "doc": kind, "angle": spec.angle, "font": spec.font}
    return info, emitted
