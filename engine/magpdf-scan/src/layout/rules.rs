//! 找页面上画出来的横线、竖线（表格线、分隔线、下划线）。
//!
//! 做法：横线逐列找竖直方向很薄的墨迹段，再把相邻列里高度差不多的段一路串起来；串得够长、够直、上下两侧
//! 大多是空白的算一条线。竖线把图转置以后同样找。串的时候允许隔几个像素（虚线、点线、压在线上的笔画），
//! 歪几度也跟得上。

use crate::ocr::geometry::quad_sides;
use crate::ocr::image::{RgbImage, luma};
use crate::ocr::{Point, Quad};

/// 页面的墨迹图：`true` 是墨点。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Mask {
    pub width: usize,
    pub height: usize,
    pub bits: Vec<bool>,
}

impl Mask {
    #[cfg(test)]
    pub(crate) fn blank(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            bits: vec![false; width * height],
        }
    }

    pub(crate) fn get(&self, x: usize, y: usize) -> bool {
        x < self.width && y < self.height && self.bits[y * self.width + x]
    }

    #[cfg(test)]
    pub(crate) fn set(&mut self, x: usize, y: usize) {
        if x < self.width && y < self.height {
            self.bits[y * self.width + x] = true;
        }
    }

    fn transposed(&self) -> Self {
        let mut bits = vec![false; self.bits.len()];
        for y in 0..self.height {
            for x in 0..self.width {
                bits[x * self.height + y] = self.bits[y * self.width + x];
            }
        }
        Self {
            width: self.height,
            height: self.width,
            bits,
        }
    }
}

/// 按块估背景的块边长。
const BLOCK: usize = 64;
/// 比所在块的背景暗这么多是墨点。
const BELOW_BACKGROUND: u8 = 60;

/// 墨点：比周围的背景（一块里偏亮的那些像素）暗一截。扫描、拍照时一页明暗不匀也分得开。
pub(crate) fn dark_mask(image: &RgbImage) -> Mask {
    let (width, height) = (image.width, image.height);
    let gray: Vec<u8> = image
        .data
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| luma(*p))
        .collect();
    let columns = width.div_ceil(BLOCK).max(1);
    let rows = height.div_ceil(BLOCK).max(1);
    let mut limits = vec![0u8; columns * rows];
    for (i, limit) in limits.iter_mut().enumerate() {
        let (x0, y0) = ((i % columns) * BLOCK, (i / columns) * BLOCK);
        let mut histogram = [0u32; 256];
        let mut total = 0u32;
        for y in (y0..(y0 + BLOCK).min(height)).step_by(2) {
            for x in (x0..(x0 + BLOCK).min(width)).step_by(2) {
                histogram[usize::from(gray[y * width + x])] += 1;
                total += 1;
            }
        }
        let mut seen = 0;
        let background = histogram
            .iter()
            .position(|&n| {
                seen += n;
                seen * 10 > total * 9
            })
            .unwrap_or(255) as u8;
        *limit = background.saturating_sub(BELOW_BACKGROUND);
    }
    let mut bits = vec![false; width * height];
    for y in 0..height {
        let row = (y / BLOCK) * columns;
        for x in 0..width {
            bits[y * width + x] = gray[y * width + x] < limits[row + x / BLOCK];
        }
    }
    Mask {
        width,
        height,
        bits,
    }
}

/// 一条画出来的线：两头（横线从左到右，竖线从上到下）和粗细。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rule {
    pub from: Point,
    pub to: Point,
    pub thickness: f32,
}

/// 页面上的横线和竖线。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Rules {
    pub horizontal: Vec<Rule>,
    pub vertical: Vec<Rule>,
}

/// 线上的点落在与它同走向的文字框中间（上下各去掉两成）的超过这么多，是字的笔画凑出来的。
const STROKES: f32 = 0.7;

impl Rules {
    /// 丢掉其实是字的笔画的“线”：顺着一个检测框走、大半落在框的中间的（一行字里的横画连起来的）；两头都在
    /// 一个框里面的（大字号标题里的长竖）；不长、从字中间穿过、两头又都没接在别的线上的（上下两行对齐的竖画
    /// 连起来的）。表格线、下划线在框的边上、框外，或者比框长，两头接着别的线，不会丢。`text_height` 是正文一行
    /// 检测框的高。
    pub(crate) fn drop_strokes(&mut self, boxes: &[Quad], text_height: f32) {
        let boxes: Vec<Middle> = boxes.iter().map(Middle::of).collect();
        let keep = |r: &Rule| {
            let (dx, dy) = (r.to.x - r.from.x, r.to.y - r.from.y);
            let length = dx.hypot(dy).max(1.0);
            let samples = 24;
            let inside = (0..=samples)
                .filter(|&k| {
                    let f = k as f32 / samples as f32;
                    let p = Point::new(r.from.x + dx * f, r.from.y + dy * f);
                    boxes
                        .iter()
                        .any(|b| (dx * b.u.0 + dy * b.u.1).abs() / length > 0.7 && b.middle(p))
                })
                .count();
            // 垂直于框、整条都在框里的也是笔画
            let within = boxes.iter().any(|b| {
                (dx * b.u.0 + dy * b.u.1).abs() / length <= 0.7
                    && b.covers(r.from)
                    && b.covers(r.to)
            });
            (inside as f32) < STROKES * (samples + 1) as f32 && !within
        };
        self.horizontal.retain(keep);
        self.vertical.retain(keep);
        let h = text_height.max(10.0);
        let reach = (0.3 * h).max(6.0);
        let loose = |r: &Rule, others: &[Rule]| {
            let (dx, dy) = (r.to.x - r.from.x, r.to.y - r.from.y);
            let short = dx.hypot(dy) < SHORT * h;
            let crosses = (1..24).any(|k| {
                let f = k as f32 / 24.0;
                let p = Point::new(r.from.x + dx * f, r.from.y + dy * f);
                boxes.iter().any(|b| b.middle(p))
            });
            let joined = |end: Point| others.iter().any(|o| distance(end, o) <= reach);
            short && crosses && !(joined(r.from) && joined(r.to))
        };
        let horizontal = self.horizontal.clone();
        let vertical = self.vertical.clone();
        self.horizontal.retain(|r| !loose(r, &vertical));
        self.vertical.retain(|r| !loose(r, &horizontal));
    }
}

/// 比这么多个字高短的线，从字中间穿过时要两头都接在别的线上才算。
const SHORT: f32 = 2.5;

/// 点到线段的距离。
fn distance(p: Point, rule: &Rule) -> f32 {
    let (dx, dy) = (rule.to.x - rule.from.x, rule.to.y - rule.from.y);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 {
        (((p.x - rule.from.x) * dx + (p.y - rule.from.y) * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.x - rule.from.x - dx * t).hypot(p.y - rule.from.y - dy * t)
}

/// 一个文字框：中心、长边方向、半长、半高。
struct Middle {
    center: Point,
    /// 沿长边的单位向量。
    u: (f32, f32),
    half_length: f32,
    half_height: f32,
}

impl Middle {
    fn of(quad: &Quad) -> Self {
        let (width, height) = quad_sides(quad);
        let to = if width >= height { quad[1] } else { quad[3] };
        let (dx, dy) = (to.x - quad[0].x, to.y - quad[0].y);
        let length = dx.hypot(dy).max(f32::EPSILON);
        let center = Point::new(
            quad.iter().map(|p| p.x).sum::<f32>() / 4.0,
            quad.iter().map(|p| p.y).sum::<f32>() / 4.0,
        );
        Self {
            center,
            u: (dx / length, dy / length),
            half_length: width.max(height) / 2.0,
            half_height: width.min(height) / 2.0,
        }
    }

    /// 沿长边、垂直长边离中心多远。
    fn offset(&self, p: Point) -> (f32, f32) {
        let (dx, dy) = (p.x - self.center.x, p.y - self.center.y);
        (
            (dx * self.u.0 + dy * self.u.1).abs(),
            (dy * self.u.0 - dx * self.u.1).abs(),
        )
    }

    /// 在去掉上下两成以后的中间部分里。
    fn middle(&self, p: Point) -> bool {
        let (along, across) = self.offset(p);
        along <= self.half_length && across <= 0.6 * self.half_height
    }

    /// 在框里（四周放宽一成高）。
    fn covers(&self, p: Point) -> bool {
        let (along, across) = self.offset(p);
        along <= self.half_length + 0.2 * self.half_height && across <= 1.2 * self.half_height
    }
}

/// 线要多长、多细、允许断开多宽，都按这一页正文一行的高（检测框的高）定。
#[derive(Debug, Clone, Copy)]
struct Limits {
    thickness: usize,
    gap: usize,
    length: f32,
    /// 中间被别的墨盖住时，最多接多长的空当。
    bridge: usize,
}

/// 找图上的横线、竖线。`text_height` 是正文一行检测框的高（像素）。版面里的横线要比竖线长才认（短的横杠
/// 多半是字的笔画，短的竖线是矮格子的格线）；`sideways` 是页面放倒了（字行在图上竖着走），版面里的横线在图上
/// 是竖的，两个下限跟着对调。
pub(crate) fn find(mask: &Mask, text_height: f32, sideways: bool) -> Rules {
    let h = text_height.max(10.0);
    let limits = |length: f32| Limits {
        thickness: (0.35 * h).clamp(6.0, 20.0) as usize,
        gap: (0.25 * h).clamp(6.0, 16.0) as usize,
        length,
        bridge: (10.0 * h) as usize,
    };
    let (across, down) = (limits((2.5 * h).max(40.0)), limits((1.2 * h).max(24.0)));
    let (flat, upright) = if sideways {
        (down, across)
    } else {
        (across, down)
    };
    let horizontal = scan(mask, flat);
    let vertical = scan(&mask.transposed(), upright)
        .into_iter()
        .map(|r| Rule {
            from: Point::new(r.from.y, r.from.x),
            to: Point::new(r.to.y, r.to.x),
            thickness: r.thickness,
        })
        .collect();
    Rules {
        horizontal,
        vertical,
    }
}

/// 一串沿着横向接起来的薄墨迹段。
#[derive(Debug, Clone)]
struct Chain {
    /// (列, 中心行, 厚)
    points: Vec<(u32, f32, u32)>,
}

impl Chain {
    fn last(&self) -> (u32, f32) {
        self.points.last().map_or((0, 0.0), |&(x, y, _)| (x, y))
    }

    fn first_x(&self) -> u32 {
        self.points.first().map_or(0, |&(x, _, _)| x)
    }

    fn span(&self) -> f32 {
        (self.last().0 - self.first_x() + 1) as f32
    }
}

/// 一页里薄墨迹段太多（满版噪点、网纹）时放弃找线，免得耗时失控。
const MAX_RUNS_PER_COLUMN: usize = 600;
/// 同时在接的串的上限。
const MAX_OPEN: usize = 1500;

fn scan(mask: &Mask, limits: Limits) -> Vec<Rule> {
    let mut open: Vec<Chain> = Vec::new();
    let mut done: Vec<Chain> = Vec::new();
    let keep = (limits.length / 3.0).max(12.0);
    let mut runs = Vec::new();
    for x in 0..mask.width {
        runs.clear();
        let mut y = 0;
        while y < mask.height {
            if !mask.bits[y * mask.width + x] {
                y += 1;
                continue;
            }
            let start = y;
            while y < mask.height && mask.bits[y * mask.width + x] {
                y += 1;
            }
            if y - start <= limits.thickness {
                runs.push(((start + y - 1) as f32 / 2.0, (y - start) as u32));
            }
        }
        if runs.len() > MAX_RUNS_PER_COLUMN {
            return Vec::new();
        }
        // 接不上的收起来
        let mut i = 0;
        while i < open.len() {
            if x as u32 > open[i].last().0 + limits.gap as u32 {
                let chain = open.swap_remove(i);
                if chain.span() >= keep {
                    done.push(chain);
                }
            } else {
                i += 1;
            }
        }
        for &(center, thickness) in &runs {
            let best = open
                .iter()
                .enumerate()
                .filter(|(_, c)| (c.last().0 as usize) < x)
                .map(|(i, c)| {
                    let (lx, ly) = c.last();
                    (i, (center - ly).abs(), x as u32 - lx)
                })
                .filter(|&(_, dy, dx)| dy <= 1.5 + 0.08 * (dx.saturating_sub(1)) as f32)
                .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.cmp(&b.2)))
                .map(|(i, _, _)| i);
            match best {
                Some(i) => open[i].points.push((x as u32, center, thickness)),
                None if open.len() < MAX_OPEN => open.push(Chain {
                    points: vec![(x as u32, center, thickness)],
                }),
                None => return Vec::new(),
            }
        }
    }
    done.extend(open.into_iter().filter(|c| c.span() >= keep));
    let joined = join_collinear(mask, done, limits);
    joined
        .iter()
        .filter_map(|chain| accept(mask, chain, limits))
        .collect()
}

/// 拟合直线 y = a + b·x。
fn fit(points: &[(u32, f32, u32)]) -> (f32, f32) {
    let n = points.len() as f64;
    let (mut sx, mut sy, mut sxx, mut sxy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for &(x, y, _) in points {
        let (x, y) = (f64::from(x), f64::from(y));
        sx += x;
        sy += y;
        sxx += x * x;
        sxy += x * y;
    }
    let den = n * sxx - sx * sx;
    let b = if den.abs() < 1e-9 {
        0.0
    } else {
        (n * sxy - sx * sy) / den
    };
    (((sy - b * sx) / n) as f32, b as f32)
}

/// 列从 `from` 到 `to`（不含）顺着 y = a + b·x 走，有几成列上有墨点。
fn inked_share(mask: &Mask, from: u32, to: u32, (a, b): (f32, f32)) -> f32 {
    let dark = (from..to)
        .filter(|&x| {
            let y = (a + b * x as f32).round().max(0.0) as usize;
            (y.saturating_sub(1)..=y + 1).any(|y| mask.get(x as usize, y))
        })
        .count();
    dark as f32 / to.saturating_sub(from).max(1) as f32
}

/// 被压在线上的字、章打断的同一条线接起来：都已经够长、在一条直线上，空当不大；空当大一些的，中间顺着
/// 这条线几乎都是墨（线还在，只是和别的笔画粘成一团）也接。
fn join_collinear(mask: &Mask, mut chains: Vec<Chain>, limits: Limits) -> Vec<Chain> {
    chains.sort_by_key(Chain::first_x);
    // 两截各自够得上一条线才接：短的笔画凑起来的不接
    let long = limits.length;
    let mut out: Vec<Chain> = Vec::new();
    for chain in chains {
        let target = (chain.span() >= long)
            .then(|| {
                out.iter_mut().find(|prev| {
                    let (lx, ly) = prev.last();
                    let start = chain.first_x();
                    if prev.span() < long || start <= lx || start - lx > limits.bridge as u32 {
                        return false;
                    }
                    let (a, b) = fit(&prev.points);
                    let expected = a + b * start as f32;
                    (expected - chain.points[0].1).abs() <= 2.5
                        && (ly - chain.points[0].1).abs() <= 4.0
                        && (start - lx <= 4 * limits.gap as u32
                            || inked_share(mask, lx + 1, start, (a, b)) >= 0.9)
                })
            })
            .flatten();
        match target {
            Some(prev) => prev.points.extend(chain.points),
            None => out.push(chain),
        }
    }
    out
}

/// 够长、够直、上下两侧大多空白的串才算线。
fn accept(mask: &Mask, chain: &Chain, limits: Limits) -> Option<Rule> {
    let length = chain.span();
    if length < limits.length {
        return None;
    }
    let coverage = chain.points.len() as f32 / length;
    // 实线几乎每一列都有；虚线、点线覆盖少一些，但要更长才认
    if coverage < 0.45 || (coverage < 0.85 && length < 2.0 * limits.length) {
        return None;
    }
    let (a, b) = fit(&chain.points);
    if b.abs() > 0.14 {
        return None;
    }
    let residual = (chain
        .points
        .iter()
        .map(|&(x, y, _)| (y - a - b * x as f32).powi(2))
        .sum::<f32>()
        / chain.points.len() as f32)
        .sqrt();
    if residual > 1.3 {
        return None;
    }
    let mut thicknesses: Vec<u32> = chain.points.iter().map(|p| p.2).collect();
    thicknesses.sort_unstable();
    let thickness = thicknesses[thicknesses.len() / 2] as f32;
    // 上下两侧隔开一点的地方大多是空白：文字笔画凑出来的“线”上下还有别的笔画
    let step = (chain.points.len() / 80).max(1);
    let reach = thickness / 2.0 + 3.0;
    let (mut clear, mut seen) = (0u32, 0u32);
    for &(x, y, _) in chain.points.iter().step_by(step) {
        let above = (y - reach).round();
        let below = (y + reach).round();
        let dirty = (above >= 0.0 && mask.get(x as usize, above as usize))
            || mask.get(x as usize, below.max(0.0) as usize);
        clear += u32::from(!dirty);
        seen += 1;
    }
    if clear * 10 < seen * 6 {
        return None;
    }
    let (x0, x1) = (chain.first_x() as f32, chain.last().0 as f32);
    Some(Rule {
        from: Point::new(x0, a + b * x0),
        to: Point::new(x1, a + b * x1),
        thickness,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn horizontal(mask: &mut Mask, x0: usize, x1: usize, y: usize, t: usize) {
        for x in x0..x1 {
            for k in 0..t {
                mask.set(x, y + k);
            }
        }
    }

    pub(crate) fn vertical(mask: &mut Mask, x: usize, y0: usize, y1: usize, t: usize) {
        for y in y0..y1 {
            for k in 0..t {
                mask.set(x + k, y);
            }
        }
    }

    #[test]
    fn a_line_hidden_under_other_ink_is_bridged_but_a_blank_gap_is_not() {
        let mut mask = Mask::blank(600, 120);
        // 第一条线中间 150 列被一团墨盖住；第二条线中间空着
        horizontal(&mut mask, 20, 200, 40, 3);
        horizontal(&mut mask, 200, 350, 25, 40);
        horizontal(&mut mask, 350, 560, 40, 3);
        horizontal(&mut mask, 20, 200, 100, 3);
        horizontal(&mut mask, 350, 560, 100, 3);
        let mut across: Vec<(i32, i32)> = find(&mask, 27.0, false)
            .horizontal
            .iter()
            .map(|r| (r.from.x as i32, r.to.x as i32))
            .collect();
        across.sort_unstable();
        assert_eq!(across, [(20, 199), (20, 559), (350, 559)]);
    }

    #[test]
    fn finds_horizontal_and_vertical_lines() {
        let mut mask = Mask::blank(600, 400);
        horizontal(&mut mask, 50, 500, 100, 2);
        vertical(&mut mask, 200, 80, 160, 2);
        let rules = find(&mask, 30.0, false);
        assert_eq!(rules.horizontal.len(), 1);
        let h = rules.horizontal[0];
        assert!(
            (h.from.x - 50.0).abs() <= 2.0 && (h.to.x - 499.0).abs() <= 2.0,
            "{h:?}"
        );
        assert!((h.from.y - 100.5).abs() <= 1.0);
        assert_eq!(rules.vertical.len(), 1);
        let v = rules.vertical[0];
        assert!(
            (v.from.y - 80.0).abs() <= 2.0 && (v.to.y - 159.0).abs() <= 2.0,
            "{v:?}"
        );
    }

    #[test]
    fn a_sideways_page_swaps_the_length_limits() {
        // 放倒的页：版面里矮格子的格线（48 长）在图上是横的；版面里 48 长的横杠在图上是竖的
        let mut mask = Mask::blank(400, 400);
        horizontal(&mut mask, 50, 98, 60, 2);
        vertical(&mut mask, 300, 100, 148, 2);
        let upright = find(&mask, 30.0, false);
        assert_eq!((upright.horizontal.len(), upright.vertical.len()), (0, 1));
        let sideways = find(&mask, 30.0, true);
        assert_eq!((sideways.horizontal.len(), sideways.vertical.len()), (1, 0));
    }

    #[test]
    fn follows_a_skewed_dashed_line() {
        let mut mask = Mask::blank(600, 400);
        for x in 50..550usize {
            // 歪约 2 度，线段 8 像素、空 4 像素
            if x % 12 < 8 {
                let y = 100 + (x - 50) * 35 / 1000;
                mask.set(x, y);
                mask.set(x, y + 1);
            }
        }
        let rules = find(&mask, 30.0, false);
        assert_eq!(rules.horizontal.len(), 1, "{rules:?}");
        assert!(rules.horizontal[0].to.y - rules.horizontal[0].from.y > 14.0);
    }

    #[test]
    fn a_line_crossed_by_strokes_stays_one_line() {
        let mut mask = Mask::blank(600, 400);
        horizontal(&mut mask, 20, 580, 100, 2);
        // 几个字的笔画压在线上（粗到不算线的那几列）
        for x0 in [100, 250, 400] {
            for x in x0..x0 + 8 {
                vertical(&mut mask, x, 85, 115, 1);
            }
        }
        let rules = find(&mask, 30.0, false);
        assert_eq!(rules.horizontal.len(), 1, "{rules:?}");
        assert!(rules.horizontal[0].to.x > 570.0 && rules.horizontal[0].from.x < 30.0);
    }

    #[test]
    fn strokes_inside_a_text_line_are_dropped() {
        // 一行“字”：每个 16×20 的格子里三横一竖
        let mut mask = Mask::blank(600, 100);
        for i in 0..20 {
            let x = 20 + i * 18;
            for y in [40, 48, 56] {
                horizontal(&mut mask, x, x + 16, y, 2);
            }
            vertical(&mut mask, x + 7, 40, 58, 2);
        }
        // 下面再画一条下划线
        horizontal(&mut mask, 20, 380, 65, 2);
        let mut rules = find(&mask, 30.0, false);
        assert!(rules.vertical.is_empty(), "{:?}", rules.vertical);
        let text = [(16.0, 34.0), (384.0, 34.0), (384.0, 66.0), (16.0, 66.0)]
            .map(|(x, y)| Point::new(x, y));
        rules.drop_strokes(&[text], 30.0);
        assert_eq!(rules.horizontal.len(), 1, "{:?}", rules.horizontal);
        assert!(rules.horizontal[0].from.y > 64.0, "留下的是下划线");
    }

    #[test]
    fn a_short_line_through_text_counts_only_when_both_ends_join_other_lines() {
        let line = |x0: f32, y0: f32, x1: f32, y1: f32| Rule {
            from: Point::new(x0, y0),
            to: Point::new(x1, y1),
            thickness: 2.0,
        };
        let text = |x0: f32, y0: f32, x1: f32, y1: f32| {
            [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| Point::new(x, y))
        };
        let mut rules = Rules {
            horizontal: vec![
                line(20.0, 100.0, 400.0, 100.0),
                line(20.0, 150.0, 400.0, 150.0),
            ],
            vertical: vec![
                // 表格的竖线：两头接着横线，穿过一个连着两格的框
                line(200.0, 101.0, 200.0, 149.0),
                // 上下两行字对齐的竖画连起来的：两头什么都没接
                line(100.0, 210.0, 100.0, 265.0),
                // 长的照旧
                line(300.0, 180.0, 300.0, 300.0),
            ],
        };
        let boxes = [
            text(40.0, 110.0, 380.0, 140.0),
            text(40.0, 205.0, 380.0, 235.0),
            text(40.0, 240.0, 380.0, 270.0),
        ];
        rules.drop_strokes(&boxes, 28.0);
        let xs: Vec<f32> = rules.vertical.iter().map(|r| r.from.x).collect();
        assert_eq!(xs, [200.0, 300.0]);
        assert_eq!(rules.horizontal.len(), 2);
    }

    #[test]
    fn the_mask_follows_uneven_light() {
        // 左半边暗、右半边亮，各有一条比背景暗的线
        let (w, h) = (256usize, 128usize);
        let mut data = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let background = if x < 128 { 150u8 } else { 250 };
                let value = if y == 60 { background - 80 } else { background };
                data.extend_from_slice(&[value; 3]);
            }
        }
        let mask = dark_mask(&RgbImage {
            width: w,
            height: h,
            data,
        });
        assert!(mask.get(10, 60) && mask.get(200, 60));
        assert!(!mask.get(10, 20) && !mask.get(200, 20));
    }
}
