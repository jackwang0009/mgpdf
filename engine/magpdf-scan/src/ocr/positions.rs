//! 一行里每个字在哪（扫描件识别的后半部分，V09 第 13 节）。
//!
//! 识别模型按时间步出结果，一步对应行图上固定宽的一条，一个字认出来的那几步的中间就是它的大概位置
//! （[`RecResult::char_centers`](super::rec::RecResult::char_centers)）。这里再按字的种类给宽度、拿行图上的
//! 墨迹对一对字与字之间的空白和两头，得出 [`OcrLine::chars`](super::OcrLine::chars) 要的区间。
//!
//! 坐标都先按行图的像素算，最后换成占行图宽度的比例（行图的左右就是四点框的行首、行尾两条边）。

use super::image::{RgbImage, luma};

/// 灰度极差比这小的行图认为没有墨迹。
const MIN_CONTRAST: u8 = 48;
/// 墨点要比背景暗这么多。
const BELOW_BACKGROUND: u8 = 40;
/// 一行像素里墨点超过这个比例的是横贯整行的线（下划线、表格线），不算字。
const RULE_ROW: f32 = 0.8;
/// 只有宽是高的这么多倍以上的行图才去横线：短行里的“一”字本身就横贯整张图。
const RULE_MIN_ASPECT: f32 = 3.0;

/// 一张行图上的墨迹。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LineInk {
    /// 每一列里有多少个墨点（去掉横线、表格竖线以后）。
    columns: Vec<u16>,
    /// 墨迹从哪一行到哪一行（不含），去掉横线、竖线以后；没有墨迹时是 0 到 0。
    top: usize,
    bottom: usize,
    /// 行图的高（检测框的厚度）。
    rows: usize,
}

impl LineInk {
    /// `rules` 是穿过这一行的表格竖线：在行上的位置和半宽（都是占行宽的比例），那几列不算墨迹。
    pub(crate) fn new(crop: &RgbImage, rules: &[(f32, f32)]) -> Self {
        let (w, h) = (crop.width, crop.height);
        let gray: Vec<u8> = crop
            .data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| luma(*p))
            .collect();
        let dark = dark_mask(&gray);
        // 横线：整行几乎都是墨
        let rule_row: Vec<bool> = (0..h)
            .map(|y| {
                w as f32 >= RULE_MIN_ASPECT * h as f32
                    && dark[y * w..(y + 1) * w].iter().filter(|&&d| d).count() as f32
                        > RULE_ROW * w as f32
            })
            .collect();
        let mut ruled = vec![false; w];
        for &(at, half) in rules {
            let from = ((at - half) * w as f32).floor().max(0.0) as usize;
            let to = (((at + half) * w as f32).ceil().max(0.0) as usize).min(w);
            ruled[from.min(to)..to].fill(true);
        }
        let mut columns = vec![0u16; w];
        for y in (0..h).filter(|&y| !rule_row[y]) {
            for (x, count) in columns.iter_mut().enumerate() {
                if dark[y * w + x] {
                    *count = count.saturating_add(1);
                }
            }
        }
        for (count, &rule) in columns.iter_mut().zip(&ruled) {
            if rule {
                *count = 0;
            }
        }
        let inked = |y: usize| !rule_row[y] && (0..w).any(|x| !ruled[x] && dark[y * w + x]);
        let top = (0..h).find(|&y| inked(y)).unwrap_or(0);
        let bottom = (0..h).rev().find(|&y| inked(y)).map_or(0, |y| y + 1);
        Self {
            columns,
            top,
            bottom,
            rows: h,
        }
    }

    pub(crate) fn width(&self) -> usize {
        self.columns.len()
    }

    /// 墨迹的高（像素）。没有墨迹是 0。
    pub(crate) fn height(&self) -> f32 {
        self.bottom.saturating_sub(self.top) as f32
    }

    /// 一个字大约多高（像素）：墨迹的高，至少是行图高的七成。全是大写字母、数字的行墨迹只有字号的一半多，
    /// 拿它当字高，等宽字体里一个空格就超过一个半字高了。
    pub(crate) fn char_height(&self) -> f32 {
        let rows = self.rows as f32;
        self.height().max(0.7 * rows).min(rows)
    }

    /// `[from, to)` 里有墨点的列数。
    pub(crate) fn inked(&self, from: usize, to: usize) -> usize {
        let to = to.min(self.columns.len());
        self.columns[from.min(to)..to]
            .iter()
            .filter(|&&c| c > 0)
            .count()
    }

    /// 墨迹最左一列和最右一列的右边（不含）。
    pub(crate) fn extent(&self) -> Option<(usize, usize)> {
        let first = self.columns.iter().position(|&c| c > 0)?;
        let last = self.columns.iter().rposition(|&c| c > 0)?;
        Some((first, last + 1))
    }

    /// `[from, to)` 里的空白段（没有墨点的连续列），每段是 `(起, 止)`（不含止）。
    pub(crate) fn blanks(&self, from: usize, to: usize) -> impl Iterator<Item = (usize, usize)> {
        let to = to.min(self.columns.len());
        let mut x = from.min(to);
        std::iter::from_fn(move || {
            while x < to && self.columns[x] > 0 {
                x += 1;
            }
            if x >= to {
                return None;
            }
            let start = x;
            while x < to && self.columns[x] == 0 {
                x += 1;
            }
            Some((start, x))
        })
    }
}

/// 墨点：比大津阈值暗、而且比背景暗一截。反白的行（深底浅字）反过来算。
fn dark_mask(gray: &[u8]) -> Vec<bool> {
    let mut histogram = [0usize; 256];
    for &v in gray {
        histogram[usize::from(v)] += 1;
    }
    let low = histogram.iter().position(|&n| n > 0).unwrap_or(0) as u8;
    let high = histogram.iter().rposition(|&n| n > 0).unwrap_or(0) as u8;
    if high.saturating_sub(low) < MIN_CONTRAST {
        return vec![false; gray.len()];
    }
    let threshold = super::orientation::otsu(gray);
    let below: usize = histogram[..=usize::from(threshold)].iter().sum();
    if below * 2 > gray.len() {
        // 反白：浅的是字
        return gray.iter().map(|&v| v > threshold).collect();
    }
    let background = percentile(&histogram, gray.len(), 0.9);
    let limit = threshold.min(background.saturating_sub(BELOW_BACKGROUND));
    gray.iter().map(|&v| v <= limit).collect()
}

fn percentile(histogram: &[usize; 256], total: usize, at: f32) -> u8 {
    let target = (total as f32 * at) as usize;
    let mut seen = 0;
    for (v, &n) in histogram.iter().enumerate() {
        seen += n;
        if seen > target {
            return v as u8;
        }
    }
    u8::MAX
}

/// 全角的、汉字假名之类：一个字占一个字宽。
pub(crate) fn is_wide(c: char) -> bool {
    matches!(c,
        '\u{1100}'..='\u{115F}'
        | '\u{2E80}'..='\u{303F}'
        | '\u{3041}'..='\u{33FF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{A000}'..='\u{A4CF}'
        | '\u{AC00}'..='\u{D7A3}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FE30}'..='\u{FE4F}'
        | '\u{FF00}'..='\u{FF60}'
        | '\u{FFE0}'..='\u{FFE6}'
        | '\u{20000}'..='\u{3FFFD}')
}

/// 一个字大概占几个字宽（相对于字号）。只用来分宽窄，不求准。
pub(crate) fn em_width(c: char) -> f32 {
    match c {
        ' ' | '\u{00A0}' => 0.3,
        c if is_wide(c) => 1.0,
        '“' | '”' | '‘' | '’' | '…' | '—' => 0.6,
        'i' | 'l' | 'j' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.27,
        'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '{' | '}' | '`' => 0.35,
        '-' | '"' | '/' | '\\' | '*' => 0.42,
        'm' | 'w' | 'M' | 'W' | '%' | '@' => 0.82,
        'a'..='z' => 0.5,
        'A'..='Z' | '&' => 0.65,
        _ => 0.55,
    }
}

/// 字与字之间的边界离估计的位置这么远（字号）以内有空白，就挪到空白上。
const SNAP: f32 = 0.3;
/// 相邻两个字的中心距离不到两个半宽之和的这么多倍，认为是挨着的（中间没有另外的空当）。
const CONTIGUOUS: f32 = 1.35;

/// 每个字的区间（占行图宽度的比例），从小到大、不重叠。`centers` 是识别给的每个字的位置（比例），
/// 和 `text.chars()` 对不上时给空的。
pub(crate) fn intervals(text: &str, centers: &[f32], ink: &LineInk) -> Vec<[f32; 2]> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() != centers.len() || chars.is_empty() || ink.width() == 0 {
        return Vec::new();
    }
    let width = ink.width() as f32;
    let centers: Vec<f32> = centers.iter().map(|c| c.clamp(0.0, 1.0) * width).collect();
    let solid: Vec<usize> = (0..chars.len())
        .filter(|&i| !chars[i].is_whitespace())
        .collect();
    let em = em_size(&chars, &centers, &solid, ink);
    let half = |i: usize| em * em_width(chars[i]) / 2.0;
    let mut spans: Vec<[f32; 2]> = (0..chars.len())
        .map(|i| [centers[i] - half(i), centers[i] + half(i)])
        .collect();

    // 两头对到墨迹的两头
    if let (Some(&first), Some(&last), Some((start, end))) =
        (solid.first(), solid.last(), ink.extent())
    {
        let (start, end) = (start as f32, end as f32);
        if start < centers[first] && start > centers[first] - 3.0 * half(first) {
            spans[first][0] = start;
        }
        if end > centers[last] && end < centers[last] + 3.0 * half(last) {
            spans[last][1] = end;
        }
    }

    // 相邻两个字的边界：挨着的取一个边界，中间隔着空格的各收到空白两边
    for pair in solid.windows(2) {
        let (i, j) = (pair[0], pair[1]);
        let (ci, cj) = (centers[i], centers[j].max(centers[i]));
        let spaced = j > i + 1;
        let weighted = ci + (cj - ci) * half(i) / (half(i) + half(j)).max(f32::EPSILON);
        if spaced {
            // 中间有空格：最宽的那段空白就是它
            let gap = ink
                .blanks(ci as usize, cj.ceil() as usize)
                .max_by_key(|&(a, b)| b - a)
                .filter(|&(a, b)| b - a > 1 && a > ci as usize && b < cj.ceil() as usize);
            if let Some((a, b)) = gap {
                spans[i][1] = a as f32;
                spans[j][0] = b as f32;
                continue;
            }
        } else if cj - ci <= CONTIGUOUS * (half(i) + half(j)) {
            let reach = SNAP * em;
            let from = (weighted - reach).max(ci) as usize;
            let to = (weighted + reach).min(cj).ceil() as usize;
            let boundary = ink
                .blanks(from, to)
                .map(|(a, b)| (a + b) as f32 / 2.0)
                .min_by(|x, y| (x - weighted).abs().total_cmp(&(y - weighted).abs()))
                .unwrap_or(weighted);
            spans[i][1] = boundary;
            spans[j][0] = boundary;
            continue;
        }
        if spans[i][1] > spans[j][0] {
            spans[i][1] = weighted;
            spans[j][0] = weighted;
        }
    }

    // 空格占左右两个字之间的空当，几个空格平分
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        let end = (i..chars.len())
            .find(|&k| !chars[k].is_whitespace())
            .unwrap_or(chars.len());
        let left = i.checked_sub(1).map_or(0.0, |k| spans[k][1]);
        let right = spans.get(end).map_or(width, |s| s[0]).max(left);
        let step = (right - left) / (end - i) as f32;
        for (k, span) in spans[i..end].iter_mut().enumerate() {
            *span = [left + step * k as f32, left + step * (k + 1) as f32];
        }
        i = end;
    }
    to_fractions(&spans, width)
}

/// 字号（像素）：相邻两个字的中心距离除以两个字宽的平均，取中位数；只有一个字时按墨迹的高。
fn em_size(chars: &[char], centers: &[f32], solid: &[usize], ink: &LineInk) -> f32 {
    let height = ink.char_height().max(1.0);
    let mut ratios: Vec<f32> = solid
        .windows(2)
        .filter(|p| p[1] == p[0] + 1)
        .map(|p| {
            let (i, j) = (p[0], p[1]);
            (centers[j] - centers[i]) / ((em_width(chars[i]) + em_width(chars[j])) / 2.0)
        })
        .collect();
    if ratios.is_empty() {
        return height;
    }
    ratios.sort_by(f32::total_cmp);
    ratios[ratios.len() / 2].clamp(0.7 * height, 1.6 * height)
}

/// 换成比例，并保证从小到大、不重叠。
fn to_fractions(spans: &[[f32; 2]], width: f32) -> Vec<[f32; 2]> {
    let mut previous = 0.0f32;
    spans
        .iter()
        .map(|&[a, b]| {
            let start = (a / width).clamp(previous, 1.0);
            let end = (b / width).clamp(start, 1.0);
            previous = end;
            [start, end]
        })
        .collect()
}

/// 四点框换了起点以后（[`oriented`](super::orientation::oriented)，转了 `quarters` 个直角），每个字的区间跟着换。
///
/// 只用在一两个字的行上：掉头的照镜像；横竖换过来的没有原来的位置可用，按字数平分。
pub(crate) fn turned(chars: &[[f32; 2]], quarters: usize) -> Vec<[f32; 2]> {
    match quarters % 4 {
        0 => chars.to_vec(),
        2 => chars
            .iter()
            .rev()
            .map(|&[a, b]| [1.0 - b, 1.0 - a])
            .collect(),
        _ => {
            let n = chars.len();
            (0..n)
                .map(|i| [i as f32 / n as f32, (i + 1) as f32 / n as f32])
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 白底上按给定的列段画黑块（高 8..24），行图高 32。
    pub(crate) fn blocks(width: usize, spans: &[(usize, usize)]) -> RgbImage {
        let height = 32;
        let mut data = vec![255u8; width * height * 3];
        for &(from, to) in spans {
            for y in 8..24 {
                for x in from..to {
                    data[(y * width + x) * 3..(y * width + x) * 3 + 3].fill(0);
                }
            }
        }
        RgbImage {
            width,
            height,
            data,
        }
    }

    fn assert_valid(chars: &[[f32; 2]]) {
        let mut previous = 0.0;
        for &[a, b] in chars {
            assert!(a >= previous && b >= a && b <= 1.0, "{chars:?}");
            previous = b;
        }
    }

    #[test]
    fn line_ink_skips_underlines_and_table_lines() {
        let mut crop = blocks(200, &[(20, 36), (40, 56), (120, 152)]);
        // 下划线横贯整行；150 列是一条从上到下的表格竖线
        for x in 0..200 {
            let i = (28 * 200 + x) * 3;
            crop.data[i..i + 3].fill(0);
        }
        for y in 0..32 {
            let i = (y * 200 + 150) * 3;
            crop.data[i..i + 3].fill(0);
        }
        let ink = LineInk::new(&crop, &[(0.755, 0.01)]);
        assert_eq!(ink.extent(), Some((20, 149)));
        assert_eq!(ink.height(), 16.0);
        let blanks: Vec<_> = ink.blanks(0, 100).collect();
        assert_eq!(blanks, [(0, 20), (36, 40), (56, 100)]);
    }

    #[test]
    fn blank_images_have_no_ink() {
        let ink = LineInk::new(&blocks(64, &[]), &[]);
        assert_eq!(ink.extent(), None);
        assert_eq!(ink.height(), 0.0);
    }

    #[test]
    fn boundaries_snap_to_the_blank_columns_between_characters() {
        // 三个汉字大小的块，之间空 4 列；识别给的位置偏了几个像素
        let crop = blocks(100, &[(10, 26), (30, 46), (50, 66)]);
        let ink = LineInk::new(&crop, &[]);
        let got = intervals("中文字", &[0.20, 0.36, 0.60], &ink);
        assert_valid(&got);
        let px: Vec<[f32; 2]> = got.iter().map(|[a, b]| [a * 100.0, b * 100.0]).collect();
        assert_eq!(px[0], [10.0, 28.0]);
        assert_eq!(px[1], [28.0, 48.0]);
        assert_eq!(px[2][0], 48.0);
        assert_eq!(px[2][1], 66.0, "末字收到墨迹右边");
    }

    #[test]
    fn a_space_takes_the_widest_blank_between_two_words() {
        let crop = blocks(200, &[(10, 18), (20, 28), (80, 88), (90, 98)]);
        let ink = LineInk::new(&crop, &[]);
        let got = intervals("AB CD", &[0.07, 0.12, 0.3, 0.42, 0.47], &ink);
        assert_valid(&got);
        assert_eq!(got[2], [28.0 / 200.0, 80.0 / 200.0]);
        assert_eq!(got[1][1], got[2][0]);
        assert_eq!(got[3][0], got[2][1]);
    }

    #[test]
    fn overlapping_estimates_are_split_by_width() {
        // 没有墨迹时只按字宽分
        let ink = LineInk::new(&blocks(100, &[]), &[]);
        let got = intervals("ii", &[0.5, 0.5], &ink);
        assert_valid(&got);
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn mismatched_positions_give_nothing() {
        let ink = LineInk::new(&blocks(100, &[(10, 20)]), &[]);
        assert!(intervals("AB", &[0.1], &ink).is_empty());
        assert!(intervals("", &[], &ink).is_empty());
    }

    #[test]
    fn turning_a_short_line_keeps_intervals_ordered() {
        let chars = [[0.1, 0.4], [0.5, 0.9]];
        assert_eq!(turned(&chars, 0), chars);
        let flipped = turned(&chars, 2);
        assert!((flipped[0][0] - 0.1).abs() < 1e-6 && (flipped[0][1] - 0.5).abs() < 1e-6);
        assert!((flipped[1][0] - 0.6).abs() < 1e-6 && (flipped[1][1] - 0.9).abs() < 1e-6);
        assert_eq!(turned(&chars, 1), [[0.0, 0.5], [0.5, 1.0]]);
    }
}
