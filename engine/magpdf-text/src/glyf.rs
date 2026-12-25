//! 装进 PDF 之前改子集字体文件（方案 5.4）：
//!
//! - CFF 轮廓改成 TrueType 轮廓（[`cff_to_truetype`]）。`subsetter` 去掉了 `cmap` 表，而 PDFium 装 CFF 字体的办法
//!   （`FPDFText_LoadFont`）只靠字体的 `cmap` 写 ToUnicode，复制、查找出来的字全错；它还把 CFF 写进 `FontFile`
//!   （规范里只给 Type 1 用），别的阅读器可能打不开。改成 TrueType 轮廓就能走 `FPDFText_LoadCidType2Font`，
//!   ToUnicode 和 CIDToGIDMap 由 [`crate::subset`] 写。
//! - 内置字体的名字前面加子集标记（[`with_subset_tag`]），写进 PDF 是 `ABCDEF+MagPDFHei-Regular` 这样。
//!
//! 两样都只动子集：字形号、进距不变，内容流里的字符码照旧。

use kurbo::{BezPath, CubicBez, Point};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::{FontRef, TableProvider};
use skrifa::{GlyphId, MetadataProvider};
use write_fonts::FontBuilder;
use write_fonts::tables::glyf::{GlyfLocaBuilder, Glyph, SimpleGlyph};
use write_fonts::tables::loca::LocaFormat;
use write_fonts::types::Tag;

use crate::error::{EditError, Result};

/// 三次曲线拆成二次曲线时允许差多少（字体单位，一个 em 一般是 1000）：比取整到整数单位的误差还小。
const CUBIC_TOLERANCE: f64 = 0.5;

/// 子集标记 6 个大写字母能表示的个数。
const TAG_SPACE: u64 = 26_u64.pow(6);

/// `name` 表里 PostScript 名的编号。
const POSTSCRIPT_NAME_ID: u16 = 6;

/// 把 CFF 轮廓的子集字体改成 TrueType 轮廓：`glyf`、`loca`、`maxp`、`hmtx`、`head`、`hhea` 重写，名字、
/// `post` 照抄。字形号和进距不变；轮廓坐标取整到字体单位，三次曲线换成二次曲线。
pub(crate) fn cff_to_truetype(data: &[u8]) -> Result<Vec<u8>> {
    let font = FontRef::new(data).map_err(|e| broken(&e.to_string()))?;
    let glyphs = font
        .maxp()
        .map_err(|e| broken(&e.to_string()))?
        .num_glyphs();
    let hmtx = font.hmtx().map_err(|e| broken(&e.to_string()))?;
    let outlines = font.outline_glyphs();

    let mut builder = GlyfLocaBuilder::new();
    let mut metrics = Vec::with_capacity(usize::from(glyphs) * 4);
    let (mut most_points, mut most_contours) = (0_usize, 0_usize);
    for gid in 0..glyphs {
        let id = GlyphId::new(u32::from(gid));
        let mut pen = QuadPen::default();
        if let Some(outline) = outlines.get(id) {
            let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::default());
            outline
                .draw(settings, &mut pen)
                .map_err(|e| broken(&format!("第 {gid} 个字形画不出来：{e}")))?;
        }
        // TrueType 的 lsb 要等于轮廓的最左边：不一样时画出来的字会整个挪开
        let left = if pen.path.elements().is_empty() {
            builder
                .add_glyph(&Glyph::Empty)
                .map_err(|e| broken(&e.to_string()))?;
            0
        } else {
            // CFF 外轮廓是逆时针，TrueType 是顺时针
            let glyph = SimpleGlyph::from_bezpath(&pen.path.reverse_subpaths())
                .map_err(|e| broken(&format!("第 {gid} 个字形的轮廓不对：{e:?}")))?;
            most_contours = most_contours.max(glyph.contours.len());
            most_points = most_points.max(glyph.contours.iter().map(|c| c.len()).sum());
            let left = glyph.bbox.x_min;
            builder
                .add_glyph(&glyph)
                .map_err(|e| broken(&e.to_string()))?;
            left
        };
        metrics.extend(hmtx.advance(id).unwrap_or(0).to_be_bytes());
        metrics.extend(left.to_be_bytes());
    }
    let (glyf, loca, format) = builder.build();

    let mut head = table(&font, b"head")?;
    let long = u16::from(format == LocaFormat::Long);
    // indexToLocFormat
    put(&mut head, 50, long)?;
    let mut hhea = table(&font, b"hhea")?;
    // numberOfHMetrics：每个字形都写全
    put(&mut hhea, 34, glyphs)?;
    let most = |value: usize| u16::try_from(value).map_err(|_| broken("字形的点太多"));
    let mut maxp = 0x0001_0000_u32.to_be_bytes().to_vec();
    // numGlyphs、maxPoints、maxContours、组合字形的点和轮廓数（没有）、maxZones，剩下的给指令用，这里没有指令
    for value in [glyphs, most(most_points)?, most(most_contours)?, 0, 0, 2] {
        maxp.extend(value.to_be_bytes());
    }
    maxp.resize(32, 0);

    let glyf = write_fonts::dump_table(&glyf).map_err(|e| broken(&e.to_string()))?;
    let loca = write_fonts::dump_table(&loca).map_err(|e| broken(&e.to_string()))?;
    let mut out = FontBuilder::new();
    out.add_raw(Tag::new(b"head"), head)
        .add_raw(Tag::new(b"hhea"), hhea)
        .add_raw(Tag::new(b"hmtx"), metrics)
        .add_raw(Tag::new(b"maxp"), maxp)
        .add_raw(Tag::new(b"glyf"), glyf)
        .add_raw(Tag::new(b"loca"), loca);
    for tag in [b"name", b"post"] {
        if let Ok(data) = table(&font, tag) {
            out.add_raw(Tag::new(tag), data);
        }
    }
    Ok(out.build())
}

/// 画轮廓的笔：三次曲线拆成二次曲线。
#[derive(Default)]
struct QuadPen {
    path: BezPath,
    current: Point,
}

fn point(x: f32, y: f32) -> Point {
    Point::new(f64::from(x), f64::from(y))
}

impl OutlinePen for QuadPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.current = point(x, y);
        self.path.move_to(self.current);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.current = point(x, y);
        self.path.line_to(self.current);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.current = point(x, y);
        self.path.quad_to(point(cx0, cy0), self.current);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let end = point(x, y);
        let cubic = CubicBez::new(self.current, point(cx0, cy0), point(cx1, cy1), end);
        for (_, _, quad) in cubic.to_quads(CUBIC_TOLERANCE) {
            self.path.quad_to(quad.p1, quad.p2);
        }
        self.current = end;
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

/// PostScript 名（`name` 表 ID 6）前面加上子集标记：六个大写字母加加号（PDF 32000-1 9.6.4）。字母由子集的内容
/// 算出来，内容不一样的子集名字不一样。
pub(crate) fn with_subset_tag(data: &[u8]) -> Result<Vec<u8>> {
    let font = FontRef::new(data).map_err(|e| broken(&e.to_string()))?;
    let name = table(&font, b"name")?;
    let renamed = prefix_postscript_name(&name, &format!("{}+", subset_tag(data)))?;
    let mut out = FontBuilder::new();
    out.add_raw(Tag::new(b"name"), renamed);
    out.copy_missing_tables(font);
    Ok(out.build())
}

/// 按内容算的 6 个大写字母（FNV-1a）。
fn subset_tag(data: &[u8]) -> String {
    let hash = data.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    let mut rest = hash % TAG_SPACE;
    (0..6)
        .map(|_| {
            let letter = char::from(b'A' + u8::try_from(rest % 26).unwrap_or(0));
            rest /= 26;
            letter
        })
        .collect()
}

/// 重写 `name` 表（格式 0），PostScript 名的每条记录前面加 `prefix`。
fn prefix_postscript_name(name: &[u8], prefix: &str) -> Result<Vec<u8>> {
    let read = |at: usize| {
        name.get(at..at + 2)
            .and_then(|b| b.try_into().ok())
            .map(u16::from_be_bytes)
            .ok_or_else(|| broken("name 表读到了外面"))
    };
    let count = usize::from(read(2)?);
    let storage = usize::from(read(4)?);
    let mut records = Vec::with_capacity(count * 12);
    let mut strings = Vec::new();
    for index in 0..count {
        let at = 6 + 12 * index;
        let platform = read(at)?;
        let id = read(at + 6)?;
        let length = usize::from(read(at + 8)?);
        let start = storage + usize::from(read(at + 10)?);
        let value = name
            .get(start..start + length)
            .ok_or_else(|| broken("name 表的字符串超出了表"))?;
        let mut text = Vec::new();
        if id == POSTSCRIPT_NAME_ID {
            // Unicode、Windows 平台是 UTF-16BE，Macintosh 平台是单字节（前缀都是 ASCII）
            if platform == 1 {
                text.extend(prefix.bytes());
            } else {
                text.extend(prefix.encode_utf16().flat_map(u16::to_be_bytes));
            }
        }
        text.extend_from_slice(value);
        records.extend_from_slice(
            name.get(at..at + 8)
                .ok_or_else(|| broken("name 表读到了外面"))?,
        );
        let length = u16::try_from(text.len()).map_err(|_| broken("name 表太大"))?;
        let offset = u16::try_from(strings.len()).map_err(|_| broken("name 表太大"))?;
        records.extend(length.to_be_bytes());
        records.extend(offset.to_be_bytes());
        strings.extend(text);
    }
    let count = u16::try_from(count).map_err(|_| broken("name 表太大"))?;
    let storage = u16::try_from(6 + records.len()).map_err(|_| broken("name 表太大"))?;
    let mut out = Vec::with_capacity(usize::from(storage) + strings.len());
    out.extend(0_u16.to_be_bytes());
    out.extend(count.to_be_bytes());
    out.extend(storage.to_be_bytes());
    out.extend(records);
    out.extend(strings);
    Ok(out)
}

fn table(font: &FontRef<'_>, tag: &[u8; 4]) -> Result<Vec<u8>> {
    font.table_data(Tag::new(tag))
        .map(|data| data.as_bytes().to_vec())
        .ok_or_else(|| broken(&format!("没有 {} 表", String::from_utf8_lossy(tag))))
}

/// 在 `data` 的 `at` 处写一个大端 16 位数。
fn put(data: &mut [u8], at: usize, value: u16) -> Result<()> {
    data.get_mut(at..at + 2)
        .ok_or_else(|| broken("表太短"))?
        .copy_from_slice(&value.to_be_bytes());
    Ok(())
}

fn broken(what: &str) -> EditError {
    EditError::Subset(format!("改子集字体：{what}"))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use kurbo::Shape;
    use skrifa::raw::model::pen::PathElement;

    use super::*;
    use crate::fontfile::FontFace;
    use crate::subset::{Subset, space_out, subset_face};
    use crate::testutil::builtin_fonts_dir;

    fn subset_of(face: &FontFace, text: &str) -> Subset {
        let mut glyphs = BTreeSet::from([0]);
        let mut codepoints = BTreeMap::new();
        for ch in text.chars() {
            let gid = face.glyph_for_char(ch).expect("字体里有这个字");
            glyphs.insert(gid);
            codepoints.insert(gid, ch);
        }
        subset_face(face, &glyphs, &codepoints).expect("做得出子集")
    }

    /// 字形轮廓的外框和面积（顺时针、逆时针面积的符号相反）。
    fn shape(face: &FontFace, gid: u16) -> (kurbo::Rect, f64) {
        let mut path = BezPath::new();
        for element in face.outline(gid).unwrap_or_default() {
            match element {
                PathElement::MoveTo { x, y } => path.move_to(point(x, y)),
                PathElement::LineTo { x, y } => path.line_to(point(x, y)),
                PathElement::QuadTo { cx0, cy0, x, y } => {
                    path.quad_to(point(cx0, cy0), point(x, y))
                }
                PathElement::CurveTo {
                    cx0,
                    cy0,
                    cx1,
                    cy1,
                    x,
                    y,
                } => path.curve_to(point(cx0, cy0), point(cx1, cy1), point(x, y)),
                PathElement::Close => path.close_path(),
            }
        }
        (path.bounding_box(), path.area())
    }

    /// CFF 子集改成 TrueType：字形号、进距（含加上的字距）不变，轮廓差不到一个单位，方向反过来。
    #[test]
    fn cff_outlines_become_truetype_without_changing_the_glyphs() {
        let Some(dir) = builtin_fonts_dir() else {
            return;
        };
        let face = FontFace::from_path(&dir.join("MagPDFSong-Regular.otf"), 0).unwrap();
        let mut subset = subset_of(&face, "提单号 BL-0042 收货人：上海“iWM”——@&");
        space_out(&mut subset, 100).unwrap();
        assert!(subset.cff);
        let before = FontFace::from_bytes(subset.data.clone(), 0, "cff").unwrap();
        let after = FontFace::from_bytes(cff_to_truetype(&subset.data).unwrap(), 0, "ttf").unwrap();
        assert!(!after.is_cff());
        assert_eq!(after.num_glyphs(), before.num_glyphs());
        assert_eq!(after.units_per_em(), before.units_per_em());
        assert_eq!(after.postscript_name(), "MagPDFSong-Regular");
        for gid in 1..after.num_glyphs() {
            assert_eq!(after.advance_1000(gid), before.advance_1000(gid), "{gid}");
            assert_eq!(after.has_outline(gid), before.has_outline(gid), "{gid}");
            if !before.has_outline(gid) {
                continue;
            }
            let ((a, a_area), (b, b_area)) = (shape(&before, gid), shape(&after, gid));
            for (x, y) in [(a.x0, b.x0), (a.y0, b.y0), (a.x1, b.x1), (a.y1, b.y1)] {
                assert!((x - y).abs() <= 1.0, "{gid}：{a:?} {b:?}");
            }
            assert!(
                (a_area + b_area).abs() <= a_area.abs() * 0.01 + 100.0,
                "{gid}：{a_area} {b_area}"
            );
        }
    }

    /// 子集标记：六个大写字母加加号放在 PostScript 名前面，内容一样标记一样，不一样就不一样；整个文件的校验和对得上。
    #[test]
    fn the_subset_tag_goes_in_front_of_the_postscript_name() {
        let path = std::path::Path::new(r"C:\Windows\Fonts\arial.ttf");
        if !path.is_file() {
            return;
        }
        let face = FontFace::from_path(path, 0).unwrap();
        let tagged = |text: &str| {
            let data = with_subset_tag(&subset_of(&face, text).data).unwrap();
            let sum = data.chunks(4).fold(0_u32, |sum, chunk| {
                let mut word = [0; 4];
                word[..chunk.len()].copy_from_slice(chunk);
                sum.wrapping_add(u32::from_be_bytes(word))
            });
            assert_eq!(sum, 0xB1B0_AFBA);
            let read = FontFace::from_bytes(data, 0, "tagged").unwrap();
            assert_eq!(read.advance_1000(1), subset_of(&face, text).advance[&1]);
            read.postscript_name().to_owned()
        };
        let name = tagged("ACME");
        let (tag, rest) = name.split_once('+').expect("有子集标记");
        assert!(
            tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()),
            "{name}"
        );
        assert_eq!(rest, face.postscript_name());
        assert_eq!(tagged("ACME"), name);
        assert_ne!(tagged("BOLT"), name);
    }
}
