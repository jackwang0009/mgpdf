//! 修改已有文字的三级回退（方案 5.2、V08「改一行字」）。
//!
//! 顺序：
//! 1. **用原字体**：嵌入子集里已经有这些字形 → 通过 [`FontMap`] 反查字符码 →
//!    `FPDFText_SetCharcodes`，不动字体、尽量保持原样式；
//! 2. **补字形**：嵌入的是整字体，或系统里有同名字体 → 塑形、子集化、把新字体载入文档，
//!    用新文字对象替换旧对象；
//! 3. **换字体**：用 [`FontLibrary`] 按族/字重/斜体匹配 → 同样嵌入子集（Identity-H + ToUnicode），
//!    并在结果里把 [`EditOutcome::font_replaced`] 设为 `true` 供 UI 提示。
//!
//! 「某一级不适用」用 [`TierSkipped`] 记下原因，继续下一级；三级都不行才返回
//! [`crate::EditError::NoTier`]。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use pdfium_sys::{Document, LoadedFont, Page, PageObject};

use crate::error::{EditError, Result};
use crate::fontfile::{FontFace, coverage};
use crate::fontmap::{self, EncodingKind, FontMap};
use crate::fontmatch::{FLAG_ITALIC, Family, FontLibrary};
use crate::glyf;
use crate::glyph::{Glyph, PageText};
use crate::layout::{LayoutParams, analyze};
use crate::shaping;
use crate::subset::{self, Subset, subset_face};

/// 要改哪一段文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditTarget {
    /// 布局分析得到的行号（从 0 开始）。
    Line { index: usize },
    /// [`PageText::glyphs`] 里的半开区间 `[start, end)`。
    GlyphRange { start: usize, end: usize },
}

impl EditTarget {
    pub fn line(index: usize) -> Self {
        Self::Line { index }
    }

    pub fn glyph_range(start: usize, end: usize) -> Self {
        Self::GlyphRange { start, end }
    }
}

/// 一次改字请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditRequest {
    /// 页码，从 0 开始。
    pub page: usize,
    pub target: EditTarget,
    pub new_text: String,
}

impl EditRequest {
    pub fn line(page: usize, line: usize, new_text: impl Into<String>) -> Self {
        Self {
            page,
            target: EditTarget::line(line),
            new_text: new_text.into(),
        }
    }
}

/// 实际落下的回退级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditTier {
    Tier1,
    Tier2,
    Tier3,
}

impl EditTier {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Tier1 => 1,
            Self::Tier2 => 2,
            Self::Tier3 => 3,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tier1 => "tier1",
            Self::Tier2 => "tier2",
            Self::Tier3 => "tier3",
        }
    }
}

impl fmt::Display for EditTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 某一级被跳过的原因（软失败，不是流程终止）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TierSkipped {
    MapUnavailable {
        reason: String,
    },
    MissingGlyphs {
        tier: EditTier,
        chars: Vec<char>,
    },
    NotEmbedded,
    NoSameNameFont {
        name: String,
    },
    NoFamilyMatch {
        family: String,
    },
    Shape {
        reason: String,
    },
    Subset {
        reason: String,
    },
    LoadFont {
        reason: String,
    },
    SetCharcodesFailed,
    ReplaceFailed {
        reason: String,
    },
    /// 生成的字放进页面读回来，和要写的字不一样（这一级写出来的字会变样），换下一级。
    ReadBackDiffers {
        tier: EditTier,
    },
}

impl fmt::Display for TierSkipped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MapUnavailable { reason } => write!(f, "第 1 级：字体映射不可用（{reason}）"),
            Self::MissingGlyphs { tier, chars } => {
                write!(f, "{tier}：缺少 {} 个字形", chars.len())
            }
            Self::NotEmbedded => f.write_str("第 2 级：嵌入的不是整字体"),
            Self::NoSameNameFont { name } => {
                write!(f, "第 2 级：系统里找不到同名字体 {name}")
            }
            Self::NoFamilyMatch { family } => {
                write!(f, "第 3 级：按族 {family:?} 匹配不到能覆盖新字的字体")
            }
            Self::Shape { reason } => write!(f, "塑形失败：{reason}"),
            Self::Subset { reason } => write!(f, "子集化失败：{reason}"),
            Self::LoadFont { reason } => write!(f, "载入新字体失败：{reason}"),
            Self::SetCharcodesFailed => f.write_str("第 1 级：SetCharcodes 失败"),
            Self::ReplaceFailed { reason } => write!(f, "替换文字对象失败：{reason}"),
            Self::ReadBackDiffers { tier } => {
                write!(f, "{tier}：写进去再读出来的字和要写的不一样")
            }
        }
    }
}

/// 改字成功后的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    pub tier: EditTier,
    /// 第 3 级换了字体时为 `true`，UI 应提示用户。
    pub font_replaced: bool,
    pub skipped: Vec<TierSkipped>,
    /// 保存前后的字节差；本次改页内不统计，留给调用方保存后再填。
    pub bytes_delta: Option<i64>,
}

impl EditOutcome {
    fn ok(tier: EditTier, font_replaced: bool, skipped: Vec<TierSkipped>) -> Self {
        Self {
            tier,
            font_replaced,
            skipped,
            bytes_delta: None,
        }
    }
}

/// 改一行（或一段字形）的文字，按 5.2 的三级回退执行。
///
/// 成功时已经调用过 [`Page::generate_content`]；调用方负责 `save`。
pub fn edit_line(doc: &Document<'_>, req: &EditRequest) -> Result<EditOutcome> {
    let page = doc.page(req.page)?;
    let params = LayoutParams::default();
    let page_text = PageText::from_page(&page, params.ruling_max_thickness)
        .map_err(|_| EditError::NoTextPage)?;
    let layout = analyze(&page_text, &params);
    let glyph_indices = resolve_target(&page_text, &layout, req)?;
    let resolved = inspect_target(&page_text, &glyph_indices)?;
    apply_tiers(doc, &page, &resolved, &req.new_text)
}

fn resolve_target(
    page_text: &PageText,
    layout: &crate::layout::Layout,
    req: &EditRequest,
) -> Result<Vec<usize>> {
    match req.target {
        EditTarget::Line { index } => {
            let line = layout.lines.get(index).ok_or(EditError::NoSuchLine {
                page: req.page,
                line: index,
                lines: layout.lines.len(),
            })?;
            Ok(line.glyphs.clone())
        }
        EditTarget::GlyphRange { start, end } => {
            if start > end || end > page_text.glyphs.len() {
                return Err(EditError::NoSuchLine {
                    page: req.page,
                    line: start,
                    lines: page_text.glyphs.len(),
                });
            }
            Ok((start..end).collect())
        }
    }
}

struct ResolvedLine {
    object_id: usize,
    sample: String,
    font_name: String,
    weight: i32,
    italic: bool,
}

fn inspect_target(page_text: &PageText, indices: &[usize]) -> Result<ResolvedLine> {
    let glyphs: Vec<&Glyph> = indices
        .iter()
        .filter_map(|&i| page_text.glyphs.get(i))
        .filter(|g| !g.generated)
        .collect();
    if glyphs.is_empty() {
        return Err(EditError::NotEditable);
    }
    if glyphs.iter().any(|g| g.blocks_editing()) {
        return Err(EditError::NotEditable);
    }
    let mut obj_ids: Vec<usize> = glyphs.iter().filter_map(|g| g.text_object).collect();
    obj_ids.sort_unstable();
    obj_ids.dedup();
    if obj_ids.len() != 1 {
        return Err(EditError::MixedLine);
    }
    let font_ids: BTreeSet<u32> = glyphs.iter().map(|g| g.font_id).collect();
    let mut font_ids = font_ids.into_iter();
    let (Some(font_id), None) = (font_ids.next(), font_ids.next()) else {
        return Err(EditError::MixedLine);
    };
    let info = page_text.font(font_id);
    let sample: String = glyphs
        .iter()
        .filter_map(|g| char::from_u32(g.unicode))
        .collect();
    Ok(ResolvedLine {
        object_id: obj_ids[0],
        sample,
        font_name: info.map(|f| f.name.clone()).unwrap_or_default(),
        weight: info.and_then(|f| f.weight).unwrap_or(400),
        italic: info.is_some_and(|f| f.flags & FLAG_ITALIC as i32 != 0),
    })
}

fn apply_tiers(
    doc: &Document<'_>,
    page: &Page<'_>,
    line: &ResolvedLine,
    new_text: &str,
) -> Result<EditOutcome> {
    let mut skipped = Vec::new();
    match try_tier1(page, line, new_text) {
        Ok(()) => return Ok(EditOutcome::ok(EditTier::Tier1, false, skipped)),
        Err(SkipOrErr::Skip(s)) => skipped.push(s),
        Err(SkipOrErr::Err(e)) => return Err(e),
    }
    match try_tier2(doc, page, line, new_text) {
        Ok(()) => return Ok(EditOutcome::ok(EditTier::Tier2, false, skipped)),
        Err(SkipOrErr::Skip(s)) => skipped.push(s),
        Err(SkipOrErr::Err(e)) => return Err(e),
    }
    match try_tier3(doc, page, line, new_text) {
        Ok(()) => return Ok(EditOutcome::ok(EditTier::Tier3, true, skipped)),
        Err(SkipOrErr::Skip(s)) => skipped.push(s),
        Err(SkipOrErr::Err(e)) => return Err(e),
    }
    let detail = skipped
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("；");
    Err(EditError::NoTier(detail))
}

pub(crate) enum SkipOrErr {
    Skip(TierSkipped),
    Err(EditError),
}

impl fmt::Display for SkipOrErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Skip(skipped) => skipped.fmt(f),
            Self::Err(error) => error.fmt(f),
        }
    }
}

impl From<EditError> for SkipOrErr {
    fn from(value: EditError) -> Self {
        Self::Err(value)
    }
}

fn object_index(page: &Page<'_>, handle_id: usize) -> Result<usize> {
    for i in 0..page.object_count() {
        if page.object(i).is_some_and(|o| o.handle_id() == handle_id) {
            return Ok(i);
        }
    }
    Err(EditError::NoTextPage)
}

fn text_object<'p>(page: &'p Page<'_>, handle_id: usize) -> Result<(usize, PageObject<'p>)> {
    let idx = object_index(page, handle_id)?;
    let obj = page.object(idx).ok_or(EditError::NoTextPage)?;
    if !obj.is_text() {
        return Err(EditError::NoTextPage);
    }
    Ok((idx, obj))
}

/// 嵌入字体程序（FontFile）的进程内缓存上限。完整嵌入的中文字体单份约 10 MB，只留最近几份。
const MAX_EMBEDDED_FACES: usize = 8;

struct EmbeddedFaceEntry {
    hash: u64,
    face: Arc<FontFace>,
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 按字节内容缓存已打开的嵌入 `FontFace`（含懒建立的 `gid_to_char` 反向表）。
///
/// 命中时逐字节核对内容，杜绝哈希碰撞；同一份大字体在第 1 级探查完落到第 2 级、
/// 或同一文档连续改多行时不必重复解析字体与 cmap。
pub(crate) fn cached_embedded_face(data: Vec<u8>) -> Result<Arc<FontFace>> {
    static CACHE: OnceLock<Mutex<VecDeque<EmbeddedFaceEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    let hash = fnv1a_64(&data);
    if let Ok(guard) = cache.lock() {
        for entry in guard.iter() {
            if entry.hash == hash && entry.face.data() == data.as_slice() {
                return Ok(Arc::clone(&entry.face));
            }
        }
    }
    let face = Arc::new(FontFace::from_bytes(data, 0, "embedded")?);
    if let Ok(mut guard) = cache.lock() {
        for entry in guard.iter() {
            if entry.hash == hash && entry.face.data() == face.data() {
                return Ok(Arc::clone(&entry.face));
            }
        }
        while guard.len() >= MAX_EMBEDDED_FACES {
            guard.pop_front();
        }
        guard.push_back(EmbeddedFaceEntry {
            hash,
            face: Arc::clone(&face),
        });
    }
    Ok(face)
}

/// 从页面文字对象的字体构造 [`FontMap`]。
///
/// PDFium（原版和修补版都）没有 `FPDFFont_GetCharcodeFromUnicode`，这里用嵌入字体程序的 cmap：
/// Type0/Identity-H 下字符码等于 GID；若探测到按 Unicode 单字节当字符码（简单字体的常见情况），
/// 则按简单编码建表。未嵌入时不能用 PDFium 的替代字体 cmap，否则字符码会对不上。
pub fn font_map_from_page_font(font: &pdfium_sys::Font<'_>, sample: &str, needed: &str) -> FontMap {
    if font.is_type3() {
        return FontMap::Unavailable {
            reason: "Type3 字体".into(),
        };
    }
    if font.is_embedded() == Some(true) {
        let Some(data) = font.font_data() else {
            return FontMap::Unavailable {
                reason: "读不到嵌入字体程序".into(),
            };
        };
        let face = match cached_embedded_face(data) {
            Ok(f) => f,
            Err(e) => {
                return FontMap::Unavailable {
                    reason: e.to_string(),
                };
            }
        };
        let encoding = detect_encoding(font, &face, sample);
        return build_map_from_face(&face, encoding);
    }
    // 未嵌入：不能用 PDFium 替代字体的 cmap（字符码会对不上）。
    // 同名系统字体的 cmap 与阅读器解析该 BaseFont 时一致，简单改写可以留在第 1 级。
    let base = font.base_name();
    let name = subset::strip_subset_prefix(&base);
    let lib = FontLibrary::shared();
    if let Some(cand) = same_name_font(lib, name) {
        match lib.face(cand) {
            Ok(face) => {
                // 用页面字体的 glyph_width 判断 Identity-H 还是简单编码。
                // 同名系统字体被 PDFium 选为替代字体时，宽度与真实字符码一致。
                let encoding = detect_encoding(font, &face, sample);
                return build_map_from_face_chars(&face, encoding, needed);
            }
            Err(e) => {
                return FontMap::Unavailable {
                    reason: format!("同名系统字体无法打开：{e}"),
                };
            }
        }
    }
    FontMap::Unavailable {
        reason: "字体未嵌入，不能用替代字体的 cmap 反查原字符码".into(),
    }
}

fn detect_encoding(font: &pdfium_sys::Font<'_>, face: &FontFace, sample: &str) -> EncodingKind {
    let probe = sample.chars().find_map(|ch| {
        if ch.is_whitespace() {
            return None;
        }
        face.glyph_for_char(ch).map(|gid| (ch, gid))
    });
    let Some((ch, gid)) = probe else {
        return if sample.chars().any(|c| (c as u32) > 0x7F) {
            EncodingKind::IdentityH
        } else {
            EncodingKind::Simple
        };
    };
    let size = 12.0;
    let w_gid = font.glyph_width(u32::from(gid), size);
    let w_simple = if (ch as u32) <= 255 {
        font.glyph_width(ch as u32, size)
    } else {
        None
    };
    if w_gid.is_some_and(|w| w > 0.0) {
        EncodingKind::IdentityH
    } else if w_simple.is_some_and(|w| w > 0.0) {
        EncodingKind::Simple
    } else if (ch as u32) > 0x7F {
        EncodingKind::IdentityH
    } else {
        EncodingKind::Simple
    }
}

fn build_map_from_face(face: &FontFace, encoding: EncodingKind) -> FontMap {
    let limit = face.num_glyphs();
    let map = face.glyph_to_char_map();
    let mut charcode_to_unicode = Vec::with_capacity(map.len());
    let mut charcode_to_gid = Vec::with_capacity(map.len());
    for (&gid, &ch) in map.range(..limit) {
        let code = match encoding {
            EncodingKind::Simple if (ch as u32) <= 255 => ch as u32,
            _ => u32::from(gid),
        };
        charcode_to_unicode.push((code, ch as u32));
        charcode_to_gid.push((code, u32::from(gid)));
    }
    fontmap::build_table(encoding, charcode_to_unicode, charcode_to_gid)
}

/// 只为需要的字符建表。未嵌入系统字体往往是整份 CJK，遍历全部 GID 在 debug 下会极慢。
fn build_map_from_face_chars(face: &FontFace, encoding: EncodingKind, needed: &str) -> FontMap {
    let mut charcode_to_unicode = Vec::new();
    let mut charcode_to_gid = Vec::new();
    let mut seen = Vec::new();
    for ch in needed.chars() {
        if seen.contains(&ch) {
            continue;
        }
        seen.push(ch);
        let Some(gid) = face.glyph_for_char(ch) else {
            continue;
        };
        let code = match encoding {
            EncodingKind::Simple if (ch as u32) <= 255 => ch as u32,
            _ => u32::from(gid),
        };
        charcode_to_unicode.push((code, ch as u32));
        charcode_to_gid.push((code, u32::from(gid)));
    }
    fontmap::build_table(encoding, charcode_to_unicode, charcode_to_gid)
}

fn try_tier1(
    page: &Page<'_>,
    line: &ResolvedLine,
    new_text: &str,
) -> std::result::Result<(), SkipOrErr> {
    let (_idx, obj) = text_object(page, line.object_id)?;
    let font = obj.font().ok_or(EditError::NoTextPage)?;
    if font.is_type3() {
        return Err(SkipOrErr::Err(EditError::Type3Font));
    }
    let needed: String = line.sample.chars().chain(new_text.chars()).collect();
    let map = font_map_from_page_font(&font, &line.sample, &needed);
    if let FontMap::Unavailable { reason } = &map {
        return Err(SkipOrErr::Skip(TierSkipped::MapUnavailable {
            reason: reason.clone(),
        }));
    }
    let charcodes = match fontmap::tier1_charcodes(&map, new_text) {
        Ok(codes) => codes,
        Err(chars) => {
            return Err(SkipOrErr::Skip(TierSkipped::MissingGlyphs {
                tier: EditTier::Tier1,
                chars,
            }));
        }
    };
    // 优先 SetText：靠原字体 ToUnicode 反查字符码，避免「按 GID 当 CID」在非 Identity
    // 字体上写坏内容流（例如 DengXian 子集会出现整段文字被清空）。
    // SetText 失败再退回 SetCharcodes（Identity-H 且 ToUnicode 不完整时仍可用）。
    // 未嵌入时 SetText 可能走 PDFium 替代字体 cmap，字符码会写错，只用同名系统字体推出的码。
    let wrote = if font.is_embedded() == Some(true) {
        match obj.set_text(new_text) {
            Ok(()) => true,
            Err(_) => obj.set_charcodes(&charcodes),
        }
    } else {
        obj.set_charcodes(&charcodes)
    };
    if !wrote {
        return Err(SkipOrErr::Skip(TierSkipped::SetCharcodesFailed));
    }
    obj.mark_modified().map_err(EditError::from)?;
    page.generate_content().map_err(EditError::from)?;
    Ok(())
}

fn try_tier2(
    doc: &Document<'_>,
    page: &Page<'_>,
    line: &ResolvedLine,
    new_text: &str,
) -> std::result::Result<(), SkipOrErr> {
    let (idx, obj) = text_object(page, line.object_id)?;
    let font = obj.font().ok_or(EditError::NoTextPage)?;
    if font.is_type3() {
        return Err(SkipOrErr::Err(EditError::Type3Font));
    }
    let base = if font.base_name().is_empty() {
        line.font_name.clone()
    } else {
        font.base_name()
    };
    let name = subset::strip_subset_prefix(&base).to_owned();

    if let Some(face) = embedded_full_face(&font, new_text) {
        return replace_with_face(doc, page, idx, &obj, &face, new_text);
    }
    let lib = FontLibrary::shared();
    let Some(cand) = same_name_font(lib, &name) else {
        return Err(SkipOrErr::Skip(TierSkipped::NoSameNameFont { name }));
    };
    let face = lib.face(cand)?;
    let miss = coverage(&face, new_text).missing;
    if !miss.is_empty() {
        return Err(SkipOrErr::Skip(TierSkipped::MissingGlyphs {
            tier: EditTier::Tier2,
            chars: miss,
        }));
    }
    replace_with_face(doc, page, idx, &obj, &face, new_text)
}

pub(crate) fn embedded_full_face(
    font: &pdfium_sys::Font<'_>,
    new_text: &str,
) -> Option<Arc<FontFace>> {
    if font.is_embedded() != Some(true) {
        return None;
    }
    let data = font.font_data()?;
    let face = cached_embedded_face(data).ok()?;
    let miss = coverage(&face, new_text).missing;
    if miss.is_empty() {
        // 名字带子集前缀但数据其实覆盖了新字：仍可作为「补字形」来源
        //（嵌入子集恰好含新字时会在第 1 级就处理，走到这里说明第 1 级映射不可用）。
        Some(face)
    } else {
        None
    }
}

fn try_tier3(
    doc: &Document<'_>,
    page: &Page<'_>,
    line: &ResolvedLine,
    new_text: &str,
) -> std::result::Result<(), SkipOrErr> {
    let (idx, obj) = text_object(page, line.object_id)?;
    let font = obj.font().ok_or(EditError::NoTextPage)?;
    let base = if font.base_name().is_empty() {
        line.font_name.clone()
    } else {
        font.base_name()
    };
    let name = subset::strip_subset_prefix(&base);
    let family = Family::from_name(name);
    let lib = FontLibrary::shared();
    let Some(cand) = covering_match(lib, family, line.weight, line.italic, new_text) else {
        return Err(SkipOrErr::Skip(TierSkipped::NoFamilyMatch {
            family: format!("{family:?}"),
        }));
    };
    let face = lib.face(cand)?;
    replace_with_face(doc, page, idx, &obj, &face, new_text)
}

/// 系统字体（和内置字体）里有没有一份能覆盖 `text`、又允许嵌入的（测试按机器上有没有中文字体决定试不试）。
pub fn has_covering_font(lib: &FontLibrary, family: Family, text: &str) -> bool {
    covering_match(lib, family, 400, false, text).is_some()
}

pub(crate) fn covering_match<'a>(
    lib: &'a FontLibrary,
    family: Family,
    weight: i32,
    italic: bool,
    text: &str,
) -> Option<&'a crate::fontmatch::Candidate> {
    let family = family_for_text(family, text);
    lib.ranked(family, weight, italic)
        .into_iter()
        .find(|c| face_covers(lib, c, text))
}

/// 西文字体写中文：先找对应的中文字体（衬线 → 宋体，其余 → 黑体），不然排在前面的西文字体都写不出，
/// 落到不管字重的兜底里（Helvetica 改中文曾经换成 NotoSansSC-Thin）。
fn family_for_text(family: Family, text: &str) -> Family {
    let cjk = text.chars().any(is_cjk);
    match family {
        Family::Serif if cjk => Family::Song,
        Family::Sans | Family::Mono | Family::Unknown if cjk => Family::Hei,
        other => other,
    }
}

/// 同 [`covering_match`]，要粗体、斜体时先挑有这种样式的字体文件（按字体文件自己的粗体、斜体标记，不是按名字
/// 猜的字重）：粗斜体 → 粗体 → 斜体 → 常规，覆盖这些字的字体里一个有样式的都没有就用常规体，不报错。
/// 不要粗体、斜体时和 [`covering_match`] 字重 400 的结果一样。在 [`FontLibrary::ranked_tiers`] 的两段里先后找：
/// 只在别的都写不出时用的内置字体，不会因为它有真的粗体就排到前面来。
pub(crate) fn covering_match_styled<'a>(
    lib: &'a FontLibrary,
    family: Family,
    bold: bool,
    italic: bool,
    text: &str,
) -> Option<&'a crate::fontmatch::Candidate> {
    let cjk = text.chars().any(is_cjk);
    let (first, last) = lib.ranked_tiers(
        family_for_text(family, text),
        if bold { 700 } else { 400 },
        italic,
    );
    let mut wanted = Vec::new();
    for style in [(bold, italic), (bold, false), (false, italic)] {
        if style != (false, false) && !wanted.contains(&style) {
            wanted.push(style);
        }
    }
    [first, last].iter().find_map(|tier| {
        for &(want_bold, want_italic) in &wanted {
            let styled = tier
                .iter()
                .copied()
                .filter(|c| c.bold_face == want_bold && c.italic_face == want_italic)
                .filter(|c| !cjk || c.has_hanzi)
                .find(|c| face_covers(lib, c, text));
            if styled.is_some() {
                return styled;
            }
        }
        tier.iter().copied().find(|c| face_covers(lib, c, text))
    })
}

/// 中日韩的字（统一汉字、扩展 A、兼容汉字、假名、谚文、全角标点）。
fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{303f}'
            | '\u{3040}'..='\u{30ff}'
            | '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{ac00}'..='\u{d7af}'
            | '\u{f900}'..='\u{faff}'
            | '\u{ff00}'..='\u{ffef}'
    )
}

fn face_covers(lib: &FontLibrary, cand: &crate::fontmatch::Candidate, text: &str) -> bool {
    lib.face(cand)
        .ok()
        .is_some_and(|f| coverage(&f, text).missing.is_empty())
}

fn replace_with_face(
    doc: &Document<'_>,
    page: &Page<'_>,
    old_index: usize,
    old: &PageObject<'_>,
    face: &FontFace,
    new_text: &str,
) -> std::result::Result<(), SkipOrErr> {
    let new_obj = build_with_face(doc, page, old, face, new_text)?;
    // `remove_object` 会销毁旧对象，必须在插入新对象之前用它的句柄。
    // 这里重新按 index 取出旧对象再移除，避免和 `old` 借用冲突。
    let old_live = page.object(old_index).ok_or(EditError::NoTextPage)?;
    page.remove_object(old_live).map_err(EditError::from)?;
    page.insert_object_at(new_obj, old_index)
        .map_err(EditError::from)?;
    page.generate_content().map_err(EditError::from)?;
    Ok(())
}

/// 用 `face` 的子集生成一个替换 `old` 的文字对象（矩阵、字号、颜色、渲染模式照抄），还没插进页面。
pub(crate) fn build_with_face(
    doc: &Document<'_>,
    page: &Page<'_>,
    old: &PageObject<'_>,
    face: &FontFace,
    new_text: &str,
) -> std::result::Result<PageObject<'static>, SkipOrErr> {
    build_with_face_sized(doc, page, old, face, new_text, None)
}

/// 同 [`build_with_face`]，`size` 有值时新对象用这个 Tf 字号，不照抄旧对象的。
pub(crate) fn build_with_face_sized(
    doc: &Document<'_>,
    page: &Page<'_>,
    old: &PageObject<'_>,
    face: &FontFace,
    new_text: &str,
    size: Option<f32>,
) -> std::result::Result<PageObject<'static>, SkipOrErr> {
    let (subset, charcodes) = subset_text(face, new_text)?;
    let loaded = load_subset_font(doc, &subset)
        .map_err(|reason| SkipOrErr::Skip(TierSkipped::LoadFont { reason }))?;
    let matrix = old.matrix().ok_or_else(|| {
        SkipOrErr::Skip(TierSkipped::ReplaceFailed {
            reason: "读不到文字矩阵".into(),
        })
    })?;
    let size = size.unwrap_or_else(|| old.font_size().unwrap_or(12.0));
    let new_obj = PageObject::new_text(page, &loaded, size, matrix).map_err(EditError::from)?;
    // 复合字体走 Identity-H，字符码必须是子集后的 GID；不要用 SetText（反查 cmap 常得到空 ToUnicode）。
    if !new_obj.set_charcodes(&charcodes) {
        page.destroy_object(new_obj);
        return Err(SkipOrErr::Skip(TierSkipped::SetCharcodesFailed));
    }
    copy_text_style(old, &new_obj);
    Ok(new_obj)
}

/// 把 `old` 的填充色、描边色、文字渲染模式抄到 `new` 上（矩阵、字号建对象时就给了）。
pub(crate) fn copy_text_style(old: &PageObject<'_>, new: &PageObject<'_>) {
    if let Some(c) = old.fill_color() {
        let _ = new.set_fill_color(c);
    }
    if let Some(c) = old.stroke_color() {
        let _ = new.set_stroke_color(c);
    }
    if let Some(m) = old.text_render_mode() {
        let _ = new.set_text_render_mode(m);
    }
}

pub(crate) fn subset_text(
    face: &FontFace,
    text: &str,
) -> std::result::Result<(Subset, Vec<u32>), SkipOrErr> {
    let miss = coverage(face, text).missing;
    if !miss.is_empty() {
        return Err(SkipOrErr::Skip(TierSkipped::MissingGlyphs {
            tier: EditTier::Tier2,
            chars: miss,
        }));
    }
    let shaped = shaping::shape(face.data(), face.index(), text).map_err(|e| {
        SkipOrErr::Skip(TierSkipped::Shape {
            reason: e.to_string(),
        })
    })?;
    if !shaped.missing.is_empty() {
        return Err(SkipOrErr::Skip(TierSkipped::MissingGlyphs {
            tier: EditTier::Tier2,
            chars: shaped.missing,
        }));
    }
    let mut glyphs = BTreeSet::new();
    glyphs.insert(0);
    let mut codepoints = BTreeMap::new();
    for ch in text.chars() {
        if let Some(gid) = face.glyph_for_char(ch) {
            glyphs.insert(gid);
            codepoints.insert(gid, ch);
        }
    }
    for g in &shaped.glyphs {
        glyphs.insert(g.gid);
        if let Some(ch) = text.get(g.cluster..).and_then(|s| s.chars().next()) {
            codepoints.entry(g.gid).or_insert(ch);
        }
    }
    let subset = subset_face(face, &glyphs, &codepoints).map_err(|e| {
        SkipOrErr::Skip(TierSkipped::Subset {
            reason: e.to_string(),
        })
    })?;
    // Identity-H：字符码 = 子集后的新 GID。
    let mut charcodes = Vec::with_capacity(shaped.glyphs.len());
    for g in &shaped.glyphs {
        let Some(cc) = subset.charcode(g.gid) else {
            return Err(SkipOrErr::Skip(TierSkipped::Subset {
                reason: format!("塑形 GID {} 不在子集里", g.gid),
            }));
        };
        charcodes.push(cc);
    }
    Ok((subset, charcodes))
}

pub(crate) fn load_subset_font<'doc>(
    doc: &'doc Document<'_>,
    subset: &Subset,
) -> std::result::Result<LoadedFont<'doc>, String> {
    // `Subset::codepoint` 的键已经是子集后的新 GID。
    let mut tu = BTreeMap::new();
    for (new_gid, ch) in &subset.codepoint {
        tu.insert(u32::from(*new_gid), *ch);
    }
    let cmap = subset::to_unicode_cmap(&tu);
    let map = subset::cid_to_gid_map(subset.new_gid.values().copied());

    // CFF 轮廓改成 TrueType 再装（原因见 `crate::glyf`）；改不动的照原样交给 PDFium（字能画对，复制不出来）
    let mut data = Cow::Borrowed(subset.data.as_slice());
    let mut cff = subset.cff;
    if cff {
        match glyf::cff_to_truetype(&data) {
            Ok(converted) => {
                data = Cow::Owned(converted);
                cff = false;
            }
            Err(error) => tracing::warn!(%error, "CFF 子集改不成 TrueType 轮廓"),
        }
    }
    if subset.tag_name {
        match glyf::with_subset_tag(&data) {
            Ok(tagged) => data = Cow::Owned(tagged),
            Err(error) => tracing::warn!(%error, "子集字体名加不上子集标记"),
        }
    }

    if !cff {
        // TrueType：显式 ToUnicode + CIDToGIDMap，避免 LoadFont 只靠 cmap cmap 导致提取成控制字符。
        match LoadedFont::load_cid_type2(doc, &data, &cmap, &map) {
            Ok(font) => return Ok(font),
            Err(e1) => {
                return LoadedFont::load_composite(doc, &data, false)
                    .map_err(|e2| format!("cid_type2: {e1}; composite: {e2}"));
            }
        }
    }
    LoadedFont::load_composite(doc, &data, true).map_err(|e| e.to_string())
}

/// 去掉空白、连字符后的小写名字，用来对「同名字体」做宽松匹配。
pub fn font_name_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 再去掉 PostScript 常见后缀（`PSMT` / `MT` / `PS`，以及 `PS` 与字重词之间的连接），
/// 让 PDF 的 `TimesNewRoman` 能对上系统字体的 `TimesNewRomanPSMT`。
pub fn canon_font_key(name: &str) -> String {
    let mut s = font_name_key(name);
    if let Some(rest) = s.strip_suffix("psmt") {
        s = rest.to_string();
    } else if let Some(rest) = s.strip_suffix("mt") {
        s = rest.to_string();
    }
    for style in ["bolditalic", "italic", "oblique", "bold", "regular"] {
        let pat = format!("ps{style}");
        if let Some(rest) = s.strip_suffix(&pat) {
            s = format!("{rest}{style}");
            break;
        }
    }
    if let Some(rest) = s.strip_suffix("ps") {
        s = rest.to_string();
    }
    s
}

fn style_from_font_name(name: &str) -> (i32, bool) {
    let n = font_name_key(name);
    let italic = n.contains("italic") || n.contains("oblique");
    let weight = if n.contains("black") || n.contains("heavy") {
        900
    } else if n.contains("light") || n.contains("thin") {
        300
    } else if n.contains("bold") || n.contains("demibold") || n.contains("semibold") {
        700
    } else {
        400
    };
    (weight, italic)
}

fn candidate_name_keys(c: &crate::fontmatch::Candidate) -> Vec<String> {
    let mut keys = vec![
        font_name_key(&c.name),
        canon_font_key(&c.name),
        font_name_key(&c.family_name),
        canon_font_key(&c.family_name),
    ];
    if let Some(stem) = c.path.file_stem().and_then(|s| s.to_str()) {
        keys.push(font_name_key(stem));
        keys.push(canon_font_key(stem));
    }
    let mut fam_style = c.family_name.clone();
    if c.weight >= 700 {
        fam_style.push_str("Bold");
    }
    if c.italic {
        fam_style.push_str("Italic");
    }
    keys.push(font_name_key(&fam_style));
    keys.push(canon_font_key(&fam_style));
    keys.sort();
    keys.dedup();
    keys
}

pub(crate) fn same_name_font<'a>(
    lib: &'a FontLibrary,
    name: &str,
) -> Option<&'a crate::fontmatch::Candidate> {
    if let Some(c) = lib.by_name(name) {
        return Some(c);
    }
    let q = canon_font_key(name);
    if q.is_empty() {
        return None;
    }
    let mut q_keys = vec![font_name_key(name), q];
    q_keys.sort();
    q_keys.dedup();
    let (qw, qi) = style_from_font_name(name);
    lib.candidates
        .iter()
        .filter(|c| {
            candidate_name_keys(c)
                .iter()
                .any(|k| q_keys.iter().any(|qk| qk == k))
        })
        .min_by_key(|c| {
            (
                (c.weight - qw).abs(),
                u8::from(c.italic != qi),
                u8::from(!c.embeddable()),
                c.name.clone(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fontmap::{build_table, tier1_charcodes};
    use crate::fontmatch::{FontSource, system_fonts_dir};
    use crate::testutil::builtin_fonts_dir;

    #[test]
    fn request_line_helper() {
        let req = EditRequest::line(2, 1, "甲方");
        assert_eq!(req.page, 2);
        assert_eq!(req.target, EditTarget::line(1));
        assert_eq!(req.new_text, "甲方");
    }

    #[test]
    fn font_name_key_strips_separators() {
        assert_eq!(
            font_name_key("Microsoft YaHei"),
            font_name_key("MicrosoftYaHei")
        );
        assert_eq!(font_name_key("Times-New-Roman"), "timesnewroman");
        assert_eq!(font_name_key("ABCDEF+FangSong"), "abcdeffangsong");
    }

    #[test]
    fn canon_font_key_aliases_ps_suffixes() {
        assert_eq!(canon_font_key("Arial"), canon_font_key("ArialMT"));
        assert_eq!(canon_font_key("Arial-Bold"), canon_font_key("Arial-BoldMT"));
        assert_eq!(
            canon_font_key("TimesNewRoman"),
            canon_font_key("TimesNewRomanPSMT")
        );
        assert_eq!(
            canon_font_key("TimesNewRoman-Bold"),
            canon_font_key("TimesNewRomanPS-BoldMT")
        );
        assert_eq!(
            canon_font_key("CourierNew"),
            canon_font_key("CourierNewPSMT")
        );
        assert_eq!(
            canon_font_key("CourierNew-Bold"),
            canon_font_key("CourierNewPS-BoldMT")
        );
        assert_eq!(canon_font_key("Times-New-Roman"), "timesnewroman");
        // 「roman」是 Times New Roman 族名的一部分，不能当字重后缀剥掉。
        assert_eq!(canon_font_key("TimesNewRoman"), "timesnewroman");
    }

    #[test]
    fn same_name_font_matches_common_western_faces() {
        let lib = FontLibrary::shared();
        let some = |n: &str| same_name_font(lib, n);
        // 非 Windows / 没装这些字体的环境直接跳过。
        if some("Arial").is_none() && some("Calibri").is_none() {
            return;
        }
        for name in ["Arial", "TimesNewRoman", "CourierNew", "PalatinoLinotype"] {
            assert!(
                some(name).is_some(),
                "系统里应能按 PDF 名 {name:?} 匹配到同名字体，当前 candidates={}",
                lib.candidates.len()
            );
        }
        if let Some(c) = some("Arial-Bold") {
            assert!(c.weight >= 600, "Arial-Bold 不应落到常规体 {:?}", c.name);
        }
        if let Some(c) = some("TimesNewRoman-Bold") {
            assert!(
                c.weight >= 600,
                "TimesNewRoman-Bold 不应落到常规体 {:?}",
                c.name
            );
        }
    }

    #[test]
    fn tier_display_and_skipped_messages() {
        assert_eq!(EditTier::Tier2.as_u8(), 2);
        assert_eq!(EditTier::Tier1.to_string(), "tier1");
        let skip = TierSkipped::MissingGlyphs {
            tier: EditTier::Tier1,
            chars: vec!['中'],
        };
        assert!(
            skip.to_string().contains('1')
                || skip.to_string().contains("tier1")
                || skip.to_string().contains("缺少")
        );
        let outcome = EditOutcome::ok(EditTier::Tier3, true, vec![skip]);
        assert!(outcome.font_replaced);
        assert_eq!(outcome.skipped.len(), 1);
    }

    #[test]
    fn identity_map_feeds_set_charcodes_path() {
        let map = build_table(
            EncodingKind::IdentityH,
            [(3, 0x5408), (5, 0x540C)], // 合 同
            [(3, 3), (5, 5)],
        );
        assert_eq!(tier1_charcodes(&map, "合同").unwrap(), vec![3, 5]);
        assert!(tier1_charcodes(&map, "价款").is_err());
    }

    #[test]
    fn simple_encoding_uses_unicode_byte_as_charcode() {
        // 不依赖 PDF：直接覆盖简单编码建表的规则。
        // 'A' 的 GID 是 36，简单编码下字符码应是 0x41。
        // 这里用 build_table 模拟 detect_encoding == Simple 的结果。
        let map = build_table(
            EncodingKind::Simple,
            [(0x41, 0x41), (0x42, 0x42)],
            [(0x41, 36), (0x42, 37)],
        );
        assert_eq!(tier1_charcodes(&map, "AB").unwrap(), vec![0x41, 0x42]);
    }

    /// 不要粗体、斜体时，按样式挑字体和原来的按字重挑字体是同一个结果：没给字体参数的文本组件靠这一点保证生成的东西
    /// 和以前一样。
    #[test]
    fn styled_match_without_styles_is_the_plain_match() {
        let lib = FontLibrary::shared();
        let samples = ["提单号", "上海仓库", "ACME", "A 中 B", "，。！"];
        for family in [
            Family::Hei,
            Family::Sans,
            Family::Serif,
            Family::Song,
            Family::Mono,
        ] {
            for text in samples {
                let plain = covering_match(lib, family, 400, false, text);
                let styled = covering_match_styled(lib, family, false, false, text);
                assert_eq!(
                    plain.map(|c| (&c.path, c.index)),
                    styled.map(|c| (&c.path, c.index)),
                    "{family:?} {text}"
                );
            }
        }
    }

    /// 要粗体、斜体时挑有这种样式的字体文件（按字体自己的标记），没有的话用常规的，不报错。
    #[test]
    fn styled_match_prefers_a_styled_file_and_falls_back_to_regular() {
        let lib = FontLibrary::shared();
        let Some(bold) = covering_match_styled(lib, Family::Hei, true, false, "提单号") else {
            return; // 这台机器上没有覆盖中文的字体
        };
        let any_bold_hanzi = lib.candidates.iter().any(|c| {
            c.embeddable()
                && c.bold_face
                && !c.italic_face
                && c.has_hanzi
                && face_covers(lib, c, "提单号")
        });
        assert_eq!(bold.bold_face, any_bold_hanzi, "{}", bold.name);
        // 斜体的中文字体几乎没有：没有就用常规的
        let italic =
            covering_match_styled(lib, Family::Hei, false, true, "提单号").expect("退到常规体");
        assert!(italic.has_hanzi);
        let any_italic_hanzi = lib.candidates.iter().any(|c| {
            c.embeddable()
                && c.italic_face
                && !c.bold_face
                && c.has_hanzi
                && face_covers(lib, c, "提单号")
        });
        assert_eq!(italic.italic_face, any_italic_hanzi, "{}", italic.name);
        // 西文：Arial 有粗斜体
        if let Some(arial) = lib.find_family("Arial")
            && arial.has_bold()
            && arial.has_italic()
        {
            let both =
                covering_match_styled(lib, Family::Sans, true, true, "ACME").expect("粗斜体");
            assert!(both.bold_face && both.italic_face, "{}", both.name);
        }
    }

    /// 这台机器的系统字体，和同一套系统字体加上内置字体。
    fn system_with_and_without_builtin() -> Option<(FontLibrary, FontLibrary)> {
        let dir = builtin_fonts_dir()?;
        let mut system = FontLibrary::from_candidates(Vec::new());
        system.add_dir(&system_fonts_dir()?, FontSource::System);
        let mut both = FontLibrary::from_candidates(system.candidates.clone());
        both.add_builtin_dir(&dir);
        assert!(both.candidates.len() > system.candidates.len());
        Some((system, both))
    }

    /// 同一套系统字体，加不加内置字体：系统里有这一族（和西文族）时挑出来的一模一样；系统里没有这一族时
    /// （这台机器没有黑体时的黑体，等等）用内置的同族字体，它没有要的粗体时用系统里有粗体的字体。
    #[test]
    fn builtin_fonts_change_nothing_the_system_fonts_can_do() {
        let Some((system, both)) = system_with_and_without_builtin() else {
            return;
        };
        let families = [
            Family::Song,
            Family::Hei,
            Family::Kai,
            Family::FangSong,
            Family::YaHei,
            Family::Serif,
            Family::Sans,
            Family::Mono,
            Family::Unknown,
        ];
        let texts = [
            "提单号合同金额",
            "收货人：上海浦东（盖章）",
            "中远海运 COSCO SHIPPING",
            "ABC-123 Ltd. (No.5)",
            "¥1,234.56 元 ℃±×“”…",
        ];
        let key = |c: &crate::fontmatch::Candidate| (c.path.clone(), c.index);
        let mut picked_builtin = BTreeSet::new();
        for family in families {
            for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
                for text in texts {
                    let wanted = family_for_text(family, text);
                    let installed = system
                        .candidates
                        .iter()
                        .any(|c| c.family == wanted && c.embeddable() && c.has_hanzi);
                    let chinese = matches!(
                        wanted,
                        Family::Song | Family::Hei | Family::Kai | Family::FangSong | Family::YaHei
                    );
                    let what = format!("{family:?} {bold} {italic} {text}");
                    for (before, after) in [
                        (
                            covering_match_styled(&system, family, bold, italic, text),
                            covering_match_styled(&both, family, bold, italic, text),
                        ),
                        (
                            covering_match(
                                &system,
                                family,
                                if bold { 700 } else { 400 },
                                italic,
                                text,
                            ),
                            covering_match(
                                &both,
                                family,
                                if bold { 700 } else { 400 },
                                italic,
                                text,
                            ),
                        ),
                    ] {
                        if !chinese || installed {
                            if let Some(before) = before {
                                assert_eq!(after.map(key), Some(key(before)), "{what}");
                            }
                            continue;
                        }
                        let after = after.expect("内置字体写得出这些字");
                        let stand_in = if wanted == Family::YaHei {
                            Family::Hei
                        } else {
                            wanted
                        };
                        let builtin_bold = both.candidates.iter().any(|c| {
                            c.source == FontSource::Builtin && c.family == stand_in && c.bold_face
                        });
                        if after.source == FontSource::Builtin {
                            assert_eq!(after.family, stand_in, "{what} → {}", after.name);
                            // 内置字体有粗体时（黑体、宋体），要粗体就用它的粗体
                            assert!(
                                !(bold && builtin_bold) || after.bold_face,
                                "{what} → {}",
                                after.name
                            );
                            picked_builtin.insert(after.name.clone());
                        } else {
                            // 让给系统字体，只因为它有要的样式而内置的同族字体没有：斜体（内置字体都没有），
                            // 或者内置字体缺的粗体（楷体、仿宋）。
                            assert!(
                                (italic && after.italic_face)
                                    || (bold && after.bold_face && !builtin_bold),
                                "{what} → {}",
                                after.name
                            );
                        }
                    }
                }
            }
        }
        // 没装哪一族，就用到了哪个内置字体（黑体的粗体是内置黑体的粗体）
        for (family, names) in [
            (Family::Hei, &["MagPDFHei-Regular", "MagPDFHei-Bold"][..]),
            (Family::Kai, &["MagPDFKai-Regular"]),
            (Family::FangSong, &["ZhuqueFangsong-Regular"]),
            (Family::Song, &["MagPDFSong-Regular", "MagPDFSong-Bold"]),
        ] {
            let installed = system
                .candidates
                .iter()
                .any(|c| c.family == family && c.embeddable() && c.has_hanzi);
            for &name in names {
                assert_eq!(picked_builtin.contains(name), !installed, "{name}");
            }
        }
    }

    /// 内置字体只在系统字体都写不出时出现：系统里只当装了 Arial。
    #[test]
    fn builtin_fonts_write_what_no_system_font_can() {
        let Some(dir) = builtin_fonts_dir() else {
            return;
        };
        let Some(windows) = system_fonts_dir() else {
            return;
        };
        let mut lib = FontLibrary::from_candidates(Vec::new());
        lib.add_dir(&windows, FontSource::System);
        lib.candidates.retain(|c| c.family_name == "Arial");
        if lib.candidates.is_empty() {
            return;
        }
        lib.add_builtin_dir(&dir);
        for family in [Family::Sans, Family::Unknown] {
            let latin = covering_match(&lib, family, 400, false, "ACME 2026").expect("Arial");
            assert_eq!(latin.family_name, "Arial");
            let chinese = covering_match(&lib, family, 400, false, "提单号").expect("内置黑体");
            assert_eq!(chinese.name, "MagPDFHei-Regular");
            let bold =
                covering_match_styled(&lib, family, true, false, "提单号").expect("内置黑体粗体");
            assert_eq!(bold.name, "MagPDFHei-Bold");
        }
        let song = covering_match(&lib, Family::Serif, 400, false, "提单号").expect("内置宋体");
        assert_eq!(song.name, "MagPDFSong-Regular");
    }

    #[test]
    fn cached_embedded_face_reuses_face_and_builds_large_map_fast() {
        let lib = FontLibrary::shared();
        let Some(cand) = lib.candidates.first() else {
            return;
        };
        let bytes = std::fs::read(&cand.path).expect("读取系统字体");
        if cand.index != 0 {
            return;
        }
        let f1 = cached_embedded_face(bytes.clone()).expect("第一次解析");
        let f2 = cached_embedded_face(bytes).expect("第二次命中缓存");
        assert!(Arc::ptr_eq(&f1, &f2));
        let map = build_map_from_face(&f1, EncodingKind::IdentityH);
        assert!(matches!(map, FontMap::Table { .. }));
    }
}
