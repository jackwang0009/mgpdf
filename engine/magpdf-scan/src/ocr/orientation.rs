//! 页面的方向和倾斜（扫描页提示放倒、纠偏用）：从认出的文字行里定整页是哪个方向、歪了多少度。
//!
//! 方案 6.2 第 1 步要用文档方向分类模型，官方没有 ONNX 版（V09 报告 8.1），没有接。认字时每一行已经知道是
//! 怎么摆着读出来的（高比宽大的裁出来要转 90°，方向分类判倒的要转 180°），一页按多数行就能定方向，不多带模型。
//!
//! 多数行不是正着读的时候，还分不清是整页放倒了、还是竖排书写（字是正的、从上往下写）：两种情况行的标记一样。
//! 这时看字形：把几条最长的行按墨迹的空当切成一个个字，每个字转 0、90、180、270 度各拼成一行认一遍。识别模型
//! 正的字读得好；多语言模型对逆时针躺着的字也读得好（竖排行裁出来就是这样），对顺时针躺着的和倒着的读不好。
//! 哪种转法读得好，就知道图上的字是怎么摆的（见 [`glyph_turn`]）。正着的页不做这一步。
//!
//! 角度的单位是度，照图上看（x 向右、y 向下），顺时针为正。

use super::geometry::{Point, Quad};
use super::image::{RgbImage, luma};

/// 一两个字的行不算：单个字正反两个方向读出来置信度都高，分不出来（V09 报告 8.5）。
pub(crate) const MIN_CHARS: usize = 3;
/// 至少这么多行、合计至少这么多个字才定方向。
const MIN_LINES: usize = 3;
const MIN_TOTAL_CHARS: usize = 20;
/// 占多数的方向（按字数乘置信度算）到这个比例才算数。
const MAJORITY: f32 = 0.8;

/// 长行：宽是高的这么多倍以上，量歪用它。
const LONG_RATIO: f32 = 5.0;
/// 至少这么多条长行才量歪。
const MIN_LONG_LINES: usize = 3;
/// 长行的角度，四分位距超过这么多度的不给。
const MAX_SPREAD: f32 = 1.0;
/// 歪不到这么多、超过这么多度的不给。
const MIN_SKEW: f32 = 0.3;
const MAX_SKEW: f32 = 15.0;

/// 看字形最多挑几条行（字多的先挑）。
const GLYPH_LINES: usize = 2;
/// 切出来的字少于这么多个的行不用。
const MIN_CELLS: usize = 3;
/// 一行最多拼这么多个字。
const MAX_CELLS: usize = 12;
/// 字形摆法的得分是“扶正了读得多好”加上一半的“逆时针躺着读得多好”（0 到 1.5）：最高的至少要这么高，比第二名
/// 高出这么多。英文专用模型只读得好正的字，所以后一项只算一半，两种模型都分得开。
const LYING_WEIGHT: f32 = 0.5;
const GLYPH_FLOOR: f32 = 0.8;
const GLYPH_MARGIN: f32 = 0.2;

/// 一行按读的方向排的四点框：这行字的左上、右上、右下、左下。`quad` 是检测框（图上的左上、右上、右下、左下），
/// `vertical`、`rotated_180` 是这一行怎么裁、怎么转过来读的（竖着的逆时针转 90°，判倒的再转 180°）。
pub(crate) fn reading_quad(quad: Quad, vertical: bool, rotated_180: bool) -> Quad {
    let shift = usize::from(vertical) + if rotated_180 { 2 } else { 0 };
    shifted(quad, shift)
}

/// 换一个起点，转圈的顺序不变。
fn shifted(quad: Quad, shift: usize) -> Quad {
    std::array::from_fn(|i| quad[(i + shift) % 4])
}

/// 读序四点框读的方向和“从左往右”差多少度（-180 到 180），按上边、下边两条算。
pub(crate) fn line_angle(quad: &Quad) -> f32 {
    let dx = (quad[1].x - quad[0].x) + (quad[2].x - quad[3].x);
    let dy = (quad[1].y - quad[0].y) + (quad[2].y - quad[3].y);
    dy.atan2(dx).to_degrees()
}

/// 这样读的行整页要顺时针转多少度（0、90、180、270）才是从左往右的。
pub(crate) fn turn_of(quad: &Quad) -> u16 {
    let quarter = (-line_angle(quad) / 90.0).round() as i32;
    (quarter.rem_euclid(4) * 90) as u16
}

/// 四点框换一个起点：让它读的方向最接近要顺时针转 `turn` 度的行。
pub(crate) fn oriented(quad: Quad, turn: u16) -> Quad {
    let off = |q: &Quad| wrap(line_angle(q) + f32::from(turn)).abs();
    (0..4)
        .map(|shift| shifted(quad, shift))
        .min_by(|a, b| off(a).total_cmp(&off(b)))
        .unwrap_or(quad)
}

/// 图上的点跟着整页顺时针转 `turn` 度以后在哪（绕原点转，只用来比先后）。
pub(crate) fn turned_point(p: Point, turn: u16) -> Point {
    match turn {
        90 => Point::new(-p.y, p.x),
        180 => Point::new(-p.x, -p.y),
        270 => Point::new(p.y, -p.x),
        _ => p,
    }
}

/// 角度折到 -180 到 180 之间。
fn wrap(angle: f32) -> f32 {
    let wrapped = angle.rem_euclid(360.0);
    if wrapped > 180.0 {
        wrapped - 360.0
    } else {
        wrapped
    }
}

/// 判断方向、倾斜要知道的一行。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineSample {
    /// 读序四点框（[`reading_quad`]），图像像素坐标。
    pub quad: Quad,
    /// 认出了几个字（不算空白）。
    pub chars: usize,
    pub confidence: f32,
}

/// 从行里看出来的方向和倾斜。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Orientation {
    /// 占多数的行读的方向（0、90、180、270，[`turn_of`]）；定不下来是 `None`。横排书写时它就是整页要转的度数，
    /// 竖排书写时不是，还要看字形（[`settle`]）。
    pub direction: Option<u16>,
    /// 转正以后还歪多少度，顺时针为正，两位小数。不到 0.3°、超过 15°、定不下来是 `None`。
    pub skew: Option<f32>,
}

/// 按行定整页的方向和倾斜。
pub(crate) fn judge(lines: &[LineSample]) -> Orientation {
    Orientation {
        direction: direction(lines),
        skew: skew(lines),
    }
}

/// 按字数和置信度加权投票。
fn direction(lines: &[LineSample]) -> Option<u16> {
    let voters: Vec<&LineSample> = lines.iter().filter(|l| l.chars >= MIN_CHARS).collect();
    let chars: usize = voters.iter().map(|l| l.chars).sum();
    if voters.len() < MIN_LINES || chars < MIN_TOTAL_CHARS {
        return None;
    }
    let mut weights = [0.0f32; 4];
    for line in voters {
        weights[usize::from(turn_of(&line.quad) / 90)] += line.chars as f32 * line.confidence;
    }
    let total: f32 = weights.iter().sum();
    let (quarter, &most) = weights
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    // 正好八成要算上：留一点浮点误差
    (total > 0.0 && most / total >= MAJORITY - 1e-6).then_some(quarter as u16 * 90)
}

/// 长行上下两条边的角度减去读的方向，按行长加权取中位数。
fn skew(lines: &[LineSample]) -> Option<f32> {
    let mut long: Vec<(f32, f32)> = lines
        .iter()
        .filter_map(|line| {
            let (width, height) = sides(&line.quad);
            (height > 0.0 && width >= LONG_RATIO * height).then(|| {
                let tilt = wrap(line_angle(&line.quad) + f32::from(turn_of(&line.quad)));
                (tilt, width)
            })
        })
        .collect();
    if long.len() < MIN_LONG_LINES {
        return None;
    }
    long.sort_by(|a, b| a.0.total_cmp(&b.0));
    let spread = quantile(&long, 0.75) - quantile(&long, 0.25);
    let median = quantile(&long, 0.5);
    let usable = spread <= MAX_SPREAD && (MIN_SKEW..=MAX_SKEW).contains(&median.abs());
    usable.then(|| (median * 100.0).round() / 100.0)
}

/// 上下两边的平均长和左右两边的平均长。
fn sides(quad: &Quad) -> (f32, f32) {
    (
        (quad[0].distance(quad[1]) + quad[3].distance(quad[2])) * 0.5,
        (quad[0].distance(quad[3]) + quad[1].distance(quad[2])) * 0.5,
    )
}

/// 加权分位数，`sorted` 是按值从小到大的 (值, 权重)：每一项占一段权重，取它们中点之间插值。
fn quantile(sorted: &[(f32, f32)], q: f32) -> f32 {
    let total: f32 = sorted.iter().map(|(_, w)| w).sum();
    let mut before = 0.0;
    let mut previous: Option<(f32, f32)> = None;
    for &(value, weight) in sorted {
        let middle = (before + weight * 0.5) / total;
        if middle >= q {
            return match previous {
                Some((at, below)) => below + (value - below) * (q - at) / (middle - at),
                None => value,
            };
        }
        previous = Some((middle, value));
        before += weight;
    }
    previous.map_or(0.0, |(_, value)| value)
}

/// 拿来看字形的行：`samples` 里读的方向是 `direction`、字最多的几条。
pub(crate) fn candidates(samples: &[LineSample], direction: u16) -> Vec<usize> {
    let mut found: Vec<usize> = (0..samples.len())
        .filter(|&i| samples[i].chars >= MIN_CHARS && turn_of(&samples[i].quad) == direction)
        .collect();
    found.sort_by_key(|&i| std::cmp::Reverse(samples[i].chars));
    found.truncate(GLYPH_LINES);
    found
}

/// 一行读得多好：认出的字的概率之和除以字数（切出来的字数和认出的字数里大的那个），只认出零星几个字的行分低。
pub(crate) fn row_score(cells: usize, char_confidences: &[f32]) -> f32 {
    let count = cells.max(char_confidences.len());
    if count == 0 {
        return 0.0;
    }
    char_confidences.iter().sum::<f32>() / count as f32
}

/// 由字形定整页要顺时针转多少度：`scores[k]` 是每个字顺时针转 `k`×90° 拼起来的行读得多好（[`row_score`]）。
/// 图上的字顺时针摆着 `p`×90° 时，转 `-p`×90° 是扶正了，转 `(3-p)`×90° 是逆时针躺着。最好的那种摆法得分不够高、
/// 或者不比第二名高出一截的是 `None`。
pub(crate) fn glyph_turn(scores: [f32; 4]) -> Option<u16> {
    let fits: [f32; 4] =
        std::array::from_fn(|p| scores[(4 - p) % 4] + LYING_WEIGHT * scores[(7 - p) % 4]);
    let mut order = [0usize, 1, 2, 3];
    order.sort_by(|&a, &b| fits[b].total_cmp(&fits[a]));
    let (best, second) = (order[0], order[1]);
    (fits[best] >= GLYPH_FLOOR && fits[best] - fits[second] >= GLYPH_MARGIN)
        .then_some(((4 - best) % 4) as u16 * 90)
}

/// 整页要转的度数（顺时针 90、180、270；不用转和定不下来是 `None`）。`direction` 是占多数的行读的方向，
/// `glyphs` 是看字形的结果（没看成、分不清是 `None`）。
///
/// 横排书写时字形要转的度数等于行读的方向；竖排书写时多 90°（正着放的竖排页，行从上往下读、方向是 270，字不用
/// 转）。两样都对不上是互相矛盾，不报。读的方向是 180 时字形看不清仍然报 180（倒着放的横排页是常见情况）。
pub(crate) fn settle(direction: u16, glyphs: Option<u16>) -> Option<u16> {
    match glyphs {
        _ if direction == 0 => None,
        Some(turn) => (turn == direction || turn == (direction + 90) % 360)
            .then_some(turn)
            .filter(|&turn| turn != 0),
        None => (direction == 180).then_some(180),
    }
}

/// 一行照图上的样子切成字，每个字顺时针转 0、90、180、270 度，各从左到右拼成一行。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GlyphRows {
    /// 每行拼了几个字。
    pub cells: usize,
    /// 第 `k` 张是每个字顺时针转 `k`×90° 拼的。
    pub rows: [RgbImage; 4],
}

/// 竖着的行从上往下切，横着的行从左往右切。框接近方形、切不出几个字时是 `None`。
pub(crate) fn glyph_rows(image: &RgbImage, quad: Quad) -> Option<GlyphRows> {
    let upright = oriented(quad, 0);
    let (width, height) = sides(&upright);
    let (width, height) = (width.round().max(1.0), height.round().max(1.0));
    let wide = width >= 1.5 * height;
    if !wide && height < 1.5 * width {
        return None;
    }
    let crop = image.warp_quad(&upright, width as usize, height as usize);
    // 横着的行顺时针转成一列来切（左边转到上面），切下来的字再转回去
    let column = if wide {
        rotate_quarters(&crop, 1)
    } else {
        crop
    };
    let cells = column_cells(&column);
    if cells.len() < MIN_CELLS {
        return None;
    }
    let glyphs: Vec<RgbImage> = cells
        .iter()
        .take(MAX_CELLS)
        .map(|cell| {
            let glyph = cut(&column, *cell);
            if wide {
                rotate_quarters(&glyph, 3)
            } else {
                glyph
            }
        })
        .collect();
    let margin = (column.width / 8).max(2);
    let paper = paper_color(&column);
    let rows = std::array::from_fn(|quarters| {
        let turned: Vec<RgbImage> = glyphs
            .iter()
            .map(|glyph| rotate_quarters(glyph, quarters))
            .collect();
        lay_out(&turned, margin, paper)
    });
    Some(GlyphRows {
        cells: glyphs.len(),
        rows,
    })
}

/// 顺时针转 `quarters`×90°。
fn rotate_quarters(image: &RgbImage, quarters: usize) -> RgbImage {
    match quarters % 4 {
        1 => image.rotate_90_ccw().rotate_180(),
        2 => image.rotate_180(),
        3 => image.rotate_90_ccw(),
        _ => image.clone(),
    }
}

/// 一个字在列图里的位置（左闭右开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cell {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

/// 墨迹在哪：按大津法分开纸和字，少的那一类是字（黑底白字也行）。没有反差的图没有墨迹。
fn ink(column: &RgbImage) -> Vec<bool> {
    let gray: Vec<u8> = column
        .data
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| luma(*p))
        .collect();
    let (low, high) = gray
        .iter()
        .fold((u8::MAX, u8::MIN), |(l, h), &v| (l.min(v), h.max(v)));
    if high.saturating_sub(low) < 48 {
        return vec![false; gray.len()];
    }
    let threshold = otsu(&gray);
    let dark = gray.iter().filter(|&&v| v <= threshold).count();
    let inverted = dark * 2 > gray.len();
    gray.iter().map(|&v| (v <= threshold) != inverted).collect()
}

/// 大津法的阈值：类间方差最大的灰度值。
pub(crate) fn otsu(gray: &[u8]) -> u8 {
    let mut histogram = [0u64; 256];
    for &v in gray {
        histogram[usize::from(v)] += 1;
    }
    let total = gray.len() as f64;
    let sum: f64 = histogram
        .iter()
        .enumerate()
        .map(|(v, &n)| v as f64 * n as f64)
        .sum();
    let (mut below, mut below_sum, mut best, mut at) = (0.0, 0.0, -1.0, 0u8);
    for (v, &n) in histogram.iter().enumerate() {
        below += n as f64;
        below_sum += v as f64 * n as f64;
        let above = total - below;
        if below == 0.0 || above == 0.0 {
            continue;
        }
        let difference = below_sum / below - (sum - below_sum) / above;
        let between = below * above * difference * difference;
        if between > best {
            best = between;
            at = v as u8;
        }
    }
    at
}

/// 把一列按横向的空当切成字：相邻的几段墨迹合起来不超过列宽的 1.15 倍就算一个字（“三”这样有横向空当的字要
/// 合回去），比这还长的一段照列宽等分。竖的表格线（几乎整列都有墨迹的那几个像素列）不算。
fn column_cells(column: &RgbImage) -> Vec<Cell> {
    let (width, height) = (column.width, column.height);
    let mut ink = ink(column);
    for x in 0..width {
        let marked = (0..height).filter(|&y| ink[y * width + x]).count();
        if marked * 10 > height * 9 {
            (0..height).for_each(|y| ink[y * width + x] = false);
        }
    }
    let row_floor = (width / 40).max(1);
    let inked = |y: usize| {
        ink[y * width..(y + 1) * width]
            .iter()
            .filter(|&&i| i)
            .count()
            >= row_floor
    };

    let limit = (width as f32 * 1.15).ceil() as usize;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut y = 0;
    while y < height {
        if !inked(y) {
            y += 1;
            continue;
        }
        let top = y;
        while y < height && inked(y) {
            y += 1;
        }
        match spans.last_mut() {
            Some(last) if y - last.0 <= limit => last.1 = y,
            _ if y - top <= limit => spans.push((top, y)),
            _ => {
                let parts = (y - top).div_ceil(width.max(1));
                let step = (y - top) as f32 / parts as f32;
                spans.extend((0..parts).map(|i| {
                    let from = top + (i as f32 * step) as usize;
                    (from, top + ((i + 1) as f32 * step) as usize)
                }));
            }
        }
    }
    spans
        .into_iter()
        .filter_map(|(top, bottom)| {
            let columns = |x: usize| (top..bottom).any(|y| ink[y * width + x]);
            let left = (0..width).find(|&x| columns(x))?;
            let right = (0..width).rfind(|&x| columns(x))? + 1;
            Some(Cell {
                left,
                top,
                right,
                bottom,
            })
        })
        .collect()
}

/// 从列图里剪出一个字。
fn cut(column: &RgbImage, cell: Cell) -> RgbImage {
    let mut glyph = RgbImage::new(cell.right - cell.left, cell.bottom - cell.top);
    let bytes = glyph.width * 3;
    for (row, out) in glyph.data.chunks_exact_mut(bytes.max(1)).enumerate() {
        let from = ((cell.top + row) * column.width + cell.left) * 3;
        out.copy_from_slice(&column.data[from..from + bytes]);
    }
    glyph
}

/// 把字从左到右排成一行，底色是 `paper`，每个字四周留 `margin` 的边，上下居中。
fn lay_out(glyphs: &[RgbImage], margin: usize, paper: [u8; 3]) -> RgbImage {
    let height = glyphs.iter().map(|g| g.height).max().unwrap_or(1) + 2 * margin;
    let width: usize = glyphs.iter().map(|g| g.width + 2 * margin).sum();
    let mut row = RgbImage::new(width.max(1), height);
    for pixel in row.data.as_chunks_mut::<3>().0 {
        *pixel = paper;
    }
    let mut x = margin;
    for glyph in glyphs {
        let top = (height - glyph.height) / 2;
        for y in 0..glyph.height {
            let from = y * glyph.width * 3;
            let to = ((top + y) * row.width + x) * 3;
            let bytes = glyph.width * 3;
            row.data[to..to + bytes].copy_from_slice(&glyph.data[from..from + bytes]);
        }
        x += glyph.width + 2 * margin;
    }
    row
}

/// 纸的颜色：墨迹以外的像素的平均色。
fn paper_color(column: &RgbImage) -> [u8; 3] {
    let ink = ink(column);
    let (mut sum, mut count) = ([0u64; 3], 0u64);
    for (pixel, &marked) in column.data.as_chunks::<3>().0.iter().zip(&ink) {
        if !marked {
            (0..3).for_each(|c| sum[c] += u64::from(pixel[c]));
            count += 1;
        }
    }
    if count == 0 {
        return [255, 255, 255];
    }
    std::array::from_fn(|c| (sum[c] / count) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 中心在 (cx, cy)、读的方向转过 `angle` 度（顺时针）的读序框，宽 `w`、高 `h`。
    fn quad_at(cx: f32, cy: f32, w: f32, h: f32, angle: f32) -> Quad {
        let (sin, cos) = angle.to_radians().sin_cos();
        let corner = |x: f32, y: f32| Point::new(cx + x * cos - y * sin, cy + x * sin + y * cos);
        [
            corner(-w / 2.0, -h / 2.0),
            corner(w / 2.0, -h / 2.0),
            corner(w / 2.0, h / 2.0),
            corner(-w / 2.0, h / 2.0),
        ]
    }

    /// 一行：读的方向 `angle`、`chars` 个字、置信度 0.9，行框 400×20。
    fn line(angle: f32, chars: usize) -> LineSample {
        LineSample {
            quad: quad_at(500.0, 500.0, 400.0, 20.0, angle),
            chars,
            confidence: 0.9,
        }
    }

    fn close(a: Quad, b: Quad) -> bool {
        a.iter().zip(&b).all(|(p, q)| p.distance(*q) < 1e-3)
    }

    #[test]
    fn reading_quad_starts_at_the_top_left_of_the_text() {
        // 图上的左上、右上、右下、左下
        let q = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(10.0, 40.0),
            Point::new(0.0, 40.0),
        ];
        let [tl, tr, br, bl] = q;
        assert_eq!(
            reading_quad(q, false, false),
            [tl, tr, br, bl],
            "正着的不变"
        );
        assert_eq!(
            reading_quad(q, false, true),
            [br, bl, tl, tr],
            "倒着读的转半圈"
        );
        assert_eq!(
            reading_quad(q, true, false),
            [tr, br, bl, tl],
            "竖着的从上往下读"
        );
        assert_eq!(
            reading_quad(q, true, true),
            [bl, tl, tr, br],
            "竖着的从下往上读"
        );
    }

    #[test]
    fn turn_of_is_the_clockwise_turn_that_makes_the_line_read_rightwards() {
        for (angle, turn) in [
            (0.0, 0),
            (180.0, 180),
            (-180.0, 180),
            (90.0, 270),
            (-90.0, 90),
        ] {
            assert_eq!(
                turn_of(&quad_at(0.0, 0.0, 100.0, 10.0, angle)),
                turn,
                "读的方向 {angle}°"
            );
            // 歪一点不改变判断
            for off in [-14.0, 14.0] {
                let quad = quad_at(0.0, 0.0, 100.0, 10.0, angle + off);
                assert_eq!(turn_of(&quad), turn, "{angle}°+{off}°");
            }
        }
    }

    #[test]
    fn turned_point_turns_clockwise_on_screen() {
        // 原点右边的点：顺时针转 90° 到下面、180° 到左边、270° 到上面
        let right = Point::new(10.0, 0.0);
        for (turn, expected) in [(90, (0.0, 10.0)), (180, (-10.0, 0.0)), (270, (0.0, -10.0))] {
            let p = turned_point(right, turn);
            assert!(
                p.distance(Point::new(expected.0, expected.1)) < 1e-6,
                "{turn}°：{p:?}"
            );
        }
        assert_eq!(turned_point(right, 0), right);
    }

    #[test]
    fn oriented_moves_the_first_corner_to_match_the_turn() {
        // 瘦高的框（单个字符）：按整页的方向重排
        let q = quad_at(0.0, 0.0, 10.0, 20.0, 0.0);
        for turn in [0, 90, 180, 270] {
            let out = oriented(q, turn);
            assert_eq!(turn_of(&out), turn);
            assert!(
                out.iter().all(|p| q.iter().any(|r| r.distance(*p) < 1e-3)),
                "还是那四个角"
            );
        }
        assert!(close(oriented(q, 0), q));
    }

    #[test]
    fn direction_needs_enough_lines_and_characters() {
        let three = |chars: [usize; 3]| direction(&chars.map(|c| line(180.0, c)));
        assert_eq!(three([7, 7, 6]), Some(180), "正好 3 行、20 个字");
        assert_eq!(three([7, 7, 5]), None, "19 个字");
        assert_eq!(
            direction(&[line(180.0, 30), line(180.0, 30)]),
            None,
            "只有两行"
        );
        // 一两个字的行不算：不算在行数、字数里，也不投票
        let short = [
            line(180.0, 10),
            line(180.0, 10),
            line(0.0, 2),
            line(0.0, 2),
            line(0.0, 2),
        ];
        assert_eq!(direction(&short), None, "长行只有两条");
        let mixed = [
            line(180.0, 10),
            line(180.0, 10),
            line(180.0, 3),
            line(0.0, 2),
        ];
        assert_eq!(direction(&mixed), Some(180));
    }

    #[test]
    fn direction_needs_four_fifths_of_the_weight() {
        let votes = |against: usize| {
            let mut lines = vec![line(180.0, 10); 10 - against];
            lines.extend(vec![line(0.0, 10); against]);
            direction(&lines)
        };
        assert_eq!(votes(0), Some(180));
        assert_eq!(votes(2), Some(180), "正好八成");
        assert_eq!(votes(3), None, "七成");
        assert_eq!(votes(8), Some(0), "多数是正的");
        // 按字数乘置信度加权：三条长的正行压过一堆短的倒行
        let mut lines = vec![line(0.0, 40); 3];
        lines.extend(vec![line(180.0, 3); 6]);
        assert_eq!(direction(&lines), Some(0));
        // 置信度低的行分量轻
        let mut lines = vec![line(180.0, 10); 4];
        lines.push(LineSample {
            confidence: 0.1,
            ..line(0.0, 10)
        });
        assert_eq!(direction(&lines), Some(180));
    }

    /// 几条长行，读的方向各是给的角度。
    fn tilted(angles: &[f32]) -> Vec<LineSample> {
        angles.iter().map(|&a| line(a, 20)).collect()
    }

    #[test]
    fn skew_is_the_median_tilt_of_long_lines() {
        assert_eq!(skew(&tilted(&[1.4, 1.5, 1.45])), Some(1.45));
        assert_eq!(skew(&tilted(&[-3.0, -3.0, -3.0, -2.6])), Some(-3.0));
        // 放倒的页：减掉读的方向以后剩下的才是歪
        assert_eq!(skew(&tilted(&[181.0, 181.0, 181.0])), Some(1.0));
        assert_eq!(skew(&tilted(&[91.0, -269.0, 91.0])), Some(1.0));
        assert_eq!(skew(&tilted(&[-91.0, -91.0, 269.0])), Some(-1.0));
    }

    #[test]
    fn skew_needs_long_lines_that_agree() {
        assert_eq!(skew(&tilted(&[1.0, 1.0])), None, "只有两条长行");
        let short = |angle: f32| LineSample {
            quad: quad_at(0.0, 0.0, 99.0, 20.0, angle),
            chars: 20,
            confidence: 0.9,
        };
        assert_eq!(
            skew(&[short(2.0), short(2.0), short(2.0)]),
            None,
            "宽不到高的 5 倍"
        );
        let five = |angle: f32| LineSample {
            quad: quad_at(0.0, 0.0, 100.0, 20.0, angle),
            ..short(angle)
        };
        assert_eq!(
            skew(&[five(2.0), five(2.0), five(2.0)]),
            Some(2.0),
            "正好 5 倍"
        );
        // 四分位距：三条等长的行，距离是两端之差的四分之三
        assert_eq!(skew(&tilted(&[1.0, 1.6, 2.3])), Some(1.6), "四分位距 0.98°");
        assert_eq!(skew(&tilted(&[1.0, 1.7, 2.4])), None, "四分位距 1.05°");
        // 个别不一样的行不影响中位数
        assert_eq!(skew(&tilted(&[2.0, 2.0, 2.0, 2.0, 2.0, 40.0])), Some(2.0));
    }

    #[test]
    fn small_and_huge_tilts_are_not_reported() {
        let at = |angle: f32| skew(&tilted(&[angle, angle, angle]));
        assert_eq!(at(0.29), None);
        assert_eq!(at(0.31), Some(0.31));
        assert_eq!(at(-0.31), Some(-0.31));
        assert_eq!(at(14.9), Some(14.9));
        assert_eq!(at(15.1), None);
        assert_eq!(at(1.234_56), Some(1.23), "两位小数");
    }

    #[test]
    fn glyphs_say_which_way_up_the_characters_are() {
        // 每种摆法读得好的两种转法（扶正、逆时针躺着）：正着（不转、逆时针 90°）、顺时针躺着（逆时针、180）、
        // 倒着（180、顺时针）、逆时针躺着（顺时针、不转）
        let good = |upright: usize, lying: usize| {
            let mut scores = [0.05; 4];
            scores[upright] = 0.97;
            scores[lying] = 0.95;
            glyph_turn(scores)
        };
        assert_eq!(good(0, 3), Some(0));
        assert_eq!(good(3, 2), Some(270));
        assert_eq!(good(2, 1), Some(180));
        assert_eq!(good(1, 0), Some(90));
        // 只读得好正字的模型
        assert_eq!(glyph_turn([0.0, 0.0, 0.0, 0.97]), Some(270));
        assert_eq!(glyph_turn([0.0, 0.95, 0.1, 0.0]), Some(90));
    }

    #[test]
    fn unclear_glyphs_are_not_judged() {
        // 第一名比第二名高不到 0.2
        assert_eq!(glyph_turn([0.8, 0.0, 0.7, 0.9]), None);
        assert_eq!(glyph_turn([0.6, 0.0, 0.9, 0.9]), Some(270));
        // 哪种都读不好
        assert_eq!(glyph_turn([0.0, 0.0, 0.45, 0.5]), None);
        assert_eq!(glyph_turn([0.0; 4]), None);
    }

    #[test]
    fn page_turn_comes_from_lines_and_glyphs_together() {
        // 横排：字形和行读的方向一致
        for turn in [90, 180, 270] {
            assert_eq!(settle(turn, Some(turn)), Some(turn));
        }
        // 竖排书写：字形多 90°。正着的竖排页（行向下读，方向 270）不报
        assert_eq!(settle(270, Some(0)), None);
        assert_eq!(settle(90, Some(180)), Some(180), "倒着放的竖排页");
        assert_eq!(settle(180, Some(270)), Some(270), "放倒的竖排页");
        // 对不上的不报
        assert_eq!(settle(270, Some(90)), None);
        assert_eq!(settle(90, Some(270)), None);
        assert_eq!(settle(180, Some(90)), None);
        // 看不清：只有倒着的照样报
        assert_eq!(settle(180, None), Some(180));
        assert_eq!(settle(90, None), None);
        assert_eq!(settle(270, None), None);
        // 多数行是正着读的：不动
        assert_eq!(settle(0, Some(90)), None);
        assert_eq!(settle(0, None), None);
    }

    #[test]
    fn a_row_with_only_a_few_characters_scores_low() {
        assert_eq!(row_score(4, &[1.0, 1.0, 1.0, 1.0]), 1.0);
        assert_eq!(row_score(4, &[1.0]), 0.25);
        assert_eq!(row_score(2, &[0.5, 0.5, 0.5, 0.5]), 0.5);
        assert_eq!(row_score(3, &[]), 0.0);
        assert_eq!(row_score(0, &[]), 0.0);
    }

    #[test]
    fn candidates_are_the_longest_lines_in_the_majority_direction() {
        let lines = [
            line(90.0, 5),
            line(0.0, 40),
            line(90.0, 30),
            line(90.0, 2),
            line(90.0, 12),
            line(90.0, 20),
        ];
        assert_eq!(candidates(&lines, 270), [2, 5]);
        assert!(candidates(&lines, 90).is_empty());
    }

    /// 白纸上从上到下几个黑块（字），列宽 `width`；`bars` 是每个字在列里的 (上, 下)。黑块占中间一半宽。
    fn column(width: usize, height: usize, bars: &[(usize, usize)]) -> RgbImage {
        let mut image = RgbImage::new(width, height);
        image.data.fill(255);
        for &(top, bottom) in bars {
            for y in top..bottom {
                for x in width / 4..width * 3 / 4 {
                    image.data[(y * width + x) * 3..(y * width + x) * 3 + 3]
                        .copy_from_slice(&[0; 3]);
                }
            }
        }
        image
    }

    #[test]
    fn a_column_is_cut_into_characters_at_the_gaps() {
        // 三个字，第二个字是“二”那样上下两横：合回一个
        let image = column(20, 120, &[(4, 22), (30, 33), (40, 44), (60, 78)]);
        let cells = column_cells(&image);
        let spans: Vec<(usize, usize)> = cells.iter().map(|c| (c.top, c.bottom)).collect();
        assert_eq!(spans, [(4, 22), (30, 44), (60, 78)]);
        assert!(cells.iter().all(|c| c.left == 5 && c.right == 15));
        // 连在一起的长条按列宽等分
        let spans = column_cells(&column(20, 120, &[(10, 90)]));
        assert_eq!(spans.len(), 4);
        assert_eq!((spans[0].top, spans[3].bottom), (10, 90));
        // 整列都有墨迹的表格线不算
        let mut ruled = column(20, 120, &[(4, 22), (60, 78), (90, 108)]);
        for y in 0..120 {
            ruled.data[y * 20 * 3..y * 20 * 3 + 3].copy_from_slice(&[0; 3]);
        }
        assert_eq!(column_cells(&ruled).len(), 3);
        assert!(column_cells(&column(20, 120, &[])).is_empty(), "没有墨迹");
    }

    /// 一个字形：高 12、宽 8 的框里左边一竖、底下一横（L 形），四种转法都不一样。
    fn el(image: &mut RgbImage, left: usize, top: usize) {
        for y in 0..12 {
            for x in 0..8 {
                if x < 2 || y >= 10 {
                    let at = ((top + y) * image.width + left + x) * 3;
                    image.data[at..at + 3].copy_from_slice(&[0; 3]);
                }
            }
        }
    }

    /// 第一个字的墨迹外接框，四个角里哪几个没有墨：左上、右上、右下、左下。
    fn blank_corners(row: &RgbImage) -> [bool; 4] {
        let dark = |x: usize, y: usize| row.pixel(x, y)[0] < 128;
        let inked = |x: usize| (0..row.height).any(|y| dark(x, y));
        let left = (0..row.width).find(|&x| inked(x)).unwrap();
        // 第一个字到第一个空当为止
        let right = (left..row.width).take_while(|&x| inked(x)).last().unwrap();
        let rows: Vec<usize> = (0..row.height)
            .filter(|&y| (left..=right).any(|x| dark(x, y)))
            .collect();
        let (top, bottom) = (rows[0], rows[rows.len() - 1]);
        [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x, y)| !dark(x, y))
    }

    #[test]
    fn glyph_rows_turn_each_character_in_place() {
        let mut image = RgbImage::new(16, 60);
        image.data.fill(255);
        for top in [4, 22, 40] {
            el(&mut image, 4, top);
        }
        let tall = quad_at(8.0, 30.0, 16.0, 60.0, 0.0);
        let rows = glyph_rows(&image, tall).unwrap();
        assert_eq!(rows.cells, 3);
        // L 的右上角是空的；顺时针转 90° 后空在右下，180° 左下，270° 左上
        let [right_top, right_bottom, left_bottom, left_top] = [1, 2, 3, 0].map(|i| {
            let mut only = [false; 4];
            only[i] = true;
            only
        });
        let turned = rows.rows.clone().map(|row| blank_corners(&row));
        assert_eq!(turned, [right_top, right_bottom, left_bottom, left_top]);
        // 读序框换过起点的也一样：切的是图上的样子
        assert_eq!(
            glyph_rows(&image, reading_quad(tall, true, false)),
            Some(rows)
        );

        // 横着的行从左往右切，字形不变
        let mut image = RgbImage::new(60, 16);
        image.data.fill(255);
        for left in [4, 22, 40] {
            el(&mut image, left, 2);
        }
        let wide = glyph_rows(&image, quad_at(30.0, 8.0, 60.0, 16.0, 0.0)).unwrap();
        assert_eq!(wide.cells, 3);
        assert_eq!(blank_corners(&wide.rows[0]), right_top);

        // 方框不是一行
        assert!(glyph_rows(&image, quad_at(8.0, 8.0, 16.0, 16.0, 0.0)).is_none());
    }
}
