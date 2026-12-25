//! 按颜色和形状认印章：红色、蓝色（含紫蓝）的圆形、椭圆、矩形印章。
//!
//! 先把印泥色的像素挑出来，缩小以后找连在一起的块；一块的大小像个章、轮廓又是一圈细边（圆、椭圆）或者
//! 四条边（矩形）、里面大多空着，才算章。红头的红字、红线、彩色标志（实心或者粗圈）、签字笔的笔迹过不了
//! 这几条。灰度图认不出颜色，不认。

use super::rules::Mask;
use super::{StampInk, StampShape};
use crate::ocr::geometry::{convex_hull, min_area_rect, polygon_area, quad_sides};
use crate::ocr::image::RgbImage;
use crate::ocr::{Point, Quad};

/// 印泥色：饱和度够高的红，或者蓝、紫蓝。
pub(crate) fn ink_of([r, g, b]: [u8; 3]) -> Option<StampInk> {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let chroma = max - min;
    if chroma < 40 || u32::from(chroma) * 5 < u32::from(max) {
        return None;
    }
    let (rf, gf, bf, c) = (f32::from(r), f32::from(g), f32::from(b), f32::from(chroma));
    let hue = if max == r {
        60.0 * ((gf - bf) / c)
    } else if max == g {
        60.0 * ((bf - rf) / c) + 120.0
    } else {
        60.0 * ((rf - gf) / c) + 240.0
    };
    let hue = hue.rem_euclid(360.0);
    if !(20.0..340.0).contains(&hue) {
        Some(StampInk::Red)
    } else if (200.0..=300.0).contains(&hue) {
        Some(StampInk::Blue)
    } else {
        None
    }
}

/// 认出来的一个章（图上的坐标）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Seal {
    pub shape: StampShape,
    pub ink: StampInk,
    /// 包住章的框：圆章是照页面摆正的正方形，椭圆、矩形章顺着章自己的长边。
    pub quad: Quad,
    pub center: Point,
    /// 两个半轴（矩形章是两个半边长）。
    pub half: (f32, f32),
    /// 第一个半轴的方向（单位向量）。
    pub axis: (f32, f32),
}

impl Seal {
    /// 点在章里面（放宽 `grow` 倍）。
    pub(crate) fn contains(&self, p: Point, grow: f32) -> bool {
        let (dx, dy) = (p.x - self.center.x, p.y - self.center.y);
        let u = dx * self.axis.0 + dy * self.axis.1;
        let v = dy * self.axis.0 - dx * self.axis.1;
        let (a, b) = (self.half.0 * (1.0 + grow), self.half.1 * (1.0 + grow));
        match self.shape {
            StampShape::Rectangle => u.abs() <= a && v.abs() <= b,
            _ => (u / a).powi(2) + (v / b).powi(2) <= 1.0,
        }
    }
}

/// 章的大小：相对图的长边（200 dpi 的 A4 大约 1.3 厘米到 9 厘米）。
const MIN_SIDE: f32 = 0.045;
const MAX_SIDE: f32 = 0.32;
const MAX_ASPECT: f32 = 4.5;
/// 一页里最多挑几块去看形状。
const MAX_CANDIDATES: usize = 64;

/// 在图上找章。`angle` 是扶正页面要顺时针转的度数（圆章的框照扶正以后的样子摆）。
pub(crate) fn find(image: &RgbImage, angle: f32) -> Vec<Seal> {
    let long = image.width.max(image.height) as f32;
    let scale = ((long / 800.0).round() as usize).clamp(1, 8);
    let (width, height) = (image.width, image.height);
    let inks: Vec<u8> = image
        .data
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&p| match ink_of(p) {
            None => 0,
            Some(StampInk::Red) => 1,
            Some(StampInk::Blue) => 2,
        })
        .collect();
    let mut seals = Vec::new();
    for (code, ink) in [(1u8, StampInk::Red), (2, StampInk::Blue)] {
        for blob in blobs(&inks, width, height, code, scale) {
            if let Some(seal) = shape_of(&inks, width, code, ink, &blob, long, angle) {
                seals.push(seal);
            }
        }
    }
    // 章里面的另一圈、里面的字块不另算
    seals.sort_by(|a, b| (b.half.0 * b.half.1).total_cmp(&(a.half.0 * a.half.1)));
    let mut kept: Vec<Seal> = Vec::new();
    for seal in seals {
        if !kept.iter().any(|k| k.contains(seal.center, 0.0)) {
            kept.push(seal);
        }
    }
    kept.sort_by(|a, b| a.center.y.total_cmp(&b.center.y));
    kept
}

/// 同一种颜色连在一起的一块：缩小图上的格子。
struct Blob {
    scale: usize,
    cells: Vec<(usize, usize)>,
}

fn blobs(inks: &[u8], width: usize, height: usize, code: u8, scale: usize) -> Vec<Blob> {
    let (w, h) = (width.div_ceil(scale), height.div_ceil(scale));
    let mut counts = vec![0u16; w * h];
    for y in 0..height {
        for x in 0..width {
            if inks[y * width + x] == code {
                counts[(y / scale) * w + x / scale] += 1;
            }
        }
    }
    let need = (scale * scale / 6).max(1) as u16;
    let on: Vec<bool> = counts.iter().map(|&c| c >= need).collect();
    // 膨胀一格，把断开一点的笔画连起来
    let grown: Vec<bool> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            (y.saturating_sub(1)..(y + 2).min(h))
                .any(|ny| (x.saturating_sub(1)..(x + 2).min(w)).any(|nx| on[ny * w + nx]))
        })
        .collect();
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if seen[start] || !grown[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let mut cells = Vec::new();
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            if on[i] {
                cells.push((x, y));
            }
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let j = ny * w + nx;
                    if grown[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        if cells.len() > 8 {
            out.push(Blob { scale, cells });
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.cells.len()));
    out.truncate(MAX_CANDIDATES);
    out
}

/// 这一块像不像章。
fn shape_of(
    inks: &[u8],
    width: usize,
    code: u8,
    ink: StampInk,
    blob: &Blob,
    long: f32,
    angle: f32,
) -> Option<Seal> {
    let height = inks.len() / width;
    let s = blob.scale;
    let colored = |x: isize, y: isize| {
        x >= 0
            && y >= 0
            && (x as usize) < width
            && (y as usize) < height
            && inks[y as usize * width + x as usize] == code
    };
    // 每个像素行的最左、最右两个点，凸包从它们来
    let top = blob.cells.iter().map(|c| c.1).min()? * s;
    let bottom = ((blob.cells.iter().map(|c| c.1).max()? + 1) * s).min(height);
    let mut rows = vec![(usize::MAX, 0usize); bottom - top];
    let mut count = 0usize;
    for &(cx, cy) in &blob.cells {
        for y in cy * s..((cy + 1) * s).min(height) {
            for x in cx * s..((cx + 1) * s).min(width) {
                if inks[y * width + x] == code {
                    let row = &mut rows[y - top];
                    row.0 = row.0.min(x);
                    row.1 = row.1.max(x);
                    count += 1;
                }
            }
        }
    }
    let points: Vec<Point> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.0 != usize::MAX)
        .flat_map(|(k, r)| {
            let y = (top + k) as f32 + 0.5;
            [Point::new(r.0 as f32, y), Point::new(r.1 as f32 + 1.0, y)]
        })
        .collect();
    let rect = min_area_rect(&points)?;
    let (side_a, side_b) = quad_sides(&rect);
    let (short, longer) = (side_a.min(side_b), side_a.max(side_b));
    if short < MIN_SIDE * long || longer > MAX_SIDE * long || longer > MAX_ASPECT * short {
        return None;
    }
    let hull = convex_hull(&points);
    let filled = polygon_area(&hull).abs();
    let ratio = filled / (side_a * side_b).max(1.0);
    // 实心的标志、色块：里面几乎涂满
    if count as f32 > 0.55 * filled {
        return None;
    }
    let center = Point::new(
        rect.iter().map(|p| p.x).sum::<f32>() / 4.0,
        rect.iter().map(|p| p.y).sum::<f32>() / 4.0,
    );
    // 长边方向
    let (from, to) = if side_a >= side_b {
        (rect[0], rect[1])
    } else {
        (rect[0], rect[3])
    };
    let length = from.distance(to).max(1.0);
    let axis = ((to.x - from.x) / length, (to.y - from.y) / length);
    let half = (longer / 2.0, short / 2.0);
    if ratio >= 0.88 {
        rectangle_border(&colored, center, axis, half)?;
        // 章框里有字；空心的方框（大号的“口”、红框）不算
        inner_marks(&colored, center, axis, half)?;
        return Some(Seal {
            shape: StampShape::Rectangle,
            ink,
            quad: oriented_rect(center, axis, half, angle),
            center,
            half,
            axis,
        });
    }
    if ratio < 0.66 {
        return None;
    }
    ring(&colored, center, axis, half)?;
    let aspect = longer / short.max(1.0);
    if aspect <= 1.15 {
        // 圆章：照页面摆正的正方形
        let radius = (longer + short) / 4.0;
        let right = (angle.to_radians().cos(), -angle.to_radians().sin());
        Some(Seal {
            shape: StampShape::Round,
            ink,
            quad: oriented_rect(center, right, (radius, radius), angle),
            center,
            half: (radius, radius),
            axis: right,
        })
    } else if aspect <= 2.5 {
        Some(Seal {
            shape: StampShape::Oval,
            ink,
            quad: oriented_rect(center, axis, half, angle),
            center,
            half,
            axis,
        })
    } else {
        None
    }
}

/// 以 `center` 为中心、长边沿 `axis` 的矩形，第一点是扶正以后的左上。
fn oriented_rect(center: Point, axis: (f32, f32), half: (f32, f32), angle: f32) -> Quad {
    // 扶正以后朝右的方向在图上是哪个
    let (sin, cos) = angle.to_radians().sin_cos();
    let right = (cos, -sin);
    let mut u = axis;
    let mut size = half;
    // 让第一个半轴尽量朝右
    if (u.0 * right.0 + u.1 * right.1).abs() < std::f32::consts::FRAC_1_SQRT_2 {
        u = (-u.1, u.0);
        size = (size.1, size.0);
    }
    if u.0 * right.0 + u.1 * right.1 < 0.0 {
        u = (-u.0, -u.1);
    }
    let v = (-u.1, u.0);
    let at = |a: f32, b: f32| {
        Point::new(
            center.x + u.0 * a * size.0 + v.0 * b * size.1,
            center.y + u.1 * a * size.0 + v.1 * b * size.1,
        )
    };
    [at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)]
}

/// 圆、椭圆的一圈：大部分角度上边缘附近有印泥，这圈不能太粗（粗圈是标志）。
fn ring(
    colored: &impl Fn(isize, isize) -> bool,
    center: Point,
    axis: (f32, f32),
    half: (f32, f32),
) -> Option<()> {
    const ANGLES: usize = 90;
    let mut thickness = Vec::with_capacity(ANGLES);
    for k in 0..ANGLES {
        let t = k as f32 / ANGLES as f32 * std::f32::consts::TAU;
        let (c, s) = (t.cos() * half.0, t.sin() * half.1);
        let edge = Point::new(c * axis.0 - s * axis.1, c * axis.1 + s * axis.0);
        let radius = edge.x.hypot(edge.y).max(1.0);
        let (ux, uy) = (edge.x / radius, edge.y / radius);
        let at = |r: f32| {
            colored(
                (center.x + ux * r).round() as isize,
                (center.y + uy * r).round() as isize,
            )
        };
        // 从外往里找第一个印泥点，再量它有多厚
        let mut r = radius * 1.04 + 1.0;
        let inner = radius * 0.86 - 2.0;
        while r > inner && !at(r) {
            r -= 1.0;
        }
        if r <= inner {
            continue;
        }
        let mut thick = 0.0;
        while thick < half.1 && at(r - thick) {
            thick += 1.0;
        }
        thickness.push(thick);
    }
    if thickness.len() * 10 < ANGLES * 7 {
        return None;
    }
    thickness.sort_by(f32::total_cmp);
    (thickness[thickness.len() / 2] <= 0.16 * half.1).then_some(())
}

/// 矩形章的四条边：每条边上大部分地方有印泥，边不能太粗。
fn rectangle_border(
    colored: &impl Fn(isize, isize) -> bool,
    center: Point,
    axis: (f32, f32),
    half: (f32, f32),
) -> Option<()> {
    const SAMPLES: usize = 40;
    let normal = (-axis.1, axis.0);
    let depth = (0.12 * half.1).max(4.0);
    let mut total = 0usize;
    let mut thickness = Vec::new();
    // 四条边：(沿边的方向, 半长, 朝外的方向, 到边的距离)
    let sides = [
        (axis, half.0, normal, half.1),
        (axis, half.0, (-normal.0, -normal.1), half.1),
        (normal, half.1, axis, half.0),
        (normal, half.1, (-axis.0, -axis.1), half.0),
    ];
    for (along, length, out, distance) in sides {
        let mut hit = 0usize;
        for k in 0..SAMPLES {
            let f = (k as f32 + 0.5) / SAMPLES as f32 * 1.9 - 0.95;
            let at = |d: f32| {
                colored(
                    (center.x + along.0 * f * length + out.0 * d).round() as isize,
                    (center.y + along.1 * f * length + out.1 * d).round() as isize,
                )
            };
            let mut d = distance + 2.0;
            while d > distance - depth && !at(d) {
                d -= 1.0;
            }
            if d <= distance - depth {
                continue;
            }
            hit += 1;
            let mut thick = 0.0;
            while thick < half.1 && at(d - thick) {
                thick += 1.0;
            }
            thickness.push(thick);
        }
        if hit * 10 < SAMPLES * 6 {
            return None;
        }
        total += hit;
    }
    thickness.sort_by(f32::total_cmp);
    (total * 4 >= SAMPLES * 4 * 3 && thickness[thickness.len() / 2] <= 0.22 * half.1).then_some(())
}

/// 章里的字：这一行的墨点里印泥色的至少占这么多。
const TEXT_SHARE: f32 = 0.6;
/// 章里的字：框里有黑色墨点的列不超过这么多成。章圈压过的黑字，黑墨从头到尾都在。
const BLACK_COLUMNS: f32 = 0.3;

/// 这个框里是章上的字：中心在某个章里面，墨点大多是它的颜色，没有横贯全框的黑字。返回是第几个章。
pub(crate) fn stamped_by(image: &RgbImage, seals: &[Seal], quad: &Quad) -> Option<usize> {
    let center = Point::new(
        quad.iter().map(|p| p.x).sum::<f32>() / 4.0,
        quad.iter().map(|p| p.y).sum::<f32>() / 4.0,
    );
    seals.iter().position(|s| {
        s.contains(center, 0.0)
            && colored_share(image, quad, s.ink) >= TEXT_SHARE
            && black_columns(image, quad, s.ink) <= BLACK_COLUMNS
    })
}

/// 框沿长边有多大比例的位置上有不是 `ink` 色的黑墨点（横着的行一列一列看，放倒的页上竖着的行一排一排看）。
fn black_columns(image: &RgbImage, quad: &Quad, ink: StampInk) -> f32 {
    let (x0, y0, x1, y1) = crate::ocr::geometry::bounding_box(quad);
    let columns = (x0.max(0.0) as usize)..(x1.ceil().max(0.0) as usize).min(image.width);
    let rows = (y0.max(0.0) as usize)..(y1.ceil().max(0.0) as usize).min(image.height);
    let tall = y1 - y0 > x1 - x0;
    let (along, across) = if tall {
        (rows, columns)
    } else {
        (columns, rows)
    };
    let total = along.len().max(1);
    let black = along
        .filter(|&a| {
            across.clone().any(|c| {
                let (x, y) = if tall { (c, a) } else { (a, c) };
                let p = Point::new(x as f32 + 0.5, y as f32 + 0.5);
                let pixel = image.pixel(x, y);
                crate::ocr::image::luma(pixel) < 128
                    && ink_of(pixel) != Some(ink)
                    && crate::ocr::geometry::point_in_polygon(p, quad)
            })
        })
        .count();
    black as f32 / total as f32
}

/// 把章里印泥色的点涂白：量一行字中间的空白时，不让压在上面的章把空白填上。
pub(crate) fn whiten(image: &RgbImage, seals: &[Seal]) -> RgbImage {
    let mut out = image.clone();
    for seal in seals {
        let (x0, y0, x1, y1) = crate::ocr::geometry::bounding_box(&seal.quad);
        for y in (y0.max(0.0) as usize)..(y1.ceil().max(0.0) as usize).min(out.height) {
            for x in (x0.max(0.0) as usize)..(x1.ceil().max(0.0) as usize).min(out.width) {
                if ink_of(image.pixel(x, y)).is_some() {
                    let at = (y * out.width + x) * 3;
                    out.data[at..at + 3].fill(255);
                }
            }
        }
    }
    out
}

/// 把章圈、章边上的印泥色从墨点里抹掉：找表格线时不把它们当线。
pub(crate) fn erase(mask: &mut Mask, image: &RgbImage, seals: &[Seal]) {
    for seal in seals {
        let (x0, y0, x1, y1) = crate::ocr::geometry::bounding_box(&seal.quad);
        let grow = 4.0;
        for y in ((y0 - grow).max(0.0) as usize)..((y1 + grow).max(0.0) as usize).min(mask.height) {
            for x in
                ((x0 - grow).max(0.0) as usize)..((x1 + grow).max(0.0) as usize).min(mask.width)
            {
                if mask.bits[y * mask.width + x] && ink_of(image.pixel(x, y)).is_some() {
                    mask.bits[y * mask.width + x] = false;
                }
            }
        }
    }
}

/// 矩形中间六成见方里印泥色的点至少占百分之四。
fn inner_marks(
    colored: &impl Fn(isize, isize) -> bool,
    center: Point,
    axis: (f32, f32),
    half: (f32, f32),
) -> Option<()> {
    let (mut hit, mut total) = (0usize, 0usize);
    let steps = 40;
    for i in 0..steps {
        for k in 0..steps {
            let u = (i as f32 / (steps - 1) as f32 - 0.5) * 1.2 * half.0;
            let v = (k as f32 / (steps - 1) as f32 - 0.5) * 1.2 * half.1;
            let x = center.x + axis.0 * u - axis.1 * v;
            let y = center.y + axis.1 * u + axis.0 * v;
            hit += usize::from(colored(x.round() as isize, y.round() as isize));
            total += 1;
        }
    }
    (hit * 100 >= total * 4).then_some(())
}

/// 框里的墨点有多大比例是 `ink` 色的。章里的字几乎全是；被章压住的黑字只有少数几个点是。
pub(crate) fn colored_share(image: &RgbImage, quad: &Quad, ink: StampInk) -> f32 {
    let (x0, y0, x1, y1) = crate::ocr::geometry::bounding_box(quad);
    let (mut dark, mut colored) = (0usize, 0usize);
    for y in (y0.max(0.0) as usize)..(y1.ceil().max(0.0) as usize).min(image.height) {
        for x in (x0.max(0.0) as usize)..(x1.ceil().max(0.0) as usize).min(image.width) {
            let p = Point::new(x as f32 + 0.5, y as f32 + 0.5);
            if !crate::ocr::geometry::point_in_polygon(p, quad) {
                continue;
            }
            let pixel = image.pixel(x, y);
            if ink_of(pixel) == Some(ink) {
                dark += 1;
                colored += 1;
            } else if crate::ocr::image::luma(pixel) < 128 {
                dark += 1;
            }
        }
    }
    if dark == 0 {
        0.0
    } else {
        colored as f32 / dark as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 3] = [200, 30, 30];
    const BLUE: [u8; 3] = [40, 60, 170];

    fn page() -> RgbImage {
        RgbImage {
            width: 800,
            height: 1000,
            data: vec![255; 800 * 1000 * 3],
        }
    }

    fn dot(image: &mut RgbImage, x: f32, y: f32, color: [u8; 3]) {
        let (x, y) = (x.round() as isize, y.round() as isize);
        if x >= 0 && y >= 0 && (x as usize) < image.width && (y as usize) < image.height {
            let i = (y as usize * image.width + x as usize) * 3;
            image.data[i..i + 3].copy_from_slice(&color);
        }
    }

    /// 椭圆圈，`thick` 像素厚。
    fn ellipse(image: &mut RgbImage, c: (f32, f32), r: (f32, f32), thick: f32, color: [u8; 3]) {
        for k in 0..4000 {
            let t = k as f32 / 4000.0 * std::f32::consts::TAU;
            let mut d = 0.0;
            while d < thick {
                dot(
                    image,
                    c.0 + (r.0 - d) * t.cos(),
                    c.1 + (r.1 - d) * t.sin(),
                    color,
                );
                d += 0.5;
            }
        }
    }

    fn bar(image: &mut RgbImage, x0: usize, y0: usize, x1: usize, y1: usize, color: [u8; 3]) {
        for y in y0..y1 {
            for x in x0..x1 {
                dot(image, x as f32, y as f32, color);
            }
        }
    }

    #[test]
    fn ink_colors() {
        assert_eq!(ink_of(RED), Some(StampInk::Red));
        assert_eq!(ink_of([230, 150, 160]), Some(StampInk::Red), "盖淡的也算");
        assert_eq!(ink_of(BLUE), Some(StampInk::Blue));
        assert_eq!(ink_of([84, 52, 152]), Some(StampInk::Blue), "紫蓝");
        assert_eq!(ink_of([20, 20, 20]), None);
        assert_eq!(ink_of([250, 250, 250]), None);
        assert_eq!(ink_of([230, 120, 20]), None, "橙色不是");
        assert_eq!(ink_of([203, 219, 241]), None, "浅色底纹不是");
    }

    #[test]
    fn finds_round_oval_and_rectangle_stamps() {
        let mut image = page();
        ellipse(&mut image, (200.0, 200.0), (80.0, 80.0), 5.0, RED);
        bar(&mut image, 160, 190, 240, 210, RED); // 章中间的字
        ellipse(&mut image, (550.0, 250.0), (110.0, 70.0), 5.0, BLUE);
        // 矩形章：四条边和两行字
        bar(&mut image, 150, 600, 350, 605, RED);
        bar(&mut image, 150, 695, 350, 700, RED);
        bar(&mut image, 150, 600, 155, 700, RED);
        bar(&mut image, 345, 600, 350, 700, RED);
        bar(&mut image, 180, 630, 320, 640, RED);
        let seals = find(&image, 0.0);
        let got: Vec<(StampShape, StampInk)> = seals.iter().map(|s| (s.shape, s.ink)).collect();
        assert_eq!(
            got,
            [
                (StampShape::Round, StampInk::Red),
                (StampShape::Oval, StampInk::Blue),
                (StampShape::Rectangle, StampInk::Red),
            ]
        );
        let round = &seals[0];
        assert!((round.quad[0].x - 120.0).abs() < 3.0 && (round.quad[0].y - 120.0).abs() < 3.0);
        assert!((round.quad[2].x - 280.0).abs() < 3.0);
        let rect = &seals[2];
        assert!((rect.quad[0].x - 150.0).abs() < 3.0 && (rect.quad[2].y - 700.0).abs() < 3.0);
    }

    #[test]
    fn logos_titles_and_signatures_are_not_stamps() {
        let mut image = page();
        // 实心圆标志
        for y in 100..240 {
            for x in 100..240 {
                if ((x - 170) * (x - 170) + (y - 170) * (y - 170)) < 70 * 70 {
                    dot(&mut image, x as f32, y as f32, BLUE);
                }
            }
        }
        // 粗圈标志
        ellipse(&mut image, (500.0, 170.0), (70.0, 70.0), 20.0, RED);
        // 红头标题：一排方块字
        for k in 0..10 {
            let x = 100 + k * 60;
            bar(&mut image, x, 350, x + 50, 356, RED);
            bar(&mut image, x + 22, 356, x + 28, 400, RED);
        }
        // 红色分隔线
        bar(&mut image, 50, 450, 750, 455, RED);
        // 签名：几笔弯线
        for k in 0..2000 {
            let t = k as f32 / 2000.0;
            let x = 100.0 + 300.0 * t;
            let y = 700.0 + 60.0 * (t * 23.0).sin() * (1.0 - t);
            dot(&mut image, x, y, BLUE);
            dot(&mut image, x + 1.0, y, BLUE);
        }
        // 空心的红框
        bar(&mut image, 600, 600, 660, 604, RED);
        bar(&mut image, 600, 656, 660, 660, RED);
        bar(&mut image, 600, 600, 604, 660, RED);
        bar(&mut image, 656, 600, 660, 660, RED);
        assert_eq!(find(&image, 0.0), []);
    }

    #[test]
    fn colored_share_tells_stamp_text_from_covered_black_text() {
        let mut image = page();
        bar(&mut image, 100, 100, 200, 110, RED);
        bar(&mut image, 100, 200, 200, 210, [0, 0, 0]);
        bar(&mut image, 100, 204, 130, 206, RED);
        let quad = |y: f32| {
            [(100.0, y), (200.0, y), (200.0, y + 10.0), (100.0, y + 10.0)]
                .map(|(x, y)| Point::new(x, y))
        };
        assert!(colored_share(&image, &quad(100.0), StampInk::Red) > 0.9);
        assert!(colored_share(&image, &quad(200.0), StampInk::Red) < 0.2);
    }

    #[test]
    fn a_black_line_under_a_thick_ring_is_not_stamp_text() {
        let mut image = page();
        ellipse(&mut image, (300.0, 300.0), (150.0, 150.0), 16.0, RED);
        // 黑字：细笔画，从头到尾；两头压在章圈上，红的比黑的多
        for x in (180..420).step_by(16) {
            bar(&mut image, x, 194, x + 10, 196, [0, 0, 0]);
            bar(&mut image, x, 184, x + 1, 208, [0, 0, 0]);
        }
        // 章中间的红字
        bar(&mut image, 250, 290, 350, 310, RED);
        let seals = find(&image, 0.0);
        assert_eq!(seals.len(), 1);
        let quad = |x0: f32, y0: f32, x1: f32, y1: f32| {
            [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| Point::new(x, y))
        };
        let black = quad(180.0, 178.0, 420.0, 212.0);
        assert!(colored_share(&image, &black, StampInk::Red) >= TEXT_SHARE);
        assert_eq!(stamped_by(&image, &seals, &black), None);
        assert_eq!(
            stamped_by(&image, &seals, &quad(248.0, 288.0, 352.0, 312.0)),
            Some(0)
        );
        // 放倒的页：同一张图行列对调，竖着的那行黑字一样不算章上的字
        let mut sideways = page();
        for y in 0..600 {
            for x in 0..600 {
                let pixel = image.pixel(x, y);
                dot(&mut sideways, y as f32, x as f32, pixel);
            }
        }
        let seals = find(&sideways, 0.0);
        assert_eq!(seals.len(), 1);
        assert_eq!(
            stamped_by(&sideways, &seals, &quad(178.0, 180.0, 212.0, 420.0)),
            None
        );
        assert_eq!(
            stamped_by(&sideways, &seals, &quad(288.0, 248.0, 312.0, 352.0)),
            Some(0)
        );
    }
}
