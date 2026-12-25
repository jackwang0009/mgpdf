//! 接行和断行（扫描件识别的后半部分，V09 第 13 节）。
//!
//! 检测常把一行切成两三段（英文字间空当大），也会把同一行上隔着一大段空白、或者隔着表格线的两栏连成
//! 一个框。识别之前把该接的框接起来（[`merge`]），整行识别一次；识别以后照每个字的位置把该断的切开
//! （[`cut`]）。竖排的行（走向和这一页的行不一样）不接不断。

use std::ops::Range;

use super::OcrLine;
use super::det::{DetBox, sort_by_top_left};
use super::geometry::{Point, Quad, min_area_rect, point_in_polygon, quad_sides};
use super::image::RgbImage;
use super::line_lang::LineRecheck;
use super::positions::LineInk;
use crate::layout::rules::{Rule, Rules};

/// 两段之间的空白不超过字高（[`LineInk::char_height`]）的这么多倍才接。合成样本上量的：同一行被切开的两段
/// 最多隔 1.29 个字高，同一横排上不相干的两栏 95% 隔 1.76 个以上。
pub(crate) const JOIN_GAP: f32 = 1.3;
/// 识别以后相邻两个字之间的空白超过字高的这么多倍就切开。方案 5.1 说约 1.5；等宽字体里句点、冒号后面接括号、
/// 大写字母的一个空格量出来有 1.5～1.56 个字高，所以取 1.6（不相干的两栏 95% 隔 1.76 个以上）。
pub(crate) const SPLIT_GAP: f32 = 1.6;
/// 两个框沿走向隔得比框厚的这么多倍还远，连墨迹都不用看。
const REACH: f32 = 1.8;
/// 两个框中心在垂直走向上错开不超过较薄那个框厚的这么多倍。
const OFFSET: f32 = 0.4;
/// 一段占到整行长度的这么多，它的高矮才拿来当标准（单个小写的短词框本来就矮）。
const SUBSTANTIAL: f32 = 0.2;
/// 两段字高之比（矮比高）不到这个数就算差得很多。
const SIMILAR_HEIGHT: f32 = 0.6;
/// 两个框厚度之比（薄比厚）至少这么多。
const THICKNESS_RATIO: f32 = 0.45;
/// 框和页面走向差在这个角度以内算同一走向。
const ALIGNED_DEGREES: f32 = 15.0;
/// 接出来的行最多比其中最长的那一段厚这么多倍。
const GROWTH: f32 = 1.35;
/// 接出来的行长宽比超过这个的不接（识别模型装不下）。
const MAX_ASPECT: f32 = 60.0;
/// 当作被认成字的竖线。
const BARS: &[char] = &['|', 'l', 'I', '1', '!', '丨', '｜', '/'];
/// 线和行的走向夹角的余弦小于这个才算穿过这一行（大约 45 度以上）。
const CROSSING_COS: f32 = 0.7;

/// 页面上文字行的主要走向：图上坐标的单位向量（x 分量不小于 0）。只看长框；没有长框当作水平。
pub(crate) fn page_axis(boxes: &[DetBox]) -> (f32, f32) {
    // 按长度加权的角度直方图（1 度一格，0 到 180 度），取最重的一格附近的加权平均
    let mut weight = [0f32; 180];
    let mut angles = Vec::new();
    for b in boxes {
        let shape = Shape::of(&b.quad);
        if shape.length < 3.0 * shape.thickness {
            continue;
        }
        let degrees = shape.angle.rem_euclid(180.0);
        weight[(degrees as usize).min(179)] += shape.length;
        angles.push((degrees, shape.length));
    }
    let Some((peak, _)) = (0..180)
        .map(|d| {
            let sum: f32 = (-5i32..=5)
                .map(|k| weight[(d + k).rem_euclid(180) as usize])
                .sum();
            (d, sum)
        })
        .max_by(|a: &(i32, f32), b| a.1.total_cmp(&b.1))
        .filter(|&(_, sum)| sum > 0.0)
    else {
        return (1.0, 0.0);
    };
    let (mut sum, mut total) = (0.0, 0.0);
    for (degrees, length) in angles {
        let delta = fold_half_turn(degrees - peak as f32);
        if delta.abs() <= 5.0 {
            sum += delta * length;
            total += length;
        }
    }
    let radians = (peak as f32 + if total > 0.0 { sum / total } else { 0.0 }).to_radians();
    let (x, y) = (radians.cos(), radians.sin());
    if x < 0.0 { (-x, -y) } else { (x, y) }
}

/// 角度差折到 -90 到 90。
fn fold_half_turn(degrees: f32) -> f32 {
    (degrees + 90.0).rem_euclid(180.0) - 90.0
}

/// 一个框的长边方向和长短。
#[derive(Debug, Clone, Copy)]
struct Shape {
    center: Point,
    /// 长边的角度（度）。
    angle: f32,
    length: f32,
    thickness: f32,
}

impl Shape {
    fn of(quad: &Quad) -> Self {
        let (width, height) = quad_sides(quad);
        let (from, to) = if width >= height {
            (quad[0], quad[1])
        } else {
            (quad[0], quad[3])
        };
        let center = Point::new(
            quad.iter().map(|p| p.x).sum::<f32>() / 4.0,
            quad.iter().map(|p| p.y).sum::<f32>() / 4.0,
        );
        Self {
            center,
            angle: (to.y - from.y).atan2(to.x - from.x).to_degrees(),
            length: width.max(height),
            thickness: width.min(height).max(1.0),
        }
    }

    /// 在长 `whole` 的一行里算得上一段话，不是零星的一两个字母、一个小标点。
    fn substantial(&self, whole: f32) -> bool {
        self.length >= 2.0 * self.thickness && self.length >= SUBSTANTIAL * whole
    }

    /// 走向和页面一致。一两个字的方框横竖都算，但斜着的（章上绕圈排的字）不算。
    fn aligned(&self, axis_degrees: f32) -> bool {
        let off = fold_half_turn(self.angle - axis_degrees).abs();
        off <= ALIGNED_DEGREES
            || (self.length <= 2.0 * self.thickness && off >= 90.0 - ALIGNED_DEGREES)
    }
}

/// 一行的走向和页面走向是不是一致（竖排的行不接不断）。
pub(crate) fn along_page(quad: &Quad, axis: (f32, f32)) -> bool {
    Shape::of(quad).aligned(axis.1.atan2(axis.0).to_degrees())
}

/// 框沿走向、垂直走向的范围。
#[derive(Debug, Clone, Copy)]
struct Extent {
    along: (f32, f32),
    across: f32,
    thickness: f32,
}

fn extent(quad: &Quad, axis: (f32, f32)) -> Extent {
    let along = |p: &Point| p.x * axis.0 + p.y * axis.1;
    let across = |p: &Point| p.y * axis.0 - p.x * axis.1;
    let values: Vec<f32> = quad.iter().map(along).collect();
    let shape = Shape::of(quad);
    Extent {
        along: (
            values.iter().copied().fold(f32::INFINITY, f32::min),
            values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        ),
        across: across(&shape.center),
        thickness: shape.thickness,
    }
}

/// 两条线段的交点在各自的哪里（比例）。`q` 那条两头各放宽 `slack` 像素。
fn intersect(p0: Point, p1: Point, q0: Point, q1: Point, slack: f32) -> Option<f32> {
    let (px, py) = (p1.x - p0.x, p1.y - p0.y);
    let (qx, qy) = (q1.x - q0.x, q1.y - q0.y);
    let den = px * qy - py * qx;
    if den.abs() < 1e-6 {
        return None;
    }
    let (dx, dy) = (q0.x - p0.x, q0.y - p0.y);
    let t = (dx * qy - dy * qx) / den;
    let s = (dx * py - dy * px) / den;
    let tolerance = slack / qx.hypot(qy).max(1.0);
    ((0.0..=1.0).contains(&t) && (-tolerance..=1.0 + tolerance).contains(&s)).then_some(t)
}

/// 和 `p0 → p1` 夹角够大、穿过它的线：交在几成处，和线的粗细。
fn crossing<'a>(
    p0: Point,
    p1: Point,
    rules: &'a Rules,
    slack: f32,
) -> impl Iterator<Item = (f32, f32)> + 'a {
    let (dx, dy) = (p1.x - p0.x, p1.y - p0.y);
    let length = dx.hypot(dy).max(f32::EPSILON);
    rules
        .horizontal
        .iter()
        .chain(&rules.vertical)
        .filter(move |r: &&Rule| {
            let (rx, ry) = (r.to.x - r.from.x, r.to.y - r.from.y);
            let other = rx.hypot(ry).max(f32::EPSILON);
            ((dx * rx + dy * ry) / (length * other)).abs() < CROSSING_COS
        })
        .filter_map(move |r| intersect(p0, p1, r.from, r.to, slack).map(|t| (t, r.thickness)))
}

/// 穿过一行（读序四点框）的表格线：在行上的位置和半宽，都是占行宽的比例，从行首起。
pub(crate) fn crossings(quad: &Quad, rules: &Rules) -> Vec<(f32, f32)> {
    let mid = |a: Point, b: Point| Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
    let (start, end) = (mid(quad[0], quad[3]), mid(quad[1], quad[2]));
    let width = start.distance(end).max(1.0);
    let height = quad[0].distance(quad[3]);
    let mut found: Vec<(f32, f32)> = crossing(start, end, rules, 0.1 * height)
        .map(|(t, thickness)| (t, (thickness / 2.0 + 2.0) / width))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found
}

/// 最多接几轮。
const PASSES: usize = 4;

/// 接框时的一个框：章上的字只和章上的字接；上一轮新接出来的才需要重新试。
struct Piece {
    boxed: DetBox,
    stamped: bool,
    fresh: bool,
}

/// 小框落在大框里面（面积不到大框的这个比例）时，是同一行上的笔画又单独检出了一次。
const NESTED_AREA: f32 = 0.25;

/// 丢掉整个落在一行里面的小框（单独又检出一次的斜线、标点、笔画碎片）。只丢两三个字宽以内的，
/// 落在大框里的整行字照样留着。
fn drop_nested(pieces: &mut Vec<Piece>) {
    let shapes: Vec<Shape> = pieces.iter().map(|p| Shape::of(&p.boxed.quad)).collect();
    let nested: Vec<bool> = (0..pieces.len())
        .map(|i| {
            let (inner, quad) = (shapes[i], &pieces[i].boxed.quad);
            (0..pieces.len()).any(|j| {
                let outer = shapes[j];
                i != j
                    && pieces[i].stamped == pieces[j].stamped
                    && outer.length >= 3.0 * outer.thickness
                    && inner.length <= 1.5 * outer.thickness
                    && inner.length * inner.thickness
                        <= NESTED_AREA * outer.length * outer.thickness
                    && quad
                        .iter()
                        .all(|p| near_inside(*p, &pieces[j].boxed.quad, 3.0))
            })
        })
        .collect();
    let mut flags = nested.iter();
    pieces.retain(|_| !flags.next().is_some_and(|&n| n));
}

/// `p` 在四点框里面，或者离它的边不超过 `slack`。
fn near_inside(p: Point, quad: &Quad, slack: f32) -> bool {
    point_in_polygon(p, quad)
        || (0..4).any(|k| {
            let (a, b) = (quad[k], quad[(k + 1) % 4]);
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let length = dx * dx + dy * dy;
            let t = if length > 0.0 {
                (((p.x - a.x) * dx + (p.y - a.y) * dy) / length).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (p.x - a.x - dx * t).hypot(p.y - a.y - dy * t) <= slack
        })
}

/// 把该接的检测框接起来。`stamped` 和 `boxes` 一一对应：这个框里是不是章上的字。
pub(crate) fn merge(
    image: &RgbImage,
    boxes: Vec<DetBox>,
    stamped: &[bool],
    rules: &Rules,
) -> Vec<DetBox> {
    let axis = page_axis(&boxes);
    let mut pieces: Vec<Piece> = boxes
        .into_iter()
        .enumerate()
        .map(|(i, boxed)| Piece {
            boxed,
            stamped: stamped.get(i).copied().unwrap_or(false),
            fresh: true,
        })
        .collect();
    // 接出来的框可能又够得着别的框（中间单独检出的一个小标点），所以接到接不动为止
    for _ in 0..PASSES {
        let before = pieces.len();
        pieces = merge_once(image, pieces, axis, rules);
        if pieces.len() == before {
            break;
        }
    }
    // 接好以后才看得出哪些小框落在一行里面
    drop_nested(&mut pieces);
    let mut merged: Vec<DetBox> = pieces.into_iter().map(|p| p.boxed).collect();
    sort_by_top_left(&mut merged, |b| b.quad[0]);
    merged
}

/// 每个框和它往后最近的同一行上的框，能接就接。
fn merge_once(image: &RgbImage, pieces: Vec<Piece>, axis: (f32, f32), rules: &Rules) -> Vec<Piece> {
    let axis_degrees = axis.1.atan2(axis.0).to_degrees();
    let extents: Vec<Option<Extent>> = pieces
        .iter()
        .map(|p| {
            Shape::of(&p.boxed.quad)
                .aligned(axis_degrees)
                .then(|| extent(&p.boxed.quad, axis))
        })
        .collect();
    let mut group: Vec<usize> = (0..pieces.len()).collect();
    for i in 0..pieces.len() {
        let Some(a) = extents[i] else { continue };
        // 往后最近的一个同一行上的框
        let next = (0..pieces.len())
            .filter(|&j| j != i)
            .filter_map(|j| extents[j].map(|b| (j, b)))
            .filter(|(j, b)| pieces[i].stamped == pieces[*j].stamped && same_baseline(&a, b))
            .min_by(|x, y| (x.1.along.0 - a.along.1).total_cmp(&(y.1.along.0 - a.along.1)));
        let Some((j, _)) = next else { continue };
        let (p, q) = (&pieces[i], &pieces[j]);
        if (p.fresh || q.fresh) && joinable(image, &p.boxed.quad, &q.boxed.quad, rules) {
            let (x, y) = (find(&mut group, i), find(&mut group, j));
            group[x.max(y)] = x.min(y);
        }
    }
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); pieces.len()];
    for i in 0..pieces.len() {
        let root = find(&mut group, i);
        members[root].push(i);
    }
    let boxes: Vec<DetBox> = pieces.iter().map(|p| p.boxed.clone()).collect();
    let mut merged = Vec::with_capacity(pieces.len());
    for part in members.into_iter().filter(|m| !m.is_empty()) {
        let stamped = pieces[part[0]].stamped;
        let kept = |boxed: DetBox, fresh: bool| Piece {
            boxed,
            stamped,
            fresh,
        };
        match union(&boxes, &part) {
            Some(joined) => merged.push(kept(joined, part.len() > 1)),
            None => merged.extend(part.iter().map(|&i| kept(boxes[i].clone(), false))),
        }
    }
    merged
}

fn same_baseline(a: &Extent, b: &Extent) -> bool {
    let thin = a.thickness.min(b.thickness);
    let thick = a.thickness.max(b.thickness);
    let ahead = (b.along.0 + b.along.1) > (a.along.0 + a.along.1);
    ahead
        && b.along.0 - a.along.1 <= REACH * thick
        && (a.across - b.across).abs() <= OFFSET * thin
        && thin >= THICKNESS_RATIO * thick
}

fn find(group: &mut [usize], mut i: usize) -> usize {
    while group[i] != i {
        group[i] = group[group[i]];
        i = group[i];
    }
    i
}

/// 两个框之间没有表格线穿过、合起来的行图上两框之间的空白不超过 [`JOIN_GAP`] 个字高。
fn joinable(image: &RgbImage, a: &Quad, b: &Quad, rules: &Rules) -> bool {
    let (center_a, center_b) = (Shape::of(a).center, Shape::of(b).center);
    let height = Shape::of(a).thickness.max(Shape::of(b).thickness);
    if crossing(center_a, center_b, rules, 0.25 * height)
        .next()
        .is_some()
    {
        return false;
    }
    let points: Vec<Point> = a.iter().chain(b).copied().collect();
    let Some(joined) = min_area_rect(&points) else {
        return false;
    };
    let (width, height) = quad_sides(&joined);
    if width.max(height) > MAX_ASPECT * width.min(height) {
        return false;
    }
    let (crop, vertical) = super::crop_line(image, &joined);
    let reading = super::orientation::reading_quad(joined, vertical, false);
    let ink = LineInk::new(&crop, &[]);
    let mut text_height = ink.char_height().min(height);
    // 两段的字高差得很多（标签和旁边手写的签名）时按矮的那一段算，不让高的把允许的空当撑大
    let own_height = |quad: &Quad| {
        Shape::of(quad)
            .substantial(width.max(height))
            .then(|| LineInk::new(&super::crop_line(image, quad).0, &[]).char_height())
    };
    if let (Some(x), Some(y)) = (own_height(a), own_height(b))
        && x.min(y) < SIMILAR_HEIGHT * x.max(y)
    {
        text_height = text_height.min(x.min(y));
    }
    if text_height <= 0.0 {
        return false;
    }
    let column = |p: Point| fraction_along(&reading, p) * ink.width() as f32;
    let (ca, cb) = (column(center_a), column(center_b));
    let (from, to) = (ca.min(cb).max(0.0) as usize, ca.max(cb).max(0.0) as usize);
    ink.blanks(from, to)
        .all(|(x, y)| (y - x) as f32 <= JOIN_GAP * text_height)
}

/// `p` 沿着读序四点框的上下两条边走到了几成。
fn fraction_along(quad: &Quad, p: Point) -> f32 {
    let dx = (quad[1].x - quad[0].x + quad[2].x - quad[3].x) / 2.0;
    let dy = (quad[1].y - quad[0].y + quad[2].y - quad[3].y) / 2.0;
    let ox = (quad[0].x + quad[3].x) / 2.0;
    let oy = (quad[0].y + quad[3].y) / 2.0;
    let length = dx * dx + dy * dy;
    if length <= 0.0 {
        return 0.0;
    }
    ((p.x - ox) * dx + (p.y - oy) * dy) / length
}

/// 一组框合成一个。合出来比最长的那个框厚太多（斜着串起来、把高的章字带进来）时给 `None`。
fn union(boxes: &[DetBox], part: &[usize]) -> Option<DetBox> {
    if let [only] = part {
        return Some(boxes[*only].clone());
    }
    let points: Vec<Point> = part.iter().flat_map(|&i| boxes[i].quad).collect();
    let quad = min_area_rect(&points)?;
    let main = part
        .iter()
        .map(|&i| Shape::of(&boxes[i].quad))
        .max_by(|a, b| a.length.total_cmp(&b.length))?;
    let shape = Shape::of(&quad);
    if shape.thickness > GROWTH * main.thickness || shape.length > MAX_ASPECT * shape.thickness {
        return None;
    }
    let weights: Vec<f32> = part
        .iter()
        .map(|&i| Shape::of(&boxes[i].quad).length)
        .collect();
    let total: f32 = weights.iter().sum::<f32>().max(1.0);
    let score = part
        .iter()
        .zip(&weights)
        .map(|(&i, w)| boxes[i].score * w)
        .sum::<f32>()
        / total;
    Some(DetBox { quad, score })
}

/// 切出来的一段：哪几个字，在原来那一行上从几成到几成。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Segment {
    pub chars: Range<usize>,
    pub from: f32,
    pub to: f32,
}

/// 一行要切成哪几段。不用切时只有一段（整行）。
///
/// `chars` 是每个字的区间（比例，和 `text.chars()` 对应），`rules` 是穿过这一行的表格线（[`crossings`]）。
/// 相邻两个字（不算空格）之间有表格线、或者空白超过 [`SPLIT_GAP`] 个字高的地方切开；正好压在线上、看着像
/// 竖线的字是线认成的，丢掉。每段两头的空格去掉。
pub(crate) fn cut(
    text: &str,
    chars: &[[f32; 2]],
    ink: &LineInk,
    rules: &[(f32, f32)],
) -> Vec<Segment> {
    let letters: Vec<char> = text.chars().collect();
    let whole = vec![Segment {
        chars: 0..letters.len(),
        from: 0.0,
        to: 1.0,
    }];
    let width = ink.width() as f32;
    let height = ink.char_height();
    if letters.len() != chars.len() || height <= 0.0 || width <= 0.0 {
        return whole;
    }
    let center = |i: usize| (chars[i][0] + chars[i][1]) / 2.0 * width;
    let rules: Vec<(f32, f32)> = rules
        .iter()
        .map(|&(at, half)| (at * width, half * width))
        .collect();
    let on_rule = |i: usize| {
        let reach = 0.35 * height;
        let c = center(i);
        let [from, to] = chars[i];
        BARS.contains(&letters[i])
            && rules
                .iter()
                .any(|&(at, half)| (c - at).abs() <= reach + half)
            // 紧挨着格线的真数字、字母（单元格里的“1”）在线以外有自己的墨迹
            && ink.inked((from * width) as usize, (to * width).ceil() as usize) <= 2
    };
    let solid: Vec<usize> = (0..letters.len())
        .filter(|&i| !letters[i].is_whitespace() && !on_rule(i))
        .collect();
    let Some((&first, &last)) = solid.first().zip(solid.last()) else {
        return whole;
    };
    // 每个切口：左边一段到哪为止、右边一段从哪开始（像素）
    let mut cuts: Vec<(usize, usize, f32, f32)> = Vec::new();
    let margin = 0.3 * height;
    for pair in solid.windows(2) {
        let (i, j) = (pair[0], pair[1]);
        let (from, to) = (center(i).max(0.0) as usize, center(j).max(0.0) as usize);
        if let Some(&(at, half)) = rules
            .iter()
            .find(|&&(at, _)| at > center(i) && at < center(j))
        {
            cuts.push((i, j, at - half, at + half));
            continue;
        }
        let gap = ink.blanks(from, to).max_by_key(|&(a, b)| b - a);
        if let Some((a, b)) = gap.filter(|&(a, b)| (b - a) as f32 > SPLIT_GAP * height) {
            let (a, b) = (a as f32, b as f32);
            cuts.push((i, j, (a + margin).min(b), (b - margin).max(a)));
        }
    }
    if cuts.is_empty() && first == 0 && last == letters.len() - 1 {
        return whole;
    }
    let mut segments = Vec::with_capacity(cuts.len() + 1);
    let mut start = first;
    // 丢掉的是行首行尾的竖线时，段的两头收到线里面
    let head = if first > 0 {
        (chars[first][0] * width - margin).max(0.0)
    } else {
        0.0
    };
    let mut from = head;
    for (i, j, end, next) in cuts {
        segments.push(Segment {
            chars: start..i + 1,
            from: from / width,
            to: (end / width).clamp(0.0, 1.0),
        });
        start = j;
        from = next.max(0.0);
    }
    let tail = if last + 1 < letters.len() {
        (chars[last][1] * width + margin).min(width)
    } else {
        width
    };
    segments.push(Segment {
        chars: start..last + 1,
        from: from / width,
        to: tail / width,
    });
    segments
}

/// 读序四点框沿走向取从 `from` 到 `to`（比例）的一段。
pub(crate) fn slice_quad(quad: &Quad, from: f32, to: f32) -> Quad {
    let lerp =
        |a: Point, b: Point, f: f32| Point::new(a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f);
    [
        lerp(quad[0], quad[1], from),
        lerp(quad[0], quad[1], to),
        lerp(quad[3], quad[2], to),
        lerp(quad[3], quad[2], from),
    ]
}

/// 整行上的区间换到切出来的那一段上。
pub(crate) fn slice_chars(chars: &[[f32; 2]], segment: &Segment) -> Vec<[f32; 2]> {
    let span = (segment.to - segment.from).max(f32::EPSILON);
    let mut previous = 0.0f32;
    chars[segment.chars.clone()]
        .iter()
        .map(|&[a, b]| {
            let a = ((a - segment.from) / span).clamp(previous, 1.0);
            let b = ((b - segment.from) / span).clamp(a, 1.0);
            previous = b;
            [a, b]
        })
        .collect()
}

/// 照 [`cut`] 把一行分成几行，每一段有自己的框、文字、概率、字位置、置信度和复核记录。
pub(crate) fn split_line(
    line: OcrLine,
    ink: &LineInk,
    rules: &[(f32, f32)],
    low_confidence: f32,
) -> Vec<OcrLine> {
    let segments = cut(&line.text, &line.chars, ink, rules);
    let letters: Vec<char> = line.text.chars().collect();
    if let [only] = segments.as_slice()
        && only.chars == (0..letters.len())
    {
        return vec![line];
    }
    let solid = |range: Range<usize>| letters[range].iter().filter(|c| !c.is_whitespace()).count();
    segments
        .iter()
        .map(|segment| {
            let text: String = letters[segment.chars.clone()].iter().collect();
            let char_confidences = line
                .char_confidences
                .get(segment.chars.clone())
                .map(<[f32]>::to_vec)
                .unwrap_or_default();
            let confidence = if char_confidences.is_empty() {
                line.confidence
            } else {
                char_confidences.iter().sum::<f32>() / char_confidences.len() as f32
            };
            let (skip, take) = (solid(0..segment.chars.start), solid(segment.chars.clone()));
            let recheck = line.recheck.as_ref().map(|r| LineRecheck {
                multilingual: slice_text(&r.multilingual, skip, take),
                english: slice_text(&r.english, skip, take),
                adopted: r.adopted,
            });
            OcrLine {
                quad: slice_quad(&line.quad, segment.from, segment.to),
                text,
                confidence,
                low_confidence: confidence < low_confidence,
                char_confidences,
                chars: slice_chars(&line.chars, segment),
                det_score: line.det_score,
                rotated_180: line.rotated_180,
                vertical: line.vertical,
                recheck,
            }
        })
        .collect()
}

/// 按不算空格的字数，从 `text` 里取第 `skip` 个起的 `take` 个字那一段（两头不带空格）。
pub(crate) fn slice_text(text: &str, skip: usize, take: usize) -> String {
    let mut seen = 0;
    let mut out = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if seen > skip && seen < skip + take {
                out.push(c);
            }
            continue;
        }
        if seen >= skip && seen < skip + take {
            out.push(c);
        }
        seen += 1;
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> DetBox {
        DetBox {
            quad: [
                Point::new(x, y),
                Point::new(x + w, y),
                Point::new(x + w, y + h),
                Point::new(x, y + h),
            ],
            score: 0.9,
        }
    }

    /// 白纸上按给定的矩形涂黑。
    fn page(width: usize, height: usize, marks: &[(usize, usize, usize, usize)]) -> RgbImage {
        let mut data = vec![255u8; width * height * 3];
        for &(x0, y0, x1, y1) in marks {
            for y in y0..y1 {
                data[(y * width + x0) * 3..(y * width + x1) * 3].fill(0);
            }
        }
        RgbImage {
            width,
            height,
            data,
        }
    }

    /// 一个词：从 x 起几个 10×20 的字块，字间空 4。
    fn word(marks: &mut Vec<(usize, usize, usize, usize)>, x: usize, y: usize, n: usize) {
        for i in 0..n {
            marks.push((x + i * 14, y, x + i * 14 + 10, y + 20));
        }
    }

    #[test]
    fn page_axis_follows_the_long_boxes() {
        let boxes = [rect(0.0, 0.0, 300.0, 20.0), rect(0.0, 40.0, 200.0, 20.0)];
        let (x, y) = page_axis(&boxes);
        assert!((x - 1.0).abs() < 1e-3 && y.abs() < 1e-3);
        // 放倒的页：长框是竖的
        let boxes = [rect(0.0, 0.0, 20.0, 300.0), rect(40.0, 0.0, 20.0, 200.0)];
        let (x, y) = page_axis(&boxes);
        assert!(x.abs() < 1e-3 && (y.abs() - 1.0).abs() < 1e-3);
        assert_eq!(page_axis(&[]), (1.0, 0.0));
    }

    #[test]
    fn pieces_of_one_line_are_joined() {
        let mut marks = Vec::new();
        word(&mut marks, 20, 20, 4);
        // 隔开一个字高左右
        word(&mut marks, 20 + 4 * 14 + 18, 20, 3);
        let image = page(300, 60, &marks);
        let boxes = vec![rect(16.0, 15.0, 60.0, 30.0), rect(90.0, 15.0, 46.0, 30.0)];
        let merged = merge(&image, boxes.clone(), &[false; 2], &Rules::default());
        assert_eq!(merged.len(), 1);
        // 一个是章上的字、一个不是
        assert_eq!(
            merge(&image, boxes, &[true, false], &Rules::default()).len(),
            2
        );
        assert!((merged[0].quad[1].x - 136.0).abs() < 1.0);
    }

    /// 一行标签，右边一段手写笔画：竖、横、竖、横，墨迹从 `x` 起、高 `y0..y1`。
    fn label_and_scribble(x: usize, y0: usize, y1: usize) -> RgbImage {
        let mut marks = Vec::new();
        word(&mut marks, 20, 30, 4);
        marks.extend([
            (x, y0, x + 4, y1),
            (x + 4, y1 - 4, x + 46, y1),
            (x + 46, y0, x + 50, y1),
            (x + 50, y0, x + 106, y0 + 4),
        ]);
        page(300, 80, &marks)
    }

    #[test]
    fn the_gap_beside_handwriting_is_measured_against_the_shorter_text() {
        // 签名的框只厚一半，离标签一个半字高：按签名的高度算是够近的
        let image = label_and_scribble(104, 20, 60);
        let boxes = vec![rect(16.0, 25.0, 60.0, 30.0), rect(100.0, 18.0, 120.0, 44.0)];
        assert_eq!(
            merge(&image, boxes, &[false; 2], &Rules::default()).len(),
            2
        );
    }

    #[test]
    fn a_short_lowercase_word_detected_on_its_own_does_not_stop_the_join() {
        let mut marks = Vec::new();
        word(&mut marks, 20, 20, 4);
        // 只有小写字母的短词：检测框矮得多
        marks.extend([(84, 28, 92, 38), (96, 28, 104, 38), (108, 28, 116, 38)]);
        word(&mut marks, 128, 20, 12);
        let image = page(400, 60, &marks);
        let boxes = vec![
            rect(16.0, 15.0, 60.0, 30.0),
            rect(81.0, 24.0, 38.0, 16.0),
            rect(124.0, 15.0, 172.0, 30.0),
        ];
        assert_eq!(
            merge(&image, boxes, &[false; 3], &Rules::default()).len(),
            1
        );
    }

    #[test]
    fn a_small_mark_detected_on_its_own_does_not_stop_the_join() {
        let mut marks = Vec::new();
        word(&mut marks, 20, 20, 4);
        // 中间单独检出的一个小标点，比字矮得多
        marks.push((86, 26, 90, 34));
        word(&mut marks, 106, 20, 3);
        let image = page(300, 60, &marks);
        let boxes = vec![
            rect(16.0, 15.0, 60.0, 30.0),
            rect(81.0, 22.0, 14.0, 16.0),
            rect(102.0, 15.0, 46.0, 34.0),
        ];
        assert_eq!(
            merge(&image, boxes, &[false; 3], &Rules::default()).len(),
            1
        );
    }

    #[test]
    fn a_tilted_stamp_character_beside_a_line_is_not_joined() {
        let mut marks = Vec::new();
        word(&mut marks, 20, 40, 4);
        word(&mut marks, 90, 40, 3);
        let image = page(300, 100, &marks);
        // 右边是一个斜着 35 度的小方框
        let (sin, cos) = 35f32.to_radians().sin_cos();
        let corner =
            |dx: f32, dy: f32| Point::new(150.0 + dx * cos - dy * sin, 50.0 + dx * sin + dy * cos);
        let tilted = DetBox {
            quad: [
                corner(-22.0, -20.0),
                corner(22.0, -20.0),
                corner(22.0, 20.0),
                corner(-22.0, 20.0),
            ],
            score: 0.9,
        };
        let boxes = vec![
            rect(16.0, 35.0, 60.0, 30.0),
            rect(86.0, 35.0, 46.0, 30.0),
            tilted,
        ];
        let merged = merge(&image, boxes, &[false; 3], &Rules::default());
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn a_box_found_again_inside_a_line_is_dropped() {
        let image = page(300, 60, &[]);
        let boxes = vec![
            rect(16.0, 15.0, 200.0, 30.0),
            rect(100.0, 22.0, 14.0, 16.0),
            rect(230.0, 22.0, 14.0, 16.0),
        ];
        let merged = merge(&image, boxes, &[false; 3], &Rules::default());
        assert_eq!(merged.len(), 2);
        assert!((merged[0].quad[1].x - 216.0).abs() < 1.0);
    }

    #[test]
    fn a_wide_gap_or_a_table_line_keeps_boxes_apart() {
        let mut marks = Vec::new();
        word(&mut marks, 20, 20, 4);
        word(&mut marks, 20 + 4 * 14 + 50, 20, 3);
        let image = page(300, 60, &marks);
        let boxes = vec![rect(16.0, 15.0, 60.0, 30.0), rect(122.0, 15.0, 46.0, 30.0)];
        assert_eq!(
            merge(&image, boxes.clone(), &[false; 2], &Rules::default()).len(),
            2,
            "空当两个半字高"
        );

        let mut marks = Vec::new();
        word(&mut marks, 20, 20, 4);
        word(&mut marks, 20 + 4 * 14 + 18, 20, 3);
        marks.push((82, 0, 84, 60));
        let image = page(300, 60, &marks);
        let boxes = vec![rect(16.0, 15.0, 60.0, 30.0), rect(90.0, 15.0, 46.0, 30.0)];
        let rules = Rules {
            horizontal: Vec::new(),
            vertical: vec![Rule {
                from: Point::new(83.0, 0.0),
                to: Point::new(83.0, 60.0),
                thickness: 2.0,
            }],
        };
        assert_eq!(
            merge(&image, boxes, &[false; 2], &rules).len(),
            2,
            "中间有竖线"
        );
    }

    #[test]
    fn lines_above_each_other_or_of_other_heights_are_not_joined() {
        let image = page(300, 100, &[]);
        let boxes = vec![
            rect(16.0, 10.0, 100.0, 30.0),
            rect(130.0, 40.0, 100.0, 30.0),
        ];
        assert_eq!(
            merge(&image, boxes, &[false; 2], &Rules::default()).len(),
            2
        );
        let boxes = vec![
            rect(16.0, 10.0, 100.0, 60.0),
            rect(130.0, 30.0, 100.0, 20.0),
        ];
        assert_eq!(
            merge(&image, boxes, &[false; 2], &Rules::default()).len(),
            2
        );
    }

    /// 行图上按给定的列段画黑块（高 8..24），行图高 32。
    fn line(width: usize, spans: &[(usize, usize)]) -> LineInk {
        let marks: Vec<(usize, usize, usize, usize)> =
            spans.iter().map(|&(a, b)| (a, 8, b, 24)).collect();
        LineInk::new(&page(width, 32, &marks), &[])
    }

    fn evenly(centers: &[f32], half: f32, width: f32) -> Vec<[f32; 2]> {
        centers
            .iter()
            .map(|c| [(c - half) / width, (c + half) / width])
            .collect()
    }

    #[test]
    fn a_line_is_cut_at_wide_gaps_and_spaces_are_trimmed() {
        // 字高 16：空当 40 超过 1.5 个字高
        let ink = line(200, &[(10, 26), (28, 44), (84, 100), (102, 118)]);
        let chars = evenly(&[18.0, 36.0, 64.0, 92.0, 110.0], 8.0, 200.0);
        let got = cut("AB CD", &chars, &ink, &[]);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].chars.clone(), got[1].chars.clone()), (0..2, 3..5));
        assert!(got[0].to * 200.0 > 44.0 && got[1].from * 200.0 < 84.0);
        assert!(got[0].to < got[1].from);
    }

    #[test]
    fn a_single_space_in_a_line_of_capitals_is_not_a_field_break() {
        // 全大写、等宽字体：墨迹只有行图高的四分之一，一个空格 26 像素
        let marks: Vec<(usize, usize, usize, usize)> = [(10, 26), (28, 44), (70, 86), (88, 104)]
            .iter()
            .map(|&(a, b)| (a, 12, b, 20))
            .collect();
        let ink = LineInk::new(&page(200, 32, &marks), &[]);
        let chars = evenly(&[18.0, 36.0, 57.0, 78.0, 96.0], 8.0, 200.0);
        assert_eq!(cut("AB CD", &chars, &ink, &[]).len(), 1);
    }

    #[test]
    fn a_line_is_cut_at_table_lines_and_the_line_read_as_a_bar_is_dropped() {
        let ink = line(200, &[(10, 26), (60, 76)]);
        let chars = evenly(&[18.0, 41.0, 68.0], 4.0, 200.0);
        let got = cut("甲|乙", &chars, &ink, &[(0.205, 0.01)]);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].chars.clone(), got[1].chars.clone()), (0..1, 2..3));
    }

    #[test]
    fn a_digit_beside_a_table_line_is_not_taken_for_the_line() {
        // 单元格里的“10”：“1”紧挨着左边的格线，但有自己的墨迹
        let ink = line(200, &[(20, 24), (30, 46)]);
        let chars = [[0.09, 0.13], [0.145, 0.235]];
        let got = cut("10", &chars, &ink, &[(0.07, 0.01)]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].chars, 0..2);
    }

    #[test]
    fn a_line_without_gaps_stays_whole() {
        let ink = line(200, &[(10, 26), (28, 44), (50, 66)]);
        let chars = evenly(&[18.0, 36.0, 58.0], 8.0, 200.0);
        let got = cut("ABC", &chars, &ink, &[]);
        assert_eq!(
            got,
            [Segment {
                chars: 0..3,
                from: 0.0,
                to: 1.0
            }]
        );
    }

    #[test]
    fn table_lines_crossing_a_line_are_found_from_its_start() {
        let quad = rect(100.0, 100.0, 200.0, 20.0).quad;
        let rules = Rules {
            horizontal: vec![Rule {
                from: Point::new(90.0, 122.0),
                to: Point::new(320.0, 122.0),
                thickness: 2.0,
            }],
            vertical: vec![Rule {
                from: Point::new(150.0, 80.0),
                to: Point::new(150.0, 140.0),
                thickness: 2.0,
            }],
        };
        let found = crossings(&quad, &rules);
        assert_eq!(found.len(), 1, "横线不穿过横着的行");
        assert!((found[0].0 - 0.25).abs() < 1e-3);
        // 倒着读的行：从另一头量
        let turned = [quad[2], quad[3], quad[0], quad[1]];
        assert!((crossings(&turned, &rules)[0].0 - 0.75).abs() < 1e-3);
    }

    #[test]
    fn slicing_keeps_order_and_the_text_of_each_part() {
        let segment = Segment {
            chars: 3..5,
            from: 0.5,
            to: 1.0,
        };
        let chars = [[0.0, 0.1], [0.1, 0.2], [0.2, 0.5], [0.5, 0.75], [0.75, 1.0]];
        assert_eq!(slice_chars(&chars, &segment), [[0.0, 0.5], [0.5, 1.0]]);
        assert_eq!(slice_text("A B: CD E", 0, 3), "A B:");
        assert_eq!(slice_text("A B: CD E", 3, 2), "CD");
        assert_eq!(slice_text("AB", 2, 3), "");
        let quad = rect(0.0, 0.0, 100.0, 10.0).quad;
        let part = slice_quad(&quad, 0.2, 0.5);
        assert_eq!((part[0].x, part[1].x, part[2].y), (20.0, 50.0, 10.0));
    }
}
