//! 版面分析（方案 6.2 第 3 步）：把识别出的行接成段落，按画出来的表格线认表格，按颜色和形状认印章。
//!
//! 坐标都是识别时那张位图的像素（x 向右、y 向下），四点框按读的方向排，和 [`crate::ocr::OcrLine::quad`] 一样。

mod frame;
mod paragraph;
pub(crate) mod rules;
pub(crate) mod stamp;
mod table;

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use self::frame::{Frame, Rect};
use self::paragraph::{Column, Item};
use self::rules::Rules;
use self::stamp::Seal;
use self::table::{Grid, Strokes};
use crate::ocr::det::DetBox;
use crate::ocr::geometry::quad_sides;
use crate::ocr::image::RgbImage;
use crate::ocr::{OcrLine, Quad};

/// 正文一行检测框的高（像素）：各框短边的中位数；没有框时按图的长边估。
pub(crate) fn text_height(boxes: &[DetBox], long_side: usize) -> f32 {
    let mut sides: Vec<f32> = boxes
        .iter()
        .map(|b| {
            let (w, h) = quad_sides(&b.quad);
            w.min(h)
        })
        .collect();
    if sides.is_empty() {
        return long_side as f32 / 80.0;
    }
    sides.sort_by(f32::total_cmp);
    sides[sides.len() / 2]
}

/// 一页的版面。每一行恰好在一个段落、一个格子或者一个印章里（[`PageLayout::covers`]）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PageLayout {
    /// 段落和表格，按读的先后。
    pub blocks: Vec<Block>,
    /// 印章，从上到下。
    pub stamps: Vec<Stamp>,
}

/// 版面分析最多花这么久（正常一页几十毫秒）。
const BUDGET: Duration = Duration::from_secs(2);

/// 跑版面分析里的一步；出错就记一条日志、给 `None`，不让它拖垮整页识别。
pub(crate) fn guarded<T>(step: &str, run: impl FnOnce() -> T) -> Option<T> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    if result.is_err() {
        tracing::warn!(step, "版面分析出错");
    }
    result.ok()
}

/// 识别之前在图上找到的章和画出来的横线、竖线。
#[derive(Default)]
pub(crate) struct PageScan {
    pub seals: Vec<Seal>,
    pub rules: Rules,
}

/// 找章和表格线。`boxes` 是检测框：笔画长得像线的不算。`sideways`：页面放倒了，字行在图上竖着走。
pub(crate) fn scan(image: &RgbImage, boxes: &[Quad], text_height: f32, sideways: bool) -> PageScan {
    let mut dark = rules::dark_mask(image);
    let seals = stamp::find(image, 0.0);
    // 章的圈和边不算表格线
    stamp::erase(&mut dark, image, &seals);
    let mut rules = rules::find(&dark, text_height, sideways);
    rules.drop_strokes(boxes, text_height);
    PageScan { seals, rules }
}

/// 版面分析要用的、识别之前在图上找到的东西。
pub(crate) struct PageMarks<'a> {
    pub image: &'a RgbImage,
    pub rules: &'a Rules,
    pub seals: &'a [Seal],
    /// 整页要顺时针转多少度才正（0、90、180、270）。
    pub turn: u16,
}

/// 按识别出的行分析版面：印章、表格、段落，按读的先后排好。上下左右都按扶正、拉直以后的样子算。
/// 超过 [`BUDGET`] 时放弃，给 `None`。
pub(crate) fn analyze(marks: &PageMarks<'_>, lines: &[OcrLine]) -> Option<PageLayout> {
    let started = Instant::now();
    let turned = Frame::new(marks.image.width, marks.image.height, marks.turn, 0.0);
    let frame = Frame::new(
        marks.image.width,
        marks.image.height,
        marks.turn,
        skew_of(&turned, lines),
    );
    let rects: Vec<Rect> = lines.iter().map(|l| frame.bounds(&l.quad)).collect();
    let height = median(rects.iter().map(Rect::height))
        .unwrap_or_else(|| marks.image.width.max(marks.image.height) as f32 / 80.0);
    let strokes = Strokes::from_rules(marks.rules, &frame);

    // 章里的字归章
    let mut stamp_lines = vec![Vec::new(); marks.seals.len()];
    let mut stamped = vec![false; lines.len()];
    for (i, line) in lines.iter().enumerate() {
        if let Some(k) = stamp::stamped_by(marks.image, marks.seals, &line.quad) {
            stamp_lines[k].push(i);
            stamped[i] = true;
        }
    }

    // 表格里的行归格子
    let grids: Vec<Grid> = table::find(&strokes, height)
        .into_iter()
        .filter(|g| {
            rects
                .iter()
                .zip(&stamped)
                .any(|(r, &s)| !s && g.rect().contains(r.center()))
        })
        .collect();
    let mut cells: Vec<Vec<Vec<usize>>> = grids
        .iter()
        .map(|g| vec![Vec::new(); g.cells.len()])
        .collect();
    let mut in_table = vec![false; lines.len()];
    for (i, rect) in rects.iter().enumerate().filter(|&(i, _)| !stamped[i]) {
        let found = grids
            .iter()
            .enumerate()
            .find_map(|(t, g)| g.cell_at(rect.center()).map(|c| (t, c)));
        if let Some((t, c)) = found {
            cells[t][c].push(i);
            in_table[i] = true;
        }
    }

    if started.elapsed() > BUDGET {
        tracing::warn!("版面分析超时");
        return None;
    }

    // 页面上的其他行和表格一起排先后、接段
    let free: Vec<usize> = (0..lines.len())
        .filter(|&i| !stamped[i] && !in_table[i])
        .collect();
    let mut items: Vec<Item<'_>> = free.iter().map(|&i| item(&lines[i], rects[i])).collect();
    items.extend(grids.iter().map(|g| Item {
        rect: g.rect(),
        text: None,
        first_word: 0.0,
        em: None,
    }));
    let page = items
        .iter()
        .map(|i| i.rect)
        .reduce(|a, b| a.union(&b))
        .unwrap_or_default();
    let mut blocks = Vec::new();
    for group in paragraph::order(&items, height) {
        let column = Column::of(&items, &group, page.width());
        let chains = paragraph::paragraphs(&items, &group.items, column, &strokes.across);
        let mut chains = chains.into_iter().peekable();
        for &k in &group.items {
            if let Some(t) = k.checked_sub(free.len()) {
                blocks.push(table_block(
                    &grids[t], &cells[t], lines, &rects, &strokes, &frame, height,
                ));
            } else if chains.peek().is_some_and(|c| c[0] == k) {
                let chain = chains.next().unwrap_or_default();
                let members: Vec<usize> = chain.iter().map(|&c| free[c]).collect();
                blocks.push(Block::Paragraph {
                    text: joined(lines, &members),
                    lines: members,
                });
            }
        }
    }

    let mut stamps: Vec<(f32, Stamp)> = marks
        .seals
        .iter()
        .zip(stamp_lines)
        .map(|(seal, mut members)| {
            members.sort_by(|&a, &b| rects[a].center().y.total_cmp(&rects[b].center().y));
            (
                frame.to_layout(seal.center).y,
                Stamp {
                    quad: seal.quad,
                    shape: seal.shape,
                    ink: seal.ink,
                    lines: members,
                },
            )
        })
        .collect();
    stamps.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(PageLayout {
        blocks,
        stamps: stamps.into_iter().map(|(_, s)| s).collect(),
    })
}

/// 扶正以后还歪多少度：长行的角度取中位数。
fn skew_of(turned: &Frame, lines: &[OcrLine]) -> f32 {
    let angles = lines.iter().filter_map(|line| {
        let (width, height) = quad_sides(&line.quad);
        if width.max(height) < 5.0 * width.min(height) {
            return None;
        }
        let (a, b) = (turned.turned(line.quad[0]), turned.turned(line.quad[1]));
        let angle = (b.y - a.y).atan2(b.x - a.x).to_degrees();
        (angle.abs() <= 15.0).then_some(angle)
    });
    median(angles).unwrap_or(0.0)
}

fn median(values: impl Iterator<Item = f32>) -> Option<f32> {
    let mut all: Vec<f32> = values.collect();
    all.sort_by(f32::total_cmp);
    all.get(all.len() / 2).copied()
}

/// 一行在版面里的样子。开头那个词有多宽按字的位置算。
fn item<'a>(line: &'a OcrLine, rect: Rect) -> Item<'a> {
    let chars: Vec<char> = line.text.chars().collect();
    let count = match chars.first() {
        Some(&c) if crate::ocr::positions::is_wide(c) => 2,
        _ => chars.iter().take_while(|c| !c.is_whitespace()).count(),
    }
    .clamp(1, chars.len().max(1));
    let width = match (line.chars.first(), line.chars.get(count - 1)) {
        (Some(a), Some(b)) => (b[1] - a[0]) * rect.width(),
        _ => count as f32 * 0.8 * rect.height(),
    };
    Item {
        rect,
        text: Some(&line.text),
        first_word: width,
        em: cjk_advance(&chars, &line.chars, rect),
    }
}

/// 相邻两个汉字中心距的中位数（像素）；不到三对时没有。
fn cjk_advance(text: &[char], spans: &[[f32; 2]], rect: Rect) -> Option<f32> {
    let ideograph = |c: char| matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}');
    if spans.len() != text.len() || rect.width() < rect.height() {
        return None;
    }
    let mut steps: Vec<f32> = text
        .windows(2)
        .zip(spans.windows(2))
        .filter(|(c, _)| ideograph(c[0]) && ideograph(c[1]))
        .map(|(_, s)| (s[1][0] + s[1][1] - s[0][0] - s[0][1]) / 2.0 * rect.width())
        .collect();
    if steps.len() < 3 {
        return None;
    }
    steps.sort_by(f32::total_cmp);
    Some(steps[steps.len() / 2])
}

/// 几行接成的文字。
fn joined(lines: &[OcrLine], members: &[usize]) -> String {
    let mut text = String::new();
    for &i in members {
        paragraph::join_text(&mut text, &lines[i].text);
    }
    text
}

fn table_block(
    grid: &Grid,
    cells: &[Vec<usize>],
    lines: &[OcrLine],
    rects: &[Rect],
    strokes: &Strokes,
    frame: &Frame,
    height: f32,
) -> Block {
    let cells = grid
        .cells
        .iter()
        .zip(cells)
        .map(|(cell, members)| {
            let area = grid.cell_rect(cell);
            let items: Vec<Item<'_>> = members.iter().map(|&i| item(&lines[i], rects[i])).collect();
            let mut ordered_lines = Vec::new();
            let mut texts = Vec::new();
            for group in paragraph::order(&items, height) {
                // 格子里的行以格子为栏
                let column = Column {
                    left: area.left,
                    right: area.right,
                    ..Column::of(&items, &group, area.width())
                };
                for chain in paragraph::paragraphs(&items, &group.items, column, &strokes.across) {
                    let chain: Vec<usize> = chain.iter().map(|&c| members[c]).collect();
                    texts.push(joined(lines, &chain));
                    ordered_lines.extend(chain);
                }
            }
            Cell {
                row: cell.row,
                column: cell.column,
                row_span: cell.row_span,
                column_span: cell.column_span,
                quad: frame.rect_to_image(area),
                lines: ordered_lines,
                text: texts.join("\n"),
            }
        })
        .collect();
    Block::Table(Table {
        quad: frame.rect_to_image(grid.rect()),
        rows: grid.rows(),
        columns: grid.columns(),
        cells,
    })
}

/// 版面上的一块。行都用它在识别结果里的下标表示。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Block {
    /// 一段文字：一行，或者接着读的几行。`text` 是接成一段的文字。
    Paragraph {
        lines: Vec<usize>,
        text: String,
    },
    Table(Table),
}

/// 画了表格线的表格。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Table {
    /// 外框。
    pub quad: Quad,
    pub rows: usize,
    pub columns: usize,
    /// 按行、再按列排；合并的格子只出现一次，占的位置不重叠，合起来正好铺满 `rows` × `columns`。
    pub cells: Vec<Cell>,
}

/// 表格里的一格。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    /// 左上角在第几行、第几列，从 0 起。
    pub row: usize,
    pub column: usize,
    /// 占几行、几列，至少是 1。
    pub row_span: usize,
    pub column_span: usize,
    pub quad: Quad,
    /// 这一格里的行，按读的先后。
    pub lines: Vec<usize>,
    /// 这一格的文字，几段之间换行。
    pub text: String,
}

/// 印章的形状。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StampShape {
    Round,
    Oval,
    Rectangle,
}

/// 印泥的颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StampInk {
    Red,
    Blue,
}

/// 页面上盖着的一个印章。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stamp {
    /// 包住印章的框。
    pub quad: Quad,
    pub shape: StampShape,
    pub ink: StampInk,
    /// 印章里的字（用印泥盖上去的行）。被印章压住的正文不算，它们在段落、表格里。
    pub lines: Vec<usize>,
}

impl PageLayout {
    /// 每一行单独成一段：还没有分析版面、或者分析不出来时用它。
    pub fn plain(lines: &[OcrLine]) -> Self {
        Self {
            blocks: lines
                .iter()
                .enumerate()
                .map(|(i, line)| Block::Paragraph {
                    lines: vec![i],
                    text: line.text.trim().to_owned(),
                })
                .collect(),
            stamps: Vec::new(),
        }
    }

    /// `count` 行是不是每一行都恰好出现一次。
    pub fn covers(&self, count: usize) -> bool {
        let mut seen = vec![false; count];
        let blocks = self.blocks.iter().flat_map(|block| match block {
            Block::Paragraph { lines, .. } => lines.clone(),
            Block::Table(table) => table.cells.iter().flat_map(|c| c.lines.clone()).collect(),
        });
        let stamps = self.stamps.iter().flat_map(|stamp| stamp.lines.clone());
        for line in blocks.chain(stamps) {
            match seen.get_mut(line) {
                Some(slot) if !*slot => *slot = true,
                _ => return false,
            }
        }
        seen.into_iter().all(|slot| slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::Point;

    fn paragraph(lines: &[usize]) -> Block {
        Block::Paragraph {
            lines: lines.to_vec(),
            text: String::new(),
        }
    }

    #[test]
    fn every_line_belongs_to_exactly_one_place() {
        let layout = |blocks: Vec<Block>| PageLayout {
            blocks,
            stamps: Vec::new(),
        };
        assert!(layout(vec![paragraph(&[1, 0]), paragraph(&[2])]).covers(3));
        assert!(!layout(vec![paragraph(&[0, 1])]).covers(3), "漏了一行");
        assert!(
            !layout(vec![paragraph(&[0, 1]), paragraph(&[1])]).covers(2),
            "一行出现两次"
        );
        assert!(!layout(vec![paragraph(&[0, 5])]).covers(1), "没有这一行");
    }

    fn fill(image: &mut RgbImage, rect: (usize, usize, usize, usize), color: [u8; 3]) {
        let (x0, y0, x1, y1) = rect;
        for y in y0..y1.min(image.height) {
            for x in x0..x1.min(image.width) {
                let at = (y * image.width + x) * 3;
                image.data[at..at + 3].copy_from_slice(&color);
            }
        }
    }

    fn line(left: f32, top: f32, right: f32, bottom: f32, text: &str) -> OcrLine {
        OcrLine {
            quad: [
                Point::new(left, top),
                Point::new(right, top),
                Point::new(right, bottom),
                Point::new(left, bottom),
            ],
            text: text.to_owned(),
            confidence: 0.99,
            low_confidence: false,
            char_confidences: Vec::new(),
            chars: Vec::new(),
            det_score: 0.9,
            rotated_180: false,
            vertical: false,
            recheck: None,
        }
    }

    /// 一页：标题、两行的一段、两行两列的表、一个红圆章（里面一行字）。
    fn contract() -> (RgbImage, Vec<OcrLine>) {
        let (width, height) = (1000, 1000);
        let mut image = RgbImage {
            width,
            height,
            data: vec![255; width * height * 3],
        };
        let black = [20, 20, 20];
        let red = [200, 30, 40];
        for y in [500, 560, 620] {
            fill(&mut image, (100, y, 902, y + 2), black);
        }
        for x in [100, 500, 900] {
            fill(&mut image, (x, 500, x + 2, 622), black);
        }
        // 圆环：外半径 90、宽 7
        let (cx, cy) = (750.0_f32, 800.0_f32);
        for y in 700..900 {
            for x in 650..850 {
                let r = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                if (83.0..90.0).contains(&r) {
                    fill(&mut image, (x, y, x + 1, y + 1), red);
                }
            }
        }
        let lines = vec![
            line(380.0, 70.0, 620.0, 100.0, "SALES CONTRACT"),
            line(
                100.0,
                200.0,
                900.0,
                230.0,
                "The goods shall be shipped before the end of",
            ),
            line(100.0, 245.0, 420.0, 275.0, "next month by sea."),
            line(110.0, 515.0, 300.0, 545.0, "Item"),
            line(510.0, 515.0, 700.0, 545.0, "Quantity"),
            line(110.0, 575.0, 300.0, 605.0, "Steel pipe"),
            line(510.0, 575.0, 700.0, 605.0, "20 MT"),
            line(712.0, 820.0, 788.0, 840.0, "SEAL"),
        ];
        // 每一行画几个黑块当字（章里那行是红的）
        for (i, l) in lines.iter().enumerate() {
            let color = if i == 7 { red } else { black };
            let mut x = l.quad[0].x as usize + 2;
            while x + 10 < l.quad[1].x as usize {
                let (top, bottom) = (l.quad[0].y as usize + 6, l.quad[2].y as usize - 6);
                fill(&mut image, (x, top, x + 8, bottom), color);
                x += 14;
            }
        }
        (image, lines)
    }

    fn run(image: &RgbImage, lines: &[OcrLine], turn: u16) -> PageLayout {
        let quads: Vec<Quad> = lines.iter().map(|l| l.quad).collect();
        let found = scan(image, &quads, 30.0, false);
        let marks = PageMarks {
            image,
            rules: &found.rules,
            seals: &found.seals,
            turn,
        };
        analyze(&marks, lines).unwrap()
    }

    fn check(layout: &PageLayout, lines: usize) {
        assert!(layout.covers(lines));
        let texts: Vec<String> = layout
            .blocks
            .iter()
            .map(|block| match block {
                Block::Paragraph { text, .. } => text.clone(),
                Block::Table(t) => {
                    assert_eq!((t.rows, t.columns), (2, 2));
                    let cells: Vec<&str> = t.cells.iter().map(|c| c.text.as_str()).collect();
                    cells.join("|")
                }
            })
            .collect();
        assert_eq!(
            texts,
            [
                "SALES CONTRACT",
                "The goods shall be shipped before the end of next month by sea.",
                "Item|Quantity|Steel pipe|20 MT",
            ]
        );
        let [stamp] = layout.stamps.as_slice() else {
            panic!("印章 {:?}", layout.stamps);
        };
        assert_eq!((stamp.shape, stamp.ink), (StampShape::Round, StampInk::Red));
        assert_eq!(stamp.lines, [7]);
    }

    #[test]
    fn a_drawn_contract_comes_out_as_title_paragraph_table_and_stamp() {
        let (image, lines) = contract();
        check(&run(&image, &lines, 0), lines.len());
    }

    #[test]
    fn a_page_turned_upside_down_reads_the_same() {
        let (image, mut lines) = contract();
        let (width, height) = (image.width, image.height);
        let data = image
            .data
            .as_chunks::<3>()
            .0
            .iter()
            .rev()
            .flatten()
            .copied()
            .collect();
        let turned = RgbImage {
            width,
            height,
            data,
        };
        for l in &mut lines {
            l.quad = l
                .quad
                .map(|p| Point::new(width as f32 - p.x, height as f32 - p.y));
        }
        check(&run(&turned, &lines, 180), lines.len());
    }
}
