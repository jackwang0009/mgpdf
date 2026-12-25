//! 按字摆放（[`OcrLayerLine::chars`]）：摆字的算法，和写进 PDF 以后用 PDFium 的文字页取回来的字和位置。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use magpdf_text::edit::has_covering_font;
use magpdf_text::fontmatch::{Family, FontLibrary};
use pdfium_sys::{Document, Library, Page};

use super::*;
use crate::edit::Session;

/// 页面大小（pt）。
const PAGE: (f32, f32) = (900.0, 1600.0);
/// 正常的行里，每个字的框中心离给的位置最多这么远（框高的几分之几）。
const TOLERANCE: f32 = 0.15;

fn with_lib(f: impl FnOnce(&Library)) {
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().expect("PDFium");
    f(&lib);
}

/// 机器上有没有中文字体（GitHub 的 Windows 机器上没有）。
fn chinese() -> bool {
    has_covering_font(FontLibrary::shared(), Family::Hei, "提单号合同金额")
}

/// 图上一个字大概占几个单位（一个单位是一个汉字宽）。
fn units(ch: char) -> f32 {
    match ch {
        ' ' => 0.45,
        'i' | 'l' | 'j' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 0.3,
        'm' | 'w' | 'M' | 'W' | '@' => 0.85,
        c if c.is_ascii_uppercase() || c.is_ascii_digit() => 0.6,
        c if c.is_ascii() => 0.5,
        _ => 1.0,
    }
}

/// 照 `spec`（每个字前面空多少单位、自己占多少单位）排出每个字的位置（占行宽的比例），连同行宽（单位数）。
fn cells(spec: &[(f32, f32)]) -> (Vec<[f32; 2]>, f32) {
    let total: f32 = spec.iter().map(|(gap, width)| gap + width).sum();
    let mut at = 0.0;
    let chars = spec
        .iter()
        .map(|&(gap, width)| {
            let from = at + gap;
            at = from + width;
            [from / total, (at / total).min(1.0)]
        })
        .collect();
    (chars, total)
}

/// 顺着读的方向在显示坐标里从 `(x, y)`（左上角）起、转 `degrees`（顺时针）的一行，宽 `w`、高 `h`。
fn turned_quad(x: f32, y: f32, w: f32, h: f32, degrees: f32) -> [(f32, f32); 4] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let along = (cos * w, sin * w);
    let down = (-sin * h, cos * h);
    [
        (x, y),
        (x + along.0, y + along.1),
        (x + along.0 + down.0, y + along.1 + down.1),
        (x + down.0, y + down.1),
    ]
}

/// 横平竖直的一行：左上角 `(x, y)`、高 `h`，图上一个汉字宽 0.8 个字高。
fn line(text: &str, x: f32, y: f32, h: f32) -> OcrLayerLine {
    let spec: Vec<(f32, f32)> = text.chars().map(|c| (0.0, units(c))).collect();
    spaced(text, x, y, h, &spec)
}

/// 同 [`line`]，每个字的空当、宽度由 `spec` 给。
fn spaced(text: &str, x: f32, y: f32, h: f32, spec: &[(f32, f32)]) -> OcrLayerLine {
    assert_eq!(spec.len(), text.chars().count(), "{text}");
    let (chars, total) = cells(spec);
    OcrLayerLine {
        text: text.to_owned(),
        quad: turned_quad(x, y, total * h * 0.8, h, 0.0),
        chars,
    }
}

fn layer(lines: Vec<OcrLayerLine>) -> OcrLayer {
    OcrLayer {
        engine: "PP-OCRv5_mobile".to_owned(),
        lang: "ch".to_owned(),
        lines,
    }
}

/// 在一张空白页上写文字层，存盘。
fn written(lib: &Library, page: (f32, f32), layer: &OcrLayer) -> Vec<u8> {
    let mut session = Session::create(lib).unwrap();
    session.add_blank_page(page.0, page.1).unwrap();
    session.set_ocr_layer(0, layer).unwrap();
    session.save_full().unwrap().bytes.to_vec()
}

/// 页面上的文字按行分开（在 PDFium 补的换行处分），每个字带着字框中心（用户空间）。
fn read_lines(page: &Page<'_>) -> Vec<Vec<(char, (f32, f32))>> {
    let text = page.text().unwrap();
    let mut lines = vec![Vec::new()];
    for i in 0..text.char_count() {
        match text.unicode(i).and_then(char::from_u32).unwrap() {
            '\r' => {}
            '\n' => lines.push(Vec::new()),
            ch => {
                let b = text.loose_char_box(i).unwrap();
                let center = ((b.left + b.right) * 0.5, (b.bottom + b.top) * 0.5);
                lines.last_mut().unwrap().push((ch, center));
            }
        }
    }
    lines
}

fn page_lines(lib: &Library, bytes: &[u8]) -> Vec<Vec<(char, (f32, f32))>> {
    let document = Document::load_bytes(lib, bytes.to_vec(), None).unwrap();
    let page = document.page(0).unwrap();
    read_lines(&page)
}

fn joined(line: &[(char, (f32, f32))]) -> String {
    line.iter().map(|(ch, _)| *ch).collect()
}

/// 每个非空格字的框中心沿着这一行离图上位置多少（字高的倍数）。`got` 要和 `want` 去掉首尾空白以后一字不差。
fn deviations(want: &OcrLayerLine, got: &[(char, (f32, f32))], page_height: f32) -> Vec<f32> {
    assert_eq!(joined(got), want.text.trim(), "取出来的字");
    let skipped = want.text.chars().take_while(|c| c.is_whitespace()).count();
    let [tl, tr, br, bl] = want.quad.map(|(x, y)| (x, page_height - y));
    let start = ((tl.0 + bl.0) * 0.5, (tl.1 + bl.1) * 0.5);
    let end = ((tr.0 + br.0) * 0.5, (tr.1 + br.1) * 0.5);
    let (w, h) = (
        (end.0 - start.0).hypot(end.1 - start.1),
        (tl.0 - bl.0).hypot(tl.1 - bl.1),
    );
    let along = ((end.0 - start.0) / w, (end.1 - start.1) / w);
    got.iter()
        .enumerate()
        .filter(|&(_, &(ch, _))| ch != ' ')
        .map(|(i, &(_, center))| {
            let [from, to] = want.chars[skipped + i];
            let at = (center.0 - start.0) * along.0 + (center.1 - start.1) * along.1;
            (at - (from + to) * 0.5 * w).abs() / h
        })
        .collect()
}

fn worst(values: &[f32]) -> f32 {
    values.iter().copied().fold(0.0, f32::max)
}

/// 一组行写进一页再读回来：每行一字不差，每个字离给的位置不超过容差。返回最大的偏差。
fn check(lib: &Library, lines: Vec<OcrLayerLine>) -> f32 {
    let bytes = written(lib, PAGE, &layer(lines.clone()));
    let got = page_lines(lib, &bytes);
    assert_eq!(
        got.len(),
        lines.len(),
        "行数：{:?}",
        got.iter().map(|l| joined(l)).collect::<Vec<_>>()
    );
    let mut all = 0.0_f32;
    for (want, got) in lines.iter().zip(&got) {
        let worst = worst(&deviations(want, got, PAGE.1));
        assert!(worst <= TOLERANCE, "{:?} 偏了 {worst} 个字高", want.text);
        all = all.max(worst);
    }
    all
}

fn glyph(from: f32, to: f32, width: f32) -> Glyph {
    Glyph {
        from,
        to,
        width,
        space: false,
        // 按位置给的字符码：默认每个字都不一样
        code: from as u32 + 1,
    }
}

/// 每个字的起点（含第一个，pt，沿着拉伸以后的基线）和中心。
fn pens(placement: &Placement, glyphs: &[Glyph]) -> Vec<(f32, f32)> {
    let origins = std::iter::once(0.0).chain(placement.positions.iter().copied());
    origins
        .zip(glyphs)
        .map(|(x, g)| {
            let origin = placement.start + x * placement.stretch;
            (origin, origin + g.width * placement.stretch * 0.5)
        })
        .collect()
}

/// 均匀排开的字一个接一个排，不加任何调整数，中心正对。
#[test]
fn evenly_spaced_characters_follow_on_without_adjustments() {
    // 字号 10、字高 12.5，图上每个字 12.5 宽：整行拉 1.25
    let glyphs: Vec<Glyph> = (0..6)
        .map(|i| glyph(i as f32 * 12.5, (i + 1) as f32 * 12.5, 10.0))
        .collect();
    let placement = place(&glyphs, 75.0, 12.5, 10.0);
    assert!((placement.stretch - 1.25).abs() < 1e-5, "{placement:?}");
    assert_eq!(placement.start, 0.0);
    // 接着排的位置和 PDFium 按进距累加出来的一模一样
    assert_eq!(placement.positions, [10.0, 20.0, 30.0, 40.0, 50.0]);
}

/// 中间没有空格却空得很宽：整行拉宽，空当不超过补空格的门槛，每个字还在原处。
#[test]
fn a_wide_gap_without_a_space_widens_the_line() {
    let glyphs = [glyph(0.0, 10.0, 10.0), glyph(25.0, 35.0, 10.0)];
    let placement = place(&glyphs, 35.0, 12.5, 10.0);
    assert!(placement.stretch > 2.0, "{placement:?}");
    let pens = pens(&placement, &glyphs);
    let gap = pens[1].0 - (pens[0].0 + 10.0 * placement.stretch);
    assert!(gap <= 0.05 * 10.0 * placement.stretch + 0.02, "空当 {gap}");
    for (g, (_, center)) in glyphs.iter().zip(&pens) {
        assert!((center - g.center()).abs() <= 0.1 * 12.5 + 0.02, "{pens:?}");
    }
}

/// 隔着空格空多宽都行：整行不用拉宽，下一个词落在原处。
#[test]
fn gaps_after_a_space_do_not_widen_the_line() {
    let glyphs = [
        glyph(0.0, 10.0, 10.0),
        Glyph {
            space: true,
            ..glyph(10.0, 40.0, 5.0)
        },
        glyph(40.0, 50.0, 10.0),
    ];
    let placement = place(&glyphs, 50.0, 12.5, 10.0);
    assert!((placement.stretch - 1.0).abs() < 1e-5, "{placement:?}");
    let pens = pens(&placement, &glyphs);
    assert!((pens[2].1 - 45.0).abs() < 1e-3, "{pens:?}");
}

/// 给的位置叠在一起（零宽、同一处）时，字也一个一个往后错开；相同的字错得更开，PDFium 才不会当成重影。
#[test]
fn characters_never_pile_up() {
    let spots = [(10.0, 10.0), (10.0, 10.0), (10.0, 10.0), (10.0, 20.0)];
    for (same, step) in [(true, 0.12), (false, 0.02)] {
        let glyphs: Vec<Glyph> = spots
            .iter()
            .zip(1..)
            .map(|(&(from, to), n)| Glyph {
                code: if same { 1 } else { n },
                ..glyph(from, to, 10.0)
            })
            .collect();
        let placement = place(&glyphs, 40.0, 12.5, 10.0);
        let pens = pens(&placement, &glyphs);
        for pair in pens.windows(2) {
            assert!(
                pair[1].0 - pair[0].0 >= step * 10.0 * placement.stretch - 0.02,
                "{same} {pens:?}"
            );
        }
    }
}

/// 窄字后面紧跟很宽的字（撇号后面的“@”），宽的字照样放在原处，不用为了和窄字错开而往后挪。
#[test]
fn a_wide_character_after_a_narrow_one_stays_on_its_place() {
    let glyphs = [
        glyph(0.0, 10.0, 8.0),
        glyph(10.0, 12.0, 2.0),
        glyph(12.0, 18.0, 9.0),
        glyph(18.0, 28.0, 8.0),
    ];
    let placement = place(&glyphs, 28.0, 12.5, 10.0);
    let pens = pens(&placement, &glyphs);
    for (g, (_, center)) in glyphs.iter().zip(&pens) {
        assert!(
            (center - g.center()).abs() <= 0.1 * 12.5 + 0.02,
            "{placement:?} {pens:?}"
        );
    }
    assert!(pens.windows(2).all(|p| p[1].0 > p[0].0), "{pens:?}");
}

/// 横排的各种行：中文、中西文混排、英文、拉开的字距、标点、相同的字连着、只有一个字、首尾带空格。
#[test]
fn each_character_lands_on_its_place_in_the_image() {
    with_lib(|lib| {
        let mut lines = vec![
            line("INVOICE No. MP-20261225 PAGE 1 OF 2", 30.0, 20.0, 18.0),
            line("Packing List (TOTAL: 1,250.00 KGS)", 30.0, 60.0, 14.0),
            line("AVATAR office staff -- 11111 iiiii mmmm", 30.0, 100.0, 22.0),
            line("a.b'c\"d-e_f^g~h*i|j\\k/l`m", 30.0, 140.0, 16.0),
            line("A", 30.0, 180.0, 20.0),
            line("  LEADING AND TRAILING  ", 30.0, 220.0, 14.0),
            // 拉开字距的标题：中间没有空格
            spaced(
                "TITLE",
                30.0,
                260.0,
                20.0,
                &[(0.0, 0.6), (0.7, 0.6), (0.7, 0.6), (0.7, 0.6), (0.7, 0.6)],
            ),
            // 一行里一处空得很宽
            spaced(
                "ABCDEF",
                30.0,
                300.0,
                16.0,
                &[
                    (0.0, 0.6),
                    (0.0, 0.6),
                    (0.0, 0.6),
                    (1.6, 0.6),
                    (0.0, 0.6),
                    (0.0, 0.6),
                ],
            ),
            // 字距时宽时窄
            spaced(
                "Waveform",
                30.0,
                340.0,
                18.0,
                &[
                    (0.0, 0.9),
                    (0.1, 0.5),
                    (0.0, 0.45),
                    (0.2, 0.5),
                    (0.0, 0.3),
                    (0.15, 0.5),
                    (0.0, 0.3),
                    (0.1, 0.9),
                ],
            ),
            line("hyphen in the mid-dle and at the end.", 30.0, 380.0, 14.0),
            line("- 12 --", 30.0, 420.0, 14.0),
        ];
        if chinese() {
            lines.extend([
                line("提单号合同金额数量单价品名", 30.0, 480.0, 18.0),
                line("合同号 ABC-2026/001 第2页，共3页。", 30.0, 520.0, 16.0),
                line(
                    "“引号”（括号）【方括号】《书名号》……——·、。；：？！",
                    30.0,
                    560.0,
                    20.0,
                ),
                line("一二三三三三。。。，，，", 30.0, 600.0, 24.0),
                line("。”", 30.0, 640.0, 30.0),
                spaced(
                    "采购合同书",
                    30.0,
                    690.0,
                    24.0,
                    &[(0.0, 1.0), (1.5, 1.0), (1.5, 1.0), (1.5, 1.0), (1.5, 1.0)],
                ),
                spaced(
                    "品名数量单价",
                    30.0,
                    740.0,
                    14.0,
                    &[
                        (0.0, 1.0),
                        (0.0, 1.0),
                        (1.8, 1.0),
                        (0.0, 1.0),
                        (1.8, 1.0),
                        (0.0, 1.0),
                    ],
                ),
                line("甲", 30.0, 780.0, 12.0),
            ]);
        }
        let worst = check(lib, lines);
        println!("最大偏差 {worst:.4} 个字高");
    });
}

/// 歪的、竖着读的、倒着的行：字沿着行框的方向放到原处。
#[test]
fn turned_and_skewed_lines_keep_the_positions() {
    with_lib(|lib| {
        let text = if chinese() {
            "转过的行 Turned line 2026"
        } else {
            "Turned line number 2026 here"
        };
        let spec: Vec<(f32, f32)> = text.chars().map(|c| (0.0, units(c))).collect();
        let (chars, total) = cells(&spec);
        let (w, h) = (total * 16.0 * 0.8, 16.0);
        let turned = |x: f32, y: f32, degrees: f32| OcrLayerLine {
            text: text.to_owned(),
            quad: turned_quad(x, y, w, h, degrees),
            chars: chars.clone(),
        };
        for lines in [
            vec![turned(40.0, 40.0, 2.0)],
            vec![turned(40.0, 120.0, -3.0)],
            vec![turned(300.0, 40.0, 90.0)],
            vec![turned(600.0, 700.0, 270.0)],
            vec![turned(700.0, 300.0, 180.0)],
            vec![turned(40.0, 900.0, 45.0)],
        ] {
            check(lib, lines);
        }
    });
}

/// 简单的可复现的随机数（xorshift）。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn between(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * (self.next() % 10_000) as f32 / 10_000.0
    }
}

/// 随便给的一行：`wild` 时位置乱给（宽窄差几倍、大空当、零宽），否则像正常扫描件那样略有出入。
fn random_line(
    rng: &mut Rng,
    alphabet: &[char],
    x: f32,
    y: f32,
    h: f32,
    wild: bool,
) -> OcrLayerLine {
    let length = 1 + rng.below(36);
    let mut text = String::new();
    for i in 0..length {
        // 单个空格，不在开头、结尾，不连着
        let space = i > 0 && i + 1 < length && !text.ends_with(' ') && rng.below(6) == 0;
        text.push(if space {
            ' '
        } else {
            alphabet[rng.below(alphabet.len())]
        });
    }
    // 行末的连字符 PDFium 当成断词（见 `a_hyphen_at_the_end_reads_the_same_with_or_without_positions`）
    if text.ends_with('-') {
        text.pop();
        text.push('=');
    }
    let spec: Vec<(f32, f32)> = text
        .chars()
        .enumerate()
        .map(|(i, c)| {
            if wild {
                let gap = match rng.below(20) {
                    0 => rng.between(1.0, 2.2),
                    1 | 2 => rng.between(0.2, 0.8),
                    _ => 0.0,
                };
                let width = match rng.below(20) {
                    0 => 0.0,
                    1 => rng.between(1.5, 3.0),
                    _ => units(c) * rng.between(0.4, 1.6),
                };
                (if i == 0 { 0.0 } else { gap }, width)
            } else {
                let gap = if i == 0 { 0.0 } else { rng.between(0.0, 0.08) };
                (gap, units(c) * rng.between(0.9, 1.1))
            }
        })
        .collect();
    let total: f32 = spec.iter().map(|(gap, width)| gap + width).sum();
    if total <= 0.0 {
        return line("x", x, y, h);
    }
    spaced(&text, x, y, h, &spec)
}

/// 给的位置再乱，取出来的字也和原文一字不差（不多不少、不补空格）；位置像正常扫描件时，每个字都在原处。
#[test]
fn text_comes_out_exactly_whatever_the_positions_are() {
    let latin: Vec<char> = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789.,:;!?-()[]/\\'\"%&@#*+=_<>|~^$"
        .chars()
        .collect();
    let mut mixed = latin.clone();
    mixed.extend("提单号合同金额数量单价品名日期地址电话甲乙丙丁一二三四五六七八九十。，、；：？！（）【】《》“”‘’…—·".chars());
    let alphabet = if chinese() { &mixed } else { &latin };
    with_lib(|lib| {
        let mut rng = Rng(0x2026_1225_0001);
        let mut calm_worst = 0.0_f32;
        let mut calm = Vec::new();
        let mut wild_deviations = Vec::new();
        for page in 0..24 {
            let wild = page % 2 == 0;
            let mut y = 20.0;
            let mut lines = Vec::new();
            while y < PAGE.1 - 80.0 && lines.len() < 20 {
                let h = rng.between(7.0, 26.0);
                lines.push(random_line(&mut rng, alphabet, 10.0, y, h, wild));
                y += h * 2.5;
            }
            // 宽的行超出页面没关系，文字页照样读
            let bytes = written(lib, PAGE, &layer(lines.clone()));
            let got = page_lines(lib, &bytes);
            assert_eq!(
                got.iter().map(|l| joined(l)).collect::<Vec<_>>(),
                lines.iter().map(|l| l.text.trim()).collect::<Vec<_>>(),
                "第 {page} 页"
            );
            for (want, got) in lines.iter().zip(&got) {
                let values = deviations(want, got, PAGE.1);
                if wild {
                    wild_deviations.extend(values);
                } else {
                    calm_worst = calm_worst.max(worst(&values));
                    calm.extend(values);
                }
            }
        }
        calm.sort_by(f32::total_cmp);
        wild_deviations.sort_by(f32::total_cmp);
        let at = |v: &[f32], p: usize| v[(v.len() - 1) * p / 100];
        println!(
            "正常的位置 {} 个字：中位 {:.4}、P95 {:.4}、最大 {calm_worst:.4}（字高）",
            calm.len(),
            at(&calm, 50),
            at(&calm, 95)
        );
        println!(
            "乱给的位置 {} 个字：中位 {:.4}、P95 {:.4}、P99 {:.4}、最大 {:.4}（字高）",
            wild_deviations.len(),
            at(&wild_deviations, 50),
            at(&wild_deviations, 95),
            at(&wild_deviations, 99),
            at(&wild_deviations, 100)
        );
        assert!(calm_worst <= TOLERANCE, "正常的位置偏了 {calm_worst}");
    });
}

/// PDFium 读字时自己改的两处，按整行拉伸的旧写法就是这样，按字摆也一样：上一行以连字符结尾、下一行以字母数字开头
/// 时当成一个词折了行（连字符变成 U+0002，两行之间不换行）；连着的几个空格合成一个。
#[test]
fn pdfium_reading_quirks_are_the_same_with_or_without_positions() {
    with_lib(|lib| {
        let lines = vec![
            line("a hyphenated infor-", 30.0, 30.0, 16.0),
            line("mation on the next line", 30.0, 70.0, 16.0),
            spaced(
                "two  spaces   here",
                30.0,
                110.0,
                16.0,
                &"two  spaces   here"
                    .chars()
                    .map(|c| (0.0, units(c) * if c == ' ' { 3.0 } else { 1.0 }))
                    .collect::<Vec<_>>(),
            ),
        ];
        let read = |lines: Vec<OcrLayerLine>| {
            let bytes = written(lib, PAGE, &layer(lines));
            page_lines(lib, &bytes)
                .iter()
                .map(|l| joined(l))
                .collect::<Vec<_>>()
        };
        let plain = lines
            .iter()
            .map(|l| OcrLayerLine {
                chars: Vec::new(),
                ..l.clone()
            })
            .collect();
        let expected = [
            "a hyphenated infor\u{2}mation on the next line",
            "two spaces here",
        ];
        assert_eq!(read(plain), expected);
        assert_eq!(read(lines), expected);
    });
}

/// 同一个字叠着给（零宽、同一处），横的、斜的、竖的行上都一个不丢。
#[test]
fn identical_characters_on_top_of_each_other_are_all_kept() {
    with_lib(|lib| {
        // 相同的字连着的、隔几个又出现的
        let text = "AAAAAAAA0000....----====a.a.a.a.'l'l'l1,1,1,";
        for degrees in [0.0, 45.0, 90.0, 135.0, 225.0] {
            let line = OcrLayerLine {
                text: text.to_owned(),
                quad: turned_quad(400.0, 400.0, 200.0, 16.0, degrees),
                chars: vec![[0.5, 0.5]; text.len()],
            };
            let bytes = written(lib, PAGE, &layer(vec![line]));
            let got: String = page_lines(lib, &bytes).iter().map(|l| joined(l)).collect();
            assert_eq!(got, text, "斜 {degrees}°");
        }
    });
}

/// 字体里没有的字丢掉，别的字还在原处、取得出来。
#[test]
fn a_character_the_font_cannot_show_does_not_move_the_rest() {
    with_lib(|lib| {
        let want = line("AB\u{10FFFD}CD EF", 30.0, 30.0, 20.0);
        let bytes = written(lib, PAGE, &layer(vec![want.clone()]));
        let got = page_lines(lib, &bytes);
        let kept = OcrLayerLine {
            text: "ABCD EF".to_owned(),
            chars: want
                .chars
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != 2)
                .map(|(_, c)| *c)
                .collect(),
            ..want
        };
        let worst = worst(&deviations(&kept, &got[0], PAGE.1));
        assert!(worst <= TOLERANCE, "{worst}");
    });
}

/// 搜索的高亮只盖住命中的那几个字。
#[test]
fn search_hits_cover_just_the_matched_characters() {
    with_lib(|lib| {
        let text = "SHIPPER: MAGPIE TRADING CO LTD BL-20261225";
        let want = line(text, 30.0, 40.0, 20.0);
        let bytes = written(lib, PAGE, &layer(vec![want.clone()]));
        let document = Document::load_bytes(lib, bytes, None).unwrap();
        let page = document.page(0).unwrap();
        let chars = page.text().unwrap();
        let w = want.quad[1].0 - want.quad[0].0;
        for needle in ["SHIPPER", "TRADING CO", "BL-2026"] {
            let hits = chars.find_all(needle, true);
            assert_eq!(hits.len(), 1, "{needle}");
            let (start, count) = hits[0];
            assert_eq!(count, needle.len(), "{needle}");
            let (left, right) = (start..start + count)
                .map(|i| chars.loose_char_box(i).unwrap())
                .fold((f32::MAX, f32::MIN), |(l, r), b| {
                    (l.min(b.left), r.max(b.right))
                });
            let first = want.chars[text.find(needle).unwrap()];
            let last = want.chars[text.find(needle).unwrap() + needle.len() - 1];
            // 两头最多差半个字高
            assert!(
                (left - (30.0 + first[0] * w)).abs() < 10.0,
                "{needle} {left}"
            );
            assert!(
                (right - (30.0 + last[1] * w)).abs() < 10.0,
                "{needle} {right}"
            );
        }
    });
}

/// 每次存盘不一样的两处（建立时间、文件编号）去掉，好比较字节。
fn without_stamps(bytes: &[u8]) -> Vec<u8> {
    bytes
        .split(|&b| b == b'\n')
        .filter(|line| !line.starts_with(b"/CreationDate") && !line.starts_with(b"/ID "))
        .flat_map(|line| line.iter().copied().chain(std::iter::once(b'\n')))
        .collect()
}

/// 位置给得不合法（个数不对、非数、越界、倒着、重叠）的行按没给算：写出来的字节和没给一模一样。
#[test]
fn unusable_positions_are_ignored_byte_for_byte() {
    with_lib(|lib| {
        let good = line("Unusable positions 2026", 30.0, 40.0, 16.0);
        let plain = OcrLayerLine {
            chars: Vec::new(),
            ..good.clone()
        };
        let other = line("second line", 30.0, 100.0, 16.0);
        let bytes = |first: OcrLayerLine| {
            without_stamps(&written(lib, PAGE, &layer(vec![first, other.clone()])))
        };
        let expected = bytes(plain.clone());
        let n = good.chars.len();
        let change = |f: &dyn Fn(&mut Vec<[f32; 2]>)| {
            let mut chars = good.chars.clone();
            f(&mut chars);
            OcrLayerLine {
                chars,
                ..good.clone()
            }
        };
        let bad = [
            (
                "少一个",
                change(&|c| {
                    c.pop();
                }),
            ),
            ("多一个", change(&|c| c.push([1.0, 1.0]))),
            ("非数", change(&|c| c[3][0] = f32::NAN)),
            ("无穷大", change(&|c| c[n - 1][1] = f32::INFINITY)),
            ("小于 0", change(&|c| c[0][0] = -0.1)),
            ("大于 1", change(&|c| c[n - 1][1] = 1.1)),
            ("倒着", change(&|c| c[2] = [c[2][1], c[2][0]])),
            ("重叠", change(&|c| c[4][0] = c[3][0])),
            ("顺序反了", change(&|c| c.reverse())),
        ];
        for (name, line) in bad {
            assert!(bytes(line) == expected, "{name}");
        }
        assert!(bytes(good.clone()) != expected, "合法的位置要用上");
        // 相邻的两个字差一点舍入误差不算重叠
        let rounded = change(&|c| c[3][0] -= 0.000_05);
        assert!(rounded.has_positions());
    });
}

/// 写过一次再写（有位置换没位置、再换回来），换掉而不是再叠一层，撤销回得去。
#[test]
fn rewriting_replaces_the_layer_with_or_without_positions() {
    with_lib(|lib| {
        let mut session = Session::create(lib).unwrap();
        session.add_blank_page(PAGE.0, PAGE.1).unwrap();
        let first = line("FIRST PASS 001", 30.0, 40.0, 16.0);
        let second = OcrLayerLine {
            chars: Vec::new(),
            ..line("SECOND PASS 002", 30.0, 40.0, 16.0)
        };
        let third = line("THIRD PASS 003", 30.0, 40.0, 16.0);
        let read = |session: &Session<'_>| {
            let bytes = session.save_full().unwrap().bytes.to_vec();
            page_lines(lib, &bytes)
        };
        let (id, _) = session
            .set_ocr_layer(0, &layer(vec![first.clone()]))
            .unwrap();
        assert!(worst(&deviations(&first, &read(&session)[0], PAGE.1)) <= TOLERANCE);
        for next in [&second, &third] {
            let (same, _) = session
                .set_ocr_layer(0, &layer(vec![next.clone()]))
                .unwrap();
            assert_eq!(same, id, "换掉原来的");
            assert_eq!(session.objects(0).unwrap().len(), 1);
            assert_eq!(joined(&read(&session)[0]), next.text);
        }
        assert!(worst(&deviations(&third, &read(&session)[0], PAGE.1)) <= TOLERANCE);
        session.undo().unwrap();
        session.undo().unwrap();
        assert!(worst(&deviations(&first, &read(&session)[0], PAGE.1)) <= TOLERANCE);
    });
}

/// 优化保存（重新压缩、整理对象）以后字和位置不变。
#[test]
fn positions_survive_the_optimized_save() {
    with_lib(|lib| {
        let lines: Vec<OcrLayerLine> = (0..12)
            .map(|i| {
                line(
                    &format!("Optimized save keeps every character in place, row {i}"),
                    30.0,
                    40.0 + i as f32 * 40.0,
                    16.0,
                )
            })
            .collect();
        let full = written(lib, PAGE, &layer(lines.clone()));
        let copy = crate::optimize::optimize_copy(lib, Arc::new(full.clone()), |_, _| {}).unwrap();
        assert!(!copy.fallback);
        assert!(copy.bytes.len() < full.len(), "这份确实压缩过");
        let got = page_lines(lib, &copy.bytes);
        for (want, got) in lines.iter().zip(&got) {
            assert!(worst(&deviations(want, got, PAGE.1)) <= TOLERANCE);
        }
        assert_eq!(got.len(), lines.len());
    });
}

/// 量耗时和大小用：一页几千个字，带位置和不带位置各写几次。
/// `cargo test --release -p magpdf-engine ocr_layer::tests::measure_a_dense_page -- --ignored --nocapture`
#[test]
#[ignore = "量耗时和大小用，平时不跑"]
fn measure_a_dense_page() {
    with_lib(|lib| {
        let body = "本合同由甲乙双方于二〇二六年十二月签订，货款总额 USD 128,500.00，交货期 30 天，逾期按日 0.05% 计。";
        let english = "THE CARRIER SHALL NOT BE LIABLE FOR ANY DELAY, LOSS OR DAMAGE (CLAUSE 12.3) UNLESS PROVEN. ";
        let mut rng = Rng(7);
        let lines: Vec<OcrLayerLine> = (0..80)
            .map(|i| {
                let source = if i % 2 == 0 && chinese() {
                    body
                } else {
                    english
                };
                let text: String = source.chars().take(52).collect();
                // 像识别出来的位置：有一点出入
                let spec: Vec<(f32, f32)> = text
                    .chars()
                    .map(|c| (rng.between(0.0, 0.05), units(c) * rng.between(0.9, 1.1)))
                    .collect();
                spaced(&text, 20.0, 10.0 + i as f32 * 19.0, 11.0, &spec)
            })
            .collect();
        let count: usize = lines.iter().map(|l| l.text.chars().count()).sum();
        let plain: Vec<OcrLayerLine> = lines
            .iter()
            .map(|l| OcrLayerLine {
                chars: Vec::new(),
                ..l.clone()
            })
            .collect();
        for (name, lines) in [("不带位置", plain), ("带位置", lines.clone())] {
            let layer = layer(lines);
            let mut millis = Vec::new();
            let mut sizes = (0, 0);
            for _ in 0..15 {
                let mut session = Session::create(lib).unwrap();
                session.add_blank_page(PAGE.0, PAGE.1).unwrap();
                let empty = session.save_full().unwrap().bytes.len();
                let start = std::time::Instant::now();
                session.set_ocr_layer(0, &layer).unwrap();
                millis.push(start.elapsed().as_secs_f64() * 1000.0);
                let full = session.save_full().unwrap().bytes.to_vec();
                let copy =
                    crate::optimize::optimize_copy(lib, Arc::new(full.clone()), |_, _| {}).unwrap();
                sizes = (full.len() - empty, copy.bytes.len() - empty);
            }
            millis.sort_by(f64::total_cmp);
            println!(
                "{name}：{count} 个字，写入 {:.2} ms（中位，{:.2}–{:.2}），完整保存多 {} 字节，优化保存多 {} 字节",
                millis[millis.len() / 2],
                millis[0],
                millis[millis.len() - 1],
                sizes.0,
                sizes.1
            );
        }
        // 这样的位置应当每个字都在原处
        let bytes = written(lib, PAGE, &layer(lines.clone()));
        let got = page_lines(lib, &bytes);
        let mut all = Vec::new();
        for (want, got) in lines.iter().zip(&got) {
            all.extend(deviations(want, got, PAGE.1));
        }
        all.sort_by(f32::total_cmp);
        println!(
            "偏差：中位 {:.4}、P95 {:.4}、最大 {:.4}（字高），{} 个字",
            all[all.len() / 2],
            all[all.len() * 95 / 100],
            all[all.len() - 1],
            all.len()
        );
    });
}
