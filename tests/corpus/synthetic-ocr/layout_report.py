#!/usr/bin/env python3
"""版面评测：每个字的位置、切行和并行、表格、印章、段落（扫描件识别的后半部分，V09）。

读 `magpdf-cli ocr --json` 写出的结果和 gen_synthetic.py 写的 gt.json（同目录要有 Label.txt）：

  python layout_report.py --truth s7 s7/layout --pred run/pred [--base base/pred] [--filter '*_clean_*']
                          [--list chars|split|merge|tables|stamps|paras] [--json 汇总.json]

`--truth` 给样本目录（里面有 gt.json 和 Label.txt），`--base` 是改之前的结果（只比切行、并行、表格、印章）。
"""
from __future__ import annotations

import argparse
import fnmatch
import json
import math
import sys
import unicodedata
from collections import Counter, defaultdict
from pathlib import Path

Point = tuple[float, float]

# ---------------------------------------------------------------------------------------------
# 几何
# ---------------------------------------------------------------------------------------------


def area(poly: list[Point]) -> float:
    if len(poly) < 3:
        return 0.0
    s = 0.0
    for i in range(len(poly)):
        ax, ay = poly[i]
        bx, by = poly[(i + 1) % len(poly)]
        s += ax * by - bx * ay
    return abs(s) / 2


def signed_area(poly: list[Point]) -> float:
    return sum(poly[i][0] * poly[(i + 1) % len(poly)][1] - poly[(i + 1) % len(poly)][0] * poly[i][1]
               for i in range(len(poly))) / 2


def clip(subject: list[Point], clipper: list[Point]) -> list[Point]:
    """Sutherland–Hodgman，clipper 是凸多边形。"""
    sign = 1.0 if signed_area(clipper) >= 0 else -1.0

    def inside(p, a, b):
        return ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])) * sign >= 0

    def cross_point(s, e, a, b):
        dx1, dy1 = e[0] - s[0], e[1] - s[1]
        dx2, dy2 = b[0] - a[0], b[1] - a[1]
        den = dx1 * dy2 - dy1 * dx2
        if abs(den) < 1e-9:
            return e
        t = ((a[0] - s[0]) * dy2 - (a[1] - s[1]) * dx2) / den
        return (s[0] + dx1 * t, s[1] + dy1 * t)

    out = list(subject)
    for i in range(len(clipper)):
        a, b = clipper[i], clipper[(i + 1) % len(clipper)]
        src, out = out, []
        if not src:
            break
        s = src[-1]
        for e in src:
            if inside(e, a, b):
                if not inside(s, a, b):
                    out.append(cross_point(s, e, a, b))
                out.append(e)
            elif inside(s, a, b):
                out.append(cross_point(s, e, a, b))
            s = e
    return out


def bbox(poly: list[Point]) -> tuple[float, float, float, float]:
    xs = [p[0] for p in poly]
    ys = [p[1] for p in poly]
    return min(xs), min(ys), max(xs), max(ys)


def overlap(a: list[Point], b: list[Point]) -> float:
    ax0, ay0, ax1, ay1 = bbox(a)
    bx0, by0, bx1, by1 = bbox(b)
    if ax1 <= bx0 or bx1 <= ax0 or ay1 <= by0 or by1 <= ay0:
        return 0.0
    return area(clip(a, b))


def iou(a: list[Point], b: list[Point]) -> float:
    inter = overlap(a, b)
    union = area(a) + area(b) - inter
    return inter / union if union > 0 else 0.0


def lerp(a: Point, b: Point, f: float) -> Point:
    return (a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f)


def fold(c: str) -> str:
    return unicodedata.normalize("NFKC", c)


# ---------------------------------------------------------------------------------------------
# 读结果和标注
# ---------------------------------------------------------------------------------------------


class Pred:
    def __init__(self, path: Path) -> None:
        data = json.loads(path.read_text(encoding="utf-8"))
        self.data = data
        self.lines = []
        for line in data["lines"]:
            quad = [tuple(p) for p in line["points"]]
            self.lines.append({"quad": quad, "text": line["text"], "chars": line.get("chars") or []})
        layout = data.get("layout") or {"blocks": [], "stamps": []}
        self.blocks = layout.get("blocks", [])
        self.stamps = layout.get("stamps", [])

    def char_points(self, i: int) -> list[tuple[str, Point]]:
        """第 i 行每个字的中心点（没有位置时是空的）。"""
        line = self.lines[i]
        text, chars = line["text"], line["chars"]
        if len(chars) != len(text):
            return []
        q = line["quad"]
        out = []
        for ch, (s, e) in zip(text, chars):
            f = (s + e) / 2
            top, bottom = lerp(q[0], q[1], f), lerp(q[3], q[2], f)
            out.append((ch, ((top[0] + bottom[0]) / 2, (top[1] + bottom[1]) / 2)))
        return out


def point_quad(q: list[dict[str, float]]) -> list[Point]:
    return [(p["x"], p["y"]) for p in q]


class Truth:
    """一个样本目录：gt.json 加 Label.txt（标注框）。"""

    def __init__(self, root: Path) -> None:
        self.images: dict[str, dict] = {}
        truth = json.loads((root / "gt.json").read_text(encoding="utf-8"))
        boxes: dict[str, list] = {}
        for row in (root / "Label.txt").read_text(encoding="utf-8").splitlines():
            if not row.strip():
                continue
            name, payload = row.split("\t", 1)
            stem = Path(name).stem
            boxes[stem] = [[tuple(p) for p in a["points"]] for a in json.loads(payload) if a.get("key_cls") != "seal"]
        for stem, info in truth.items():
            quads = boxes.get(stem, [])
            for line, quad in zip(info["lines"], quads):
                line["quad"] = quad
            self.images[stem] = info


# ---------------------------------------------------------------------------------------------
# 各项指标
# ---------------------------------------------------------------------------------------------


def align(a: list[str], b: list[str]) -> list[tuple[int, int]]:
    """编辑距离对齐后相同的位置对（a 的下标, b 的下标）。"""
    n, m = len(a), len(b)
    d = [[0] * (m + 1) for _ in range(n + 1)]
    for i in range(n + 1):
        d[i][0] = i
    for j in range(m + 1):
        d[0][j] = j
    for i in range(1, n + 1):
        for j in range(1, m + 1):
            d[i][j] = min(d[i - 1][j - 1] + (a[i - 1] != b[j - 1]), d[i - 1][j] + 1, d[i][j - 1] + 1)
    out = []
    i, j = n, m
    while i > 0 and j > 0:
        if d[i][j] == d[i - 1][j - 1] + (a[i - 1] != b[j - 1]):
            if a[i - 1] == b[j - 1]:
                out.append((i - 1, j - 1))
            i, j = i - 1, j - 1
        elif d[i][j] == d[i - 1][j] + 1:
            i -= 1
        else:
            j -= 1
    return out[::-1]


def char_class(c: str) -> str:
    if "\u2e80" <= c <= "\u9fff":
        return "cjk"
    if "\uff00" <= c <= "\uffef" or "\u3000" <= c <= "\u303f":
        return "fullwidth"
    if c.isdigit():
        return "digit"
    if c.isalpha():
        return "latin"
    return "punct"


def inside_quad(p: Point, quad: list[Point], grow: float) -> bool:
    """点在框里（按第一条边的方向，横向不放宽、纵向放宽 grow 倍字高）。"""
    ux, uy = quad[1][0] - quad[0][0], quad[1][1] - quad[0][1]
    vx, vy = quad[3][0] - quad[0][0], quad[3][1] - quad[0][1]
    lu, lv = math.hypot(ux, uy), math.hypot(vx, vy)
    if lu == 0 or lv == 0:
        return False
    dx, dy = p[0] - quad[0][0], p[1] - quad[0][1]
    a = (dx * ux + dy * uy) / lu
    b = (dx * vx + dy * vy) / lv
    return -0.3 * lv <= a <= lu + 0.3 * lv and -grow * lv <= b <= (1 + grow) * lv


def char_errors(gt: dict, pred: Pred) -> list[tuple[float, float, str, str]]:
    """每个对上的字：(偏差/字高, 带符号偏差/字高, 种类, 字)。"""
    points = []
    for i in range(len(pred.lines)):
        points.extend(pred.char_points(i))
    out = []
    for line in gt["lines"]:
        if not line["chars"]:
            continue
        first, last = line["chars"][0], line["chars"][-1]
        ox, oy = first[0], first[1]
        ax, ay = last[2] - ox, last[3] - oy
        length = math.hypot(ax, ay)
        if length == 0:
            continue
        ax, ay = ax / length, ay / length
        here = [(ch, p) for ch, p in points if not ch.isspace() and inside_quad(p, line["quad"], 0.25)]
        here.sort(key=lambda item: (item[1][0] - ox) * ax + (item[1][1] - oy) * ay)
        gt_chars = [(c, box) for c, box in zip(line["text"], line["chars"]) if not c.isspace()]
        pairs = align([fold(c) for c, _ in gt_chars], [fold(c) for c, _ in here])
        for gi, pi in pairs:
            c, box = gt_chars[gi]
            gx, gy = (box[0] + box[2]) / 2, (box[1] + box[3]) / 2
            px, py = here[pi][1]
            signed = ((px - gx) * ax + (py - gy) * ay) / line["em"]
            out.append((abs(signed), signed, char_class(c), c))
    return out


def split_merge(gt: dict, pred: Pred) -> tuple[list[int], list[tuple[int, list[int]]]]:
    """(被切成几段的标注行, 并了几条标注行的识别行)。"""
    quads = [line["quad"] for line in gt["lines"]]
    pieces: dict[int, int] = Counter()
    merged = []
    for pi, p in enumerate(pred.lines):
        pa = area(p["quad"])
        if pa <= 0 or not p["text"].strip():
            continue
        covered = []
        for gi, q in enumerate(quads):
            inter = overlap(p["quad"], q)
            if inter <= 0:
                continue
            if inter / pa >= 0.6:
                pieces[gi] += 1
            if inter / area(q) >= 0.5:
                covered.append(gi)
        if len(covered) >= 2:
            merged.append((pi, covered))
    return [g for g, n in pieces.items() if n >= 2], merged


def table_score(gt: dict, pred: Pred) -> tuple[int, int, int, list[str]]:
    """(标注的表格数, 行列和格子全对的, 多认出来的表格数, 错在哪)。"""
    found = [b for b in pred.blocks if b.get("kind") == "table"]
    used = [False] * len(found)
    right = 0
    notes = []
    for t in gt["tables"]:
        best, score = -1, 0.0
        for i, f in enumerate(found):
            s = iou(point_quad(f["quad"]), t["quad"])
            if not used[i] and s > score:
                best, score = i, s
        if best < 0 or score < 0.5:
            notes.append(f"没认出表格 {t['rows']}×{t['columns']}")
            continue
        used[best] = True
        f = found[best]
        want = sorted((c["row"], c["column"], c["row_span"], c["column_span"]) for c in t["cells"])
        have = sorted((c["row"], c["column"], c["row_span"], c["column_span"]) for c in f["cells"])
        if (f["rows"], f["columns"]) == (t["rows"], t["columns"]) and want == have:
            right += 1
        else:
            extra = [c for c in have if c not in want][:4]
            missing = [c for c in want if c not in have][:4]
            notes.append(f"{t['rows']}×{t['columns']} 认成 {f['rows']}×{f['columns']}，多 {extra} 少 {missing}")
    return len(gt["tables"]), right, used.count(False), notes


def stamp_score(gt: dict, pred: Pred) -> tuple[int, int, int, int, int, list[str]]:
    """(标注的章数, 认出的(IoU≥0.7), 形状对的, 颜色对的, 多认的, 错在哪)。"""
    used = [False] * len(pred.stamps)
    hit = shape = ink = 0
    notes = []
    for s in gt["stamps"]:
        best, score = -1, 0.0
        for i, f in enumerate(pred.stamps):
            v = iou(point_quad(f["quad"]), s["quad"])
            if not used[i] and v > score:
                best, score = i, v
        if best < 0 or score < 0.7:
            notes.append(f"{s['ink']} {s['shape']} 没认出（最好 IoU {score:.2f}）")
            continue
        used[best] = True
        hit += 1
        shape += pred.stamps[best]["shape"] == s["shape"]
        ink += pred.stamps[best]["ink"] == s["ink"]
        if pred.stamps[best]["shape"] != s["shape"]:
            notes.append(f"形状 {s['shape']} 认成 {pred.stamps[best]['shape']}")
    extra = [pred.stamps[i] for i in range(len(pred.stamps)) if not used[i]]
    for f in extra:
        q = bbox(point_quad(f["quad"]))
        notes.append(f"多认一个 {f['ink']} {f['shape']} {[round(v) for v in q]}")
    return len(gt["stamps"]), hit, shape, ink, len(extra), notes


def pred_groups(pred: Pred) -> dict[int, tuple]:
    """识别行 → 它属于哪一段（段落号，或者表格号、格子号、格子里第几段）。"""
    out: dict[int, tuple] = {}
    for bi, block in enumerate(pred.blocks):
        if block.get("kind") == "paragraph":
            for li in block["lines"]:
                out[li] = ("p", bi)
        else:
            for ci, cell in enumerate(block["cells"]):
                segments = cell["text"].split("\n") if cell["text"] else []
                seg, used = 0, 0
                for li in cell["lines"]:
                    n = len("".join(pred.lines[li]["text"].split()))
                    while seg < len(segments) - 1 and used >= len("".join(segments[seg].split())):
                        seg, used = seg + 1, 0
                    out[li] = ("c", bi, ci, seg)
                    used += n
    for si, stamp in enumerate(pred.stamps):
        for li in stamp["lines"]:
            out[li] = ("s", si, li)
    return out


def paragraph_pairs(gt: dict, pred: Pred) -> tuple[int, int, int, list[str]]:
    """两行是不是同一段：(都说是, 识别说是而标注不是, 标注是而识别不是, 错在哪)。"""
    groups = pred_groups(pred)
    mapped: list[object] = []
    for line in gt["lines"]:
        best, score = None, 0.0
        for pi, p in enumerate(pred.lines):
            inter = overlap(p["quad"], line["quad"])
            v = inter / area(line["quad"]) if area(line["quad"]) > 0 else 0.0
            if v > score:
                best, score = pi, v
        mapped.append(None if best is None or score < 0.3 else groups.get(best, ("line", best)))
    tp = fp = fn = 0
    notes = []
    lines = gt["lines"]
    for i in range(len(lines)):
        for j in range(i + 1, len(lines)):
            same_gt = lines[i]["para"] == lines[j]["para"]
            same_pred = mapped[i] is not None and mapped[i] == mapped[j]
            if same_gt and same_pred:
                tp += 1
            elif same_pred:
                fp += 1
                if j == i + 1:
                    notes.append(f"并成一段：{lines[i]['text'][:30]!r} | {lines[j]['text'][:30]!r}")
            elif same_gt:
                fn += 1
                if j == i + 1:
                    notes.append(f"拆开了：{lines[i]['text'][:30]!r} | {lines[j]['text'][:30]!r}")
    return tp, fp, fn, notes


def percentile(values: list[float], q: float) -> float:
    if not values:
        return float("nan")
    s = sorted(values)
    k = (len(s) - 1) * q
    lo, hi = math.floor(k), math.ceil(k)
    return s[lo] + (s[hi] - s[lo]) * (k - lo)


# ---------------------------------------------------------------------------------------------


def main() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser()
    ap.add_argument("--truth", nargs="+", required=True, type=Path)
    ap.add_argument("--pred", required=True, type=Path)
    ap.add_argument("--base", type=Path)
    ap.add_argument("--filter", nargs="+", default=["*"])
    ap.add_argument("--list", default="", help="chars split merge tables stamps paras")
    ap.add_argument("--limit", type=int, default=20)
    ap.add_argument("--json", type=Path)
    args = ap.parse_args()

    images: dict[str, dict] = {}
    for root in args.truth:
        for stem, info in Truth(root).images.items():
            if any(fnmatch.fnmatch(stem, f) for f in args.filter):
                images[stem] = info
    preds = {}
    for stem in images:
        path = args.pred / f"{stem}.json"
        if path.exists():
            preds[stem] = Pred(path)
    base = {}
    if args.base:
        for stem in preds:
            path = args.base / f"{stem}.json"
            if path.exists():
                base[stem] = Pred(path)
    missing = len(images) - len(preds)
    print(f"图 {len(preds)} 张" + (f"（标注里另有 {missing} 张没有结果，不计）" if missing else ""))

    wanted = set(args.list.split())
    listed: dict[str, list[str]] = defaultdict(list)
    summary: dict[str, object] = {"images": len(preds)}

    # 每个字的位置
    errors: list[tuple[float, float, str, str]] = []
    for stem, pred in preds.items():
        found = char_errors(images[stem], pred)
        errors.extend(found)
        for e, s, cls, c in found:
            if e > 0.5:
                listed["chars"].append(f"{stem}: {c!r} 偏 {s:+.2f}")
    if errors:
        values = [e[0] for e in errors]
        by_class = defaultdict(list)
        for e, s, cls, _ in errors:
            by_class[cls].append((e, s))
        summary["chars"] = {"count": len(values), "median": round(percentile(values, 0.5), 3),
                            "p95": round(percentile(values, 0.95), 3),
                            "bias": round(sum(e[1] for e in errors) / len(errors), 3)}
        print(f"字的位置：{len(values)} 个字，偏差中位数 {percentile(values, 0.5):.3f}，P95 "
              f"{percentile(values, 0.95):.3f}（字高），带符号平均 {sum(e[1] for e in errors) / len(errors):+.3f}")
        for cls, items in sorted(by_class.items()):
            v = [e for e, _ in items]
            print(f"    {cls:<9} {len(v):>7} 中位 {percentile(v, 0.5):.3f} P95 {percentile(v, 0.95):.3f} 平均 "
                  f"{sum(s for _, s in items) / len(items):+.3f}")

    # 切行、并行
    def count_split_merge(table: dict[str, Pred], tag: str) -> dict[str, list[int]]:
        out: dict[str, list[int]] = defaultdict(lambda: [0, 0, 0])
        for stem, pred in table.items():
            gt = images[stem]
            lang = gt.get("lang", stem.split("_")[0])
            split, merged = split_merge(gt, pred)
            out[lang][0] += len(split)
            out[lang][1] += sum(len(c) - 1 for _, c in merged)
            out[lang][2] += len(gt["lines"])
            if tag == "new":
                for g in split:
                    listed["split"].append(f"{stem}: {gt['lines'][g]['text']!r}")
                for _, c in merged:
                    listed["merge"].append(f"{stem}: " + " + ".join(repr(gt['lines'][g]['text']) for g in c))
        return out

    new_counts = count_split_merge(preds, "new")
    base_counts = count_split_merge(base, "base") if base else {}
    for lang in sorted(new_counts):
        s, m, n = new_counts[lang]
        line = f"{lang}：标注行 {n}，被切开 {s}（{100 * s / max(n, 1):.2f}%），两行并成一行 {m}（{100 * m / max(n, 1):.3f}%）"
        if lang in base_counts:
            bs, bm, _ = base_counts[lang]
            line += f"；改之前 切开 {bs}，并行 {bm}" + (f"，切开少了 {100 * (1 - s / bs):.0f}%" if bs else "")
        print(line)
    total = [sum(v[i] for v in new_counts.values()) for i in range(3)]
    summary["split_merge"] = {k: v for k, v in new_counts.items()}
    summary["split_merge_base"] = {k: v for k, v in base_counts.items()}
    print(f"合计：切开 {total[0]}，并行 {total[1]}（{100 * total[1] / max(total[2], 1):.3f}%）")

    # 表格
    tables = right = extra_tables = 0
    for stem, pred in preds.items():
        n, ok, extra, notes = table_score(images[stem], pred)
        tables, right, extra_tables = tables + n, right + ok, extra_tables + extra
        for note in notes:
            listed["tables"].append(f"{stem}: {note}")
        if extra:
            listed["tables"].append(f"{stem}: 多认出 {extra} 个表格")
    summary["tables"] = {"truth": tables, "right": right, "extra": extra_tables}
    print(f"表格：{right}/{tables} 行列和格子全对（{100 * right / max(tables, 1):.1f}%），多认出 {extra_tables} 个")

    # 印章（只看彩色图）
    totals = [0, 0, 0, 0, 0]
    negative_pages = false_pages = 0
    by_kind: dict[str, list[int]] = defaultdict(lambda: [0, 0])
    for stem, pred in preds.items():
        gt = images[stem]
        if not gt["color"]:
            # 灰度图认不出颜色，认出章算误报
            if pred.stamps:
                listed["stamps"].append(f"{stem}: 灰度图认出 {len(pred.stamps)} 个章")
                false_pages += 1
                negative_pages += 1
            continue
        n, hit, shape, ink, extra, notes = stamp_score(gt, pred)
        totals = [a + b for a, b in zip(totals, (n, hit, shape, ink, extra))]
        for s in gt["stamps"]:
            matched = any(iou(point_quad(f["quad"]), s["quad"]) >= 0.7 for f in pred.stamps)
            by_kind[f"{s['ink']} {s['shape']}"][0] += 1
            by_kind[f"{s['ink']} {s['shape']}"][1] += matched
        if not gt["stamps"]:
            negative_pages += 1
            false_pages += bool(pred.stamps)
        for note in notes:
            listed["stamps"].append(f"{stem}: {note}")
    n, hit, shape, ink, extra = totals
    summary["stamps"] = {"truth": n, "found": hit, "shape": shape, "ink": ink, "extra": extra,
                         "negative_pages": negative_pages, "false_pages": false_pages}
    kinds = "，".join(f"{k} {v[1]}/{v[0]}" for k, v in sorted(by_kind.items()))
    print(f"印章：认出 {hit}/{n}（{100 * hit / max(n, 1):.1f}%），形状对 {shape}，颜色对 {ink}，多认 {extra}；"
          f"没有章的页 {negative_pages} 张里误报 {false_pages} 张（{100 * false_pages / max(negative_pages, 1):.2f}%）")
    print(f"    {kinds}")

    # 段落
    tp = fp = fn = 0
    for stem, pred in preds.items():
        a, b, c, notes = paragraph_pairs(images[stem], pred)
        tp, fp, fn = tp + a, fp + b, fn + c
        for note in notes:
            listed["paras"].append(f"{stem}: {note}")
    precision, recall = tp / max(tp + fp, 1), tp / max(tp + fn, 1)
    f1 = 2 * tp / max(2 * tp + fp + fn, 1)
    summary["paragraphs"] = {"tp": tp, "fp": fp, "fn": fn, "f1": round(f1, 4)}
    print(f"段落：对 {tp}，多并 {fp}，漏并 {fn}；精确率 {100 * precision:.2f}%，召回率 {100 * recall:.2f}%，F1 {100 * f1:.2f}%")

    for key in wanted:
        print(f"--- {key}（{len(listed[key])} 条）")
        for note in listed[key][: args.limit]:
            print("  " + note)
    if args.json:
        args.json.write_text(json.dumps(summary, ensure_ascii=False, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
