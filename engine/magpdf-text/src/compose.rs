//! 新建一段文字（组件原型的文本组件；以后的文字工具）：挑一份覆盖这段文字、许可允许嵌入的字体，塑形、
//! 子集化，以 Identity-H 嵌入（方案 5.3、5.4）。和改字第 3 级（[`crate::edit`]）用同一套字体匹配和子集化。
//!
//! 每次生成都嵌一份只含这段文字的子集：改了文字就再嵌一份新的，旧的随旧对象不再被引用，保存时去掉。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pdfium_sys::{Document, LoadedFont, Matrix, Page, PageObject, Rgba};

use crate::edit::{covering_match, covering_match_styled, load_subset_font, subset_text};
use crate::fontfile::{FontFace, coverage};
use crate::fontmatch::{Candidate, Family, FontLibrary, ResolvedFont};
use crate::shaping;
use crate::subset::{space_out, subset_face};

/// 生成好的文字对象，还没插进页面。
#[derive(Debug)]
pub struct NewText {
    pub object: PageObject<'static>,
    /// 用的字体（字体文件里的 PS 名），诊断用。
    pub font: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ComposeError {
    /// 系统字体（和内置字体）里没有一份能覆盖这段文字、又允许嵌入的。
    #[error("找不到能显示这些字的字体：{}", .missing.iter().collect::<String>())]
    NoFont { missing: Vec<char> },
    #[error("{0}")]
    Failed(String),
}

/// 用 `family` 族（找不到就退到同类、再退到任意一份）里覆盖 `text` 的字体生成文字对象，字号 `size`，
/// 文字矩阵 `matrix`（原点在第一个字的基线上），黑色填充。
pub fn new_text_object(
    doc: &Document<'_>,
    page: &Page<'_>,
    text: &str,
    size: f32,
    matrix: Matrix,
    family: Family,
) -> Result<NewText, ComposeError> {
    new_text_object_with_weight(doc, page, text, size, matrix, family, 400)
}

/// 新建文字，并按指定字重匹配可以嵌入的字体。
pub fn new_text_object_with_weight(
    doc: &Document<'_>,
    page: &Page<'_>,
    text: &str,
    size: f32,
    matrix: Matrix,
    family: Family,
    weight: i32,
) -> Result<NewText, ComposeError> {
    let lib = FontLibrary::shared();
    let Some(candidate) = covering_match(lib, family, weight, false, text) else {
        let missing = lib
            .best_match(family, weight, false)
            .and_then(|c| lib.face(c).ok())
            .map(|face| coverage(&face, text).missing)
            .unwrap_or_else(|| text.chars().collect());
        return Err(ComposeError::NoFont { missing });
    };
    let face = lib
        .face(candidate)
        .map_err(|e| ComposeError::Failed(e.to_string()))?;
    let (subset, charcodes) =
        subset_text(&face, text).map_err(|e| ComposeError::Failed(e.to_string()))?;
    let loaded = load_subset_font(doc, &subset).map_err(ComposeError::Failed)?;
    let object = PageObject::new_text(page, &loaded, size, matrix)
        .map_err(|e| ComposeError::Failed(e.to_string()))?;
    // 复合字体走 Identity-H：字符码是子集里的新 GID，不能用 SetText（见改字第 3 级）
    if !object.set_charcodes(&charcodes) {
        page.destroy_object(object);
        return Err(ComposeError::Failed("写不进字符码".to_owned()));
    }
    let _ = object.set_fill_color(Rgba {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    });
    Ok(NewText {
        object,
        font: face.postscript_name().to_owned(),
    })
}

/// 几行文字共用的一份子集字体（OCR 文字层，方案 6.2 第 4 步）。一页几十行各嵌一份子集太浪费，
/// 所以先把全部行一起子集化，再给每行算字符码。
#[derive(Debug)]
pub struct SharedLines<'doc> {
    pub font: LoadedFont<'doc>,
    /// 和传入的行一一对应。
    pub lines: Vec<ComposedLine>,
    /// 用的字体（字体文件里的 PS 名），诊断用。
    pub font_name: String,
    /// 字体里没有、只好丢掉的字（按出现的先后，不重复）。
    pub dropped: Vec<char>,
}

/// 一行的字符码（Identity-H，= 子集里的新 GID）和宽度。
#[derive(Debug, Clone, PartialEq)]
pub struct ComposedLine {
    pub charcodes: Vec<u32>,
    /// 字号为 1 时这一行有多宽（em），按字体的进距，不算字偶距。
    pub em_width: f32,
    /// 逐字排的行（[`shared_font_for_lines_by_char`]）里，和 `charcodes` 一一对应的每个字。塑形的行是空的。
    pub chars: Vec<ComposedChar>,
}

/// 逐字排的行里的一个字。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComposedChar {
    /// 是传进来那一行的第几个字（按 `chars()` 数）：丢掉的字不在里面，序号会跳过。
    pub index: usize,
    /// 进距，千分之一 em，和 PDFium 排这个字时用的一样（字体单位换过来时舍去小数，不是四舍五入）。
    pub advance: u16,
}

/// 给 `lines` 挑一份覆盖它们的字体（`family` 族，有中文时按 [`covering_match`] 换成黑体），
/// 只嵌一份含全部用到的字的子集。没有一份字体覆盖全部的字时，用覆盖得了常用字的那份，
/// 盖不住的字丢掉、记在 [`SharedLines::dropped`]：OCR 文字层少一个生僻字，总比整页写不成强。
pub fn shared_font_for_lines<'doc>(
    doc: &'doc Document<'_>,
    lines: &[&str],
    family: Family,
) -> Result<SharedLines<'doc>, ComposeError> {
    compose_shared(doc, lines, &[], family)
}

/// 同 [`shared_font_for_lines`]，`by_char` 里标成 `true` 的行（和 `lines` 一一对应，少给的算 `false`）不塑形，
/// 一个字对一个字形（按字体的 cmap）：不出连字、不换顺序，字符码和字一一对应，调用方能给每个字单独摆位置
/// （OCR 文字层里带每个字位置的行）。
pub fn shared_font_for_lines_by_char<'doc>(
    doc: &'doc Document<'_>,
    lines: &[&str],
    by_char: &[bool],
    family: Family,
) -> Result<SharedLines<'doc>, ComposeError> {
    compose_shared(doc, lines, by_char, family)
}

/// 一行写进子集之前备好的字形。
enum PreparedLine {
    Shaped(shaping::ShapedRun),
    /// （第几个字，原字体里的 GID）。
    ByChar(Vec<(usize, u16)>),
}

fn compose_shared<'doc>(
    doc: &'doc Document<'_>,
    lines: &[&str],
    by_char: &[bool],
    family: Family,
) -> Result<SharedLines<'doc>, ComposeError> {
    let lib = FontLibrary::shared();
    let joined: String = lines.concat();
    let probe = if !joined.is_ascii() { "中A" } else { "A" };
    let Some(candidate) = covering_match(lib, family, 400, false, &joined)
        .or_else(|| covering_match(lib, family, 400, false, probe))
    else {
        return Err(ComposeError::NoFont {
            missing: joined.chars().collect(),
        });
    };
    let face = lib
        .face(candidate)
        .map_err(|e| ComposeError::Failed(e.to_string()))?;
    let mut dropped = Vec::new();
    for ch in coverage(&face, &joined).missing {
        if !dropped.contains(&ch) {
            dropped.push(ch);
        }
    }
    let mut glyphs = BTreeSet::from([0_u16]);
    let mut codepoints = BTreeMap::new();
    let mut prepared = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        if by_char.get(i).copied().unwrap_or(false) {
            let mut chars = Vec::new();
            for (index, ch) in line.chars().enumerate() {
                if dropped.contains(&ch) {
                    continue;
                }
                // 盖不住的字上面已经丢掉了，剩下的都查得到
                if let Some(gid) = face.glyph_for_char(ch) {
                    glyphs.insert(gid);
                    codepoints.entry(gid).or_insert(ch);
                    chars.push((index, gid));
                }
            }
            prepared.push(PreparedLine::ByChar(chars));
            continue;
        }
        let kept: String = line.chars().filter(|c| !dropped.contains(c)).collect();
        let shaped = shaping::shape(face.data(), face.index(), &kept)
            .map_err(|e| ComposeError::Failed(e.to_string()))?;
        for ch in kept.chars() {
            if let Some(gid) = face.glyph_for_char(ch) {
                glyphs.insert(gid);
                codepoints.entry(gid).or_insert(ch);
            }
        }
        for g in &shaped.glyphs {
            glyphs.insert(g.gid);
            if let Some(ch) = kept.get(g.cluster..).and_then(|s| s.chars().next()) {
                codepoints.entry(g.gid).or_insert(ch);
            }
        }
        prepared.push(PreparedLine::Shaped(shaped));
    }
    let subset = subset_face(&face, &glyphs, &codepoints)
        .map_err(|e| ComposeError::Failed(e.to_string()))?;
    let charcode = |gid: u16| {
        subset
            .charcode(gid)
            .ok_or_else(|| ComposeError::Failed(format!("塑形 GID {gid} 不在子集里")))
    };
    // 按字体本身的进距量（PDF 里画字用的就是它），不用塑形的结果：塑形带了字偶距（“TA”挤近一点），
    // 而写进去的字符码之间没有调整，按塑形的宽度拉伸会超出去。
    let advance = |code: u32| {
        u16::try_from(code)
            .ok()
            .and_then(|gid| subset.advance.get(&gid))
            .map_or(0.0, |&units| f32::from(units))
    };
    let mut composed = Vec::with_capacity(prepared.len());
    for line in &prepared {
        let (charcodes, chars) = match line {
            PreparedLine::Shaped(shaped) => {
                let codes = shaped
                    .glyphs
                    .iter()
                    .map(|g| charcode(g.gid))
                    .collect::<Result<Vec<_>, _>>()?;
                (codes, Vec::new())
            }
            PreparedLine::ByChar(by_char) => {
                let mut codes = Vec::with_capacity(by_char.len());
                let mut chars = Vec::with_capacity(by_char.len());
                let units_per_em = u32::from(face.units_per_em().max(1));
                for &(index, gid) in by_char {
                    codes.push(charcode(gid)?);
                    let advance = u32::from(face.advance_units(gid)) * 1000 / units_per_em;
                    chars.push(ComposedChar {
                        index,
                        advance: u16::try_from(advance).unwrap_or(u16::MAX),
                    });
                }
                (codes, chars)
            }
        };
        let em_width = charcodes.iter().map(|&code| advance(code)).sum::<f32>() / 1000.0;
        composed.push(ComposedLine {
            charcodes,
            em_width,
            chars,
        });
    }
    let font = load_subset_font(doc, &subset).map_err(ComposeError::Failed)?;
    Ok(SharedLines {
        font,
        lines: composed,
        font_name: face.postscript_name().to_owned(),
        dropped,
    })
}

/// 排版里用到的一款字体。
#[derive(Debug, Clone)]
pub struct RunFont {
    pub face: Arc<FontFace>,
    /// 给用户看的族名（`font.system` 里的 `family` 那样）。
    pub family: String,
}

/// 一行里的一段：这一段的字都用 `fonts[font]`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub font: usize,
    pub text: String,
}

/// 几行文字怎么用字体：用到哪几款，每一行切成哪几段。`fonts[0]` 是选的字体；选的字体里没有的字换了
/// 别的字体，排在它后面。
#[derive(Debug, Clone)]
pub struct RunPlan {
    pub fonts: Vec<RunFont>,
    /// 和传入的行一一对应；只有空白的行是空的，不画字。
    pub lines: Vec<Vec<Run>>,
    /// 选的字体里没有、换了别的字体的字（不含空白），按出现的先后，不重复。
    pub substituted: Vec<char>,
    /// 换上去的第一款字体（`fonts` 的下标）；没有字换字体时为 `None`。
    pub first_substitute: Option<usize>,
}

fn only_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// 选了字体时每一行怎么排（文本组件，《组件参数定义》4.1）：每个字用选的字体，选的字体里没有的字换成
/// 别的字体（衬线的选宋体一类，别的选黑体一类；要粗体、斜体时尽量找有的，没有就用常规的，不报错），
/// 连着的几个字尽量同一款。空白（空格这类）选的字体里有就用选的字体，不并进旁边换了字体的那一段，免得同样一个
/// 空格忽宽忽窄；选的字体里没有这个空白字符（比如全角空格）才跟着旁边的字。没有任何一款字体有这个字时报
/// [`ComposeError::NoFont`]。
pub fn plan_runs(
    lib: &FontLibrary,
    chosen: &ResolvedFont<'_>,
    bold: bool,
    italic: bool,
    lines: &[String],
) -> Result<RunPlan, ComposeError> {
    let load = |candidate: &Candidate| {
        lib.face(candidate)
            .map_err(|e| ComposeError::Failed(e.to_string()))
    };
    let mut fonts = vec![RunFont {
        face: load(chosen.candidate)?,
        family: chosen.family.family.clone(),
    }];
    let covers = |font: &RunFont, c: char| font.face.glyph_for_char(c).is_some();

    // 选的字体里没有的字（空白另外说），按出现的先后
    let mut missing: Vec<char> = Vec::new();
    for c in lines.iter().flat_map(|line| line.chars()) {
        if !c.is_whitespace() && !covers(&fonts[0], c) && !missing.contains(&c) {
            missing.push(c);
        }
    }
    let hint = chosen.candidate.family;
    let fallback_for = |text: &str| covering_match_styled(lib, hint, bold, italic, text);
    // 先试整个组件用一款字体盖住全部缺的字；盖不住再一个字一个字找
    if !missing.is_empty()
        && let Some(candidate) = fallback_for(&missing.iter().collect::<String>())
    {
        fonts.push(RunFont {
            face: load(candidate)?,
            family: lib.display_name(candidate),
        });
    }
    let mut uncovered: Vec<char> = Vec::new();
    let mut font_of: BTreeMap<char, usize> = BTreeMap::new();
    for &c in &missing {
        if let Some(index) = (1..fonts.len()).find(|&i| covers(&fonts[i], c)) {
            font_of.insert(c, index);
        } else if let Some(candidate) = fallback_for(&c.to_string()) {
            fonts.push(RunFont {
                face: load(candidate)?,
                family: lib.display_name(candidate),
            });
            font_of.insert(c, fonts.len() - 1);
        } else {
            uncovered.push(c);
        }
    }

    let mut plan_lines = Vec::with_capacity(lines.len());
    for line in lines {
        if only_blank(line) {
            plan_lines.push(Vec::new());
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        // 先定下不是空白的字用哪款
        let letters: Vec<Option<usize>> = chars
            .iter()
            .map(|&c| {
                if c.is_whitespace() {
                    None
                } else if covers(&fonts[0], c) {
                    Some(0)
                } else {
                    font_of.get(&c).copied()
                }
            })
            .collect();
        let mut chosen_font = letters.clone();
        // 空白：选的字体里有这个字符就用选的字体（行首的缩进、换了字体的字后面的空格都一样）；选的字体里没有
        // 才跟着旁边的字：前一个字的字体、后一个字的字体，哪个有这个字符用哪个，都没有就找一款有的
        for i in 0..chars.len() {
            if !chars[i].is_whitespace() {
                continue;
            }
            if covers(&fonts[0], chars[i]) {
                chosen_font[i] = Some(0);
                continue;
            }
            let before = letters[..i].iter().rev().flatten().next().copied();
            let after = letters[i + 1..].iter().flatten().next().copied();
            let found = [before, after]
                .into_iter()
                .flatten()
                .find(|&f| covers(&fonts[f], chars[i]))
                .or_else(|| (1..fonts.len()).find(|&f| covers(&fonts[f], chars[i])));
            match found {
                Some(index) => chosen_font[i] = Some(index),
                None => {
                    if let Some(candidate) = fallback_for(&chars[i].to_string()) {
                        fonts.push(RunFont {
                            face: load(candidate)?,
                            family: lib.display_name(candidate),
                        });
                        chosen_font[i] = Some(fonts.len() - 1);
                    } else if !uncovered.contains(&chars[i]) {
                        uncovered.push(chars[i]);
                    }
                }
            }
        }
        let mut runs: Vec<Run> = Vec::new();
        for (c, font) in chars.iter().zip(&chosen_font) {
            let Some(font) = *font else { continue };
            match runs.last_mut() {
                Some(run) if run.font == font => run.text.push(*c),
                _ => runs.push(Run {
                    font,
                    text: c.to_string(),
                }),
            }
        }
        plan_lines.push(runs);
    }
    if !uncovered.is_empty() {
        return Err(ComposeError::NoFont { missing: uncovered });
    }
    let mut substituted = Vec::new();
    for c in lines.iter().flat_map(|line| line.chars()) {
        if font_of.contains_key(&c) && !substituted.contains(&c) {
            substituted.push(c);
        }
    }
    // 第一个换了字体的字用的那款
    let first_substitute = lines
        .iter()
        .flat_map(|line| line.chars())
        .find_map(|c| font_of.get(&c).copied());
    Ok(RunPlan {
        fonts,
        lines: plan_lines,
        substituted,
        first_substitute,
    })
}

/// 每一行都用同一款字体（`face`）的排法：粗体、斜体的自动字体里有中文的行用这个。字体里缺的字报
/// [`ComposeError::NoFont`]，不丢字。
pub fn plan_single_font(
    face: Arc<FontFace>,
    family: String,
    lines: &[String],
) -> Result<RunPlan, ComposeError> {
    let mut missing: Vec<char> = Vec::new();
    for c in lines.iter().flat_map(|line| line.chars()) {
        if face.glyph_for_char(c).is_none() && !missing.contains(&c) {
            missing.push(c);
        }
    }
    if !missing.is_empty() {
        return Err(ComposeError::NoFont { missing });
    }
    let plan_lines = lines
        .iter()
        .map(|line| {
            if only_blank(line) {
                Vec::new()
            } else {
                vec![Run {
                    font: 0,
                    text: line.clone(),
                }]
            }
        })
        .collect();
    Ok(RunPlan {
        fonts: vec![RunFont { face, family }],
        lines: plan_lines,
        substituted: Vec::new(),
        first_substitute: None,
    })
}

/// 自动字体（没选字体）、要粗体或斜体时，有中文的那几行怎么排：在黑体一类里挑覆盖这些行的字体，有这种样式的
/// 字体文件就用它（微软雅黑有粗体，黑体没有），没有就用常规的，不报错、不做假粗体。所有行共用这一款。
/// 没有一款盖得住全部字时报 [`ComposeError::NoFont`]，不丢字。
pub fn plan_auto_cjk(lines: &[&str], bold: bool, italic: bool) -> Result<RunPlan, ComposeError> {
    let lib = FontLibrary::shared();
    let joined: String = lines.concat();
    let Some(candidate) = covering_match_styled(lib, Family::Hei, bold, italic, &joined) else {
        // 找不到盖住全部的：用盖得住常用字的那款量出缺哪些字
        let mut missing = Vec::new();
        if let Some(face) = covering_match_styled(lib, Family::Hei, bold, italic, "中A")
            .and_then(|candidate| lib.face(candidate).ok())
        {
            for c in coverage(&face, &joined).missing {
                if !missing.contains(&c) {
                    missing.push(c);
                }
            }
        }
        if missing.is_empty() {
            missing = joined.chars().collect();
        }
        return Err(ComposeError::NoFont { missing });
    };
    let face = lib
        .face(candidate)
        .map_err(|e| ComposeError::Failed(e.to_string()))?;
    let owned: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    plan_single_font(face, lib.display_name(candidate), &owned)
}

/// 一段的字符码（Identity-H，= 子集里的新 GID）和宽度。
#[derive(Debug, Clone, PartialEq)]
pub struct ComposedRun {
    pub font: usize,
    pub charcodes: Vec<u32>,
    /// 字号为 1 时这一段有多宽（em），按子集字体的进距算。
    pub em_width: f32,
}

/// [`RunPlan`] 做成了的样子：每款用到的字体嵌一份只含用到的字的子集，所有行、所有段共用。
#[derive(Debug)]
pub struct ComposedRuns<'doc> {
    /// 和 [`RunPlan::fonts`] 一一对应；计划里列了、可是一段也没用上的字体是 `None`。
    pub fonts: Vec<Option<LoadedFont<'doc>>>,
    /// 和 [`RunPlan::lines`] 一一对应。
    pub lines: Vec<Vec<ComposedRun>>,
}

/// 按计划做子集、算字符码和宽度。一个字一个字形（查 cmap，不做连字、字偶距这类塑形），这样每个字符码
/// 对应原来的一个字，复制出来的文字和原文一样；宽度按子集字体的进距算，正是 PDF 里画字时用的。
pub fn compose_runs<'doc>(
    doc: &'doc Document<'_>,
    plan: &RunPlan,
) -> Result<ComposedRuns<'doc>, ComposeError> {
    compose_runs_spaced(doc, plan, 0)
}

/// 同 [`compose_runs`]，字距 `tracking`（千分之一 em）做进子集字体的字宽（[`space_out`]），`em_width` 是加过字距的
/// （每个字都加，一行最后一个字后面那份由调用方扣掉）。
pub fn compose_runs_spaced<'doc>(
    doc: &'doc Document<'_>,
    plan: &RunPlan,
    tracking: i32,
) -> Result<ComposedRuns<'doc>, ComposeError> {
    let glyph_of = |font: usize, c: char| {
        plan.fonts[font]
            .face
            .glyph_for_char(c)
            .ok_or_else(|| ComposeError::NoFont { missing: vec![c] })
    };
    let mut subsets: Vec<Option<crate::subset::Subset>> = Vec::with_capacity(plan.fonts.len());
    let mut fonts = Vec::with_capacity(plan.fonts.len());
    for (index, font) in plan.fonts.iter().enumerate() {
        let mut glyphs = BTreeSet::from([0_u16]);
        let mut codepoints = BTreeMap::new();
        let mut used = false;
        for run in plan.lines.iter().flatten().filter(|run| run.font == index) {
            used = true;
            for c in run.text.chars() {
                let gid = glyph_of(index, c)?;
                glyphs.insert(gid);
                codepoints.entry(gid).or_insert(c);
            }
        }
        if !used {
            subsets.push(None);
            fonts.push(None);
            continue;
        }
        let mut subset = subset_face(&font.face, &glyphs, &codepoints)
            .map_err(|e| ComposeError::Failed(e.to_string()))?;
        space_out(&mut subset, tracking).map_err(|e| ComposeError::Failed(e.to_string()))?;
        fonts.push(Some(
            load_subset_font(doc, &subset).map_err(ComposeError::Failed)?,
        ));
        subsets.push(Some(subset));
    }
    let mut lines = Vec::with_capacity(plan.lines.len());
    for runs in &plan.lines {
        let mut composed = Vec::with_capacity(runs.len());
        for run in runs {
            let subset = subsets[run.font]
                .as_ref()
                .ok_or_else(|| ComposeError::Failed("字体子集没做出来".to_owned()))?;
            let mut charcodes = Vec::with_capacity(run.text.chars().count());
            let mut thousandths = 0.0_f32;
            for c in run.text.chars() {
                let code = subset
                    .charcode(glyph_of(run.font, c)?)
                    .ok_or_else(|| ComposeError::Failed(format!("字形 {c} 不在子集里")))?;
                charcodes.push(code);
                thousandths += u16::try_from(code)
                    .ok()
                    .and_then(|gid| subset.advance.get(&gid))
                    .map_or(0.0, |advance| f32::from(*advance));
            }
            composed.push(ComposedRun {
                font: run.font,
                charcodes,
                em_width: thousandths / 1000.0,
            });
        }
        lines.push(composed);
    }
    Ok(ComposedRuns { fonts, lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个进程里同时只能有一个 PDFium `Library`：用到它的测试一个一个跑。
    static PDFIUM: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn pdfium_lock() -> std::sync::MutexGuard<'static, ()> {
        PDFIUM
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 选 `name` 这款字体，按 [`plan_runs`] 排 `lines`。机器上没有这款字体、或者没有能写中文的回退字体时返回
    /// `None`（测试跳过）。
    fn plan_with(name: &str, bold: bool, italic: bool, lines: &[&str]) -> Option<RunPlan> {
        let lib = FontLibrary::shared();
        let resolved = lib.resolve(name, bold, italic).ok()?;
        covering_match_styled(lib, Family::Sans, bold, italic, "上海")?;
        let lines: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
        Some(plan_runs(lib, &resolved, bold, italic, &lines).expect("排得出来"))
    }

    fn runs_of(plan: &RunPlan, line: usize) -> Vec<(usize, &str)> {
        plan.lines[line]
            .iter()
            .map(|run| (run.font, run.text.as_str()))
            .collect()
    }

    /// 选的字体里有的字用它，没有的字换一款，一行按字体切成几段；空白选的字体里有就用选的字体。
    #[test]
    fn a_line_is_cut_where_the_chosen_font_runs_out() {
        let Some(plan) = plan_with("Arial", false, false, &["ACME 上海 BL-1"]) else {
            eprintln!("跳过：这台机器上没有 Arial，或者没有能写中文的字体");
            return;
        };
        assert_eq!(plan.fonts.len(), 2, "Arial 加一款中文字体");
        assert_eq!(runs_of(&plan, 0), [(0, "ACME "), (1, "上海"), (0, " BL-1")]);
        assert_eq!(plan.substituted, ['上', '海']);
        assert_eq!(plan.first_substitute, Some(1));
        assert_eq!(plan.fonts[0].family, "Arial");
        // 换上去的是黑体一类：和“自动”字体写中文挑的是同一款
        let lib = FontLibrary::shared();
        let expected =
            covering_match(lib, Family::Hei, 400, false, "上海").map(|c| lib.display_name(c));
        assert_eq!(Some(plan.fonts[1].family.clone()), expected);
    }

    /// 一整段缺的字用同一款回退字体，不是一个字换一款。
    #[test]
    fn a_missing_stretch_shares_one_fallback_font() {
        let Some(plan) = plan_with("Arial", false, false, &["上海仓库", "ID 提单号"]) else {
            eprintln!("跳过：这台机器上没有 Arial，或者没有能写中文的字体");
            return;
        };
        assert_eq!(plan.fonts.len(), 2);
        assert_eq!(runs_of(&plan, 0), [(1, "上海仓库")]);
        assert_eq!(runs_of(&plan, 1), [(0, "ID "), (1, "提单号")]);
        assert_eq!(plan.substituted, ['上', '海', '仓', '库', '提', '单', '号']);
    }

    /// 全是选的字体里有的字：不换字体，没有 `substituted`。
    #[test]
    fn nothing_is_substituted_when_the_font_has_every_character() {
        let Some(plan) = plan_with("Arial", false, false, &["ACME 0123", "Line two"]) else {
            eprintln!("跳过：这台机器上没有 Arial，或者没有能写中文的字体");
            return;
        };
        assert_eq!(plan.fonts.len(), 1);
        assert!(plan.substituted.is_empty() && plan.first_substitute.is_none());
        assert_eq!(runs_of(&plan, 0), [(0, "ACME 0123")]);
        assert_eq!(runs_of(&plan, 1), [(0, "Line two")]);
    }

    /// 只有空白的行不画字；行首的空白（缩进）选的字体里有就用选的字体，不跟着后面换了字体的字。
    #[test]
    fn blank_lines_have_no_runs_and_indents_use_the_chosen_font() {
        let Some(plan) = plan_with("Arial", false, false, &["", "   ", "  仓库 3 号", "A"])
        else {
            eprintln!("跳过：这台机器上没有 Arial，或者没有能写中文的字体");
            return;
        };
        assert!(plan.lines[0].is_empty() && plan.lines[1].is_empty());
        assert_eq!(
            runs_of(&plan, 2),
            [(0, "  "), (1, "仓库"), (0, " 3 "), (1, "号")],
            "{:?}",
            plan.lines[2]
        );
        assert_eq!(runs_of(&plan, 3), [(0, "A")]);
    }

    /// 空格选的字体里有，就一直用选的字体：换了字体的字前后的空格都不并进回退字体的那一段（并进去的话，
    /// 黑体一类的空格有半个字宽，同样一个空格忽宽忽窄），`substituted` 里也没有空白。
    #[test]
    fn spaces_stay_in_the_chosen_font_around_fallback_characters() {
        let Some(plan) = plan_with("Arial", false, false, &["ACME 上海 BL-0042 仓库 3 号"])
        else {
            eprintln!("跳过：这台机器上没有 Arial，或者没有能写中文的字体");
            return;
        };
        assert_eq!(plan.fonts.len(), 2);
        assert_eq!(
            runs_of(&plan, 0),
            [
                (0, "ACME "),
                (1, "上海"),
                (0, " BL-0042 "),
                (1, "仓库"),
                (0, " 3 "),
                (1, "号")
            ]
        );
        assert_eq!(plan.substituted, ['上', '海', '仓', '库', '号']);
        assert!(plan.substituted.iter().all(|c| !c.is_whitespace()));
        // 一个空格也没有落进回退字体的段
        assert!(
            plan.lines[0]
                .iter()
                .filter(|run| run.font == 1)
                .all(|run| !run.text.contains(' '))
        );
    }

    /// 选的字体里没有的空白字符（全角空格）才跟着旁边的字：旁边有换了字体的字就跟它，没有就另找一款有这个字符的，
    /// 都不算“换了字体的字”，不列进 `substituted`。
    #[test]
    fn a_whitespace_the_chosen_font_lacks_follows_its_neighbour() {
        const IDEOGRAPHIC_SPACE: char = '\u{3000}';
        let Some(plan) = plan_with(
            "Arial",
            false,
            false,
            &["上海\u{3000}BL", "A\u{3000}B", "A \u{3000} B"],
        ) else {
            eprintln!("跳过：这台机器上没有 Arial，或者没有能写中文的字体");
            return;
        };
        if plan.fonts[0]
            .face
            .glyph_for_char(IDEOGRAPHIC_SPACE)
            .is_some()
            || plan
                .fonts
                .get(1)
                .is_none_or(|font| font.face.glyph_for_char(IDEOGRAPHIC_SPACE).is_none())
        {
            eprintln!("跳过：Arial 有全角空格，或者回退字体没有");
            return;
        }
        assert_eq!(
            plan.fonts.len(),
            2,
            "全角空格用的是上海那款回退字体，没有再加字体"
        );
        // 紧跟在换了字体的字后面：跟着它
        assert_eq!(runs_of(&plan, 0), [(1, "上海\u{3000}"), (0, "BL")]);
        // 两边都是选的字体：另找一款有全角空格的（上面已经有了就用它）
        assert_eq!(runs_of(&plan, 1), [(0, "A"), (1, "\u{3000}"), (0, "B")]);
        // 普通空格照样留在选的字体里，全角空格单独一段
        assert_eq!(runs_of(&plan, 2), [(0, "A "), (1, "\u{3000}"), (0, " B")]);
        assert_eq!(plan.substituted, ['上', '海'], "空白不列");
        // 只有全角空格要换字体时：没有字被换，`substituted` 和 `first_substitute` 都是空的
        let Some(only) = plan_with("Arial", false, false, &["A\u{3000}B"]) else {
            return;
        };
        assert_eq!(only.fonts.len(), 2);
        assert_eq!(runs_of(&only, 0), [(0, "A"), (1, "\u{3000}"), (0, "B")]);
        assert!(only.substituted.is_empty() && only.first_substitute.is_none());
    }

    /// 任何一款字体都没有的字：报缺哪几个，不悄悄丢掉。
    #[test]
    fn characters_no_font_has_are_reported() {
        let Some(resolved) = FontLibrary::shared().resolve("Arial", false, false).ok() else {
            eprintln!("跳过：这台机器上没有 Arial");
            return;
        };
        // U+FDD0、U+FDD1 是 Unicode 的非字符，没有字体会给它们画字形（私用区的码位不行：图标字体占着）
        let lines = vec!["A\u{fdd0}B\u{fdd1}".to_owned()];
        let error = plan_runs(FontLibrary::shared(), &resolved, false, false, &lines).unwrap_err();
        assert!(
            matches!(&error, ComposeError::NoFont { missing } if missing == &['\u{fdd0}', '\u{fdd1}']),
            "{error:?}"
        );
    }

    /// 单一字体的排法：字体里缺字就报错，不换字体。
    #[test]
    fn a_single_font_plan_refuses_missing_characters() {
        let lib = FontLibrary::shared();
        let Some(resolved) = lib.resolve("Arial", false, false).ok() else {
            eprintln!("跳过：这台机器上没有 Arial");
            return;
        };
        let face = lib.face(resolved.candidate).unwrap();
        let ok = plan_single_font(
            face.clone(),
            "Arial".to_owned(),
            &["ACME".to_owned(), String::new()],
        )
        .unwrap();
        assert_eq!(runs_of(&ok, 0), [(0, "ACME")]);
        assert!(ok.lines[1].is_empty());
        let error =
            plan_single_font(face, "Arial".to_owned(), &["A 上 海 上".to_owned()]).unwrap_err();
        assert!(
            matches!(&error, ComposeError::NoFont { missing } if missing == &['上', '海']),
            "{error:?}"
        );
    }

    /// 自动字体要粗体：有粗体的中文字体文件就用它，没有就用常规的；不要样式时就是原来挑的那一款。
    #[test]
    fn auto_chinese_lines_prefer_a_styled_file_and_otherwise_use_the_regular_one() {
        let lib = FontLibrary::shared();
        let Some(regular) = covering_match(lib, Family::Hei, 400, false, "提单号") else {
            eprintln!("跳过：这台机器上没有覆盖中文的字体");
            return;
        };
        let plain = plan_auto_cjk(&["提单号"], false, false).unwrap();
        assert_eq!(plain.fonts[0].face.postscript_name(), regular.name);
        assert_eq!(runs_of(&plain, 0), [(0, "提单号")]);
        assert!(plain.substituted.is_empty());
        for (bold, italic) in [(true, false), (false, true), (true, true)] {
            let styled =
                plan_auto_cjk(&["提单号", "A 提"], bold, italic).expect("没有就用常规的，不报错");
            assert_eq!(styled.lines.len(), 2);
            let picked = lib
                .candidates
                .iter()
                .find(|c| c.name == styled.fonts[0].face.postscript_name())
                .expect("选的字体在字体库里");
            assert!(picked.has_hanzi && picked.embeddable());
            if !(picked.bold_face == bold && picked.italic_face == italic) {
                // 退了一步：没有这个样式的中文字体文件
                assert!(
                    !lib.candidates.iter().any(|c| c.embeddable()
                        && c.has_hanzi
                        && c.bold_face == bold
                        && c.italic_face == italic
                        && lib
                            .face(c)
                            .is_ok_and(|f| coverage(&f, "提单号 A").missing.is_empty())),
                    "{bold} {italic} 有这个样式的字体却没选"
                );
            }
        }
    }

    /// 几行共用一份字体：每行的字符码都在同一份子集里，宽度按字形进距算。
    #[test]
    fn lines_share_one_subset() {
        let lib = FontLibrary::shared();
        if covering_match(lib, Family::Sans, 400, false, "提单号").is_none() {
            eprintln!("跳过：这台机器上没有覆盖中文的字体");
            return;
        }
        let _guard = pdfium_lock();
        let pdfium = pdfium_sys::Library::init().expect("PDFium");
        let doc = Document::create(&pdfium).unwrap();
        let page = doc.add_blank_page(0, 300.0, 100.0).unwrap();
        let shared =
            shared_font_for_lines(&doc, &["提单号 BL-0042", "SHIPPER", ""], Family::Sans).unwrap();
        assert_eq!(shared.lines.len(), 3);
        assert!(shared.dropped.is_empty());
        assert_eq!(shared.lines[1].charcodes.len(), 7);
        assert!(shared.lines[2].charcodes.is_empty());
        assert_eq!(shared.lines[2].em_width, 0.0);
        assert!(shared.lines[0].em_width > shared.lines[1].em_width * 0.8);
        for (z, line) in shared.lines[..2].iter().enumerate() {
            let object = PageObject::new_text(
                &page,
                &shared.font,
                10.0,
                Matrix::translation(10.0, 80.0 - 30.0 * z as f32),
            )
            .unwrap();
            assert!(object.set_charcodes(&line.charcodes));
            page.insert_object_at(object, z).unwrap();
        }
        page.generate_content().unwrap();
        let chars = page.text().unwrap();
        let text: String = (0..chars.char_count())
            .filter_map(|i| chars.unicode(i).and_then(char::from_u32))
            .filter(|c| !c.is_whitespace())
            .collect();
        assert_eq!(text, "提单号BL-0042SHIPPER");
    }

    /// 按计划做出来的子集：每款用到的字体嵌一份，所有行共用，字符码对得上，复制出来的文字是原文，宽度是各段进距之和。
    #[test]
    fn composed_runs_embed_one_subset_per_font_and_extract_back() {
        let Some(plan) = plan_with("Arial", false, false, &["ACME 上海", "", "Mid 上"]) else {
            eprintln!("跳过：这台机器上没有 Arial，或者没有能写中文的字体");
            return;
        };
        let _guard = pdfium_lock();
        let pdfium = pdfium_sys::Library::init().expect("PDFium");
        let doc = Document::create(&pdfium).unwrap();
        let page = doc.add_blank_page(0, 300.0, 100.0).unwrap();
        let composed = compose_runs(&doc, &plan).unwrap();
        assert_eq!(composed.fonts.len(), 2);
        assert!(composed.fonts.iter().all(Option::is_some));
        assert_eq!(composed.lines.len(), 3);
        assert!(composed.lines[1].is_empty());
        // 第一行两段，第三行两段：两款字体各只有一份子集，同一个字体对象
        let mut y = 80.0;
        let mut z = 0;
        for line in &composed.lines {
            let mut x = 10.0;
            for run in line {
                let font = composed.fonts[run.font].as_ref().unwrap();
                let object =
                    PageObject::new_text(&page, font, 10.0, Matrix::translation(x, y)).unwrap();
                assert!(object.set_charcodes(&run.charcodes));
                page.insert_object_at(object, z).unwrap();
                z += 1;
                x += run.em_width * 10.0;
            }
            y -= 20.0;
        }
        page.generate_content().unwrap();
        let chars = page.text().unwrap();
        let text: String = (0..chars.char_count())
            .filter_map(|i| chars.unicode(i).and_then(char::from_u32))
            .filter(|c| !c.is_whitespace())
            .collect();
        assert_eq!(text, "ACME上海Mid上");
        // “Arial”那一段的宽 = 各字符进距之和，字号 1 时是 em
        let arial = plan.fonts[0].face.clone();
        let expected: f32 = "ACME "
            .chars()
            .map(|c| f32::from(arial.advance_1000(arial.glyph_for_char(c).unwrap())))
            .sum::<f32>()
            / 1000.0;
        assert!((composed.lines[0][0].em_width - expected).abs() < 0.001);
        let bytes = doc
            .save_to_vec(pdfium_sys::SaveFlags::NO_INCREMENTAL)
            .unwrap();
        let count = |needle: &[u8]| bytes.windows(needle.len()).filter(|w| *w == needle).count();
        assert_eq!(count(b"/FontFile"), 2, "两款字体各嵌一份字体程序");
        assert!(
            bytes.len() < 300_000,
            "只嵌了用到的字：{} 字节",
            bytes.len()
        );
    }

    /// 没有覆盖中文的字体时（GitHub 的 Windows 机器上就缺中文字体）跳过。
    #[test]
    fn chinese_text_gets_an_embedded_subset() {
        let lib = FontLibrary::shared();
        if covering_match(lib, Family::Hei, 400, false, "提单号").is_none() {
            eprintln!("跳过：这台机器上没有覆盖中文的字体");
            return;
        }
        let _guard = pdfium_lock();
        let pdfium = pdfium_sys::Library::init().expect("PDFium");
        let doc = Document::create(&pdfium).unwrap();
        let page = doc.add_blank_page(0, 300.0, 100.0).unwrap();
        let made = new_text_object(
            &doc,
            &page,
            "提单号 BL-0042",
            12.0,
            Matrix::translation(10.0, 50.0),
            Family::Hei,
        )
        .unwrap();
        assert!(!made.font.is_empty());
        page.insert_object_at(made.object, 0).unwrap();
        page.generate_content().unwrap();
        let text: String = {
            let chars = page.text().unwrap();
            (0..chars.char_count())
                .filter_map(|i| chars.unicode(i).and_then(char::from_u32))
                .collect()
        };
        assert_eq!(
            text.trim(),
            "提单号 BL-0042",
            "提取得到原文（ToUnicode 写对了）"
        );
        let bytes = doc
            .save_to_vec(pdfium_sys::SaveFlags::NO_INCREMENTAL)
            .unwrap();
        // 只嵌了用到的几个字：整份中文字体有几 MB
        assert!(bytes.len() < 200_000, "文件 {} 字节", bytes.len());
    }

    /// 页面上读得出的字。
    fn page_text(page: &Page<'_>) -> String {
        let chars = page.text().unwrap();
        (0..chars.char_count())
            .filter_map(|i| chars.unicode(i).and_then(char::from_u32))
            .collect::<String>()
            .trim()
            .to_owned()
    }

    fn render(page: &Page<'_>) -> Vec<u8> {
        page.render(pdfium_sys::RenderOptions {
            scale: 4.0,
            ..pdfium_sys::RenderOptions::default()
        })
        .unwrap()
        .to_rgba()
    }

    /// 同一段字不经改轮廓、改名直接画出来的样子：CFF 的交给 PDFium 自己的装法（画得对，只是读不出字），
    /// TrueType 的和系统字体一样装。
    fn drawn_by_pdfium(library: &pdfium_sys::Library, face: &FontFace, line: &str) -> Vec<u8> {
        let mut glyphs = BTreeSet::from([0_u16]);
        let mut codepoints = BTreeMap::new();
        for c in line.chars() {
            let gid = face.glyph_for_char(c).unwrap();
            glyphs.insert(gid);
            codepoints.insert(gid, c);
        }
        let subset = subset_face(face, &glyphs, &codepoints).unwrap();
        let codes: Vec<u32> = line
            .chars()
            .map(|c| subset.charcode(face.glyph_for_char(c).unwrap()).unwrap())
            .collect();
        let doc = Document::create(library).unwrap();
        let page = doc.add_blank_page(0, 320.0, 40.0).unwrap();
        let font = if subset.cff {
            LoadedFont::load_composite(&doc, &subset.data, true).unwrap()
        } else {
            let map = crate::subset::cid_to_gid_map(subset.new_gid.values().copied());
            let cmap = crate::subset::to_unicode_cmap(&BTreeMap::new());
            LoadedFont::load_cid_type2(&doc, &subset.data, &cmap, &map).unwrap()
        };
        let object =
            PageObject::new_text(&page, &font, 14.0, Matrix::translation(8.0, 14.0)).unwrap();
        assert!(object.set_charcodes(&codes));
        page.insert_object_at(object, 0).unwrap();
        page.generate_content().unwrap();
        render(&page)
    }

    /// 换上内置字体时，报的是内置字体的族名：系统里只当装了 Arial。
    #[test]
    fn substitutes_from_builtin_fonts_are_reported_by_family_name() {
        let (Some(dir), Some(windows)) = (
            crate::testutil::builtin_fonts_dir(),
            crate::fontmatch::system_fonts_dir(),
        ) else {
            return;
        };
        let mut lib = FontLibrary::from_candidates(Vec::new());
        lib.add_dir(&windows, crate::fontmatch::FontSource::System);
        lib.candidates.retain(|c| c.family_name == "Arial");
        lib.add_builtin_dir(&dir);
        let Ok(arial) = lib.resolve("Arial", true, false) else {
            return;
        };
        let lines = ["ACME 上海".to_owned()];
        let plan = plan_runs(&lib, &arial, true, false, &lines).unwrap();
        assert_eq!(runs_of(&plan, 0), [(0, "ACME "), (1, "上海")]);
        assert_eq!(plan.fonts[1].family, "MagPDF 黑体");
        assert_eq!(plan.fonts[1].face.postscript_name(), "MagPDFHei-Bold");
        assert_eq!(plan.first_substitute, Some(1));
    }

    /// 每一款随程序带的字体写进 PDF：复制出来是原文，字体名带子集标记，只嵌用到的几个字，画出来和字体本身一样；
    /// 再打开改字走“系统里有同名字体”那一级。
    #[test]
    fn builtin_fonts_are_embedded_readable_and_editable_again() {
        if crate::testutil::builtin_fonts_dir().is_none() {
            return;
        }
        let lib = FontLibrary::shared();
        let line = "提单号 BL-0042 收货人：上海浦东";
        let _guard = pdfium_lock();
        let pdfium = pdfium_sys::Library::init().expect("PDFium");
        for (family, bold, name) in [
            ("MagPDF 黑体", false, "MagPDFHei-Regular"),
            ("MagPDF 黑体", true, "MagPDFHei-Bold"),
            ("MagPDF 宋体", false, "MagPDFSong-Regular"),
            ("MagPDF 宋体", true, "MagPDFSong-Bold"),
            ("MagPDF 楷体", false, "MagPDFKai-Regular"),
            ("朱雀仿宋（预览测试版）", false, "ZhuqueFangsong-Regular"),
        ] {
            let resolved = lib.resolve(family, bold, false).expect(family);
            assert_eq!(resolved.candidate.name, name);
            let plan = plan_runs(lib, &resolved, bold, false, &[line.to_owned()]).unwrap();
            assert!(
                plan.substituted.is_empty(),
                "{name} 缺字 {:?}",
                plan.substituted
            );
            let doc = Document::create(&pdfium).unwrap();
            let page = doc.add_blank_page(0, 320.0, 40.0).unwrap();
            let composed = compose_runs(&doc, &plan).unwrap();
            let run = &composed.lines[0][0];
            let font = composed.fonts[run.font].as_ref().unwrap();
            let object =
                PageObject::new_text(&page, font, 14.0, Matrix::translation(8.0, 14.0)).unwrap();
            assert!(object.set_charcodes(&run.charcodes));
            page.insert_object_at(object, 0).unwrap();
            page.generate_content().unwrap();
            assert_eq!(page_text(&page), line, "{name}");
            let font_name = page.object(0).unwrap().font().unwrap().base_name();
            let (tagged, rest) = crate::fontmatch::split_subset_tag(&font_name);
            assert!(tagged && rest == name, "{font_name}");

            // 画出来和字体本身的样子差不多一点不差（轮廓换成二次曲线后，边缘的灰度可能差一点）
            let face = lib.face(resolved.candidate).unwrap();
            let reference = drawn_by_pdfium(&pdfium, &face, line);
            let drawn = render(&page);
            let (reference, _) = reference.as_chunks::<4>();
            let (drawn, _) = drawn.as_chunks::<4>();
            let inked = reference.iter().filter(|p| p[0] < 128).count();
            let differs = reference
                .iter()
                .zip(drawn)
                .filter(|(a, b)| a[0].abs_diff(b[0]) > 64)
                .count();
            assert!(inked > 1000, "{name}：{inked}");
            assert!(differs * 100 < inked, "{name}：{differs}/{inked}");

            let bytes = doc
                .save_to_vec(pdfium_sys::SaveFlags::NO_INCREMENTAL)
                .unwrap();
            assert!(bytes.len() < 60_000, "{name}：{} 字节", bytes.len());
            eprintln!(
                "{name}：PDF {} 字节，和直接画出来差 {differs}/{inked} 个像素",
                bytes.len()
            );

            // 存了再打开，改成有新字的一行：嵌的子集里没有新字，用系统（这里是内置）的同名字体补
            let reopened = Document::load_shared(&pdfium, Arc::new(bytes), None).unwrap();
            assert_eq!(page_text(&reopened.page(0).unwrap()), line, "{name}");
            let changed = "提单号 XY-7 发货人：宁波北仑";
            let outcome =
                crate::edit::edit_line(&reopened, &crate::edit::EditRequest::line(0, 0, changed))
                    .unwrap();
            assert_eq!(
                outcome.tier,
                crate::edit::EditTier::Tier2,
                "{name}：{outcome:?}"
            );
            assert!(!outcome.font_replaced, "{name}");
            let page = reopened.page(0).unwrap();
            assert_eq!(page_text(&page), changed, "{name}");
            let font_name = page.object(0).unwrap().font().unwrap().base_name();
            assert!(font_name.ends_with(&format!("+{name}")), "{font_name}");
        }
    }
}
