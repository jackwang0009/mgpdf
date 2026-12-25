//! 读的先后和接段（版面坐标）。
//!
//! 先后：有两栏成篇的文字就先左栏后右栏（通栏的标题等把页面分成几截，一截一截读），否则一排一排地读、
//! 同一排从左到右（表单上左右并排的字段就是这样读）。接段宁可少接：上下两行字高、行距、左边合得上，中间
//! 没有横线，上一行写到了栏的右边、下一行开头的词放不下，下一行也不是新的一条（编号、项目符号）才接。

use super::frame::Rect;
use super::table::Stroke;

/// 参与排序、接段的一样东西：一行字，或者一张表（`text` 是 `None`，只占位置）。
#[derive(Debug, Clone)]
pub(crate) struct Item<'a> {
    pub rect: Rect,
    pub text: Option<&'a str>,
    /// 开头那个词（汉字是开头一两个字）有多宽。
    pub first_word: f32,
    /// 按汉字字距量出来的字号；汉字不到几个时没有。
    pub em: Option<f32>,
}

/// 一组按读的先后排好的东西，和它们所在的栏（左右两边）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Group {
    pub items: Vec<usize>,
    pub left: f32,
    pub right: f32,
}

/// 把页面分成按读的先后排列的几组。`height` 是正文一行的高。
pub(crate) fn order(items: &[Item<'_>], height: f32) -> Vec<Group> {
    let all: Vec<usize> = (0..items.len()).collect();
    let page = bounds(items, &all);
    let mut out = Vec::new();
    split(items, all, height.max(1.0), page.width(), &mut out, 0);
    out
}

fn bounds(items: &[Item<'_>], which: &[usize]) -> Rect {
    which
        .iter()
        .map(|&i| items[i].rect)
        .reduce(|a, b| a.union(&b))
        .unwrap_or_default()
}

fn split(
    items: &[Item<'_>],
    which: Vec<usize>,
    height: f32,
    page_width: f32,
    out: &mut Vec<Group>,
    depth: usize,
) {
    if which.is_empty() {
        return;
    }
    if depth < 8
        && let Some(gutter) = gutter(items, &which, height, page_width)
    {
        let (mut spanning, mut rest): (Vec<usize>, Vec<usize>) = which
            .into_iter()
            .partition(|&i| items[i].rect.left < gutter && items[i].rect.right > gutter);
        spanning.sort_by(|&a, &b| {
            items[a]
                .rect
                .center()
                .y
                .total_cmp(&items[b].rect.center().y)
        });
        for s in spanning.into_iter().map(Some).chain([None]) {
            let limit = s.map_or(f32::INFINITY, |s| items[s].rect.center().y);
            let (band, below): (Vec<usize>, Vec<usize>) = rest
                .into_iter()
                .partition(|&i| items[i].rect.center().y < limit);
            rest = below;
            let (left, right): (Vec<usize>, Vec<usize>) = band
                .into_iter()
                .partition(|&i| items[i].rect.center().x < gutter);
            split(items, left, height, page_width, out, depth + 1);
            split(items, right, height, page_width, out, depth + 1);
            if let Some(s) = s {
                push_rows(items, vec![s], out);
            }
        }
        return;
    }
    push_rows(items, which, out);
}

/// 按排、同一排从左到右，作为一组。
fn push_rows(items: &[Item<'_>], mut which: Vec<usize>, out: &mut Vec<Group>) {
    let span = bounds(items, &which);
    which.sort_by(|&a, &b| {
        items[a]
            .rect
            .center()
            .y
            .total_cmp(&items[b].rect.center().y)
    });
    let mut rows: Vec<(Rect, Vec<usize>)> = Vec::new();
    for i in which {
        let r = items[i].rect;
        match rows.last_mut() {
            Some((row, members)) if row.overlap_y(&r) >= 0.5 * r.height().min(row.height()) => {
                members.push(i);
            }
            _ => rows.push((r, vec![i])),
        }
    }
    let ordered = rows
        .into_iter()
        .flat_map(|(_, mut members)| {
            members.sort_by(|&a, &b| items[a].rect.left.total_cmp(&items[b].rect.left));
            members
        })
        .collect();
    out.push(Group {
        items: ordered,
        left: span.left,
        right: span.right,
    });
}

/// 两栏之间的空白（中线的横坐标）：两边都是成篇的文字。没有就是 `None`。
///
/// 通栏的标题、落款可以跨过这条空白（很少的几样）。
fn gutter(items: &[Item<'_>], which: &[usize], height: f32, page_width: f32) -> Option<f32> {
    let span = bounds(items, which);
    let allowed = (which.len() / 10).max(2);
    // 在中间一半里找跨过的东西最少、空白最宽的位置
    let mut best: Option<(usize, f32, f32)> = None;
    let mut x = span.left + 0.25 * span.width();
    while x < span.left + 0.75 * span.width() {
        let crossing = which
            .iter()
            .filter(|&&i| items[i].rect.left < x && items[i].rect.right > x)
            .count();
        if crossing <= allowed {
            let left = which
                .iter()
                .map(|&i| items[i].rect.right)
                .filter(|&r| r <= x)
                .fold(f32::NEG_INFINITY, f32::max);
            let right = which
                .iter()
                .map(|&i| items[i].rect.left)
                .filter(|&l| l >= x)
                .fold(f32::INFINITY, f32::min);
            let gap = right - left;
            let better = best.is_none_or(|(c, g, _)| crossing < c || (crossing == c && gap > g));
            if gap.is_finite() && gap >= 0.8 * height && better {
                best = Some((crossing, gap, (left + right) / 2.0));
            }
        }
        x += (height / 4.0).max(1.0);
    }
    let (_, _, at) = best?;
    let side = |left: bool| -> Vec<usize> {
        which
            .iter()
            .copied()
            .filter(|&i| {
                let r = items[i].rect;
                if left { r.right <= at } else { r.left >= at }
            })
            .collect()
    };
    let (left, right) = (side(true), side(false));
    (running(items, &left, height, page_width) && running(items, &right, height, page_width) && {
        let (a, b) = (bounds(items, &left), bounds(items, &right));
        a.overlap_y(&b) >= 0.5 * a.height().min(b.height())
    })
    .then_some(at)
}

/// 一栏成篇的文字：至少三行，栏宽占页面三成以上，行大多写满栏宽、一行挨着一行。
fn running(items: &[Item<'_>], side: &[usize], height: f32, page_width: f32) -> bool {
    let mut lines: Vec<Rect> = side
        .iter()
        .filter(|&&i| items[i].text.is_some())
        .map(|&i| items[i].rect)
        .collect();
    if lines.len() < 3 {
        return false;
    }
    let width = bounds(items, side).width();
    if width < 0.3 * page_width {
        return false;
    }
    let mut widths: Vec<f32> = lines.iter().map(Rect::width).collect();
    widths.sort_by(f32::total_cmp);
    lines.sort_by(|a, b| a.top.total_cmp(&b.top));
    let close = lines
        .windows(2)
        .filter(|p| p[1].center().y - p[0].center().y <= 2.3 * height)
        .count();
    widths[widths.len() / 2] >= 0.7 * width && 2 * close >= lines.len() - 1
}

/// 这一行是不是新的一条：编号、项目符号开头。
pub(crate) fn starts_item(text: &str) -> bool {
    let text = text.trim_start();
    if [
        "Article ", "ARTICLE ", "Clause ", "CLAUSE ", "Section ", "SECTION ",
    ]
    .iter()
    .any(|p| text.starts_with(p))
    {
        return true;
    }
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let second = chars.clone().next();
    match first {
        '•' | '·' | '●' | '○' | '■' | '□' | '◆' | '◇' | '▪' | '▫' | '‣' | '★' | '☆' | '※' => {
            true
        }
        '-' | '*' => second == Some(' '),
        '①'..='⒇' => true,
        '(' | '（' => {
            let inner: String = chars.take_while(|&c| c != ')' && c != '）').collect();
            (1..=4).contains(&inner.chars().count())
                && (inner.chars().all(|c| c.is_ascii_digit())
                    || inner.chars().all(is_chinese_numeral)
                    || inner.chars().all(|c| c.is_ascii_lowercase()))
        }
        '第' => {
            let rest: String = chars.collect();
            let digits = rest
                .chars()
                .take_while(|&c| c.is_ascii_digit() || is_chinese_numeral(c))
                .count();
            digits > 0
                && rest
                    .chars()
                    .nth(digits)
                    .is_some_and(|c| "条章节款项部篇".contains(c))
        }
        c if is_chinese_numeral(c) => {
            let numerals = 1 + chars.clone().take_while(|&c| is_chinese_numeral(c)).count();
            text.chars()
                .nth(numerals)
                .is_some_and(|c| matches!(c, '、' | '.' | '．'))
        }
        c if c.is_ascii_digit() => {
            let digits = text.chars().take_while(char::is_ascii_digit).count();
            let mut after = text.chars().skip(digits);
            match after.next() {
                Some('、' | ')' | '）') => digits <= 3,
                // “3.5 米”、日期、版本号里的点不算
                Some('.' | '．') => {
                    digits <= 3 && !after.next().is_some_and(|c| c.is_ascii_digit())
                }
                _ => false,
            }
        }
        c if c.is_ascii_alphabetic() => {
            matches!(second, Some('.' | ')' | '）')) && chars.nth(1).is_some_and(|c| c == ' ')
        }
        _ => false,
    }
}

fn is_chinese_numeral(c: char) -> bool {
    "零〇一二三四五六七八九十百".contains(c)
}

/// “标签：值”开头的行（冒号前不超过三个西文词、或十来个汉字，中间没有句读）。
///
/// 只有前面也是这样的行时，才当表单上的另一栏（正文里也有“装运期：……”开头的行）。
fn starts_field(text: &str) -> bool {
    let Some(at) = text.find([':', '：']) else {
        return false;
    };
    let label = &text[..at];
    !label.is_empty()
        && label.split_whitespace().count() <= 3
        && label.chars().count() <= 24
        && !label.contains(['。', '，', '；', '！', '？', ';', '!', '?', ','])
        && !label.contains(". ")
}

/// 电话、传真、邮箱这几样总是另起一行。
fn starts_contact(text: &str) -> bool {
    let Some(at) = text.find([':', '：']) else {
        return false;
    };
    let label = text[..at].trim().to_ascii_uppercase();
    [
        "TEL", "FAX", "EMAIL", "E-MAIL", "ATTN", "电话", "传真", "邮箱",
    ]
    .contains(&label.as_str())
}

/// 全是大写字母、没有标点的短行：多半是表单上的标题（“PORT OF LOADING”），下面是它的值。
/// 中英对照的标题（“收货地 PLACE OF RECEIPT”，空格可能认丢）是汉字开头、后面全是大写字母。
fn is_caps_label(text: &str) -> bool {
    if text.chars().any(char::is_lowercase)
        || text.contains(['.', ',', ';', '!', '?', '。', '，', '；'])
        || text.split_whitespace().count() > 6
    {
        return false;
    }
    let latin = text.trim_start_matches(|c: char| is_cjk(c) || c.is_whitespace() || c == '/');
    let letters = latin.chars().filter(char::is_ascii_uppercase).count();
    if latin.len() == text.len() {
        letters > 0
    } else {
        letters >= 4 && !latin.chars().any(is_cjk)
    }
}

/// 大写字母开头、句号问号叹号结尾：一整句西文。
fn is_sentence(text: &str) -> bool {
    starts_capital(text) && text.trim_end().ends_with(['.', '!', '?'])
}

fn starts_capital(text: &str) -> bool {
    text.trim_start()
        .starts_with(|c: char| c.is_ascii_uppercase())
}

/// “ISPM\n15.”这种：上一行话没说完，开头的数字和点是接着的，不是编号。
fn wraps_number(before: &str, text: &str) -> bool {
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    digits > 0
        && matches!(text.chars().nth(digits), Some('.' | '．'))
        && !before
            .trim_end()
            .ends_with(['.', ':', ';', '!', '?', '。', '：', '；', '！', '？'])
}

/// 公文的结束语另起一段。
fn starts_closing(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("特此") || text.starts_with("此致")
}

/// 上一行是西文句子结束、下一行换成汉字（或者反过来）：中英对照的两段。
fn switches_script(a: &str, b: &str) -> bool {
    let (Some(end), Some(start)) = (
        a.trim_end().chars().next_back(),
        b.trim_start().chars().next(),
    ) else {
        return false;
    };
    (matches!(end, '.' | '!' | '?') && is_cjk(start))
        || (matches!(end, '。' | '！' | '？') && start.is_ascii_uppercase())
}

/// 汉字、假名、谚文或全角标点。
fn is_cjk(c: char) -> bool {
    crate::ocr::positions::is_wide(c)
}

/// 把下一行接到一段后面：两边都是汉字、全角标点的直接相连；有一边是西文、数字的补一个空格；上一行以
/// 连字符结尾的直接相连、连字符留着。
pub(crate) fn join_text(paragraph: &mut String, line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    if let (Some(last), Some(first)) = (paragraph.chars().next_back(), line.chars().next())
        && last != '-'
        && !(is_cjk(last) && is_cjk(first))
    {
        paragraph.push(' ');
    }
    paragraph.push_str(line);
}

/// 接段时看的环境。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Column {
    pub left: f32,
    pub right: f32,
    /// 整页文字的宽度；表格格子里是格宽。
    pub page_width: f32,
    /// 这一组里有没有顶着左边写的行（首行缩进要和它比）。
    pub has_margin: bool,
    /// 这一组里常见的行距（挨着的两行中心距的下四分位数）。
    pub pitch: Option<f32>,
    /// 是成篇的文字栏（够宽，接近写满的行有三行以上）。
    pub running: bool,
}

impl Column {
    /// 按这一组里的行定栏：左右两边、有没有顶格的行、常见行距。
    pub(crate) fn of(items: &[Item<'_>], group: &Group, page_width: f32) -> Self {
        let lines: Vec<Rect> = group
            .items
            .iter()
            .filter(|&&i| items[i].text.is_some())
            .map(|&i| items[i].rect)
            .collect();
        let mut pitches: Vec<f32> = lines
            .iter()
            .filter_map(|a| {
                lines
                    .iter()
                    .filter(|b| {
                        b.center().y > a.center().y + 0.5 * a.height() && b.overlap_x(a) > 0.0
                    })
                    .map(|b| b.center().y - a.center().y)
                    .min_by(f32::total_cmp)
                    .filter(|&p| p <= 2.3 * a.height())
            })
            .collect();
        pitches.sort_by(f32::total_cmp);
        let margin = |r: &Rect| r.left <= group.left + 0.8 * r.height();
        let width = group.right - group.left;
        let long = lines.iter().filter(|r| r.width() >= 0.75 * width).count();
        Self {
            left: group.left,
            right: group.right,
            page_width,
            has_margin: lines.iter().any(margin),
            pitch: pitches.get(pitches.len() / 4).copied(),
            running: long >= 3 && width >= 0.3 * page_width,
        }
    }
}

/// 段落第一行可能缩进：很短的第二行和它左右碰不上，往左多看这么宽。
fn reach(lines: usize, em: f32) -> f32 {
    if lines == 1 { 5.0 * em } else { 0.0 }
}

/// `b` 能不能接在段落 `so_far`（已经接上的行，从前往后）后面。
fn follows(so_far: &[&Item<'_>], b: &Item<'_>, column: Column, separators: &[Stroke]) -> bool {
    let Some(a) = so_far.last() else {
        return false;
    };
    let (ra, rb) = (a.rect, b.rect);
    let Some(text) = b.text else { return false };
    let height = (ra.height() + rb.height()) / 2.0;
    let em = 0.8 * height;
    // 检测框的高度随有没有上伸下伸的笔画差不少，只挡差得明显的；汉字按字距比字号
    if ra.height().min(rb.height()) < 0.6 * ra.height().max(rb.height()) {
        return false;
    }
    if let (Some(x), Some(y)) = (a.em, b.em)
        && x.min(y) < 0.85 * x.max(y)
    {
        return false;
    }
    let pitch = rb.center().y - ra.center().y;
    if !(0.6 * height..=2.3 * height).contains(&pitch)
        || column.pitch.is_some_and(|p| pitch > 1.3 * p)
    {
        return false;
    }
    if let [.., before, last] = so_far {
        let previous = last.rect.center().y - before.rect.center().y;
        if (pitch - previous).abs() > 0.3 * previous {
            return false;
        }
    }
    // 横线得有短的那一行一半长才算隔开（字里的横笔有时连成一小段）
    let separated = separators.iter().any(|s| {
        s.at > ra.center().y
            && s.at < rb.center().y
            && s.to.min(ra.right.min(rb.right)) - s.from.max(ra.left.max(rb.left))
                >= 0.5 * ra.width().min(rb.width())
    });
    let before = a.text.unwrap_or_default();
    if separated
        || rb.left >= ra.right
        || rb.right <= ra.left - reach(so_far.len(), em)
        || (starts_item(text) && !wraps_number(before, text))
        || starts_closing(text)
        || starts_contact(text)
        || (starts_field(text)
            && so_far.iter().any(|i| i.text.is_some_and(starts_field))
            // 汉字的句号后面接着“装运期：……”是同一段正文
            && !(text.starts_with(is_cjk) && before.trim_end().ends_with(['。', '；'])))
        || is_caps_label(before)
        || switches_script(before, text)
    {
        return false;
    }
    let first = so_far[0];
    let shift = rb.left - ra.left;
    let left_aligned = shift.abs() <= 1.2 * em;
    // 首行缩进：第二行往左突出
    let indented_first = so_far.len() == 1 && (-5.0 * em..=-em).contains(&shift);
    // 悬挂缩进：编号开头的一条，续行往右缩
    let hanging = so_far.len() == 1
        && first.text.is_some_and(starts_item)
        && (em..=8.0 * em).contains(&shift);
    // 两行都缩进两格：两段各自的首行
    let both_indented = so_far.len() == 1
        && column.has_margin
        && (1.5 * em..=5.0 * em).contains(&(ra.left - column.left))
        && shift.abs() <= 0.7 * em
        && !first.text.is_some_and(starts_item);
    let middle = (column.left + column.right) / 2.0;
    let centered = (ra.center().x - middle).abs() <= em && (rb.center().x - middle).abs() <= em;
    if both_indented || !(left_aligned || indented_first || hanging || centered) {
        return false;
    }
    // 顶格的一句话接着另一句话：分不出是换行还是另起，当另起
    if so_far.len() == 1 && left_aligned && is_sentence(before) && starts_capital(text) {
        return false;
    }
    let width = column.right - column.left;
    // 上一行要写满：下一行开头的词放不下了
    // 汉字逐字换行，标点不能放在行首，不齐右的排版会空出两三个字
    let slack = if text.starts_with(is_cjk) {
        b.first_word + 1.5 * em
    } else {
        (b.first_word + em).max(2.0 * em)
    };
    let full = ra.right >= column.right - slack || (centered && !left_aligned);
    // 成篇的文字栏里只看有没有写满；零散的短行（表单的值）还要够宽
    let enough = if column.running {
        0.6 * width
    } else {
        (0.6 * width).max((0.4 * column.page_width).min(0.9 * width))
    };
    full && ra.width() >= enough
}

/// 一组里按读的先后排好的行接成段落。`column` 给出这一组的栏；`separators` 是横线。返回每一段的下标。
pub(crate) fn paragraphs(
    items: &[Item<'_>],
    ordered: &[usize],
    column: Column,
    separators: &[Stroke],
) -> Vec<Vec<usize>> {
    let mut taken = vec![false; items.len()];
    let mut out = Vec::new();
    for &start in ordered {
        if taken[start] || items[start].text.is_none() {
            continue;
        }
        taken[start] = true;
        let mut chain = vec![start];
        loop {
            let last = items[chain[chain.len() - 1]].rect;
            let left = last.left - reach(chain.len(), 0.8 * last.height());
            // 正下方最近的一样东西
            let next = ordered
                .iter()
                .copied()
                .filter(|&i| {
                    let r = items[i].rect;
                    r.center().y > last.center().y + 0.5 * last.height()
                        && r.left < last.right
                        && r.right > left
                })
                .min_by(|&a, &b| {
                    items[a]
                        .rect
                        .center()
                        .y
                        .total_cmp(&items[b].rect.center().y)
                });
            let Some(next) = next.filter(|&n| !taken[n]) else {
                break;
            };
            let so_far: Vec<&Item<'_>> = chain.iter().map(|&i| &items[i]).collect();
            if !follows(&so_far, &items[next], column, separators) {
                break;
            }
            taken[next] = true;
            chain.push(next);
        }
        out.push(chain);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(left: f32, top: f32, width: f32, text: &str) -> Item<'_> {
        Item {
            rect: Rect::new(left, top, left + width, top + 30.0),
            text: Some(text),
            first_word: 40.0,
            em: None,
        }
    }

    fn texts(items: &[Item<'_>], column: (f32, f32)) -> Vec<String> {
        let ordered: Vec<usize> = (0..items.len()).collect();
        let group = Group {
            items: ordered.clone(),
            left: column.0,
            right: column.1,
        };
        let column = Column::of(items, &group, column.1 - column.0);
        paragraphs(items, &ordered, column, &[])
            .into_iter()
            .map(|p| {
                let mut text = String::new();
                for i in p {
                    join_text(&mut text, items[i].text.unwrap_or_default());
                }
                text
            })
            .collect()
    }

    #[test]
    fn wrapped_lines_join_and_short_lines_end_paragraphs() {
        let items = [
            item(160.0, 0.0, 840.0, "第一段首行缩进，一直写到"),
            item(100.0, 45.0, 900.0, "右边换行，接着写"),
            item(100.0, 90.0, 300.0, "到这里结束。"),
            item(160.0, 135.0, 840.0, "下一段也缩进"),
            item(100.0, 180.0, 900.0, "又一行"),
        ];
        assert_eq!(
            texts(&items, (100.0, 1000.0)),
            [
                "第一段首行缩进，一直写到右边换行，接着写到这里结束。",
                "下一段也缩进又一行"
            ]
        );
    }

    #[test]
    fn numbered_items_start_new_paragraphs_and_hanging_indents_continue_them() {
        let items = [
            item(
                100.0,
                0.0,
                900.0,
                "1. The carrier shall not be liable for any loss",
            ),
            item(130.0, 45.0, 600.0, "of or damage to the goods."),
            item(
                100.0,
                90.0,
                900.0,
                "2. Freight is payable at destination in full",
            ),
        ];
        assert_eq!(
            texts(&items, (100.0, 1000.0)),
            [
                "1. The carrier shall not be liable for any loss of or damage to the goods.",
                "2. Freight is payable at destination in full"
            ]
        );
    }

    #[test]
    fn short_lines_rules_and_other_heights_keep_lines_apart() {
        let items = [
            item(100.0, 0.0, 300.0, "收货人"),
            item(100.0, 45.0, 350.0, "上海市"),
            item(100.0, 90.0, 900.0, "条款第一行写得很满很满很满"),
            item(100.0, 200.0, 900.0, "隔得太远"),
        ];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 4);
        let title = Item {
            rect: Rect::new(100.0, 0.0, 1000.0, 60.0),
            text: Some("标题"),
            first_word: 40.0,
            em: None,
        };
        let items = [title, item(100.0, 50.0, 900.0, "正文")];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 2);
        let items = [
            item(100.0, 0.0, 900.0, "上面"),
            item(100.0, 45.0, 300.0, "下面"),
        ];
        let separator = [Stroke {
            at: 40.0,
            from: 50.0,
            to: 1100.0,
        }];
        let column = Column {
            left: 100.0,
            right: 1000.0,
            page_width: 900.0,
            has_margin: true,
            pitch: None,
            running: false,
        };
        assert_eq!(paragraphs(&items, &[0, 1], column, &separator).len(), 2);
    }

    #[test]
    fn fields_labels_and_bilingual_lines_stay_apart() {
        for (first, second) in [
            (
                "Notify Party: PACIFIC QUAY FORWARDING AND MORE",
                "Vessel/Voyage: OOCL 49",
            ),
            ("PORT OF LOADING", "FELIXSTOWE"),
            ("装货港PORTOFLOADING", "BUSAN"),
            (
                "Insurance to be covered by the buyer.",
                "本提单项下货物已装船。",
            ),
            ("本提单项下货物已装船。", "Insurance to be covered."),
        ] {
            let items = [
                item(100.0, 0.0, 900.0, first),
                item(100.0, 45.0, 900.0, second),
            ];
            assert_eq!(
                texts(&items, (100.0, 1000.0)).len(),
                2,
                "{first} | {second}"
            );
        }
        let items = [
            item(160.0, 0.0, 840.0, "（二）请各单位认真贯彻执行"),
            item(160.0, 45.0, 200.0, "特此通知。"),
            item(100.0, 90.0, 900.0, "顶格的一行"),
        ];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 3);
    }

    #[test]
    fn wrapped_numbers_and_chinese_lines_stay_together() {
        // 行末是“ISPM”、下一行以“15.”开头
        let items = [
            item(100.0, 0.0, 900.0, "materials have been treated to ISPM"),
            item(100.0, 45.0, 500.0, "15. Demurrage charges are for you"),
        ];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 1);
        // 汉字逐字换行：右边空出两三个字也算写满
        let items = [
            item(
                100.0,
                0.0,
                830.0,
                "失不承担责任。如因不可抗力导致任何一方不能履行合同，",
            ),
            item(
                100.0,
                45.0,
                900.0,
                "该方应在十五日内提供有关机构出具的证明文件。货物的品",
            ),
        ];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 1);
        // 正文里“装运期：”开头的行不是表单的一栏
        let items = [
            item(
                100.0,
                0.0,
                900.0,
                "本单据经涂改无效；复印件须加盖业务专用章方为有效。",
            ),
            item(
                100.0,
                45.0,
                900.0,
                "装运期：收到信用证后四十五天内装运，允许分批装运。",
            ),
        ];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 1);
        // 公文的结束语另起一段
        let items = [
            item(
                100.0,
                0.0,
                900.0,
                "执行中遇到的问题，请及时向港口管理部门反映。",
            ),
            item(100.0, 45.0, 200.0, "特此通知。"),
        ];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 2);
    }

    #[test]
    fn contact_lines_start_their_own_paragraph() {
        let items = [
            item(100.0, 0.0, 900.0, "4400 Harbor Gateway Blvd, Suite 210"),
            item(100.0, 45.0, 900.0, "TEL: +31 10 7412 2202"),
        ];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 2);
    }

    #[test]
    fn a_short_second_line_under_an_indented_first_line_joins() {
        let items = [
            item(
                180.0,
                0.0,
                820.0,
                "品质以出口商检局签发的检验证书为准，申报为",
            ),
            item(100.0, 45.0, 60.0, "准。"),
        ];
        assert_eq!(texts(&items, (100.0, 1000.0)).len(), 1);
    }

    #[test]
    fn joining_text_follows_the_script() {
        let join = |a: &str, b: &str| {
            let mut a = a.to_owned();
            join_text(&mut a, b);
            a
        };
        assert_eq!(join("中文结尾，", "中文开头"), "中文结尾，中文开头");
        assert_eq!(join("end of line", "next"), "end of line next");
        assert_eq!(join("合同编号", "HT-01"), "合同编号 HT-01");
        assert_eq!(join("con-", "tract"), "con-tract");
    }

    #[test]
    fn numbering_is_recognized() {
        for text in [
            "1. 甲方",
            "12、乙方",
            "3) c",
            "（一）总则",
            "(2) x",
            "一、总则",
            "第二条装运期",
            "第12章",
            "• item",
            "- item",
            "a) x",
            "① 项",
            "Article 5 Claims",
        ] {
            assert!(starts_item(text), "{text}");
        }
        for text in [
            "3.5 米",
            "2024.5.14 发货",
            "一共三件",
            "-12.5",
            "(FCL)",
            "A.B.C",
            "第一次",
            "Name: x",
        ] {
            assert!(!starts_item(text), "{text}");
        }
    }

    #[test]
    fn two_columns_are_read_one_after_the_other() {
        let mut items = vec![item(100.0, 0.0, 900.0, "通栏标题")];
        for k in 0..4 {
            let y = 60.0 + 45.0 * k as f32;
            items.push(item(580.0, y, 420.0, "right"));
            items.push(item(100.0, y, 430.0, "left"));
        }
        let groups = order(&items, 30.0);
        let read: Vec<usize> = groups.iter().flat_map(|g| g.items.clone()).collect();
        assert_eq!(read, [0, 2, 4, 6, 8, 1, 3, 5, 7]);
        // 左右并排的短字段一排一排读
        let fields = [
            item(100.0, 0.0, 200.0, "Name:"),
            item(550.0, 0.0, 150.0, "Date:"),
            item(100.0, 45.0, 180.0, "No."),
            item(550.0, 45.0, 120.0, "Ref."),
        ];
        let read: Vec<usize> = order(&fields, 30.0)
            .iter()
            .flat_map(|g| g.items.clone())
            .collect();
        assert_eq!(read, [0, 1, 2, 3]);
    }
}
