//! 拒绝拆开的情形：每一种拒绝之后文档都和没做过一样（版本号、历史记录、对象、画面、编号、保存出来的文件）。

use magpdf_content::map::{MappedObject, ObjKind};

use super::super::Hints;
use super::*;
use crate::component::{ComponentKind, ComponentSpec};
use crate::ocr_layer::{OcrLayer, OcrLayerLine};

/// 拆 `id` 被拒绝，文档什么都没变；返回错误。
#[track_caller]
fn refused(session: &mut Session<'_>, id: ObjectId, what: &str) -> EditError {
    let snapshot = Snapshot::take(session, 0);
    let error = match session.explode_form(id) {
        Ok((ids, _)) => panic!("{what}：不该拆开，拆出了 {} 个对象", ids.len()),
        Err(error) => error,
    };
    snapshot.assert_unchanged(session, 0, what);
    // 再试一次，结果一样，文档还是没变（拒绝不留下半截的状态）。
    assert!(session.explode_form(id).is_err(), "{what}：第二次");
    snapshot.assert_unchanged(session, 0, &format!("{what}（第二次）"));
    error
}

/// 要被 4004 拒绝的：返回给用户看的话。
#[track_caller]
fn not_explodable(session: &mut Session<'_>, id: ObjectId, what: &str) -> String {
    match refused(session, id, what) {
        EditError::FormNotExplodable(message) => message,
        other => panic!("{what}：应该是“不能拆开”，实际是 {other:?}"),
    }
}

/// 拆开后会走样、默认链接的修补版也一样拒绝的每一种：Form 外面套着的东西（透明度、混合模式、剪切、可选内容）
/// 是 Form 对象自己的状态，子对象摘出来之后就没有了，和生成器写得好不好无关。最后一项是给用户看的原因。
///
/// 原版 PDFium 的生成器写不好的那些（灰度、CMYK、专色、别的颜色空间、渐变、图案、字距、叠印）以前也在这里，
/// 现在修补版写得好了，拆得开，挪到 [`faithful_cases`] 里，换成“拆开且样样不变”的检查。
fn lossy_cases() -> Vec<(&'static str, Sample, &'static str)> {
    let ocg = b"<< /Type /OCG /Name (Layer) >>".to_vec();
    vec![
        (
            "透明组外面有透明度",
            Sample::new(BLOCKS)
                .form_dict("/Group << /S /Transparency >>")
                .page_resources("/ExtGState << /GSa << /ca 0.5 /CA 0.5 >> >>")
                .content(&format!("{RGB} /GSa gs q 1 0 0 1 20 10 cm /Fm1 Do Q")),
            "用了透明组",
        ),
        (
            "透明组外面有混合模式",
            Sample::new(BLOCKS)
                .form_dict("/Group << /S /Transparency >>")
                .page_resources("/ExtGState << /GSb << /BM /Multiply >> >>")
                .content(&format!("{RGB} /GSb gs q 1 0 0 1 20 10 cm /Fm1 Do Q")),
            "用了透明组",
        ),
        (
            "Form 字典里的 /OC",
            Sample::new(BLOCKS)
                .form_dict("/OC 6 0 R")
                .extra(vec![ocg.clone()]),
            "属于可选内容图层",
        ),
        (
            "Form 里的对象带 /OC 标记",
            Sample::new("/OC /MC0 BDC 1 0 0 rg 0 0 40 20 re f EMC 0 0 1 rg 50 10 40 30 re f")
                .form_resources("/Properties << /MC0 6 0 R >>")
                .extra(vec![ocg.clone()]),
            "属于可选内容图层",
        ),
        (
            "标记内容 /OC 套着 Do",
            Sample::new(BLOCKS)
                .page_resources("/Properties << /MC0 6 0 R >>")
                .content(&format!(
                    "{RGB} /OC /MC0 BDC q 1 0 0 1 20 10 cm /Fm1 Do Q EMC"
                ))
                .extra(vec![ocg]),
            "属于可选内容图层",
        ),
        (
            "页面上的剪切套着 Form",
            Sample::new(BLOCKS).content(&format!(
                "{RGB} q 10 5 100 60 re W n 1 0 0 1 20 10 cm /Fm1 Do Q"
            )),
            "外面套着剪切",
        ),
    ]
}

/// 拆开之后存出来的那一页上，对象身上要看到的、光比画面看不出来的东西。
enum Extra {
    /// 没有别的要看。
    Nothing,
    /// 对象是渐变（`sh`），没有被生成器丢掉，也没有变成别的对象。
    Gradient,
    /// 字距、词距（`Tc`、`Tw`）。
    Spacing { chars: f64, words: f64 },
    /// 叠印：填充、描边都开着，模式 1。
    Overprint,
}

/// 对象的颜色空间 `(填充, 描边)`，写法同 `Resources::colorspace_label`；`None` 是没有设过（默认）。
type Spaces = (Option<&'static str>, Option<&'static str>);

/// [`faithful_cases`] 的一项：（名字，样本，颜色空间，别的要看的）。
type FaithfulCase = (&'static str, Sample, Spaces, Extra);

/// 原版 PDFium 的生成器写不好、所以以前拒绝的那些，默认链接的修补版写得好了：每一种的 Form 里只有一个对象。
fn faithful_cases() -> Vec<FaithfulCase> {
    let gradient = "/Shading << /Sh1 << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
                    /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> \
                    /Extend [true true] >> >>";
    let tiles = stream(
        "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 \
         /Resources << >>",
        b"1 0 0 rg 0 0 5 5 re f",
    );
    vec![
        (
            "sh 着色",
            Sample::new("0 0 100 60 re W n /Sh1 sh").form_resources(gradient),
            (None, None),
            Extra::Gradient,
        ),
        (
            "平铺图案",
            Sample::new("/Pattern cs /P1 scn 0 0 100 60 re f")
                .form_resources("/Pattern << /P1 6 0 R >>")
                .extra(vec![tiles]),
            (Some("Pattern"), None),
            Extra::Nothing,
        ),
        (
            "CMYK 填充",
            Sample::new("0 1 1 0 k 0 0 100 60 re f"),
            (Some("DeviceCMYK"), None),
            Extra::Nothing,
        ),
        (
            "CMYK 描边",
            Sample::new("0 1 1 0 K 4 w 10 10 80 40 re S"),
            (None, Some("DeviceCMYK")),
            Extra::Nothing,
        ),
        (
            "Separation 专色",
            Sample::new("/CS1 cs 1 scn 0 0 100 60 re f").form_resources(
                "/ColorSpace << /CS1 [/Separation /Spot /DeviceRGB \
                 << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>] >>",
            ),
            (Some("Separation/Spot"), None),
            Extra::Nothing,
        ),
        (
            "CalRGB",
            Sample::new("/CS1 cs 0.5 0.5 0.5 scn 0 0 100 60 re f")
                .form_resources("/ColorSpace << /CS1 [/CalRGB << /WhitePoint [0.95 1 1.09] >>] >>"),
            (Some("CalRGB"), None),
            Extra::Nothing,
        ),
        (
            "字距 Tc",
            Sample::new("BT /F1 12 Tf 4 Tc 10 40 Td (Hello World) Tj ET").form_resources(HELVETICA),
            (Some("DeviceRGB"), None),
            Extra::Spacing {
                chars: 4.0,
                words: 0.0,
            },
        ),
        (
            "词距 Tw",
            Sample::new("BT /F1 12 Tf 12 Tw 10 40 Td (Hello big World) Tj ET")
                .form_resources(HELVETICA),
            (Some("DeviceRGB"), None),
            Extra::Spacing {
                chars: 0.0,
                words: 12.0,
            },
        ),
        (
            "灰度填充",
            Sample::new("0.5 g 10 10 50 30 re f"),
            (Some("DeviceGray"), None),
            Extra::Nothing,
        ),
        (
            "灰度描边",
            Sample::new("0.3 G 3 w 10 10 50 30 re S"),
            (None, Some("DeviceGray")),
            Extra::Nothing,
        ),
        (
            "叠印",
            Sample::new("/GS1 gs 1 0 0 rg 0 0 70 40 re f")
                .form_resources("/ExtGState << /GS1 << /OP true /op true /OPM 1 >> >>"),
            (Some("DeviceRGB"), None),
            Extra::Overprint,
        ),
    ]
}

/// 存出来的这份文件第 `page` 页上的对象，内容流解释器读出来的（带颜色空间和图形状态参数）。
fn saved_objects(bytes: &[u8], page: usize) -> Vec<MappedObject> {
    let pdf = PdfDocument::load(bytes.to_vec()).expect("存出来的文件读得进");
    let info = walk_pages(&pdf)
        .into_iter()
        .nth(page)
        .flatten()
        .expect("有这一页");
    map_page(&pdf, &info).objects
}

/// 原版 PDFium 写不好、以前拒绝的那些，现在拆得开，而且样样不变：
/// - 画面不变：内存里、完整重写保存重开、增量保存重开都和拆之前一样（`explode_and_check`，阈值比引擎里的严）；
/// - 颜色空间没被换成 RGB：存出来的页面上这个对象还是用 Form 里写的那个颜色空间画（光画面一样不够，灰度写成
///   画面相同的 RGB 像素看不出来）；独立读 Form 的内容流得到的颜色空间（`corpus::form_spaces`）也一样；
/// - 字距、词距、叠印、渐变对象这些画面上看不出来或者容易丢的东西还在；
/// - 撤销回到原来的 Form，重做又拆开，画面一直不变。
///
/// 这些样本在原版 PDFium 上都被拒绝（用了灰度颜色、专色或 CMYK 颜色、渐变或图案、字距、叠印……）。
#[test]
fn what_stock_pdfium_could_not_write_now_explodes_faithfully() {
    for (label, sample, spaces, extra) in faithful_cases() {
        with_pdf(sample.pdf(), |lib, session, original| {
            let before = render(session, 0);
            let ids = explode_and_check(lib, session, 0, label);
            assert_eq!(ids.len(), 1, "{label}：Form 里只有一个对象");

            let saved = session.save_full().expect("完整重写").bytes.to_vec();
            let objects = saved_objects(&saved, 0);
            assert_eq!(objects.len(), 1, "{label}：存出来的页面上只有这一个对象");
            let object = &objects[0];
            assert_eq!(object.painted_spaces(), spaces, "{label}：颜色空间");
            assert_eq!(
                Some(painted_spaces(&saved, 0)),
                corpus::form_spaces(original),
                "{label}：拆开之后的颜色空间和 Form 里的不一样"
            );
            match extra {
                Extra::Nothing => {}
                Extra::Gradient => {
                    assert_eq!(object.kind, ObjKind::Shading, "{label}：渐变还是渐变");
                    assert_eq!(
                        kinds(&session.objects(0).unwrap()),
                        vec![ObjectKind::Shading],
                        "{label}"
                    );
                }
                Extra::Spacing { chars, words } => {
                    assert_eq!(object.params.char_spacing, chars, "{label}：字距");
                    assert_eq!(object.params.word_spacing, words, "{label}：词距");
                }
                Extra::Overprint => {
                    assert!(
                        object.params.overprint_fill && object.params.overprint_stroke,
                        "{label}：叠印"
                    );
                    assert_eq!(object.params.overprint_mode, 1, "{label}：叠印模式");
                }
            }

            session.undo().unwrap();
            assert_same_picture(&before, &render(session, 0), &format!("{label}：撤销"));
            assert_eq!(forms(session, 0).len(), 1, "{label}：撤销之后 Form 回来了");
            session.redo().unwrap();
            assert_same_picture(&before, &render(session, 0), &format!("{label}：重做"));
        });
    }
}

/// 拆开会让画面走样的原因，给用户看的说法：原版 PDFium 写不好灰度、CMYK、专色、别的颜色空间、渐变、图案、字距、
/// 叠印，这些原因现在用修补版碰不上了（[`faithful_cases`]），说法和 `Hints` 里的分类留着：换回原版 PDFium、或者以后
/// 生成器又在哪里写坏了，校验没过时还靠它们告诉用户为什么。这里直接对着分类和说法测，不依赖用哪个 PDFium。
#[test]
fn the_reasons_stock_pdfium_used_to_trigger_are_still_worded() {
    for (space, wording) in [
        ("DeviceGray", "用了灰度颜色"),
        ("CalGray", "用了灰度颜色"),
        ("Pattern", "用了渐变或图案"),
        ("DeviceCMYK", "用了专色或 CMYK 颜色"),
        ("Separation/Spot", "用了专色或 CMYK 颜色"),
        ("DeviceN/Cyan", "用了专色或 CMYK 颜色"),
        ("CalRGB", "用了 RGB 以外的颜色空间"),
        ("Lab", "用了 RGB 以外的颜色空间"),
        ("Indexed/DeviceRGB", "用了 RGB 以外的颜色空间"),
        ("DeviceRGB", ""),
    ] {
        let mut hints = Hints::default();
        hints.space(space);
        assert_eq!(hints.text(), wording, "{space}");
    }
    for (hints, wording) in [
        (
            Hints {
                spacing: true,
                ..Hints::default()
            },
            "文字用了字距",
        ),
        (
            Hints {
                state: true,
                ..Hints::default()
            },
            "用了叠印、软蒙版之类的图形状态",
        ),
        (
            Hints {
                gradient: true,
                ..Hints::default()
            },
            "用了渐变或图案",
        ),
        (
            Hints {
                soft_mask: true,
                ..Hints::default()
            },
            "外面套着软蒙版",
        ),
        (
            Hints {
                type3: true,
                ..Hints::default()
            },
            "文字用了 Type3 字体",
        ),
        (
            Hints {
                order: true,
                ..Hints::default()
            },
            "页面内容分成了几段，拆开后上下的先后会乱",
        ),
    ] {
        assert_eq!(hints.text(), wording);
    }
    // 几样一起：按固定的先后用顿号连起来。
    let both = Hints {
        gray: true,
        spacing: true,
        ..Hints::default()
    };
    assert_eq!(both.text(), "用了灰度颜色、文字用了字距");
}

/// 约定里“拆开后会走样”的每一种：拒绝，说原因，文档什么都没变。
#[test]
fn everything_that_would_look_different_is_refused_and_leaves_the_document_alone() {
    for (label, sample, hint) in lossy_cases() {
        with_pdf(sample.pdf(), |_, session, _| {
            let forms = forms(session, 0);
            assert_eq!(forms.len(), 1, "{label}：样本上有一个 Form");
            let error = refused(session, forms[0], label);
            match &error {
                EditError::FormNotExplodable(message) => {
                    eprintln!("拒绝 [{label}]：{message}");
                    assert!(message.starts_with(LOSSY), "{label}：{message}");
                    assert!(
                        message.contains(hint),
                        "{label}：{message}，应该说到“{hint}”"
                    );
                }
                EditError::PageNotEditable { reason, .. } => {
                    eprintln!("拒绝 [{label}]：页面本身就不能改（{reason}）");
                    panic!(
                        "{label}：本来要在拆开这一步被拒绝，实际上页面保真校验先拦下了：{reason}"
                    );
                }
                other => panic!("{label}：{other:?}"),
            }
        });
    }
}

/// 一个 Type3 字体（6 号对象）和它唯一的字形 `a`（7 号对象，一个 d1 的方块），给 `Sample::extra` 用；
/// 字体放在 Form 的资源里：`/Font << /T3 6 0 R >>`。
pub(super) fn type3_font() -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
          /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /sq 7 0 R >> \
          /Encoding << /Type /Encoding /Differences [97 /sq] >> \
          /FirstChar 97 /LastChar 97 /Widths [1000] /Resources << >> >>"
            .to_vec(),
        stream("", b"1000 0 0 0 800 800 d1 0 0 800 800 re f"),
    ]
}

/// Form 里有 Type3 文字：拒绝，不碰文档，也不让 PDFium 崩溃。
///
/// Type3 文字生成器写不出（V03 修复项 d：整个丢掉），试拆本来也会因为对象少了而拒绝；但试拆要把子对象摘到副本的
/// 页面上再 `FPDFPage_GenerateContent`，页面的资源里没有 `/Font`（字体只在 Form 的资源里）、Form 里又没有别的文字
/// 让生成器建出 `/Font` 字典时，PDFium 的 `RemoveOrRestoreUnusedResources` 会对着空字典调 `GetKeys()`，整个进程崩溃
/// （Windows 上是访问冲突，进程退出码 0xC0000005）。所以在读 Form 的对象时就拒绝，不走到试拆。
/// 这条测试里只有 Type3 文字的样本（页面没有 `/Font`）就是会崩的那种：没有这道拒绝，测试进程会直接退出。
#[test]
fn a_form_with_type3_text_is_refused_instead_of_crashing_pdfium() {
    let text = "0.5 0.2 0.1 rg BT /T3 28 Tf 20 30 Td (a) Tj ET";
    let helvetica = "/F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    for (label, sample) in [
        (
            "只有 Type3 文字，页面没有 /Font",
            Sample::new(text).form_resources("/Font << /T3 6 0 R >>"),
        ),
        (
            "Type3 文字和 Helvetica 文字",
            Sample::new(&format!("{text} BT /F1 12 Tf 20 80 Td (Hello) Tj ET"))
                .form_resources(&format!("/Font << /T3 6 0 R {helvetica} >>")),
        ),
        (
            "页面资源里也有这个字体",
            Sample::new(text)
                .form_resources("/Font << /T3 6 0 R >>")
                .page_resources("/Font << /T3 6 0 R >>"),
        ),
        (
            "Type3 文字后面还有路径",
            Sample::new(&format!("{text} 0 0 1 rg 50 10 40 30 re f"))
                .form_resources("/Font << /T3 6 0 R >>"),
        ),
    ] {
        with_pdf(sample.extra(type3_font()).pdf(), |_, session, _| {
            let form = forms(session, 0)[0];
            let message = not_explodable(session, form, label);
            assert!(message.starts_with(LOSSY), "{label}：{message}");
            assert!(message.contains("Type3"), "{label}：{message}");
        });
    }
}

/// `Do` 上有软蒙版（`gs` 里的 `/SMask`）：PDFium 重新生成内容流时把软蒙版丢了，页面的画面变了，所以现在是页面保真校验
/// 先拦下（3004）；万一哪天它放行了，拆开这一步也要拒绝（“外面套着软蒙版”）。两种都不改文档。
#[test]
fn a_soft_mask_on_the_do_is_refused() {
    let mask_group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 200 100] /Group << /S /Transparency /CS /DeviceGray >>",
        b"0.5 g 0 0 200 100 re f",
    );
    let sample = Sample::new(BLOCKS)
        .page_resources(
            "/ExtGState << /GSm << /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 6 0 R >> >> >>",
        )
        .content(&format!("{RGB} /GSm gs q 1 0 0 1 20 10 cm /Fm1 Do Q"))
        .extra(vec![mask_group]);
    with_pdf(sample.pdf(), |_, session, _| {
        let form = forms(session, 0)[0];
        match refused(session, form, "Do 上的软蒙版") {
            EditError::PageNotEditable { page: 0, reason } => {
                eprintln!("Do 上的软蒙版：页面保真校验先拦下：{reason}");
            }
            EditError::FormNotExplodable(message) => {
                assert!(message.contains("外面套着软蒙版"), "{message}");
            }
            other => panic!("{other:?}"),
        }
    });
}

/// `Do` 那一刻是默认灰度的页：原版 PDFium 重新生成内容流时会在 Form 前面写上 RGB 的颜色，页面保真校验认为颜色空间
/// 变了，整页不让改原有对象，拆开也一样（以前这条测试断言的就是“页面不能改”）。默认链接的修补版把灰度写成灰度，
/// 这样的页能改，也能拆：画面不变（内存里、完整重写保存重开、增量保存重开都一样），颜色空间没被换成 RGB。两种写法：
/// - Form 里的色块自己设了 RGB：拆出来还是三个 RGB 的路径；
/// - Form 里的对象什么颜色都没设，用的是页面上 `Do` 那一刻的默认灰度（黑）：拆出来的对象还是 DeviceGray，
///   没有被换成画面相同的 RGB。
#[test]
fn a_page_that_draws_the_form_in_the_default_gray_state_explodes_faithfully() {
    let rgb = ["DeviceRGB"; 3].map(|space| (Some(space.to_owned()), None));
    let inherited = [
        (Some("DeviceGray".to_owned()), None),
        (None, Some("DeviceGray".to_owned())),
    ];
    for (label, form, expected) in [
        ("色块自己设了 RGB", BLOCKS, rgb.to_vec()),
        (
            "继承页面的默认灰度",
            "10 10 60 30 re f 3 w 20 20 50 20 re S",
            inherited.to_vec(),
        ),
    ] {
        let sample = Sample::new(form).content("q 1 0 0 1 20 10 cm /Fm1 Do Q");
        with_pdf(sample.pdf(), |lib, session, _| {
            assert_eq!(
                session.check_fidelity(0).unwrap(),
                None,
                "{label}：这一页现在可以改原有对象"
            );
            let ids = explode_and_check(lib, session, 0, label);
            assert_eq!(ids.len(), expected.len(), "{label}");
            let saved = session.save_full().expect("完整重写").bytes.to_vec();
            assert_eq!(
                painted_spaces(&saved, 0),
                expected,
                "{label}：拆开之后的颜色空间"
            );
        });
    }
}

/// 只能叠加内容的页（两页共用同一条内容流）：拆开要重新生成整页的内容流，不行（3004）。
#[test]
fn a_page_that_only_takes_added_content_is_refused() {
    with_pdf(two_pages(true), |_, session, _| {
        let form = forms(session, 0)[0];
        let error = refused(session, form, "共用内容流的页");
        assert!(
            matches!(
                error,
                EditError::PageNotEditable {
                    page: 0,
                    reason: "这一页的内容流与别处共用"
                }
            ),
            "{error:?}"
        );
        // 第 1 页一样
        let other = forms(session, 1)[0];
        assert!(session.explode_form(other).is_err());
    });
}

#[test]
fn a_missing_object_and_a_non_form_object_are_errors() {
    let sample = Sample::new(BLOCKS).content(&format!(
        "{RGB} 0.5 0.5 0.5 rg 15 5 60 40 re f q 1 0 0 1 20 10 cm /Fm1 Do Q"
    ));
    with_pdf(sample.pdf(), |_, session, _| {
        let objects = session.objects(0).unwrap();
        let path = objects[0].id;
        let error = refused(session, path, "路径");
        assert!(
            matches!(&error, EditError::Argument(message) if message == "这个对象不是内容组"),
            "{error:?}"
        );
        let error = refused(session, ObjectId(99_999), "不存在");
        assert!(
            matches!(error, EditError::NoObject(ObjectId(99_999))),
            "{error:?}"
        );
    });
}

fn text_spec(content: &str) -> ComponentSpec {
    ComponentSpec {
        kind: ComponentKind::Text,
        content: content.to_owned(),
        size: 12.0,
        ec_level: None,
        color: None,
        border: None,
        date_format: None,
        checkbox: None,
        extra: Default::default(),
    }
}

#[test]
fn components_and_the_ocr_layer_are_refused() {
    with_pdf(Sample::new(BLOCKS).pdf(), |_, session, _| {
        let (component, _) = session
            .place_component(0, &text_spec("ABC"), (20.0, 90.0))
            .unwrap();
        let message = not_explodable(session, component, "组件");
        assert_eq!(message, "这是一个组件，请在属性面板里改它的参数");

        // Code 128 画出来是路径，不是 Form：一样说它是组件，不说“不是内容组”。二维码画成 Form，一并试。
        for kind in [ComponentKind::Code128, ComponentKind::Qr] {
            let spec = ComponentSpec {
                kind,
                content: "ABC-123".to_owned(),
                size: if kind == ComponentKind::Qr { 2.0 } else { 30.0 },
                ..text_spec("")
            };
            let (barcode, _) = session.place_component(0, &spec, (20.0, 150.0)).unwrap();
            if kind == ComponentKind::Code128 {
                let shown = session.objects(0).unwrap();
                let object = shown.iter().find(|o| o.id == barcode).unwrap();
                assert_eq!(object.kind, ObjectKind::Path, "Code 128 画成路径");
            }
            let message = not_explodable(session, barcode, "条码组件");
            assert_eq!(message, "这是一个组件，请在属性面板里改它的参数");
        }

        let layer = OcrLayer {
            engine: "PP-OCRv5_mobile".to_owned(),
            lang: "en".to_owned(),
            lines: vec![
                OcrLayerLine {
                    text: "INVOICE 20261209".to_owned(),
                    quad: [(20.0, 10.0), (180.0, 10.0), (180.0, 30.0), (20.0, 30.0)],
                    chars: Vec::new(),
                },
                // 带每个字位置的行
                OcrLayerLine {
                    text: "AB".to_owned(),
                    quad: [(20.0, 40.0), (80.0, 40.0), (80.0, 52.0), (20.0, 52.0)],
                    chars: vec![[0.0, 0.2], [0.8, 1.0]],
                },
            ],
        };
        let (ocr, _) = session.set_ocr_layer(0, &layer).unwrap();
        let message = not_explodable(session, ocr, "OCR 文字层");
        assert_eq!(message, "识别出来的文字层不能拆开");
    });
}

#[test]
fn an_empty_form_is_refused() {
    with_pdf(Sample::new("").pdf(), |_, session, _| {
        let found = forms(session, 0);
        assert_eq!(found.len(), 1, "空的 Form 在页面上也是一个对象");
        let message = not_explodable(session, found[0], "空 Form");
        assert_eq!(message, "这个内容组是空的");
    });
}

#[test]
fn a_form_with_too_many_objects_is_refused() {
    let limit = FORM_EXPLODE_MAX_OBJECTS;
    with_pdf(many_children(limit + 1), |_, session, _| {
        let found = forms(session, 0);
        assert_eq!(found.len(), 1);
        let message = not_explodable(session, found[0], "太多");
        assert_eq!(
            message,
            format!("这个内容组里有 {} 个对象，太多了，不能拆开", limit + 1)
        );
    });
}
