//! OCR 文字层（方案 6.2 第 4 步，《文件私有数据格式规范》4.4）：把识别出的每一行写成看不见的文字
//! （`Tr 3`），叠在扫描图上，原图不动。保存之后用其他阅读器打开也能搜索、选中、复制。
//!
//! 一页的文字层是一个 Form XObject，包在 `/MagPDF << /Role (OCRText) /Engine … /Lang … >>` 标记内容里：
//! 规范要求每页一个序列，PDFium 现成的接口给多个对象共用一个标记项要扩展接口（规范 4.3 的
//! `MAG_PageObjs_AddSharedMark`），一个 Form 就是一个对象，不用扩展。Form 里每行一个文字对象，全页共用
//! 一份子集字体（[`magpdf_text::compose::shared_font_for_lines_by_char`]）。
//!
//! 每行按识别框摆：基线和识别框的底边平行，字号取框高的 0.8，基线抬高框高的 0.2。框是歪的（页面没扫正）时文字跟着歪。
//!
//! 横向怎么摆，看这一行带不带每个字的位置（[`OcrLayerLine::chars`]）：
//! - 带了：整行一个横向拉伸，再用 `FPDFText_SetPositions` 把每个字放到图上那个字的位置（中心对中心）。一行还是
//!   一个对象，取出来的文字和识别出来的一字不差，阅读器里选中半行、搜索的高亮落在图上那几个字上。
//! - 没带（或者带的不合法）：整行拉伸到和框一样宽。阅读器按字形框画高亮，大致盖住图上的那行字。
//!
//! 读文字时，前后两个字之间空出一截会被当成一个空格（PDFium 和别的阅读器都这样），所以按字摆时前后两个字之间最多
//! 空 [`MAX_GAP_EM`]：图上字距比这大（拉开字距的标题、断得不对的行），整行拉得宽一些，字框前后有重叠，不影响取字。

use magpdf_text::compose::{ComposeError, ComposedLine, shared_font_for_lines_by_char};
use magpdf_text::fontmatch::Family;
use pdfium_sys::{DetachedObject, Matrix, Page, PageGeometry, PageObject, Rgba, TextRenderMode};

/// 标记内容的名字和 `/Role` 的值（规范 4.4）。
pub const MARK: &str = "MagPDF";
pub const ROLE: &str = "OCRText";

/// 字号占识别框高的比例，基线抬高框高的比例。识别框比字本身略高（检测模型把框往外扩了一圈），
/// 中文字体的字形大约占基线下 0.12 em 到基线上 0.88 em，这样字形框的中线落在识别框的中线上。
const SIZE_OF_HEIGHT: f32 = 0.8;
const BASELINE_OF_HEIGHT: f32 = 0.2;
/// 比这还小（pt）的识别框不写：画不出能用的字。
const MIN_SIDE: f32 = 0.5;

/// 按字摆时，每个字的中心离图上那个字的中心最多这么远（框高的几分之几）：整行拉多宽按这个算，比接口要求的
/// 0.15 个字高留一点余量。
const SLACK_OF_HEIGHT: f32 = 0.1;
/// 前后两个字之间最多空出这么多（em，随整行的横向拉伸一起拉）。PDFium 读文字时，空出约 0.075 em（按后一个字的宽度
/// 定，见它的 `CalculateSpaceThreshold`）以上就补一个空格，别的阅读器也在 0.1 em 上下。前一个字本身是空格时不受
/// 这个限制：后面不会再补空格。
const MAX_GAP_EM: f32 = 0.05;
/// 后一个字的起点比前一个字的起点至少靠后这么多（em，同样随拉伸）：起点保持从左到右，按位置排序取字的阅读器不会
/// 把先后换了。
const MIN_STEP_EM: f32 = 0.02;
/// 和前面 [`SAME_WINDOW`] 个字里相同的字，起点至少隔开这么多（em，同样随拉伸）：横、竖两个方向都差不到 0.07 em 时
/// PDFium 当成重影丢掉一个。斜 45° 的行上两个方向各占七成，留出余量。
const MIN_SAME_STEP_EM: f32 = 0.12;
/// PDFium 查重影时往前看几个字。
const SAME_WINDOW: usize = 7;
/// 接着上一个字排（不加调整数）就离应在的位置不到这么远（框高的几分之几）时，接着排：内容流短一些。
const SNAP_OF_HEIGHT: f32 = 0.02;
/// 整行横向拉伸的下限，以及为了不补空格要拉宽时的上限：到了上限就不再拉宽，宁可有些字的位置偏一点（字框拉得太宽，
/// 互相盖住太多，阅读器里点选会选到旁边的字）。识别结果里一行中间的空当不超过约 1.5 个字高，这么大的空当两边
/// 是黑体的半角字、中间没有空格时要拉到 4 倍左右。
const MIN_STRETCH: f32 = 0.05;
const MAX_STRETCH: f32 = 4.0;
/// 每个字的位置里前一个的止可以比后一个的起大这么多（占行宽的比例）：浮点舍入的误差。
const OVERLAP_TOLERANCE: f32 = 1e-4;

/// 要写进一页的识别结果。
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLayer {
    /// 识别引擎，写进 `/Engine`，如 `PP-OCRv5_mobile`。
    pub engine: String,
    /// 识别语言，写进 `/Lang`，如 `ch`、`en`。
    pub lang: String,
    pub lines: Vec<OcrLayerLine>,
}

/// 一行识别结果。
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLayerLine {
    pub text: String,
    /// 显示坐标（可见页面左上角为原点，y 向下，pt）的四个角：左上、右上、右下、左下。
    pub quad: [(f32, f32); 4],
    /// 每个字沿着这一行从哪到哪（0 是行首那条边，1 是行尾那条边），与 `text.chars()` 一一对应。空的、个数对不上的、
    /// 数不合法的按整行拉伸。
    pub chars: Vec<[f32; 2]>,
}

impl OcrLayerLine {
    fn usable(&self) -> bool {
        !self.text.trim().is_empty()
            && self
                .quad
                .iter()
                .all(|(x, y)| x.is_finite() && y.is_finite())
    }

    /// 每个字的位置能不能用：个数和字数一样，都在 0 到 1 之间（非数不算），起不大于止，从小到大、不重叠。
    fn has_positions(&self) -> bool {
        !self.chars.is_empty()
            && self.chars.len() == self.text.chars().count()
            && self
                .chars
                .iter()
                .all(|&[from, to]| (0.0..=1.0).contains(&from) && (from..=1.0).contains(&to))
            && self
                .chars
                .windows(2)
                .all(|pair| pair[0][1] <= pair[1][0] + OVERLAP_TOLERANCE)
    }
}

impl OcrLayer {
    /// 有没有能写的行（文字不全是空白、坐标都是有限数）。
    pub fn has_text(&self) -> bool {
        self.lines.iter().any(OcrLayerLine::usable)
    }
}

/// 写文字层失败。
#[derive(Debug, thiserror::Error)]
pub enum LayerError {
    #[error(transparent)]
    Pdfium(#[from] pdfium_sys::Error),
    /// 说明可以直接给用户看。
    #[error("{0}")]
    Invalid(String),
}

/// 对象是不是 MagPDF 写的 OCR 文字层。
pub fn is_ocr_layer(object: &PageObject<'_>) -> bool {
    object.mark_string(MARK, "Role").as_deref() == Some(ROLE)
}

/// 生成一页的文字层（还没插进页面）。
pub(crate) fn build(
    page: &Page<'_>,
    geometry: PageGeometry,
    layer: &OcrLayer,
) -> Result<DetachedObject, LayerError> {
    let lines: Vec<&OcrLayerLine> = layer.lines.iter().filter(|l| l.usable()).collect();
    if lines.is_empty() {
        return Err(LayerError::Invalid("这一页没有识别出文字".to_owned()));
    }
    let bounds = geometry
        .bounds
        .ok_or_else(|| LayerError::Invalid("这一页没有可见区域".to_owned()))?;
    let to_user = geometry
        .display_matrix()
        .and_then(Matrix::inverse)
        .ok_or_else(|| LayerError::Invalid("这一页没有可见区域".to_owned()))?;
    // Form 的局部坐标是页面用户空间平移到可见区域的左下角。
    let local = |(x, y): (f32, f32)| {
        let (u, v) = to_user.apply(x, y);
        (u - bounds.left, v - bounds.bottom)
    };
    let width = bounds.right - bounds.left;
    let height = bounds.top - bounds.bottom;
    let (form, _) =
        page.document()
            .create_measured_form(|form_page| -> Result<(f32, f32), LayerError> {
                let texts: Vec<&str> = lines.iter().map(|l| l.text.trim()).collect();
                let by_char: Vec<bool> = lines.iter().map(|l| l.has_positions()).collect();
                // 黑体中西文都有，看不见的字用哪份字体无所谓，统一用它，只要覆盖得了。
                let shared = shared_font_for_lines_by_char(
                    form_page.document(),
                    &texts,
                    &by_char,
                    Family::Hei,
                )
                .map_err(|error| {
                    LayerError::Invalid(match error {
                        ComposeError::NoFont { .. } => error.to_string(),
                        ComposeError::Failed(reason) => {
                            format!("识别出的文字写不进字体：{reason}")
                        }
                    })
                })?;
                for (line, composed) in lines.iter().zip(&shared.lines) {
                    if composed.charcodes.is_empty() || composed.em_width <= 0.0 {
                        continue;
                    }
                    let [top_left, top_right, bottom_right, bottom_left] = line.quad.map(local);
                    let mid = |a: (f32, f32), b: (f32, f32)| ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
                    let (left, right) = (mid(top_left, bottom_left), mid(top_right, bottom_right));
                    let (top, bottom) = (mid(top_left, top_right), mid(bottom_left, bottom_right));
                    let along = (right.0 - left.0, right.1 - left.1);
                    let up = (top.0 - bottom.0, top.1 - bottom.1);
                    let (w, h) = (along.0.hypot(along.1), up.0.hypot(up.1));
                    if w < MIN_SIDE || h < MIN_SIDE {
                        continue;
                    }
                    let size = h * SIZE_OF_HEIGHT;
                    // 有每个字的位置时逐字摆；没有时整行拉伸到和框一样宽
                    let placed = (!composed.chars.is_empty())
                        .then(|| place(&glyphs(line, composed, w, size), w, h, size));
                    let (stretch, start) = placed
                        .as_ref()
                        .map_or((w / (composed.em_width * size), 0.0), |p| {
                            (p.stretch, p.start)
                        });
                    let matrix = Matrix {
                        a: along.0 / w * stretch,
                        b: along.1 / w * stretch,
                        c: up.0 / h,
                        d: up.1 / h,
                        e: bottom_left.0 + up.0 * BASELINE_OF_HEIGHT + along.0 / w * start,
                        f: bottom_left.1 + up.1 * BASELINE_OF_HEIGHT + along.1 / w * start,
                    };
                    let object = PageObject::new_text(form_page, &shared.font, size, matrix)?;
                    let mut object = DetachedObject::adopt(object);
                    let live = object.as_object();
                    if !live.set_charcodes(&composed.charcodes) {
                        return Err(LayerError::Pdfium(pdfium_sys::Error::PageObject));
                    }
                    // 只有一个字的对象不用（也设不了）每个字的位置
                    if let Some(placed) = placed
                        && !placed.positions.is_empty()
                        && !live.set_char_positions(&placed.positions)
                    {
                        return Err(LayerError::Pdfium(pdfium_sys::Error::PageObject));
                    }
                    live.set_text_render_mode(TextRenderMode::Invisible)?;
                    live.set_fill_color(Rgba {
                        r: 0,
                        g: 0,
                        b: 0,
                        a: 255,
                    })?;
                    form_page.attach(&mut object, form_page.object_count())?;
                }
                Ok((width, height))
            })?;
    let object = form.as_object();
    object.set_matrix(Matrix::translation(bounds.left, bounds.bottom))?;
    object.add_string_mark(
        page.document(),
        MARK,
        &[
            ("Role", ROLE),
            ("Engine", layer.engine.as_str()),
            ("Lang", layer.lang.as_str()),
        ],
    )?;
    Ok(form)
}

/// 一个要摆的字。
#[derive(Debug, Clone, Copy)]
struct Glyph {
    /// 图上这个字沿基线从哪到哪（pt，从行首那条边量起）。
    from: f32,
    to: f32,
    /// 不拉伸时的进距（pt）。
    width: f32,
    /// 是不是空格：空格的位置不算数，它后面空多宽都行。
    space: bool,
    /// 字符码：PDFium 拿它认两个字是不是同一个。
    code: u32,
}

impl Glyph {
    fn center(&self) -> f32 {
        (self.from + self.to) * 0.5
    }
}

/// 一行里要写的字，带着各自在图上的位置。`composed` 是按字排的（和 `line.text` 去掉首尾空白以后的字对应），
/// `line.chars` 和整个 `line.text` 对应。
fn glyphs(line: &OcrLayerLine, composed: &ComposedLine, width: f32, size: f32) -> Vec<Glyph> {
    let text: Vec<char> = line.text.trim().chars().collect();
    let skipped = line.text.chars().take_while(|c| c.is_whitespace()).count();
    composed
        .chars
        .iter()
        .zip(&composed.charcodes)
        .filter_map(|(c, &code)| {
            let &[from, to] = line.chars.get(skipped + c.index)?;
            Some(Glyph {
                from: from * width,
                to: to * width,
                // 和 PDFium 算进距的式子一样，接着排的字调整数正好是 0
                width: f32::from(c.advance) * (size / 1000.0),
                space: text.get(c.index) == Some(&' '),
                code,
            })
        })
        .collect()
}

/// 一行怎么摆。
#[derive(Debug)]
struct Placement {
    /// 整行的横向拉伸。
    stretch: f32,
    /// 第一个字的起点，沿着基线从行首那条边量起（pt）。
    start: f32,
    /// 第二个字起每个字的起点，从第一个字的起点量起，文字空间的单位（不含横向拉伸），给 `FPDFText_SetPositions`。
    positions: Vec<f32>,
}

/// 整行拉多宽：按多数字在图上的格子宽（格子宽除以进距，取中位数）；前后两个字隔得远、照这个宽度摆会空出能被
/// 补空格的当时，再拉宽。
fn line_stretch(glyphs: &[Glyph], width: f32, height: f32, size: f32) -> f32 {
    let mut ratios: Vec<f32> = glyphs
        .iter()
        .filter(|g| !g.space && g.width > 0.0)
        .map(|g| (g.to - g.from) / g.width)
        .collect();
    ratios.sort_by(f32::total_cmp);
    let mut typical = ratios.get(ratios.len() / 2).copied().unwrap_or(0.0);
    if typical < MIN_STRETCH {
        // 给的格子几乎都是零宽：照整行拉伸
        let total: f32 = glyphs.iter().map(|g| g.width).sum();
        typical = if total > 0.0 { width / total } else { 1.0 };
    }
    let slack = SLACK_OF_HEIGHT * height;
    let gap = MAX_GAP_EM * size;
    // 两个字之间（没有隔着空格时）：中心距减去两头的余量，要能用拉伸后的字宽加允许的空当排满
    let mut needed = 0.0_f32;
    for (k, first) in glyphs.iter().enumerate().filter(|(_, g)| !g.space) {
        // 不拉伸时，从第一个字的中心到下一个字的起点最远能排开多少
        let mut reach = first.width * 0.5 + gap;
        for later in glyphs.iter().skip(k + 1) {
            if later.space {
                break;
            }
            let span = reach + later.width * 0.5;
            needed = needed.max((later.center() - first.center() - 2.0 * slack) / span);
            reach += later.width + gap;
        }
    }
    typical.max(needed.min(MAX_STRETCH)).max(MIN_STRETCH)
}

/// 按图上每个字的位置摆一行：字的中心对着图上字的中心，同时不让前后两个字之间空出能被补空格的当，也不让两个字叠在
/// 一起。两样有冲突时保文字（不补空格），位置偏一点。
fn place(glyphs: &[Glyph], width: f32, height: f32, size: f32) -> Placement {
    let stretch = line_stretch(glyphs, width, height, size);
    // 下面都在文字空间里算（不含横向拉伸）
    let slack = SLACK_OF_HEIGHT * height / stretch;
    let snap = SNAP_OF_HEIGHT * height / stretch;
    let gap = MAX_GAP_EM * size;
    let ideal = |g: &Glyph| g.center() / stretch - g.width * 0.5;
    // 每个字最靠左能放在哪，后面的字才够得着（从后往前推）。空格放哪都行。
    let mut least = vec![f32::NEG_INFINITY; glyphs.len()];
    for (i, g) in glyphs.iter().enumerate().rev() {
        if g.space {
            continue;
        }
        let next = least.get(i + 1).copied().unwrap_or(f32::NEG_INFINITY);
        least[i] = (ideal(g) - slack).max(next - g.width - gap);
    }
    let Some(first) = glyphs.first() else {
        return Placement {
            stretch,
            start: 0.0,
            positions: Vec::new(),
        };
    };
    let origin = ideal(first).max(least[0].min(ideal(first) + slack));
    // 各个字的起点，从第一个字的起点量
    let mut origins = Vec::with_capacity(glyphs.len());
    origins.push(0.0_f32);
    let mut at = 0.0_f32;
    for (i, (pair, &least)) in glyphs.windows(2).zip(least.iter().skip(1)).enumerate() {
        let [prev, g] = [pair[0], pair[1]];
        // 接着上一个字排
        let next = at + prev.width;
        let target = ideal(&g) - origin;
        let mut x = if (next - target).abs() <= snap {
            next
        } else {
            target
        };
        if !g.space {
            x = x
                .max((least - origin).min(target + slack))
                .min(target + slack);
        }
        x = x.max(at + MIN_STEP_EM * size);
        // 当前这个字是第 i + 1 个，和它前面几个比
        let recent = (i + 1).saturating_sub(SAME_WINDOW);
        for (other, &origin) in glyphs[recent..=i].iter().zip(&origins[recent..]) {
            if other.code == g.code {
                x = x.max(origin + MIN_SAME_STEP_EM * size);
            }
        }
        if !prev.space {
            x = x.min(next + gap);
        }
        if x != next {
            // 调整数取整到千分之一字号
            let unit = size / 1000.0;
            x = next - ((next - x) / unit).round() * unit;
        }
        origins.push(x);
        at = x;
    }
    Placement {
        stretch,
        start: origin * stretch,
        positions: origins.split_off(1),
    }
}

#[cfg(test)]
mod tests;
