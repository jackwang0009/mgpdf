//! 字体功能在引擎层的测试：文本组件的字体、粗体、斜体、颜色和中英文混排，批量生成，`edit.setTextFont`。
//!
//! 一个进程里同时只能有一个 PDFium，用到它的测试都先拿 [`crate::pdfium_lock`]。机器上没有要用的字体
//! （GitHub 的 Windows 机器上缺中文字体、有的没有 Arial）时，测试打印一句说明就跳过，不当成失败。

use std::path::PathBuf;
use std::sync::Arc;

use magpdf_text::fontfile::coverage;
use magpdf_text::fontmatch::{Candidate, Family, FontLibrary};
use pdfium_sys::{Bitmap, Document, Library, Matrix, Page, Rect, RenderOptions, Rgba, SaveFlags};

use crate::batch::{SerialBatch, generate};
use crate::component::{ComponentKind, ComponentSpec, OwnedValue, Substitution};
use crate::edit::{EditError, FontRequest, ObjectId, ObjectSummary, Session};

// ---- 公用的小工具 ----

/// 基准用的像素哈希（FNV-1a，64 位）。
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn text_spec(content: &str, size: f32) -> ComponentSpec {
    ComponentSpec {
        kind: ComponentKind::Text,
        content: content.to_owned(),
        size,
        ec_level: None,
        color: None,
        border: None,
        date_format: None,
        checkbox: None,
        extra: Default::default(),
    }
}

/// 选了字体的文本组件。
fn font_spec(content: &str, size: f32, font: &str) -> ComponentSpec {
    let mut spec = text_spec(content, size);
    spec.extra
        .insert("font".to_owned(), OwnedValue::Str(font.to_owned()));
    spec
}

fn styled(mut spec: ComponentSpec, bold: bool, italic: bool) -> ComponentSpec {
    spec.extra.insert("bold".to_owned(), OwnedValue::Bool(bold));
    spec.extra
        .insert("italic".to_owned(), OwnedValue::Bool(italic));
    spec
}

fn colored(mut spec: ComponentSpec, color: &str) -> ComponentSpec {
    spec.color = Some(color.to_owned());
    spec
}

fn aligned(mut spec: ComponentSpec, align: &str) -> ComponentSpec {
    spec.extra
        .insert("align".to_owned(), OwnedValue::Str(align.to_owned()));
    spec
}

/// 一页 `width`×`height` 的空文档。
fn with_page(width: f32, height: f32, f: impl FnOnce(&Library, &mut Session<'_>)) {
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().expect("PDFium");
    let mut session = Session::create(&lib).expect("空文档");
    session.add_blank_page(width, height).expect("空白页");
    f(&lib, &mut session);
}

fn skip(why: &str) {
    eprintln!("跳过：{why}");
}

fn has_family(name: &str) -> bool {
    FontLibrary::shared().find_family(name).is_some()
}

fn covers(lib: &FontLibrary, candidate: &Candidate, text: &str) -> bool {
    lib.face(candidate)
        .ok()
        .is_some_and(|face| coverage(&face, text).missing.is_empty())
}

/// “自动”字体写中文挑的那一款（黑体一类里第一个覆盖这些字的），和改动之前的挑法一样。
fn hei_font() -> Option<&'static Candidate> {
    let lib = FontLibrary::shared();
    lib.ranked(Family::Hei, 400, false)
        .into_iter()
        .find(|candidate| covers(lib, candidate, "提单号上海仓库号中文很长的一行"))
}

/// Arial 的某个字号下一段文字有多宽（pt，按字体的进距）。
fn advance_width(candidate: &Candidate, text: &str, size: f32) -> f32 {
    let face = FontLibrary::shared().face(candidate).expect("字体能读");
    text.chars()
        .map(|c| f32::from(face.advance_1000(face.glyph_for_char(c).expect("字体里有这个字"))))
        .sum::<f32>()
        / 1000.0
        * size
}

fn resolved(name: &str, bold: bool, italic: bool) -> &'static Candidate {
    FontLibrary::shared()
        .resolve(name, bold, italic)
        .expect("字体在")
        .candidate
}

fn summary(session: &mut Session<'_>, id: ObjectId) -> ObjectSummary {
    session
        .objects(0)
        .unwrap()
        .into_iter()
        .find(|object| object.id == id)
        .expect("对象还在")
}

fn bounds(session: &mut Session<'_>, id: ObjectId) -> Rect {
    summary(session, id).bounds.expect("有包围盒")
}

fn render(session: &mut Session<'_>, scale: f32) -> Bitmap {
    session
        .page(0)
        .unwrap()
        .render(RenderOptions {
            scale,
            ..RenderOptions::default()
        })
        .unwrap()
}

fn render_hash(session: &mut Session<'_>, scale: f32) -> u64 {
    fnv1a(render(session, scale).bgra())
}

/// 组件（Form）里的一个文字对象：用的字体、是不是嵌入的、基线起点。
#[derive(Debug, Clone)]
struct RunInfo {
    font: String,
    embedded: Option<bool>,
    x: f32,
    y: f32,
}

/// 组件（Form）里每个文字对象，按画的先后。
fn runs(session: &mut Session<'_>, id: ObjectId) -> Vec<RunInfo> {
    let z = summary(session, id).z;
    let page = session.page(0).unwrap();
    let form = page.object(z).unwrap();
    let list: Vec<RunInfo> = form
        .form_objects()
        .map(|run| {
            let matrix = run.matrix().unwrap();
            let font = run.font().unwrap();
            RunInfo {
                font: font.base_name(),
                embedded: font.is_embedded(),
                x: matrix.e,
                y: matrix.f,
            }
        })
        .collect();
    list
}

/// 页面上的字（去掉空白）。
fn page_text(page: &Page<'_>) -> String {
    let chars = page.text().unwrap();
    (0..chars.char_count())
        .filter_map(|i| chars.unicode(i).and_then(char::from_u32))
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn count(bytes: &[u8], needle: &str) -> usize {
    let needle = needle.as_bytes();
    bytes.windows(needle.len()).filter(|w| *w == needle).count()
}

/// 存盘再打开：返回新会话和存出来的字节。
fn reopen<'lib>(lib: &'lib Library, session: &Session<'_>) -> (Session<'lib>, Arc<Vec<u8>>) {
    let saved = session.save_full().expect("存盘");
    let bytes = Arc::clone(&saved.bytes);
    let doc = Document::load_shared(lib, saved.bytes, None).expect("重新打开");
    (Session::from_document(lib, doc), bytes)
}

/// 把渲染出来的画面存成 PNG，放在 `target/r-font/`（人眼看一遍用）。
fn save_png(bitmap: &Bitmap, name: &str) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/r-font");
    std::fs::create_dir_all(&dir).expect("建目录");
    image::RgbaImage::from_raw(bitmap.width(), bitmap.height(), bitmap.to_rgba())
        .expect("像素数对")
        .save(dir.join(name))
        .expect("写 PNG");
}

fn count_pixels(bitmap: &Bitmap, mut matches: impl FnMut(u8, u8, u8) -> bool) -> usize {
    let mut found = 0;
    for y in 0..bitmap.height() {
        for x in 0..bitmap.width() {
            let [b, g, r, _] = bitmap.pixel(x, y);
            found += usize::from(matches(r, g, b));
        }
    }
    found
}

fn near(a: u8, b: u8, tolerance: u8) -> bool {
    a.abs_diff(b) <= tolerance
}

// ---- 不能变的东西：没给新参数的文本组件，生成的结果和加字体功能之前一模一样 ----

struct Case {
    name: &'static str,
    content: &'static str,
    size: f32,
    align: Option<&'static str>,
    line_height: Option<f64>,
    /// 内容里有中文：结果和“自动”字体选的中文字体有关。
    chinese: bool,
    /// 改动之前的代码生成的包围盒 `[左, 下, 右, 上]`。
    bbox: [f32; 4],
    /// 改动之前的代码画出来的像素（页 320×160、放大 3 倍、BGRA 字节的 FNV-1a）。
    render: u64,
}

/// 基准是改动 `text_component.rs` 之前，用当时的代码在这台机器上量的：页 320×160，组件左上角放在 (20, 140)，
/// 放大 3 倍渲染。“自动”字体写中文挑的是 `C:\Windows\Fonts\simhei.ttf`（9755440 字节），Helvetica 由 PDFium
/// 换成同一台机器上的 `arial.ttf`（1047208 字节）去画。换了机器、字体版本不同时包围盒、像素会不一样，
/// 所以只在这两个字体文件对得上时才比（见 [`baseline_fonts_present`]）。
const CASES: &[Case] = &[
    Case {
        name: "english_single",
        content: "SHIPPER: MAGPDF CO., LTD. 0123456789",
        size: 12.0,
        align: None,
        line_height: None,
        chinese: false,
        bbox: [20.540, 129.560, 257.564, 140.000],
        render: 0xfdca_c659_25be_2631,
    },
    Case {
        name: "chinese_single",
        content: "提单号 BL-0042 上海仓库",
        size: 14.0,
        align: None,
        line_height: None,
        chinese: true,
        bbox: [20.434, 126.784, 180.174, 140.000],
        render: 0xec92_a39d_26ad_6c37,
    },
    Case {
        name: "mixed_multiline",
        content: "ACME 上海\nBL-0042\n  仓库 3 号\n",
        size: 10.0,
        align: None,
        line_height: None,
        chinese: true,
        bbox: [20.000, 106.710, 74.410, 140.000],
        render: 0xaec3_8976_8819_f308,
    },
    Case {
        name: "centered",
        content: "Short\n中文很长的一行 and English\nMid",
        size: 11.0,
        align: Some("center"),
        line_height: None,
        chinese: true,
        bbox: [21.287, 105.471, 162.318, 140.000],
        render: 0x6767_912a_2d72_2083,
    },
    Case {
        name: "line_height_1_5",
        content: "Line one\nLine two\nLine three",
        size: 12.0,
        align: None,
        line_height: Some(1.5),
        chinese: false,
        bbox: [20.876, 95.228, 72.872, 139.952],
        render: 0x7a3a_e679_acb3_e728,
    },
    Case {
        name: "right_aligned",
        content: "Right\nA bit longer line\nEnd",
        size: 9.0,
        align: Some("right"),
        line_height: None,
        chinese: false,
        bbox: [20.000, 111.821, 81.965, 139.964],
        render: 0xaeee_a4a3_e6da_ee46,
    },
];

impl Case {
    fn spec(&self) -> ComponentSpec {
        let mut spec = text_spec(self.content, self.size);
        if let Some(align) = self.align {
            spec = aligned(spec, align);
        }
        if let Some(factor) = self.line_height {
            spec.extra
                .insert("lineHeight".to_owned(), OwnedValue::Number(factor));
        }
        spec
    }
}

/// 放一个组件到 320×160 的页上（左上角 (20, 140)），返回包围盒和放大 3 倍的像素哈希。
fn placed_look(session: &mut Session<'_>, spec: &ComponentSpec) -> ([f32; 4], u64) {
    let (id, _) = session
        .place_component(0, spec, (20.0, 140.0))
        .expect("放得上去");
    let b = bounds(session, id);
    (
        [b.left, b.bottom, b.right, b.top],
        render_hash(session, 3.0),
    )
}

/// 基准量的时候这台机器上的两个字体文件还在、没换版本。
fn baseline_fonts_present() -> (bool, bool) {
    let hei = hei_font().is_some_and(|c| {
        c.path.file_name().is_some_and(|name| name == "simhei.ttf")
            && c.index == 0
            && std::fs::metadata(&c.path).is_ok_and(|m| m.len() == 9_755_440)
    });
    let arial =
        std::fs::metadata(r"C:\Windows\Fonts\arial.ttf").is_ok_and(|m| m.len() == 1_047_208);
    (hei, arial)
}

/// 没给字体、粗体、斜体、颜色的文本组件（旧文件里的、内置模板里的、批量生成的都是这样），生成出来的包围盒和
/// 渲染的像素必须和改动之前的代码一模一样。
#[test]
fn text_components_without_font_params_come_out_exactly_as_before() {
    let (hei, arial) = baseline_fonts_present();
    for case in CASES {
        if case.chinese && !hei {
            skip(&format!(
                "{}：这台机器上自动选的中文字体不是量基准时的那一款",
                case.name
            ));
            continue;
        }
        with_page(320.0, 160.0, |_, session| {
            let (bbox, hash) = placed_look(session, &case.spec());
            for (got, want) in bbox.iter().zip(case.bbox) {
                assert!(
                    (got - want).abs() < 0.001,
                    "{}：{bbox:?} 应该是 {:?}",
                    case.name,
                    case.bbox
                );
            }
            if arial {
                assert_eq!(
                    hash, case.render,
                    "{}：画出来的像素变了：{hash:#018x}",
                    case.name
                );
            } else {
                skip(&format!(
                    "{}：没有量基准时的 arial.ttf，不比像素",
                    case.name
                ));
            }
        });
    }
}

/// 把默认值明明白白写出来（空字体、不粗、不斜、黑色）和不写，生成的东西一样。这条不靠任何一台机器的字体。
#[test]
fn explicit_default_font_params_change_nothing() {
    let hei = hei_font().is_some();
    let look_of = |spec: &ComponentSpec| {
        let mut out = None;
        with_page(320.0, 160.0, |_, session| {
            out = Some(placed_look(session, spec));
        });
        out.expect("跑了")
    };
    for case in CASES {
        if case.chinese && !hei {
            skip(&format!("{}：这台机器上没有能写中文的字体", case.name));
            continue;
        }
        let implicit = case.spec();
        let mut explicit = case.spec();
        explicit.color = Some("#000000".to_owned());
        explicit
            .extra
            .insert("font".to_owned(), OwnedValue::Str(String::new()));
        explicit
            .extra
            .insert("bold".to_owned(), OwnedValue::Bool(false));
        explicit
            .extra
            .insert("italic".to_owned(), OwnedValue::Bool(false));
        assert_eq!(look_of(&implicit), look_of(&explicit), "{}", case.name);
    }
}

/// 旧文件里的文本组件（标记里只有 type、content、size，没有字体、粗体、斜体）照样读得出来、改得动：读出来没有这几个参数，
/// 按默认值（自动字体、不粗不斜）；改成选了字体的之后，标记里就有了。
#[test]
fn old_text_components_without_font_marks_still_read_and_rebuild() {
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().expect("PDFium");
    let content = b"/MagComponent << /type (text) /content (Hello) /size (12) >> BDC \
                    BT 0 0 0 rg /F1 12 Tf 1 0 0 1 20 78 Tm (Hello) Tj ET EMC";
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
    ];
    let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    stream.extend_from_slice(content);
    stream.extend_from_slice(b"\nendstream");
    objects.push(stream);
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    let pdf = minimal_pdf(&objects);

    let doc = Document::load_bytes(&lib, pdf, None).unwrap();
    let mut session = Session::from_document(&lib, doc);
    let old = session
        .objects(0)
        .unwrap()
        .into_iter()
        .find(|o| o.component.is_some())
        .expect("旧的文本组件");
    let spec = old.component.clone().unwrap();
    assert_eq!(spec, text_spec("Hello", 12.0));
    assert!(spec.extra.is_empty() && spec.color.is_none());
    assert!(old.substituted.is_none());
    // 没有的参数按默认值：自动字体、不粗不斜、黑色
    let resolved = spec.resolved_extras();
    assert_eq!(resolved.get("font"), Some(&OwnedValue::Str(String::new())));
    assert_eq!(resolved.get("bold"), Some(&OwnedValue::Bool(false)));
    assert_eq!(resolved.get("italic"), Some(&OwnedValue::Bool(false)));
    assert_eq!(spec.resolved_color(), Some("#000000"));

    // 参数和现在一样时什么也不做
    let version = session.version();
    session.update_component(old.id, &spec).unwrap();
    assert_eq!(session.version(), version);
    // 重新生成（单行时行距不改变字形）：和重新放一个默认的文本组件一样
    let mut spaced = spec.clone();
    spaced
        .extra
        .insert("lineHeight".to_owned(), OwnedValue::Number(1.5));
    session.update_component(old.id, &spaced).unwrap();
    let rebuilt = summary(&mut session, old.id);
    assert_eq!(rebuilt.component.as_ref().unwrap().content, "Hello");
    assert!(rebuilt.substituted.is_none());
    assert_eq!(rebuilt.kind, pdfium_sys::ObjectKind::Form);

    // 改成选了字体的，再改回来
    if has_family("Arial") {
        session
            .update_component(old.id, &font_spec("Hello", 12.0, "Arial"))
            .unwrap();
        let now = summary(&mut session, old.id);
        assert_eq!(
            now.component.unwrap().extra_text("font").as_deref(),
            Some("Arial")
        );
        assert!(runs(&mut session, old.id)[0].font.contains("Arial"));
    } else {
        skip("没有 Arial：不测改成选了字体的");
    }
}

/// 一份最小的 PDF（对象从 1 开始编号）。
fn minimal_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    use std::io::Write as _;

    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        writeln!(out, "{} 0 obj", i + 1).unwrap();
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    writeln!(out, "xref\n0 {}", objects.len() + 1).unwrap();
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets {
        writeln!(out, "{off:010} 00000 n ").unwrap();
    }
    writeln!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    )
    .unwrap();
    out
}

// ---- font.system ----

#[test]
fn system_fonts_are_listed_once_per_family_and_sorted() {
    let families = crate::fonts::system_families();
    if families.is_empty() {
        skip("这台机器上没有扫到系统字体");
        return;
    }
    let mut seen = std::collections::BTreeSet::new();
    for family in families {
        assert!(!family.family.is_empty());
        assert!(!family.family.starts_with('@'), "{}", family.family);
        assert!(
            seen.insert(family.family.to_lowercase()),
            "重复的族：{}",
            family.family
        );
        assert!(
            !family.aliases.iter().any(|alias| alias.starts_with('@')),
            "{family:?}"
        );
    }
    // 有汉字的系统字体、内置字体、别的系统字体，各自按名字排
    let group = |f: &crate::fonts::SystemFamily| match (f.builtin(), f.cjk) {
        (Some(_), _) => 1,
        (None, true) => 0,
        (None, false) => 2,
    };
    assert!(families.windows(2).all(|pair| {
        (
            group(&pair[0]),
            pair[0].family.to_lowercase(),
            &pair[0].family,
        ) <= (
            group(&pair[1]),
            pair[1].family.to_lowercase(),
            &pair[1].family,
        )
    }));
    // 符号字体不列
    for symbol in ["Wingdings", "Webdings", "Symbol", "Marlett"] {
        assert!(
            !families
                .iter()
                .any(|f| f.family.eq_ignore_ascii_case(symbol)),
            "{symbol}"
        );
    }
    // 第二次调用拿到的是同一份
    assert!(std::ptr::eq(crate::fonts::system_families(), families));

    match families.iter().find(|f| f.family == "宋体") {
        Some(simsun) => {
            assert!(simsun.cjk && simsun.embeddable, "{simsun:?}");
            assert!(
                simsun
                    .aliases
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case("SimSun")),
                "英文名是别名：{simsun:?}"
            );
        }
        None => skip("这台机器上没有宋体：不查宋体的项"),
    }
    match families.iter().find(|f| f.family == "Arial") {
        Some(arial) => {
            assert!(
                arial.has_bold() && arial.has_italic() && !arial.cjk && arial.embeddable,
                "{arial:?}"
            );
        }
        None => skip("这台机器上没有 Arial：不查 Arial 的项"),
    }
    match families.iter().find(|f| f.family == "微软雅黑") {
        Some(yahei) => {
            assert!(yahei.cjk && yahei.has_bold(), "{yahei:?}");
            assert!(
                yahei.aliases.iter().any(|a| a == "Microsoft YaHei"),
                "{yahei:?}"
            );
        }
        None => skip("这台机器上没有微软雅黑：不查它的项"),
    }
    eprintln!(
        "字体族一共 {} 个，其中有汉字的 {}、内置的 {}",
        families.len(),
        families.iter().filter(|f| f.cjk).count(),
        families.iter().filter(|f| f.builtin().is_some()).count()
    );
}

/// 第一次要扫描字体目录：量一下要多久（新的字体库、不借进程里已经扫好的那份）。
#[test]
fn scanning_the_system_fonts_takes_well_under_a_second() {
    let started = std::time::Instant::now();
    let lib = FontLibrary::scan_default();
    let scanned = started.elapsed();
    let families = lib.families().len();
    let total = started.elapsed();
    eprintln!(
        "扫描 {} 个字体文件用了 {scanned:?}，归成 {families} 个族一共 {total:?}",
        lib.candidates.len()
    );
    assert!(total < std::time::Duration::from_secs(5), "{total:?}");
}

// ---- 文本组件：选字体 ----

const ENGLISH: &str = "SHIPPER: MAGPDF CO., LTD. 0123456789";

/// 全是英文的内容选了 Arial：嵌 Arial 的子集（不是 Helvetica、不是整份字体），复制出来是原文，存盘再打开还在。
#[test]
fn a_chosen_latin_font_is_embedded_as_a_subset_and_extracts_back() {
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    with_page(320.0, 160.0, |lib, session| {
        let (id, _) = session
            .place_component(0, &font_spec(ENGLISH, 12.0, "Arial"), (20.0, 140.0))
            .unwrap();
        let info = summary(session, id);
        assert!(info.substituted.is_none());
        let spec = info.component.unwrap();
        assert_eq!(spec.extra_text("font").as_deref(), Some("Arial"));
        assert_eq!(spec.content, ENGLISH);
        let fonts = runs(session, id);
        assert_eq!(fonts.len(), 1, "{fonts:?}");
        assert!(fonts[0].font.contains("ArialMT"), "{fonts:?}");
        assert_eq!(
            page_text(&session.page(0).unwrap()),
            ENGLISH.replace(' ', "")
        );
        // 左上角不动
        let b = bounds(session, id);
        assert!(
            (b.top - 140.0).abs() < 0.01 && (b.left - 20.0).abs() < 1.5,
            "{b:?}"
        );

        let (mut reopened, bytes) = reopen(lib, session);
        assert!(count(&bytes, "ArialMT") >= 1, "嵌的是 Arial");
        assert_eq!(
            count(&bytes, "/BaseFont/Helvetica") + count(&bytes, "/BaseFont /Helvetica"),
            0
        );
        assert!(
            bytes.len() < 150_000,
            "只嵌了用到的字，不是整份 1 MB 的字体：{} 字节",
            bytes.len()
        );
        assert_eq!(
            page_text(&reopened.page(0).unwrap()),
            ENGLISH.replace(' ', "")
        );
    });
}

/// 中文内容选了宋体：嵌宋体的子集，复制出来是原文，什么都不用换。
#[test]
fn a_chosen_chinese_font_embeds_its_subset_without_substituting() {
    if !has_family("宋体") {
        skip("这台机器上没有宋体");
        return;
    }
    with_page(320.0, 160.0, |lib, session| {
        let content = "提单号 BL-0042 上海仓库";
        let (id, _) = session
            .place_component(0, &font_spec(content, 14.0, "宋体"), (20.0, 140.0))
            .unwrap();
        assert!(summary(session, id).substituted.is_none());
        let fonts = runs(session, id);
        assert_eq!(fonts.len(), 1, "{fonts:?}");
        assert!(fonts[0].font.contains("SimSun"), "{fonts:?}");
        assert_eq!(
            page_text(&session.page(0).unwrap()),
            content.replace(' ', "")
        );
        // 别名（英文名）也能选到同一款
        session
            .update_component(id, &font_spec(content, 14.0, "simsun"))
            .unwrap();
        assert!(runs(session, id)[0].font.contains("SimSun"));
        let (_, bytes) = reopen(lib, session);
        assert!(count(&bytes, "SimSun") >= 1);
        assert!(
            bytes.len() < 400_000,
            "只嵌了用到的字：{} 字节",
            bytes.len()
        );
    });
}

/// 选的是西文字体、内容里有中文：中文换成黑体一类的字体，一行里分成几段排在同一条基线上，首尾相接；
/// 换了哪些字、换成哪款记在 `substituted` 里。
#[test]
fn a_latin_font_falls_back_per_character_and_reports_the_substitution() {
    let Some(hei) = hei_font() else {
        skip("这台机器上没有能写中文的字体");
        return;
    };
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    with_page(320.0, 160.0, |lib, session| {
        let (id, _) = session
            .place_component(0, &font_spec("ACME 上海", 12.0, "Arial"), (20.0, 140.0))
            .unwrap();
        let info = summary(session, id);
        assert_eq!(
            info.substituted,
            Some(Substitution {
                font: FontLibrary::shared().display_name(hei),
                chars: "上海".to_owned()
            })
        );
        let fonts = runs(session, id);
        assert_eq!(fonts.len(), 2, "{fonts:?}");
        assert!(
            fonts[0].font.contains("Arial") && !fonts[1].font.contains("Arial"),
            "{fonts:?}"
        );
        assert!(
            (fonts[0].y - fonts[1].y).abs() < 1e-4,
            "同一条基线：{fonts:?}"
        );
        let width = advance_width(resolved("Arial", false, false), "ACME ", 12.0);
        assert!(
            (fonts[1].x - fonts[0].x - width).abs() < 0.05,
            "第二段接在第一段后面：{fonts:?}，第一段宽 {width}"
        );
        assert_eq!(page_text(&session.page(0).unwrap()), "ACME上海");
        // 整个组件每款字体只嵌一份子集：两款
        let (_, bytes) = reopen(lib, session);
        assert_eq!(count(&bytes, "/FontFile"), 2);
    });
}

/// 换了字体的字前后的空格：选的字体（Arial）里有，就一直用 Arial，不并进黑体一类的那一段（并进去的话黑体的空格有
/// 半个字宽，看起来像两个空格）。一行六段，Arial、黑体交替，每段接在前一段后面，空格的宽是 Arial 的；
/// `substituted` 里只有被换的字，没有空格。
#[test]
fn spaces_around_fallback_characters_are_drawn_in_the_chosen_font() {
    let Some(hei) = hei_font() else {
        skip("这台机器上没有能写中文的字体");
        return;
    };
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    let arial = resolved("Arial", false, false);
    let size = 16.0;
    with_page(320.0, 160.0, |_, session| {
        let spec = font_spec("ACME 上海 BL-0042 仓库 3 号", size, "Arial");
        let (id, _) = session.place_component(0, &spec, (20.0, 140.0)).unwrap();
        let r = runs(session, id);
        let pieces = [
            ("ACME ", arial),
            ("上海", hei),
            (" BL-0042 ", arial),
            ("仓库", hei),
            (" 3 ", arial),
            ("号", hei),
        ];
        assert_eq!(r.len(), pieces.len(), "{r:?}");
        let mut x = r[0].x;
        for (run, (text, font)) in r.iter().zip(pieces) {
            assert!(run.font.ends_with(&font.name), "“{text}”：{run:?}");
            assert!(
                (run.x - x).abs() < 0.05,
                "“{text}”接在前一段后面：x 是 {}，应该是 {x}",
                run.x
            );
            assert!((run.y - r[0].y).abs() < 1e-4, "同一条基线：{r:?}");
            x += advance_width(font, text, size);
        }
        let substituted = summary(session, id).substituted.expect("换了字体");
        assert_eq!(substituted.chars, "上海仓库号", "只列被换的字，不列空格");
        assert_eq!(
            page_text(&session.page(0).unwrap()),
            "ACME上海BL-0042仓库3号"
        );
    });
}

/// 每行按各段的宽加起来算：靠左、居中、靠右都按最长的一行对齐；各行基线差一个行距，一行里的几段基线一样、首尾相接。
#[test]
fn lines_of_mixed_fonts_align_by_the_sum_of_their_run_widths() {
    let Some(hei) = hei_font() else {
        skip("这台机器上没有能写中文的字体");
        return;
    };
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    let arial = resolved("Arial", false, false);
    let size = 12.0;
    let lines = ["Short", "中文很长的一行 and English", "Mid"];
    // 第二行是黑体的“中文很长的一行”加 Arial 的“ and English”（空格 Arial 里有，用 Arial 的）
    let first_run = advance_width(hei, "中文很长的一行", size);
    let widths = [
        advance_width(arial, "Short", size),
        first_run + advance_width(arial, " and English", size),
        advance_width(arial, "Mid", size),
    ];
    let widest = widths.iter().copied().fold(0.0, f32::max);
    for align in ["left", "center", "right"] {
        with_page(320.0, 160.0, |_, session| {
            let spec = aligned(font_spec(&lines.join("\n"), size, "Arial"), align);
            let (id, _) = session.place_component(0, &spec, (20.0, 140.0)).unwrap();
            let r = runs(session, id);
            assert_eq!(r.len(), 4, "{r:?}");
            // 每行第一段：第 0、1、3 个文字对象
            let firsts = [&r[0], &r[1], &r[3]];
            let start = |width: f32| match align {
                "left" => 0.0,
                "center" => (widest - width) / 2.0,
                _ => widest - width,
            };
            for i in 0..3 {
                let got = firsts[i].x - firsts[0].x;
                let want = start(widths[i]) - start(widths[0]);
                assert!(
                    (got - want).abs() < 0.05,
                    "{align} 第 {i} 行：{got} 应该是 {want}"
                );
                let drop = firsts[0].y - firsts[i].y;
                assert!(
                    (drop - 14.4 * i as f32).abs() < 0.01,
                    "{align} 第 {i} 行落差 {drop}"
                );
            }
            assert!(
                (r[2].y - r[1].y).abs() < 1e-4,
                "同一行的两段基线一样：{r:?}"
            );
            assert!(
                (r[2].x - r[1].x - first_run).abs() < 0.05,
                "第二段接在第一段后面：{r:?}，第一段宽 {first_run}"
            );
            assert!(
                r[0].font.contains("Arial")
                    && r[1].font.ends_with(&hei.name)
                    && r[2].font.contains("Arial"),
                "{r:?}"
            );
        });
    }
}

/// 选了字体的粗体、斜体：用这个族里对应的字体文件（不做假的）；四种样子的字体名、画出来的像素都不一样。
#[test]
fn bold_and_italic_use_the_style_files_of_the_chosen_family() {
    let arial = FontLibrary::shared().find_family("Arial");
    if !arial.is_some_and(|f| f.has_bold() && f.has_italic()) {
        skip("这台机器上的 Arial 缺粗体或斜体文件");
        return;
    }
    let mut hashes = Vec::new();
    for (bold, italic, ps) in [
        (false, false, "ArialMT"),
        (true, false, "Arial-BoldMT"),
        (false, true, "Arial-ItalicMT"),
        (true, true, "Arial-BoldItalicMT"),
    ] {
        with_page(320.0, 160.0, |_, session| {
            let spec = styled(font_spec("Bold Italic 123", 14.0, "Arial"), bold, italic);
            let (id, _) = session.place_component(0, &spec, (20.0, 140.0)).unwrap();
            let fonts = runs(session, id);
            assert!(fonts[0].font.ends_with(ps), "{bold} {italic}：{fonts:?}");
            assert_eq!(fonts[0].embedded, Some(true));
            let read = summary(session, id).component.unwrap();
            assert_eq!(
                (read.extra_bool("bold"), read.extra_bool("italic")),
                (bold, italic)
            );
            hashes.push(render_hash(session, 3.0));
        });
    }
    let mut unique = hashes.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 4, "四种样子画出来各不相同：{hashes:x?}");
}

/// 选了字体而它没有粗体或斜体：不做假的，生成不了，说清楚是哪一种；这几种说法界面直接显示。
#[test]
fn a_missing_font_or_style_is_an_error_that_says_which() {
    let families = crate::fonts::system_families();
    with_page(320.0, 160.0, |_, session| {
        let version = session.version();
        let mut place = |spec: ComponentSpec| match session.place_component(0, &spec, (20.0, 140.0))
        {
            Err(EditError::Component(problem)) => problem,
            other => panic!("应该报参数不对：{other:?}"),
        };
        let missing = place(font_spec("Hi", 12.0, "方正小标宋不存在体"));
        assert_eq!(missing.key, "extra.font");
        assert_eq!(missing.message, "系统里没有“方正小标宋不存在体”这款字体");

        // 没有斜体、没有粗体的族：宋体一类的中文字体几乎都是（找机器上的第一个）
        if let Some(plain) = families.iter().find(|f| !f.has_italic() && f.embeddable) {
            let problem = place(styled(font_spec("Hi", 12.0, &plain.family), false, true));
            assert_eq!(problem.key, "extra.italic");
            assert_eq!(problem.message, format!("{} 没有斜体", plain.family));
        } else {
            skip("每个字体族都有斜体：不测没有斜体");
        }
        if let Some(plain) = families.iter().find(|f| !f.has_bold() && f.embeddable) {
            let problem = place(styled(font_spec("Hi", 12.0, &plain.family), true, false));
            assert_eq!(problem.key, "extra.bold");
            assert_eq!(problem.message, format!("{} 没有粗体", plain.family));
        } else {
            skip("每个字体族都有粗体：不测没有粗体");
        }
        // 许可不让嵌入的字体（机器上有才测；没有就靠 magpdf-text 里用假字体做的测试）
        if let Some(locked) = families.iter().find(|f| !f.embeddable) {
            let problem = place(font_spec("Hi", 12.0, &locked.family));
            assert_eq!(problem.key, "extra.font");
            assert!(
                problem
                    .message
                    .ends_with("这款字体的许可不允许嵌入，换一款"),
                "{}",
                problem.message
            );
        } else {
            skip("这台机器上的字体都允许嵌入：不测不许嵌入（magpdf-text 里有用假字体做的）");
        }
        // 什么字体都画不出来的字：报缺的字，不悄悄丢
        if has_family("Arial") {
            let nothing = place(font_spec("A\u{fdd0}B", 12.0, "Arial"));
            assert_eq!(nothing.key, "content");
            assert!(nothing.message.contains('\u{fdd0}'), "{}", nothing.message);
        }
        // 出错的都没有放上去
        assert_eq!(session.objects(0).unwrap().len(), 0);
        assert_eq!(session.version(), version);
    });
}

/// 批量生成前逐张检查（`check_drawable`）也看字体：找不到的字体、没有的样式在这里就报，不等到生成。
#[test]
fn the_batch_check_catches_a_missing_font_without_drawing() {
    let spec = font_spec("BOX-{n}", 12.0, "方正小标宋不存在体");
    let problem = spec.check_drawable().unwrap_err();
    assert_eq!(problem.key, "extra.font");
    assert_eq!(problem.message, "系统里没有“方正小标宋不存在体”这款字体");
    assert!(text_spec("BOX-1", 12.0).check_drawable().is_ok());
    assert!(
        font_spec("BOX-1", 12.0, "").check_drawable().is_ok(),
        "空的是自动"
    );
    assert!(
        font_spec("BOX-1", 12.0, "   ").check_drawable().is_ok(),
        "只有空白也是自动"
    );
    if has_family("Arial") {
        assert!(font_spec("BOX-1", 12.0, "arial").check_drawable().is_ok());
    }
    // 参数本身不合法的，还是先按参数定义报
    let too_long = font_spec("BOX-1", 12.0, &"a".repeat(101));
    let problem = too_long.check_drawable().unwrap_err();
    assert_eq!(
        (problem.key, problem.message.as_str()),
        ("extra.font", "字体最多 100 个字")
    );
}

/// 没选字体、要粗体或斜体：全是英文的行用标准字体 Helvetica 的粗体、斜体（不嵌入）；有中文的行用有这种样式的中文字体文件，
/// 没有就用常规的，不报错。
#[test]
fn bold_and_italic_without_a_font_choice_use_standard_helvetica_and_a_styled_chinese_font() {
    for (bold, italic, name) in [
        (true, false, "Helvetica-Bold"),
        (false, true, "Helvetica-Oblique"),
        (true, true, "Helvetica-BoldOblique"),
        (false, false, "Helvetica"),
    ] {
        with_page(320.0, 160.0, |_, session| {
            let (id, _) = session
                .place_component(
                    0,
                    &styled(text_spec("SHIPPER 0123", 12.0), bold, italic),
                    (20.0, 140.0),
                )
                .unwrap();
            let fonts = runs(session, id);
            assert_eq!(fonts.len(), 1);
            assert_eq!(
                (fonts[0].font.as_str(), fonts[0].embedded),
                (name, Some(false)),
                "{bold} {italic}"
            );
            assert_eq!(page_text(&session.page(0).unwrap()), "SHIPPER0123");
        });
    }

    let Some(hei) = hei_font() else {
        skip("这台机器上没有能写中文的字体：不测中文的行");
        return;
    };
    let lib = FontLibrary::shared();
    let line = "提单号 BL-0042";
    let any_bold = lib.candidates.iter().any(|c| {
        c.embeddable() && c.bold_face && !c.italic_face && c.has_hanzi && covers(lib, c, line)
    });
    let any_italic = lib.candidates.iter().any(|c| {
        c.embeddable() && c.italic_face && !c.bold_face && c.has_hanzi && covers(lib, c, line)
    });
    for (bold, italic) in [(false, false), (true, false), (false, true)] {
        with_page(320.0, 160.0, |_, session| {
            let (id, _) = session
                .place_component(
                    0,
                    &styled(text_spec(line, 12.0), bold, italic),
                    (20.0, 140.0),
                )
                .expect("没有这种样式的中文字体就用常规的，不报错");
            let fonts = runs(session, id);
            assert_eq!(fonts.len(), 1);
            assert!(summary(session, id).substituted.is_none());
            let picked = lib
                .candidates
                .iter()
                .find(|c| fonts[0].font.ends_with(&c.name))
                .unwrap_or_else(|| panic!("字体库里找不到 {}", fonts[0].font));
            match (bold, italic) {
                (false, false) => assert_eq!(picked.name, hei.name, "不要样式时和以前挑的一样"),
                (true, false) => assert_eq!(picked.bold_face, any_bold, "{}", picked.name),
                _ => assert_eq!(picked.italic_face, any_italic, "{}", picked.name),
            }
            assert_eq!(page_text(&session.page(0).unwrap()), "提单号BL-0042");
        });
    }
}

/// 颜色：整个组件一种颜色，选了字体换了字体的几段也一样；不给颜色还是黑的。
#[test]
fn the_color_applies_to_every_run_and_black_stays_the_default() {
    // 一张 320×160 的页放大 2 倍，60 pt 的粗体字，字的中间有实心的像素
    let render_of = |spec: ComponentSpec| {
        let mut out = None;
        with_page(320.0, 160.0, |_, session| {
            session.place_component(0, &spec, (20.0, 140.0)).unwrap();
            out = Some(render(session, 2.0));
        });
        out.expect("跑了")
    };
    let red = |r: u8, g: u8, b: u8| near(r, 198, 6) && near(g, 40, 6) && near(b, 40, 6);
    let dark = |r: u8, g: u8, b: u8| r < 90 && g < 90 && b < 90;

    // 自动字体（Helvetica 粗体）
    let auto = render_of(colored(
        styled(text_spec("HEI", 60.0), true, false),
        "#C62828",
    ));
    assert!(
        count_pixels(&auto, red) > 300,
        "自动字体里应该有红色的实心像素"
    );
    assert_eq!(count_pixels(&auto, dark), 0, "不该有黑色");
    // 没给颜色：黑的
    let plain = render_of(styled(text_spec("HEI", 60.0), true, false));
    assert!(count_pixels(&plain, dark) > 300);
    assert_eq!(count_pixels(&plain, red), 0);

    if !has_family("Arial") || hei_font().is_none() {
        skip("没有 Arial 或没有能写中文的字体：不测选了字体、换了字体的几段的颜色");
        return;
    }
    // 选了 Arial，“H”用 Arial 画、“上海”换成黑体一类：两段都是蓝的
    let blue = |r: u8, g: u8, b: u8| near(r, 21, 6) && near(g, 101, 6) && near(b, 192, 6);
    let mixed = render_of(colored(font_spec("H上海", 60.0, "Arial"), "#1565C0"));
    let boundary = u32::try_from(
        ((20.0 + advance_width(resolved("Arial", false, false), "H", 60.0)) * 2.0) as i64,
    )
    .unwrap();
    let mut left = 0;
    let mut right = 0;
    for y in 0..mixed.height() {
        for x in 0..mixed.width() {
            let [b, g, r, _] = mixed.pixel(x, y);
            if blue(r, g, b) {
                if x < boundary {
                    left += 1;
                } else {
                    right += 1;
                }
            }
        }
    }
    assert!(
        left > 100 && right > 300,
        "Arial 那段 {left}，黑体那段 {right}"
    );
    assert_eq!(count_pixels(&mixed, dark), 0, "两段都不该是黑的");
    save_png(&mixed, "colored-mixed.png");
}

/// 参数改来改去：自动 ↔ 选了字体，左上角不动、改回来之后和原来一模一样；撤销、重做一步一步跟着走；
/// `substituted` 随每一步变。
#[test]
fn switching_fonts_back_and_forth_keeps_the_corner_and_undo_redo_follow() {
    if hei_font().is_none() || !has_family("Arial") {
        skip("没有 Arial 或没有能写中文的字体");
        return;
    }
    with_page(320.0, 160.0, |_, session| {
        let content = "SHIPPER 上海 0123";
        let auto = text_spec(content, 12.0);
        let arial = font_spec(content, 12.0, "Arial");
        let arial_bi = styled(font_spec(content, 12.0, "Arial"), true, true);
        let (id, _) = session.place_component(0, &auto, (20.0, 140.0)).unwrap();
        let look = |session: &mut Session<'_>| {
            let info = summary(session, id);
            let b = info.bounds.unwrap();
            (
                [b.left, b.bottom, b.right, b.top],
                render_hash(session, 3.0),
                info.substituted.is_some(),
            )
        };
        let s0 = look(session);
        session.update_component(id, &arial).unwrap();
        let s1 = look(session);
        session.update_component(id, &auto).unwrap();
        let s2 = look(session);
        session.update_component(id, &arial_bi).unwrap();
        let s3 = look(session);

        assert_ne!(s0.1, s1.1);
        assert_ne!(s1.1, s3.1);
        // 左上角不动：上边一点不差，左边差字形的左侧空白
        for s in [&s1, &s3] {
            assert!((s.0[3] - s0.0[3]).abs() < 0.01, "{:?} {:?}", s0.0, s.0);
            assert!((s.0[0] - s0.0[0]).abs() < 1.5, "{:?} {:?}", s0.0, s.0);
        }
        assert_eq!(s2, s0, "改回自动：包围盒和像素和原来一模一样");
        assert_eq!((s0.2, s1.2, s2.2, s3.2), (false, true, false, true));

        // 撤销三步回到最初，再重做三步
        for want in [&s2, &s1, &s0] {
            session.undo().unwrap();
            assert_eq!(&look(session), want);
        }
        for want in [&s1, &s2, &s3] {
            session.redo().unwrap();
            assert_eq!(&look(session), want);
        }
        // 撤销到把组件本身也撤掉，再重做回来
        for _ in 0..4 {
            session.undo().unwrap();
        }
        assert!(session.objects(0).unwrap().is_empty());
        for _ in 0..4 {
            session.redo().unwrap();
        }
        assert_eq!(look(session), s3);
    });
}

/// 存盘再打开：选的字体、粗斜体、颜色、换了哪些字都还在，组件照样能改；改成不缺字的内容之后 `substituted` 没了。
#[test]
fn chosen_font_params_and_the_substitution_survive_save_and_reopen() {
    if hei_font().is_none() {
        skip("这台机器上没有能写中文的字体");
        return;
    }
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    with_page(320.0, 160.0, |lib, session| {
        let spec = colored(
            styled(font_spec("ACME 上海\nBL-0042", 14.0, "Arial"), true, true),
            "#C62828",
        );
        let (id, _) = session.place_component(0, &spec, (20.0, 140.0)).unwrap();
        let before = summary(session, id);
        // 选的是粗斜体：换上去的中文字体尽量也是粗的（有粗体的那款），不一定是自动字体挑的黑体，所以只看字和是不是中文字体
        let expected = before
            .substituted
            .clone()
            .expect("上海 Arial 里没有，换了字体");
        assert_eq!(expected.chars, "上海");
        let library = FontLibrary::shared();
        assert!(
            library
                .candidates
                .iter()
                .any(|c| c.has_hanzi && library.display_name(c) == expected.font),
            "{expected:?} 应该是一款有汉字的字体"
        );
        let hash = render_hash(session, 3.0);

        let (mut reopened, bytes) = reopen(lib, session);
        let after = reopened
            .objects(0)
            .unwrap()
            .into_iter()
            .next()
            .expect("组件还在");
        let read = after.component.clone().unwrap();
        assert_eq!(Some(&read), before.component.as_ref(), "参数原样读回来");
        assert_eq!(read.extra_text("font").as_deref(), Some("Arial"));
        assert!(read.extra_bool("bold") && read.extra_bool("italic"));
        assert_eq!(read.color.as_deref(), Some("#C62828"));
        assert_eq!(
            after.substituted.as_ref(),
            Some(&expected),
            "换了哪些字存盘之后还在"
        );
        assert_eq!(render_hash(&mut reopened, 3.0), hash, "画出来的一样");
        assert_eq!(page_text(&reopened.page(0).unwrap()), "ACME上海BL-0042");
        assert!(count(&bytes, "Arial-BoldItalicMT") >= 1);

        // 还能改：换内容、去掉中文，`substituted` 没了；再加回来又有
        reopened
            .update_component(
                after.id,
                &ComponentSpec {
                    content: "ACME".to_owned(),
                    ..read.clone()
                },
            )
            .unwrap();
        assert!(summary(&mut reopened, after.id).substituted.is_none());
        reopened
            .update_component(
                after.id,
                &ComponentSpec {
                    content: "ACME 仓库".to_owned(),
                    ..read
                },
            )
            .unwrap();
        let again = summary(&mut reopened, after.id);
        assert_eq!(again.substituted.map(|s| s.chars), Some("仓库".to_owned()));
        // 撤销也带着它走
        reopened.undo().unwrap();
        assert!(summary(&mut reopened, after.id).substituted.is_none());
    });
}

/// 仓库里有没有随程序带的字体文件（没跑过 `scripts/build-fonts.ps1`、CI 上没有）。
fn builtin_fonts_present() -> bool {
    magpdf_text::fontmatch::builtin_fonts_dir()
        .is_some_and(|dir| dir.join("MagPDFHei-Bold.otf").is_file())
}

/// 选了内置字体的文本组件：嵌内置字体的子集（名字带子集标记），存盘再打开复制出原文、参数还在、能改内容；页面字体
/// 清单里算子集。
#[test]
fn a_builtin_font_can_be_chosen_for_a_text_component() {
    if !builtin_fonts_present() {
        skip("没有内置字体文件");
        return;
    }
    with_page(320.0, 160.0, |lib, session| {
        let spec = styled(
            font_spec("提单号 BL-0042", 14.0, "MagPDF 黑体"),
            true,
            false,
        );
        let (id, _) = session.place_component(0, &spec, (20.0, 140.0)).unwrap();
        assert!(summary(session, id).substituted.is_none());
        let fonts = runs(session, id);
        assert_eq!(fonts.len(), 1, "{fonts:?}");
        assert!(fonts[0].font.ends_with("+MagPDFHei-Bold"), "{fonts:?}");
        assert_eq!(fonts[0].embedded, Some(true));
        assert_eq!(page_text(&session.page(0).unwrap()), "提单号BL-0042");

        let (mut reopened, _) = reopen(lib, session);
        let after = reopened.objects(0).unwrap().remove(0);
        let read = after.component.expect("组件参数");
        assert_eq!(read.extra_text("font").as_deref(), Some("MagPDF 黑体"));
        reopened
            .update_component(
                after.id,
                &ComponentSpec {
                    content: "仓库 3 号".to_owned(),
                    ..read
                },
            )
            .unwrap();
        let page = reopened.page(0).unwrap();
        assert_eq!(page_text(&page), "仓库3号");
        let listed = crate::fonts::scan_page(&page, &Default::default());
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].name, "MagPDFHei-Bold");
        assert!(listed[0].embedded && listed[0].subset, "{listed:?}");
    });
}

/// 在一页 283×200 的模板上放 `comps`，按 `{n}` 生成 300 张：返回生成的文件和用的时间。
fn batch_of_300(comps: &[(ComponentSpec, (f32, f32))]) -> (Vec<u8>, std::time::Duration) {
    let mut out = None;
    with_page(283.0, 200.0, |lib, session| {
        for (spec, at) in comps {
            session.place_component(0, spec, *at).unwrap();
        }
        let source = session.extract_pages(session.pages()).unwrap();
        let started = std::time::Instant::now();
        let made = generate(
            lib,
            source,
            SerialBatch {
                total: 300,
                start: 1,
                step: 1,
            },
            |_, _| true,
        )
        .unwrap();
        assert_eq!(made.pages, 300);
        out = Some((made.bytes, started.elapsed()));
    });
    out.expect("跑了")
}

/// 300 张的批量生成：模板里文本用了选的字体，`{n}` 每张换成序号。每张各嵌一份用到的字的子集（和以前中文的文本组件一样），
/// 量一下文件多大、用多久，和自动字体对照；每张的字对。
#[test]
fn a_batch_of_300_pages_with_chosen_fonts_is_generated_and_measured() {
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    let chinese = has_family("宋体") && hei_font().is_some();
    let latin = (font_spec("BOX-{n}", 14.0, "Arial"), (20.0, 180.0));
    let mut rows = vec![
        (
            "自动字体 英文",
            batch_of_300(&[(text_spec("BOX-{n}", 14.0), (20.0, 180.0))]),
        ),
        ("Arial 英文", batch_of_300(std::slice::from_ref(&latin))),
    ];
    let mut every = vec![latin];
    if chinese {
        let song = (font_spec("箱号 {n} 上海", 12.0, "宋体"), (20.0, 140.0));
        let mixed = (font_spec("BOX-{n} 上海", 12.0, "Arial"), (20.0, 100.0));
        rows.push((
            "自动字体 中文",
            batch_of_300(&[(text_spec("箱号 {n} 上海", 12.0), (20.0, 140.0))]),
        ));
        rows.push(("宋体 中文", batch_of_300(std::slice::from_ref(&song))));
        rows.push((
            "Arial 英文 + 换了黑体一类的“上海”",
            batch_of_300(std::slice::from_ref(&mixed)),
        ));
        every.push(song);
        every.push(mixed);
    }
    let (bytes, time) = batch_of_300(&every);
    rows.push(("以上选了字体的全放在一页", (bytes.clone(), time)));
    for (name, (data, time)) in &rows {
        eprintln!(
            "300 张 {name}：{} 字节（每张 {} 字节）、{time:?}",
            data.len(),
            data.len() / 300
        );
    }

    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().expect("PDFium");
    let out = Document::load_bytes(&lib, bytes.clone(), None).unwrap();
    assert_eq!(out.page_count(), 300);
    for k in [0_usize, 99, 149, 299] {
        let text = page_text(&out.page(k).unwrap());
        assert!(
            text.contains(&format!("BOX-{}", k + 1)),
            "第 {} 张：{text}",
            k + 1
        );
        if chinese {
            assert!(
                text.contains(&format!("箱号{}上海", k + 1)),
                "第 {} 张：{text}",
                k + 1
            );
            assert!(
                text.contains(&format!("BOX-{}上海", k + 1)),
                "第 {} 张：{text}",
                k + 1
            );
        }
    }
    assert!(
        bytes.len() < 300 * 60_000,
        "每张平均 {} 字节",
        bytes.len() / 300
    );
}

/// 把几种样子画成 PNG 放在 `target/r-font/`，人眼看一遍：Arial 英文、宋体中文、混排、粗斜体、彩色、多行居中。
#[test]
fn font_samples_are_rendered_to_png_for_a_look() {
    let samples: Vec<(&str, ComponentSpec)> = vec![
        ("arial-english.png", font_spec(ENGLISH, 14.0, "Arial")),
        (
            "simsun-chinese.png",
            font_spec("提单号 BL-0042 上海仓库", 16.0, "宋体"),
        ),
        (
            "arial-mixed.png",
            font_spec("ACME 上海 BL-0042 仓库 3 号", 16.0, "Arial"),
        ),
        (
            "arial-bold-italic.png",
            styled(
                font_spec("Bold Italic Shipper 0123", 18.0, "Arial"),
                true,
                true,
            ),
        ),
        (
            "colored.png",
            colored(
                styled(font_spec("Colored 彩色 123", 18.0, "Arial"), true, false),
                "#C62828",
            ),
        ),
        (
            "multiline-centered.png",
            aligned(
                font_spec("Short\n中文很长的一行 and English\nMid", 14.0, "Arial"),
                "center",
            ),
        ),
    ];
    let mut rendered = 0;
    for (name, spec) in samples {
        let font = spec.extra_text("font").unwrap_or_default();
        if !has_family(&font) || (!spec.content.is_ascii() && hei_font().is_none()) {
            skip(&format!(
                "{name}：这台机器上没有 {font} 或没有能写中文的字体"
            ));
            continue;
        }
        with_page(320.0, 110.0, |_, session| {
            session.place_component(0, &spec, (20.0, 90.0)).unwrap();
            let bitmap = render(session, 3.0);
            assert!(
                count_pixels(&bitmap, |r, g, b| r < 200 || g < 200 || b < 200) > 200,
                "{name} 是空白的"
            );
            save_png(&bitmap, name);
            rendered += 1;
        });
    }
    eprintln!("画了 {rendered} 张 PNG，在 target/r-font/");
}

// ---- edit.setTextFont：改普通文字对象的字体、字号 ----

/// 一页 200×100、字体 Helvetica（不嵌入）的 PDF，页面内容用 `stream` 画。
fn helvetica_pdf(stream: &str) -> Vec<u8> {
    let mut content = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
    content.extend_from_slice(stream.as_bytes());
    content.extend_from_slice(b"\nendstream");
    minimal_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
        content,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ])
}

/// 打开 `pdf` 做成会话，在里面跑 `f`。
fn with_pdf(pdf: Vec<u8>, f: impl FnOnce(&Library, &mut Session<'_>)) {
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().expect("PDFium");
    let doc = Document::load_bytes(&lib, pdf, None).expect("打开");
    let mut session = Session::from_document(&lib, doc);
    f(&lib, &mut session);
}

/// 用 PDFium 现做一份 PDF：页面上一个中文文字对象（自动字体黑体一类嵌的子集，带 ToUnicode），没有中文字体时是 `None`。
fn chinese_pdf(lib: &Library, text: &str) -> Option<Vec<u8>> {
    let doc = Document::create(lib).unwrap();
    let page = doc.add_blank_page(0, 200.0, 100.0).unwrap();
    let made = magpdf_text::compose::new_text_object(
        &doc,
        &page,
        text,
        12.0,
        Matrix::translation(20.0, 50.0),
        Family::Hei,
    )
    .ok()?;
    page.insert_object_at(made.object, 0).unwrap();
    page.generate_content().unwrap();
    Some(doc.save_to_vec(SaveFlags::NO_INCREMENTAL).unwrap())
}

fn first_text(session: &mut Session<'_>) -> ObjectId {
    session
        .objects(0)
        .unwrap()
        .into_iter()
        .find(|o| o.kind == pdfium_sys::ObjectKind::Text)
        .expect("有文字对象")
        .id
}

/// 文字对象的 Tf 字号和文字矩阵。
fn tf_and_matrix(session: &mut Session<'_>, id: ObjectId) -> (f32, Matrix) {
    let z = summary(session, id).z;
    let page = session.page(0).unwrap();
    let object = page.object(z).unwrap();
    (object.font_size().unwrap(), object.matrix().unwrap())
}

fn request(family: &str, bold: bool, italic: bool) -> FontRequest {
    FontRequest {
        family: family.to_owned(),
        bold,
        italic,
    }
}

/// 只改字号：字号是页面上看到的大小，基线起点不动、宽高比不变；`obj.get` 读到的就是改的值；颜色不变；
/// 撤销换回原来的，重做又换上去；这是一步，历史里叫“改字号”。
#[test]
fn set_text_font_size_only_keeps_origin_color_and_scale() {
    with_pdf(
        helvetica_pdf("BT 1 0 0 rg /F1 12 Tf 1 0 0 1 20 50 Tm (Hello World) Tj ET"),
        |_, session| {
            let id = first_text(session);
            let before = session.text_info(id).unwrap();
            assert_eq!(
                (before.text.as_str(), before.font.as_str(), before.size),
                ("Hello World", "Helvetica", 12.0)
            );
            let b0 = bounds(session, id);
            let version = session.version();
            let steps = session.history().entries.len();

            let (change, outcome) = session.set_text_font(id, None, Some(24.0)).unwrap();
            assert_eq!(change.version, version + 1);
            assert_eq!((outcome.font.as_str(), outcome.size), ("Helvetica", 24.0));
            // 和再读一次一样
            let read = session.text_info(id).unwrap();
            assert_eq!(
                (read.font.as_str(), read.size),
                (outcome.font.as_str(), outcome.size)
            );
            assert_eq!(read.text, "Hello World");
            assert!(read.blocked.is_none());

            let b1 = bounds(session, id);
            // 以基线起点 (20, 50) 为中心放大一倍：字形包围盒各边到起点的距离都翻倍
            for (now, then, origin) in [
                (b1.left, b0.left, 20.0),
                (b1.right, b0.right, 20.0),
                (b1.top, b0.top, 50.0),
                (b1.bottom, b0.bottom, 50.0),
            ] {
                assert!(
                    ((now - origin) - 2.0 * (then - origin)).abs() < 0.05,
                    "以起点为中心放大一倍：{b0:?} → {b1:?}"
                );
            }
            let (tf, matrix) = tf_and_matrix(session, id);
            assert_eq!(
                (tf, matrix.a, matrix.d, matrix.e, matrix.f),
                (24.0, 1.0, 1.0, 20.0, 50.0)
            );
            assert_eq!(
                session.style(id).unwrap().fill,
                Some(Rgba {
                    r: 255,
                    g: 0,
                    b: 0,
                    a: 255
                }),
                "颜色不变"
            );
            let history = session.history();
            assert_eq!(history.entries.len(), steps + 1);
            assert_eq!(history.entries.last().unwrap().label, "改字号");

            session.undo().unwrap();
            let undone = session.text_info(id).unwrap();
            assert_eq!((undone.font.as_str(), undone.size), ("Helvetica", 12.0));
            assert_eq!(bounds(session, id), b0);
            session.redo().unwrap();
            assert_eq!(session.text_info(id).unwrap().size, 24.0);
            assert_eq!(bounds(session, id), b1);
        },
    );
}

/// 字号写成 `1 Tf`、靠文字矩阵放大的文字：`obj.get` 读到的是页面上看到的大小（Tf × 矩阵的竖向缩放）；改字号改 Tf，
/// 文字矩阵（起点、宽高比）原样不动。
#[test]
fn set_text_font_size_edits_tf_and_leaves_a_scaled_matrix_alone() {
    for (matrix, visible) in [("12 0 0 12 20 50", 12.0_f32), ("12 0 0 6 20 50", 6.0)] {
        with_pdf(
            helvetica_pdf(&format!(
                "BT 0 0 0 rg /F1 1 Tf {matrix} Tm (Hello World) Tj ET"
            )),
            |_, session| {
                let id = first_text(session);
                let before = session.text_info(id).unwrap();
                assert!(
                    (before.size - visible).abs() < 1e-4,
                    "{matrix}：读到 {}",
                    before.size
                );
                let b0 = bounds(session, id);
                let (_, outcome) = session
                    .set_text_font(id, None, Some(visible * 2.0))
                    .unwrap();
                assert!((outcome.size - visible * 2.0).abs() < 1e-3, "{outcome:?}");
                assert!((session.text_info(id).unwrap().size - visible * 2.0).abs() < 1e-3);
                let (tf, m) = tf_and_matrix(session, id);
                assert!((tf - 2.0).abs() < 1e-4, "Tf 是 {tf}");
                let original: Vec<f32> = matrix.split(' ').map(|n| n.parse().unwrap()).collect();
                assert_eq!(
                    [m.a, m.b, m.c, m.d, m.e, m.f],
                    [
                        original[0],
                        original[1],
                        original[2],
                        original[3],
                        original[4],
                        original[5]
                    ]
                );
                let b1 = bounds(session, id);
                // 宽高都以起点为中心翻倍（宽高比不变）
                for (now, then, origin) in [
                    (b1.left, b0.left, original[4]),
                    (b1.right, b0.right, original[4]),
                    (b1.top, b0.top, original[5]),
                    (b1.bottom, b0.bottom, original[5]),
                ] {
                    assert!(
                        ((now - origin) - 2.0 * (then - origin)).abs() < 0.05,
                        "以起点为中心放大一倍：{b0:?} → {b1:?}"
                    );
                }
            },
        );
    }
}

/// 只换字体：重新嵌一份新字体的子集，文字、字号、基线起点、颜色不变；存盘再打开，文字还取得出来。
#[test]
fn set_text_font_font_only_embeds_a_subset_and_keeps_the_rest() {
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    with_pdf(
        helvetica_pdf("BT 0 0 1 rg /F1 12 Tf 1 0 0 1 20 50 Tm (Hello World 123) Tj ET"),
        |lib, session| {
            let id = first_text(session);
            let (_, outcome) = session
                .set_text_font(id, Some(&request("Arial", false, false)), None)
                .unwrap();
            assert!(outcome.font.contains("ArialMT"), "{outcome:?}");
            assert_eq!(outcome.size, 12.0);
            let read = session.text_info(id).unwrap();
            assert_eq!(
                (read.font.as_str(), read.size),
                (outcome.font.as_str(), outcome.size)
            );
            assert_eq!(read.text, "Hello World 123");
            let (tf, matrix) = tf_and_matrix(session, id);
            assert_eq!((tf, matrix.e, matrix.f), (12.0, 20.0, 50.0));
            assert_eq!(
                session.style(id).unwrap().fill,
                Some(Rgba {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 255
                })
            );
            assert_eq!(session.history().entries.last().unwrap().label, "改字体");

            let (mut reopened, bytes) = reopen(lib, session);
            assert!(count(&bytes, "ArialMT") >= 1, "嵌的是 Arial");
            assert!(
                bytes.len() < 150_000,
                "只嵌了用到的字：{} 字节",
                bytes.len()
            );
            assert_eq!(page_text(&reopened.page(0).unwrap()), "HelloWorld123");
            let id = first_text(&mut reopened);
            let again = reopened.text_info(id).unwrap();
            assert_eq!((again.text.as_str(), again.size), ("Hello World 123", 12.0));
            assert!(again.font.contains("ArialMT"), "{again:?}");

            // 再换成粗斜体的 Arial、又改字号，一步
            let (_, outcome) = reopened
                .set_text_font(id, Some(&request("arial", true, true)), Some(20.0))
                .unwrap();
            assert!(
                outcome.font.contains("Arial-BoldItalicMT") && outcome.size == 20.0,
                "{outcome:?}"
            );
        },
    );
}

/// 字体和字号一起给：算一步，历史里叫“改字体”，撤销一次全回到原来的，重做一次又都改上。
#[test]
fn set_text_font_font_and_size_together_are_one_undo_step() {
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    with_pdf(
        helvetica_pdf("BT 0 0 0 rg /F1 12 Tf 1 0 0 1 20 50 Tm (Hello World) Tj ET"),
        |_, session| {
            let id = first_text(session);
            let b0 = bounds(session, id);
            let steps = session.history().entries.len();
            let version = session.version();
            let (change, outcome) = session
                .set_text_font(id, Some(&request("Arial", false, false)), Some(20.0))
                .unwrap();
            assert_eq!(change.version, version + 1, "一步");
            assert_eq!(session.history().entries.len(), steps + 1);
            assert_eq!(session.history().entries.last().unwrap().label, "改字体");
            assert!(outcome.font.contains("ArialMT") && outcome.size == 20.0);
            let b1 = bounds(session, id);

            session.undo().unwrap();
            let undone = session.text_info(id).unwrap();
            assert_eq!((undone.font.as_str(), undone.size), ("Helvetica", 12.0));
            assert_eq!(bounds(session, id), b0);
            assert_eq!(session.history().applied, steps);
            session.redo().unwrap();
            let redone = session.text_info(id).unwrap();
            assert_eq!(
                (redone.font.as_str(), redone.size),
                (outcome.font.as_str(), 20.0)
            );
            assert_eq!(bounds(session, id), b1);
        },
    );
}

/// 不合法的请求：字体不存在、没有要的粗体斜体、字体里缺字（列出缺的字，最多 10 个）、不许嵌入，各报各的错，说法写给
/// 用户看；一样都没给、字号不在 4–200 里是参数不合法；出错的都没有改动文档。
#[test]
fn set_text_font_refuses_what_it_cannot_do_and_changes_nothing() {
    let families = crate::fonts::system_families();
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().expect("PDFium");
    let doc = Document::load_bytes(
        &lib,
        helvetica_pdf("BT 0 0 0 rg /F1 12 Tf 1 0 0 1 20 50 Tm (Hello World) Tj ET"),
        None,
    )
    .unwrap();
    let mut session = Session::from_document(&lib, doc);
    let id = first_text(&mut session);
    let version = session.version();
    let steps = session.history().entries.len();
    let b0 = bounds(&mut session, id);

    let mut message = |font: Option<FontRequest>, size: Option<f32>| match session.set_text_font(
        id,
        font.as_ref(),
        size,
    ) {
        Err(error) => error,
        Ok(done) => panic!("应该报错：{done:?}"),
    };
    // 不存在
    match message(Some(request("方正小标宋不存在体", false, false)), None) {
        EditError::FontUnusable(text) => assert_eq!(text, "系统里没有“方正小标宋不存在体”这款字体"),
        other => panic!("{other:?}"),
    }
    // 没有斜体、没有粗体
    if let Some(plain) = families.iter().find(|f| !f.has_italic() && f.embeddable) {
        match message(Some(request(&plain.family, false, true)), None) {
            EditError::FontUnusable(text) => assert_eq!(text, format!("{} 没有斜体", plain.family)),
            other => panic!("{other:?}"),
        }
    }
    if let Some(plain) = families.iter().find(|f| !f.has_bold() && f.embeddable) {
        match message(Some(request(&plain.family, true, false)), Some(14.0)) {
            EditError::FontUnusable(text) => assert_eq!(text, format!("{} 没有粗体", plain.family)),
            other => panic!("{other:?}"),
        }
    }
    // 不许嵌入
    if let Some(locked) = families.iter().find(|f| !f.embeddable) {
        match message(Some(request(&locked.family, false, false)), None) {
            EditError::FontNotEmbeddable(text) => {
                assert!(text.ends_with("这款字体的许可不允许嵌入，换一款"), "{text}");
            }
            other => panic!("{other:?}"),
        }
    } else {
        skip("这台机器上的字体都允许嵌入：不测不许嵌入");
    }
    // 参数
    for (font, size) in [
        (None, None),
        (None, Some(3.9)),
        (None, Some(200.5)),
        (None, Some(f32::NAN)),
        (None, Some(f32::INFINITY)),
        (Some(request("Arial", false, false)), Some(0.0)),
    ] {
        assert!(
            matches!(message(font.clone(), size), EditError::Argument(_)),
            "{font:?} {size:?}"
        );
    }
    // 范围的两端都行
    drop(message);
    assert!(session.set_text_font(id, None, Some(4.0)).is_ok());
    assert!(session.set_text_font(id, None, Some(200.0)).is_ok());
    session.undo().unwrap();
    session.undo().unwrap();

    assert_eq!(
        session.version(),
        version + 4,
        "出错的没有动版本号：成功两步加撤销两步"
    );
    assert_eq!(session.history().entries.len(), steps + 2);
    assert_eq!(session.history().applied, steps);
    assert_eq!(bounds(&mut session, id), b0);
    assert_eq!(session.text_info(id).unwrap().size, 12.0);
}

/// 字体里缺这段文字里的字：报缺哪几个字（最多列 10 个），不悄悄换成别的字体；原对象不动。
#[test]
fn set_text_font_lists_the_missing_characters_and_never_substitutes() {
    if !has_family("Arial") {
        skip("这台机器上没有 Arial");
        return;
    }
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().expect("PDFium");
    let Some(pdf) = chinese_pdf(&lib, "上海仓库") else {
        skip("这台机器上没有能写中文的字体");
        return;
    };
    let doc = Document::load_bytes(&lib, pdf, None).unwrap();
    let mut session = Session::from_document(&lib, doc);
    let id = first_text(&mut session);
    let original = session.text_info(id).unwrap();
    assert_eq!(original.text, "上海仓库");
    match session.set_text_font(id, Some(&request("Arial", false, false)), None) {
        Err(EditError::FontUnusable(text)) => {
            assert!(text.contains("Arial"), "{text}");
            for c in "上海仓库".chars() {
                assert!(text.contains(c), "{c} 不在 {text}");
            }
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(session.text_info(id).unwrap(), original, "原对象不动");

    // 缺的字多于 10 个：只列 10 个，说明一共缺几个
    drop(session);
    let many = "上海市浦东新区张江高科技园区";
    let pdf = chinese_pdf(&lib, many).expect("上面已经有中文字体");
    let doc = Document::load_bytes(&lib, pdf, None).unwrap();
    let mut session = Session::from_document(&lib, doc);
    let id = first_text(&mut session);
    match session.set_text_font(id, Some(&request("Arial", false, false)), None) {
        Err(EditError::FontUnusable(text)) => {
            let distinct: std::collections::BTreeSet<char> = many.chars().collect();
            let listed = distinct.iter().filter(|c| text.contains(**c)).count();
            assert_eq!(listed, 10, "{text}");
            assert!(
                text.contains(&distinct.len().to_string()),
                "写明一共缺几个：{text}"
            );
        }
        other => panic!("{other:?}"),
    }

    // 换成有这些字的宋体就行；只改字号也行（嵌入的子集字体、第 1 级）
    if has_family("宋体") {
        let (_, outcome) = session
            .set_text_font(id, Some(&request("宋体", false, false)), Some(18.0))
            .unwrap();
        assert!(
            outcome.font.contains("SimSun") && outcome.size == 18.0,
            "{outcome:?}"
        );
        assert_eq!(session.text_info(id).unwrap().text, many);
    }
    let (_, outcome) = session.set_text_font(id, None, Some(30.0)).unwrap();
    assert_eq!(outcome.size, 30.0);
    assert_eq!(session.text_info(id).unwrap().text, many);
    let (mut reopened, _) = reopen(&lib, &session);
    assert_eq!(page_text(&reopened.page(0).unwrap()), many);
    let id = first_text(&mut reopened);
    assert_eq!(reopened.text_info(id).unwrap().size, 30.0);
}

/// 不是普通文字对象的：路径、文本组件报“不是文字对象”（3005），Type3 字体的文字报 4001，只能叠加内容的页上的
/// 原有文字报 `PageNotEditable`；不存在的编号报 `NoObject`。
#[test]
fn set_text_font_only_works_on_ordinary_editable_text() {
    // 路径
    with_pdf(
        helvetica_pdf("0 0 1 rg 10 10 40 20 re f BT /F1 12 Tf 1 0 0 1 20 50 Tm (Hello) Tj ET"),
        |_, session| {
            let path = session
                .objects(0)
                .unwrap()
                .into_iter()
                .find(|o| o.kind == pdfium_sys::ObjectKind::Path)
                .unwrap()
                .id;
            assert!(
                matches!(session.set_text_font(path, None, Some(14.0)), Err(EditError::NotText(got)) if got == path)
            );
            assert!(matches!(
                session.set_text_font(ObjectId(9999), None, Some(14.0)),
                Err(EditError::NoObject(_))
            ));
        },
    );
    // 文本组件：字体在组件参数里
    with_page(320.0, 160.0, |_, session| {
        let (id, _) = session
            .place_component(0, &text_spec("Label", 12.0), (20.0, 140.0))
            .unwrap();
        assert!(matches!(
            session.set_text_font(id, None, Some(14.0)),
            Err(EditError::NotText(got)) if got == id
        ));
    });
    // Type3 字体：改不了
    let stream = "BT /F1 12 Tf 20 50 Td (a) Tj ET";
    let glyph = "1000 0 d0 0 0 500 500 re f";
    let pdf = minimal_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()).into_bytes(),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 6 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{glyph}\nendstream", glyph.len()).into_bytes(),
    ]);
    with_pdf(pdf, |_, session| {
        let id = first_text(session);
        // 带 Type3 文字的页重新生成内容流后对象个数会变，页先被拦下（和 `edit.setText` 一样），报“这一页改不了”
        let refused = match session.set_text_font(id, None, Some(14.0)) {
            Err(EditError::PageNotEditable { page: 0, reason }) => reason,
            other => panic!("{other:?}"),
        };
        match session.set_text(id, "b") {
            Err(EditError::PageNotEditable { page: 0, reason }) => assert_eq!(reason, refused),
            other => panic!("{other:?}"),
        }
        let version = session.version();
        assert!(
            session
                .set_text_font(id, Some(&request("Arial", false, false)), None)
                .is_err()
        );
        assert_eq!(session.version(), version);
    });
    // 两页共用一条内容流：生成器改写会连带改坏另一页，原有的文字改不了
    let stream = "BT /F1 12 Tf 1 0 0 1 20 50 Tm (Shared) Tj ET";
    let pdf = minimal_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 6 0 R >> >> /Contents 5 0 R >>"
            .to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 6 0 R >> >> /Contents 5 0 R >>"
            .to_vec(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()).into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ]);
    with_pdf(pdf, |_, session| {
        let id = first_text(session);
        assert!(matches!(
            session.set_text_font(id, None, Some(14.0)),
            Err(EditError::PageNotEditable { page: 0, .. })
        ));
    });
}
