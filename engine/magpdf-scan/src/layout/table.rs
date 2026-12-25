//! 画了线的表格：由连在一起的横线、竖线围成的格子，至少两格（版面坐标）。
//!
//! 只认画出来的线：只靠对齐排成几列的不算。没有竖线的三线表也不算（列在哪里要靠猜）。外框没画左右两边、
//! 但里面有竖线的表，左右两边按横线的两头补上。一段分隔线缺了，两边的格子就合成一个（合并单元格）。

use super::frame::{Frame, Rect};
use super::rules::Rules;
use crate::ocr::Point;

/// 版面坐标里一条正放着的线：横线是在高度 `at`、从 `from` 到 `to`；竖线是在横坐标 `at`、从上到下。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Stroke {
    pub at: f32,
    pub from: f32,
    pub to: f32,
}

/// 版面坐标里的横线、竖线。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Strokes {
    pub across: Vec<Stroke>,
    pub down: Vec<Stroke>,
}

impl Strokes {
    /// 图上找到的线换到版面坐标，按走向分横竖（放倒的页上横竖互换）。
    pub(crate) fn from_rules(rules: &Rules, frame: &Frame) -> Self {
        let mut strokes = Self::default();
        for rule in rules.horizontal.iter().chain(&rules.vertical) {
            let (a, b) = (frame.to_layout(rule.from), frame.to_layout(rule.to));
            let mean = |x: f32, y: f32| (x + y) / 2.0;
            if (b.x - a.x).abs() >= (b.y - a.y).abs() {
                strokes.across.push(Stroke {
                    at: mean(a.y, b.y),
                    from: a.x.min(b.x),
                    to: a.x.max(b.x),
                });
            } else {
                strokes.down.push(Stroke {
                    at: mean(a.x, b.x),
                    from: a.y.min(b.y),
                    to: a.y.max(b.y),
                });
            }
        }
        strokes
    }
}

/// 一个表格：列、行的分界坐标和合并以后的格子（按行、再按列排）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Grid {
    pub xs: Vec<f32>,
    pub ys: Vec<f32>,
    pub cells: Vec<GridCell>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridCell {
    pub row: usize,
    pub column: usize,
    pub row_span: usize,
    pub column_span: usize,
}

impl Grid {
    pub(crate) fn rows(&self) -> usize {
        self.ys.len() - 1
    }

    pub(crate) fn columns(&self) -> usize {
        self.xs.len() - 1
    }

    pub(crate) fn rect(&self) -> Rect {
        Rect::new(
            self.xs[0],
            self.ys[0],
            self.xs[self.columns()],
            self.ys[self.rows()],
        )
    }

    pub(crate) fn cell_rect(&self, cell: &GridCell) -> Rect {
        Rect::new(
            self.xs[cell.column],
            self.ys[cell.row],
            self.xs[cell.column + cell.column_span],
            self.ys[cell.row + cell.row_span],
        )
    }

    /// 点落在哪一格。
    pub(crate) fn cell_at(&self, p: Point) -> Option<usize> {
        self.cells
            .iter()
            .position(|c| self.cell_rect(c).contains(p))
    }
}

/// 认表格。`height` 是正文一行检测框的高。
pub(crate) fn find(strokes: &Strokes, height: f32) -> Vec<Grid> {
    let h = height.max(10.0);
    // 线的端点差这么多还算接上
    let join = (0.35 * h).max(8.0);
    // 这么近的两条线当一条（双线边框）
    let tolerance = (0.35 * h).max(6.0);
    let across = strokes.across.len();
    let mut group: Vec<usize> = (0..across + strokes.down.len()).collect();
    for (i, a) in strokes.across.iter().enumerate() {
        for (k, d) in strokes.down.iter().enumerate() {
            let meet = d.at >= a.from - join
                && d.at <= a.to + join
                && a.at >= d.from - join
                && a.at <= d.to + join;
            if meet {
                let (x, y) = (root(&mut group, i), root(&mut group, across + k));
                group[x.max(y)] = x.min(y);
            }
        }
    }
    let mut parts: Vec<(Vec<Stroke>, Vec<Stroke>)> = vec![Default::default(); group.len()];
    for (i, &stroke) in strokes.across.iter().enumerate() {
        let r = root(&mut group, i);
        parts[r].0.push(stroke);
    }
    for (k, &stroke) in strokes.down.iter().enumerate() {
        let r = root(&mut group, across + k);
        parts[r].1.push(stroke);
    }
    let mut grids: Vec<Grid> = parts
        .iter()
        .filter(|(a, d)| a.len() >= 2 && !d.is_empty())
        .filter_map(|(a, d)| grid(a, d, join, tolerance))
        .collect();
    // 套在别的表格里的不另算
    grids.sort_by(|a, b| area(&b.rect()).total_cmp(&area(&a.rect())));
    let mut kept: Vec<Grid> = Vec::new();
    for g in grids {
        if !kept.iter().any(|k| k.rect().contains(g.rect().center())) {
            kept.push(g);
        }
    }
    kept
}

fn area(r: &Rect) -> f32 {
    r.width() * r.height()
}

fn root(group: &mut [usize], mut i: usize) -> usize {
    while group[i] != i {
        group[i] = group[group[i]];
        i = group[i];
    }
    i
}

/// 排好序、相近的并成一个。
fn cluster(mut values: Vec<f32>, tolerance: f32) -> Vec<f32> {
    values.sort_by(f32::total_cmp);
    let mut out: Vec<(f32, usize, f32)> = Vec::new();
    for v in values {
        match out.last_mut() {
            Some((sum, n, last)) if v - *last <= tolerance => {
                *sum += v;
                *n += 1;
                *last = v;
            }
            _ => out.push((v, 1, v)),
        }
    }
    out.into_iter().map(|(sum, n, _)| sum / n as f32).collect()
}

/// 没画出来的外边：至少两条线的一头伸到现有分界外面同一个地方。
fn outer(values: &[f32], edge: f32, outward: f32, join: f32, tolerance: f32) -> Option<f32> {
    let mut beyond: Vec<f32> = values
        .iter()
        .copied()
        .filter(|&v| (v - edge) * outward > join)
        .collect();
    beyond.sort_by(f32::total_cmp);
    if beyond.len() < 2 {
        return None;
    }
    let middle = beyond[beyond.len() / 2];
    let agreeing = beyond
        .iter()
        .filter(|&&v| (v - middle).abs() <= 2.0 * tolerance)
        .count();
    (agreeing >= 2).then_some(middle)
}

fn grid(across: &[Stroke], down: &[Stroke], join: f32, tolerance: f32) -> Option<Grid> {
    let mut xs = cluster(down.iter().map(|d| d.at).collect(), tolerance);
    let mut ys = cluster(across.iter().map(|a| a.at).collect(), tolerance);
    let starts: Vec<f32> = across.iter().map(|a| a.from).collect();
    let ends: Vec<f32> = across.iter().map(|a| a.to).collect();
    if let Some(left) = outer(&starts, *xs.first()?, -1.0, join, tolerance) {
        xs.insert(0, left);
    }
    if let Some(right) = outer(&ends, *xs.last()?, 1.0, join, tolerance) {
        xs.push(right);
    }
    let tops: Vec<f32> = down.iter().map(|d| d.from).collect();
    let bottoms: Vec<f32> = down.iter().map(|d| d.to).collect();
    if let Some(top) = outer(&tops, *ys.first()?, -1.0, join, tolerance) {
        ys.insert(0, top);
    }
    if let Some(bottom) = outer(&bottoms, *ys.last()?, 1.0, join, tolerance) {
        ys.push(bottom);
    }
    if xs.len() < 2 || ys.len() < 2 {
        return None;
    }
    let (rows, columns) = (ys.len() - 1, xs.len() - 1);
    if rows * columns < 2 || rows * columns > 4000 {
        return None;
    }
    // 两格之间有没有线：线盖住了这段分界的大部分
    let covered = |strokes: &[Stroke], at: f32, from: f32, to: f32| {
        let mut spans: Vec<(f32, f32)> = strokes
            .iter()
            .filter(|s| (s.at - at).abs() <= tolerance)
            .map(|s| ((s.from - join).max(from), (s.to + join).min(to)))
            .filter(|&(a, b)| b > a)
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut total, mut reach) = (0.0, from);
        for (a, b) in spans {
            if b > reach {
                total += b - a.max(reach);
                reach = b;
            }
        }
        total >= 0.6 * (to - from)
    };
    let index = |r: usize, c: usize| r * columns + c;
    let mut group: Vec<usize> = (0..rows * columns).collect();
    for r in 0..rows {
        for c in 0..columns {
            if c + 1 < columns && !covered(down, xs[c + 1], ys[r], ys[r + 1]) {
                let (a, b) = (
                    root(&mut group, index(r, c)),
                    root(&mut group, index(r, c + 1)),
                );
                group[a.max(b)] = a.min(b);
            }
            if r + 1 < rows && !covered(across, ys[r + 1], xs[c], xs[c + 1]) {
                let (a, b) = (
                    root(&mut group, index(r, c)),
                    root(&mut group, index(r + 1, c)),
                );
                group[a.max(b)] = a.min(b);
            }
        }
    }
    // 合出来的必须是矩形：不是的话把外接矩形里的格子全并进来，直到不变
    let spans = loop {
        let mut spans: Vec<Option<(usize, usize, usize, usize)>> = vec![None; rows * columns];
        for r in 0..rows {
            for c in 0..columns {
                let g = root(&mut group, index(r, c));
                let span = spans[g].get_or_insert((r, c, r, c));
                *span = (span.0.min(r), span.1.min(c), span.2.max(r), span.3.max(c));
            }
        }
        let mut changed = false;
        for (g, span) in spans.iter().enumerate() {
            let Some((top, left, bottom, right)) = *span else {
                continue;
            };
            for r in top..=bottom {
                for c in left..=right {
                    let (a, b) = (root(&mut group, index(r, c)), root(&mut group, g));
                    if a != b {
                        group[a.max(b)] = a.min(b);
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break spans;
        }
    };
    let mut cells: Vec<GridCell> = spans
        .into_iter()
        .flatten()
        .map(|(top, left, bottom, right)| GridCell {
            row: top,
            column: left,
            row_span: bottom - top + 1,
            column_span: right - left + 1,
        })
        .collect();
    cells.sort_by_key(|c| (c.row, c.column));
    (cells.len() >= 2).then_some(Grid { xs, ys, cells })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn across(at: f32, from: f32, to: f32) -> Stroke {
        Stroke { at, from, to }
    }

    fn cells(g: &Grid) -> Vec<(usize, usize, usize, usize)> {
        g.cells
            .iter()
            .map(|c| (c.row, c.column, c.row_span, c.column_span))
            .collect()
    }

    #[test]
    fn a_grid_with_merged_cells() {
        // 2 行 3 列；第一行左两格合并（少一段竖线），右列跨两行（少一段横线）
        let strokes = Strokes {
            across: vec![
                across(100.0, 100.0, 700.0),
                across(160.0, 100.0, 500.0),
                across(220.0, 100.0, 700.0),
            ],
            down: vec![
                across(100.0, 100.0, 220.0),
                across(300.0, 160.0, 220.0),
                across(500.0, 100.0, 220.0),
                across(700.0, 100.0, 220.0),
            ],
        };
        let found = find(&strokes, 30.0);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].rows(), found[0].columns()), (2, 3));
        assert_eq!(
            cells(&found[0]),
            [(0, 0, 1, 2), (0, 2, 2, 1), (1, 0, 1, 1), (1, 1, 1, 1)]
        );
    }

    #[test]
    fn missing_side_borders_are_filled_in_from_the_horizontal_lines() {
        let strokes = Strokes {
            across: vec![
                across(100.0, 100.0, 700.0),
                across(160.0, 100.0, 700.0),
                across(220.0, 100.0, 700.0),
            ],
            down: vec![across(400.0, 100.0, 220.0)],
        };
        let found = find(&strokes, 30.0);
        assert_eq!((found[0].rows(), found[0].columns()), (2, 2));
        assert_eq!(found[0].rect(), Rect::new(100.0, 100.0, 700.0, 220.0));
    }

    #[test]
    fn single_boxes_and_three_line_tables_are_not_tables() {
        let boxed = Strokes {
            across: vec![across(100.0, 100.0, 400.0), across(200.0, 100.0, 400.0)],
            down: vec![across(100.0, 100.0, 200.0), across(400.0, 100.0, 200.0)],
        };
        assert!(find(&boxed, 30.0).is_empty());
        let three_lines = Strokes {
            across: vec![
                across(100.0, 100.0, 700.0),
                across(140.0, 100.0, 700.0),
                across(400.0, 100.0, 700.0),
            ],
            down: Vec::new(),
        };
        assert!(find(&three_lines, 30.0).is_empty());
    }

    #[test]
    fn two_cells_side_by_side() {
        let strokes = Strokes {
            across: vec![across(100.0, 100.0, 400.0), across(160.0, 100.0, 400.0)],
            down: vec![
                across(100.0, 100.0, 160.0),
                across(250.0, 100.0, 160.0),
                across(400.0, 100.0, 160.0),
            ],
        };
        let found = find(&strokes, 30.0);
        assert_eq!(cells(&found[0]), [(0, 0, 1, 1), (0, 1, 1, 1)]);
        assert_eq!(found[0].cell_at(Point::new(300.0, 130.0)), Some(1));
        assert_eq!(found[0].cell_at(Point::new(600.0, 130.0)), None);
    }

    #[test]
    fn rules_turn_with_a_sideways_page() {
        use super::super::rules::Rule;
        let rules = Rules {
            horizontal: Vec::new(),
            vertical: vec![Rule {
                from: Point::new(50.0, 10.0),
                to: Point::new(50.0, 90.0),
                thickness: 2.0,
            }],
        };
        // 顺时针转 90° 才正：图上的竖线在版面里是横线
        let strokes = Strokes::from_rules(&rules, &Frame::new(200, 100, 90, 0.0));
        assert_eq!(strokes.across, [across(50.0, 10.0, 90.0)]);
        assert!(strokes.down.is_empty());
    }
}
