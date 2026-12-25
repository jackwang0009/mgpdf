//! 用文字做的剪切：一起挪、转剪切跟着走，撤销重做、存盘重开都在；会丢剪切的改动拒绝、一样没改；不丢的照常。

use magpdf_ipc::messages::{Color, ColorSpace, LineDash, ShapeKind, TransformLabel};
use pdfium_sys::{Matrix, Rect};

use crate::component::{ComponentKind, ComponentSpec};
use crate::edit::transforms::tests::{
    document, ids, labels, live, open, pixel, refusal, rotate, shift, shown, with_lib,
};
use crate::edit::{FontRequest, ObjectId, Paint, PathStyle, Session, ShapeSpec, TextScope, ZOrder};
use crate::image_component::ImageAsset;
use crate::ocr_layer::{OcrLayer, OcrLayerLine};

const MOVE: &str = "这行文字用来剪切别的对象，和被它剪的一起选中再移动";
const ARRANGED_APART: &str = "用文字剪切的对象和剪它的文字不能分开对齐、分布，没有改";
const DELETE: &str = "这行文字用来剪切别的对象，和被它剪的一起选中再删除";
const EDIT_TEXT: &str = "这行文字用来剪切别的对象，改了会丢掉剪切，没有改";
const EDIT_CLIPPED: &str = "这段文字是用别的文字剪出来的，改了会丢掉剪切，没有改";
const REBUILD: &str = "这个组件是用文字剪出来的，改了会丢掉剪切，没有改";
const REORDER: &str = "这样调整层级会丢掉文字剪切，没有改";
const DELETE_BREAKS: &str = "这样删除会丢掉别的对象的文字剪切，没有删";
const EDIT_BREAKS: &str = "改了会丢掉别的对象的文字剪切，没有改";
/// 铺满整页的红色。
const FILL: &str = "1 0 0 rg 0 0 200 200 re f";
/// 只在下半页、只在上半页的色块。
const RED: &str = "1 0 0 rg 0 0 200 90 re f";
const BLUE: &str = "0 0 1 rg 0 110 200 90 re f";
const WHITE: [u8; 4] = [255, 255, 255, 255];

// ---- 样本和小工具 ----

/// 一个当剪切用的词（左下角在 `(x, y)`，60 pt），接着它剪的内容 `cut`。
fn word(x: f32, y: f32, cut: &str) -> String {
    format!("q BT /F1 60 Tf 7 Tr {x} {y} Td (XX) Tj ET {cut} Q")
}

/// 上下两个词，各剪一样东西。对象从下到上：下面的词、它剪的、上面的词、它剪的。
fn two_words(lower: &str, upper: &str) -> String {
    format!("{} {}", word(20.0, 20.0, lower), word(20.0, 130.0, upper))
}

/// 被文字剪着的对象和剪它的文字，都按层级序号写。
fn cut(session: &mut Session<'_>, page: usize) -> Vec<(usize, Vec<usize>)> {
    let now = ids(session, page);
    let at = |id: ObjectId| now.iter().position(|&other| other == id).unwrap();
    let mut cut: Vec<(usize, Vec<usize>)> = session
        .clip_layout(page)
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|(id, groups)| {
            let texts = groups.into_iter().flatten().map(|text| at(text.unwrap()));
            (at(id), texts.collect())
        })
        .collect();
    cut.sort_unstable();
    cut
}

/// 拒绝以后要原样不动的东西。
type State = (
    u64,
    Vec<String>,
    bool,
    Vec<(Option<Matrix>, Option<Rect>)>,
    Vec<u8>,
);

fn state(session: &Session<'_>) -> State {
    (
        session.version(),
        labels(session),
        session.can_redo(),
        live(session, 0),
        shown(session, 0).bgra().to_vec(),
    )
}

/// 存盘重开后的画面和内存里的一样，谁剪着谁也一样。
#[track_caller]
fn assert_saved_as_shown(lib: &pdfium_sys::Library, session: &mut Session<'_>) {
    let mut saved = open(lib, session.save_full().unwrap().bytes.to_vec());
    assert_eq!(shown(&saved, 0).bgra(), shown(session, 0).bgra());
    assert_eq!(cut(&mut saved, 0), cut(session, 0));
}

fn png(color: [u8; 4]) -> ImageAsset {
    let buffer = image::RgbaImage::from_fn(2, 2, |_, _| image::Rgba(color));
    let mut bytes = std::io::Cursor::new(Vec::new());
    buffer
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    ImageAsset::decode("换上的.png", bytes.into_inner()).unwrap()
}

fn arial() -> FontRequest {
    FontRequest {
        family: "Arial".to_owned(),
        bold: false,
        italic: false,
    }
}

fn cmyk() -> Paint {
    Paint::Other(Color {
        space: ColorSpace::Cmyk,
        components: vec![0.0, 1.0, 1.0, 0.0],
        id: None,
    })
}

// ---- 一起变换：剪切跟着走 ----

/// 原来的猜法“下面有剪切文字没一起动就留住剪切”在上面那个词上会把剪切丢掉；现在按剪它的那行字判断。
#[test]
fn a_word_moves_with_what_it_cuts_above_another_one() {
    with_lib(|lib| {
        for paint in [FILL, "/Fm1 Do", "/Sh1 sh"] {
            let mut session = open(lib, document(&[&two_words(paint, paint)]));
            let list = ids(&mut session, 0);
            let (upper, filled) = (list[2], list[3]);
            let before = (live(&session, 0), shown(&session, 0));
            let kept = vec![(1, vec![0]), (3, vec![2])];
            assert_eq!(cut(&mut session, 0), kept, "{paint}");

            session
                .transform(&[upper, filled], shift(100.0, 0.0))
                .unwrap();
            let moved = shown(&session, 0);
            assert_eq!(cut(&mut session, 0), kept, "{paint}");
            assert_eq!(
                pixel(&moved, 140, 151),
                pixel(&before.1, 40, 151),
                "{paint}"
            );
            assert_eq!(pixel(&moved, 40, 151), WHITE, "原处没有了 {paint}");
            assert_eq!(pixel(&moved, 190, 100), WHITE, "没有铺出字外 {paint}");
            assert_eq!(
                pixel(&moved, 40, 41),
                pixel(&before.1, 40, 41),
                "下面的没动"
            );
            assert_saved_as_shown(lib, &mut session);

            // 转着再来一次（两项矩阵相同），然后全撤销、重做：逐位还原，剪切还在
            let turn = rotate(15.0, (60.0, 150.0));
            session
                .transform_each(
                    &[(vec![upper], turn), (vec![filled], turn)],
                    TransformLabel::Flip,
                )
                .unwrap();
            let turned = shown(&session, 0);
            assert_eq!(cut(&mut session, 0), kept, "{paint}");
            assert_eq!(pixel(&turned, 190, 100), WHITE, "{paint}");
            session.undo().unwrap();
            assert_eq!(shown(&session, 0).bgra(), moved.bgra(), "{paint}");
            session.undo().unwrap();
            assert_eq!(live(&session, 0), before.0, "{paint}");
            assert_eq!(shown(&session, 0).bgra(), before.1.bgra(), "{paint}");
            assert_eq!(cut(&mut session, 0), kept, "{paint}");
            session.redo().unwrap();
            assert_eq!(shown(&session, 0).bgra(), moved.bgra(), "{paint}");
            session.redo().unwrap();
            assert_eq!(shown(&session, 0).bgra(), turned.bgra(), "{paint}");
            assert_eq!(cut(&mut session, 0), kept, "{paint}");
        }
    });
}

/// 剪切里除了文字还有路径的、被剪的是内容组、图片、文字的，一起跟着走：挪完和直接把整段内容写在新位置画出来的一样。
#[test]
fn path_clips_and_groups_move_along() {
    with_lib(|lib| {
        for inner in [
            FILL,
            "q 5 0 0 5 0 0 cm /Fm0 Do Q",
            "q 200 0 0 200 0 0 cm /Im1 Do Q",
            "BT /F1 40 Tf 0 Tr 1 0 0 rg 30 30 Td (ab) Tj ET",
        ] {
            // 路径剪切套在字里面：被剪的对象的剪切是那行字加这个方框
            let page = |x: f32| {
                let cut = format!(
                    "q {} 10 40 180 re W n q 1 0 0 1 {x} 0 cm {inner} Q Q",
                    x + 30.0
                );
                word(x + 20.0, 20.0, &cut)
            };
            let mut session = open(lib, document(&[&page(0.0)]));
            let list = ids(&mut session, 0);
            let before = shown(&session, 0);
            session.transform(&list, shift(100.0, 0.0)).unwrap();
            let expected = open(lib, document(&[&page(100.0)]));
            assert_eq!(
                shown(&session, 0).bgra(),
                shown(&expected, 0).bgra(),
                "{inner}"
            );
            assert_eq!(cut(&mut session, 0), [(1, vec![0])]);
            assert_saved_as_shown(lib, &mut session);
            session.undo().unwrap();
            assert_eq!(shown(&session, 0).bgra(), before.bgra(), "{inner}");
        }
    });
}

/// 转过、缩放过再撤销、重做：剪切不丢。删掉一个被剪的对象以后再转、撤销、撤销删除，回来的那个也还剪着。
#[test]
fn undo_keeps_the_clip_after_turning_and_deleting() {
    with_lib(|lib| {
        let inside = format!("{RED} /Sh1 sh 0 0 1 rg 0 0 200 30 re f");
        let mut session = open(lib, document(&[&word(20.0, 20.0, &inside)]));
        let list = ids(&mut session, 0);
        let (text, red, shading, blue) = (list[0], list[1], list[2], list[3]);
        let before = (live(&session, 0), shown(&session, 0));
        let kept = vec![(1, vec![0]), (2, vec![0]), (3, vec![0])];
        assert_eq!(cut(&mut session, 0), kept);

        for matrix in [
            rotate(10.0, (60.0, 40.0)),
            Matrix::scale(1.1, 1.3),
            rotate(123.4, (50.0, 50.0)),
        ] {
            session
                .transform(&[text, red, shading, blue], matrix)
                .unwrap();
            let after = shown(&session, 0);
            assert_eq!(cut(&mut session, 0), kept);
            session.undo().unwrap();
            assert_eq!(live(&session, 0), before.0);
            assert_eq!(shown(&session, 0).bgra(), before.1.bgra());
            assert_eq!(cut(&mut session, 0), kept);
            session.redo().unwrap();
            assert_eq!(shown(&session, 0).bgra(), after.bgra());
            assert_eq!(cut(&mut session, 0), kept);
            session.undo().unwrap();
        }

        session.delete(&[blue]).unwrap();
        session
            .transform(&[text, red, shading], rotate(10.0, (60.0, 40.0)))
            .unwrap();
        assert_eq!(cut(&mut session, 0), [(1, vec![0]), (2, vec![0])]);
        session.undo().unwrap();
        session.undo().unwrap();
        assert_eq!(cut(&mut session, 0), kept);
        assert_eq!(shown(&session, 0).bgra(), before.1.bgra());
    });
}

// ---- 只动一部分：剪切留住或者拒绝 ----

#[test]
fn moving_or_deleting_the_text_without_what_it_cuts_is_refused() {
    with_lib(|lib| {
        let page = format!("{} 0.5 g 150 150 20 20 re f", two_words(RED, BLUE));
        let mut session = open(lib, document(&[&page]));
        let list = ids(&mut session, 0);
        let (lower, red, upper, blue, grey) = (list[0], list[1], list[2], list[3], list[4]);
        session.transform(&[grey], shift(1.0, 0.0)).unwrap();
        session.undo().unwrap();
        let before = state(&session);

        let down = shift(0.0, -10.0);
        for moved in [
            vec![upper],
            vec![upper, red],
            vec![upper, grey],
            vec![lower, red, upper],
        ] {
            assert_eq!(refusal(session.transform(&moved, down)), MOVE, "{moved:?}");
        }
        for label in [TransformLabel::Align, TransformLabel::Distribute] {
            assert_eq!(
                refusal(session.transform_each(
                    &[(vec![upper], down), (vec![blue], shift(0.0, -20.0))],
                    label,
                )),
                ARRANGED_APART,
                "矩阵不一样"
            );
        }
        assert_eq!(
            refusal(session.transform_each(
                &[(vec![upper], down), (vec![blue], shift(0.0, -20.0))],
                TransformLabel::Flip,
            )),
            MOVE
        );
        assert_eq!(refusal(session.delete(&[upper])), DELETE);
        assert_eq!(refusal(session.delete(&[lower, blue])), DELETE);
        assert_eq!(refusal(session.delete_with_seam_group(&[upper])), DELETE);
        assert_eq!(
            state(&session),
            before,
            "文档、画面、版本号、撤销记录都没变"
        );

        // 只动被剪的：剪切留在原地，对象在里面挪
        let kept = [(1, vec![0]), (3, vec![2])];
        session.transform(&[blue], shift(0.0, 10.0)).unwrap();
        assert_eq!(cut(&mut session, 0), kept);
        session.undo().unwrap();
        // 别的对象和被剪的一起动照样
        session.transform(&[grey, red], down).unwrap();
        assert_eq!(cut(&mut session, 0), kept);
        session.undo().unwrap();
        // 单位矩阵什么也没动
        session
            .transform_each(
                &[(vec![upper], Matrix::IDENTITY)],
                TransformLabel::Transform,
            )
            .unwrap();
        session.transform(&[upper], Matrix::IDENTITY).unwrap();
        assert_eq!(cut(&mut session, 0), kept);
        session.undo().unwrap();

        // 字和被它剪的一起删可以；被剪的先删掉，字就能单独动
        session.delete(&[upper, blue]).unwrap();
        assert_eq!(cut(&mut session, 0), [(1, vec![0])]);
        session.undo().unwrap();
        session.delete(&[blue]).unwrap();
        session.transform(&[upper], down).unwrap();
        session.undo().unwrap();
        session.undo().unwrap();
        assert_eq!(shown(&session, 0).bgra(), before.4);
        assert_eq!(cut(&mut session, 0), kept);
    });
}

/// 剪切套着剪切：删掉里外两行字中间那个只被外层剪着的对象，两行字挨到一起、写成一组，排在里层后面的对象就丢了
/// 外层的剪切，撤回；整行改字删掉它也一样。别的删法照常。
#[test]
fn removing_an_object_between_nested_words_is_undone() {
    with_lib(|lib| {
        let inner = format!("q BT /F1 40 Tf 7 Tr 30 30 Td (YY) Tj ET {BLUE} Q");
        let black = "0 g 0 0 10 200 re f";
        let mut session = open(
            lib,
            document(&[&word(20.0, 20.0, &format!("{RED} {inner} {black}"))]),
        );
        let list = ids(&mut session, 0);
        let (red, yy, blue) = (list[1], list[2], list[3]);
        let kept = [(1, vec![0]), (2, vec![0]), (3, vec![0, 2]), (4, vec![0])];
        assert_eq!(cut(&mut session, 0), kept);
        session.delete(&[blue]).unwrap();
        session.undo().unwrap();
        let before = state(&session);

        assert_eq!(refusal(session.delete(&[red])), DELETE_BREAKS);
        assert_eq!(
            refusal(session.delete_with_seam_group(&[red])),
            DELETE_BREAKS
        );
        assert_eq!(state(&session), before);
        assert_eq!(cut(&mut session, 0), kept);

        session.delete(&[red, yy, blue]).unwrap();
        assert_eq!(cut(&mut session, 0), [(1, vec![0])]);
        session.undo().unwrap();
        assert_eq!(cut(&mut session, 0), kept);

        // 整行改字删掉夹在两行字中间的那一段
        let line = "BT /F1 12 Tf 0 Tr 0 g 120 100 Td (ab ) Tj ET";
        let page = format!(
            "{} BT /F1 12 Tf 0 g 136.008 100 Td (cd) Tj ET",
            word(20.0, 20.0, &format!("{line} {inner} {black}"))
        );
        let mut session = open(lib, document(&[&page]));
        let last = *ids(&mut session, 0).last().unwrap();
        assert_eq!(session.text_line(last).unwrap().text, "ab cd");
        let before = state(&session);
        assert_eq!(
            refusal(session.set_text_scoped(last, "cd", TextScope::Line)),
            EDIT_BREAKS
        );
        assert_eq!(state(&session), before);
    });
}

// ---- 改字、改字体 ----

#[test]
fn rewriting_text_that_cuts_or_is_cut_is_refused() {
    with_lib(|lib| {
        let inside = format!("BT /F1 20 Tf 0 Tr 0 1 0 rg 20 40 Td (green) Tj ET {RED}");
        let page = format!(
            "{} BT /F1 12 Tf 0 g 120 180 Td (plain) Tj ET",
            word(20.0, 20.0, &inside)
        );
        let mut session = open(lib, document(&[&page]));
        let list = ids(&mut session, 0);
        let (text, green, plain) = (list[0], list[1], list[3]);
        session.set_text(plain, "other").unwrap();
        session.undo().unwrap();
        let before = state(&session);

        for (id, message) in [(text, EDIT_TEXT), (green, EDIT_CLIPPED)] {
            assert_eq!(refusal(session.set_text(id, "ab")), message);
            assert_eq!(
                refusal(session.set_text_scoped(id, "ab", TextScope::Line)),
                message
            );
            assert_eq!(
                refusal(session.set_text_font(id, None, Some(30.0))),
                message
            );
            assert_eq!(
                refusal(session.set_text_font(id, Some(&arial()), None)),
                message
            );
        }
        assert_eq!(state(&session), before);
        session.set_text(plain, "other").unwrap();
        assert_eq!(cut(&mut session, 0), [(1, vec![0]), (2, vec![0])]);
    });
}

/// 整行改字只看真要换掉、挪开的成员：剪切用的那一段不动就行。
#[test]
fn editing_a_line_only_minds_the_members_it_rewrites() {
    with_lib(|lib| {
        let page = format!(
            "q BT /F1 20 Tf 4 Tr 20 100 Td (cd) Tj ET {FILL} Q BT /F1 20 Tf 0 g 49 100 Td (ab) Tj ET"
        );
        let mut session = open(lib, document(&[&page]));
        let last = ids(&mut session, 0)[2];
        assert_eq!(session.text_line(last).unwrap().text, "cd ab");
        assert_eq!(
            refusal(session.set_text_scoped(last, "ce ab", TextScope::Line)),
            EDIT_TEXT
        );
        session
            .set_text_scoped(last, "cd abab", TextScope::Line)
            .unwrap();
        assert_eq!(cut(&mut session, 0), [(1, vec![0])]);
    });
}

// ---- 调层级 ----

#[test]
fn reordering_that_would_break_a_clip_is_undone() {
    with_lib(|lib| {
        let page = format!(
            "{} 0.5 g 150 150 20 20 re f BT /F1 10 Tf 0 g 150 100 Td (ab) Tj ET",
            two_words(RED, BLUE)
        );
        let mut session = open(lib, document(&[&page]));
        let list = ids(&mut session, 0);
        let (lower, red, upper, blue, grey, plain) =
            (list[0], list[1], list[2], list[3], list[4], list[5]);
        session.reorder(&[grey], ZOrder::Back).unwrap();
        session.undo().unwrap();
        let before = state(&session);

        for (moved, op) in [
            (upper, ZOrder::Front),
            (lower, ZOrder::Forward),
            (blue, ZOrder::Back),
            (red, ZOrder::Front),
            (grey, ZOrder::Index(3)),
            (plain, ZOrder::Index(1)),
        ] {
            assert_eq!(refusal(session.reorder(&[moved], op)), REORDER, "{op:?}");
        }
        assert_eq!(state(&session), before);

        // 不拆开字和它剪的，怎么挪都行
        for (moved, op) in [
            (vec![grey], ZOrder::Back),
            (vec![lower, red], ZOrder::Front),
            (vec![plain], ZOrder::Index(0)),
        ] {
            session.reorder(&moved, op).unwrap();
            let layout = session.clip_layout(0).unwrap().unwrap();
            assert_eq!(layout[&red], [[Some(lower)]], "{op:?}");
            assert_eq!(layout[&blue], [[Some(upper)]], "{op:?}");
        }
        assert_saved_as_shown(lib, &mut session);
    });
}

// ---- 别的命令 ----

/// 只改颜色、不透明度、线型，复制整组，加东西，不丢剪切。
#[test]
fn commands_that_keep_the_clip_still_work() {
    with_lib(|lib| {
        let inside = format!("BT /F1 20 Tf 0 Tr 0 1 0 rg 20 40 Td (green) Tj ET {RED}");
        let mut session = open(lib, document(&[&word(20.0, 20.0, &inside)]));
        let list = ids(&mut session, 0);
        let (text, green, red) = (list[0], list[1], list[2]);
        let kept = [(1, vec![0]), (2, vec![0])];

        session
            .set_fill_rgb(&[text, green, red], 0, 0, 255)
            .unwrap();
        session.set_fill_paint(&[green], cmyk()).unwrap();
        session.set_opacity(&[red], 0.5).unwrap();
        for style in [
            PathStyle::Stroke(Paint::Rgb([0, 0, 0])),
            PathStyle::LineWidth(3.0),
            PathStyle::Dash(LineDash::Dashed),
        ] {
            session.set_path_style(&[red], style).unwrap();
        }
        assert_eq!(cut(&mut session, 0), kept);
        assert_saved_as_shown(lib, &mut session);

        // 复制整组，两份各剪各的
        session
            .duplicate(&[text, green, red], (5.0, 100.0))
            .unwrap();
        let both = [(1, vec![0]), (2, vec![0]), (4, vec![3]), (5, vec![3])];
        assert_eq!(cut(&mut session, 0), both);
        let shape = ShapeSpec {
            kind: ShapeKind::Rect,
            from: (150.0, 10.0),
            to: (180.0, 30.0),
            radius: 0.0,
            fill: Some(Paint::Rgb([0, 0, 0])),
            stroke: None,
            line_width: 1.0,
            dash: LineDash::Solid,
            opacity: 1.0,
        };
        session.insert_shape(0, &shape).unwrap();
        let layer = OcrLayer {
            engine: "test".to_owned(),
            lang: "en".to_owned(),
            lines: vec![OcrLayerLine {
                text: "word".to_owned(),
                quad: [(10.0, 10.0), (60.0, 10.0), (60.0, 30.0), (10.0, 30.0)],
                chars: Vec::new(),
            }],
        };
        session.set_ocr_layer(0, &layer).unwrap();
        session.rotate_pages(&[0], 1).unwrap();
        assert_eq!(cut(&mut session, 0), both);
        assert_saved_as_shown(lib, &mut session);
    });
}

/// 原来就核对外观的命令，丢剪切时照样整条撤回。
#[test]
fn commands_that_compare_looks_already_refuse() {
    with_lib(|lib| {
        let inside = format!("{RED} q 200 0 0 200 0 0 cm /Im1 Do Q q 5 0 0 5 0 0 cm /Fm0 Do Q");
        let page = format!("{} 0.5 g 150 150 20 20 re f", word(20.0, 20.0, &inside));
        let mut session = open(lib, document(&[&page]));
        let list = ids(&mut session, 0);
        let (text, red, picture, group, grey) = (list[0], list[1], list[2], list[3], list[4]);
        session.transform(&[grey], shift(1.0, 0.0)).unwrap();
        session.undo().unwrap();
        let before = state(&session);

        assert!(session.set_fill_paint(&[red], cmyk()).is_err());
        assert!(session.set_clip(&[red], None).is_err());
        assert!(session.set_clip(&[red], Some(grey)).is_err());
        assert!(session.set_clip(&[text], Some(grey)).is_err());
        assert!(session.explode_form(group).is_err());
        assert!(
            session
                .crop_image(picture, Some([0.1, 0.1, 0.9, 0.9]))
                .is_err()
        );
        assert!(
            session
                .replace_image(picture, png([0, 0, 255, 255]))
                .is_err()
        );
        assert!(session.duplicate(&[red], (5.0, 5.0)).is_err());
        // 剪切（界面是复制再删除）也就停在复制这一步
        assert!(session.copy(&[red]).is_err());
        assert!(session.group(&[text, grey]).is_err());
        assert!(session.set_meta(&[text], Some("字"), None).is_err());
        assert!(session.set_meta(&[text], None, Some(true)).is_err());
        assert_eq!(state(&session), before);
    });
}

/// 没被文字剪着的图片照样能裁、能换，页上的文字剪切不受影响。
#[test]
fn pictures_not_cut_by_text_can_still_be_cropped_and_replaced() {
    with_lib(|lib| {
        let page = format!("{} q 60 0 0 60 120 120 cm /Im1 Do Q", word(20.0, 20.0, RED));
        let mut session = open(lib, document(&[&page]));
        let picture = ids(&mut session, 0)[2];
        session
            .crop_image(picture, Some([0.0, 0.0, 0.5, 1.0]))
            .unwrap();
        session
            .replace_image(picture, png([0, 0, 255, 255]))
            .unwrap();
        assert_eq!(cut(&mut session, 0), [(1, vec![0])]);
        assert_saved_as_shown(lib, &mut session);
    });
}

/// 被文字剪着的组件重新生成带不过剪切：改参数拒绝，序号变了也不动它。
#[test]
fn a_component_cut_by_text_is_not_rebuilt() {
    with_lib(|lib| {
        let bars = "/MagComponent <</content(NO-{n})/size(36)/type(code128)>> BDC 0 g \
                    20 20 m 25 20 l 25 60 l 20 60 l h 30 20 m 35 20 l 35 60 l 30 60 l h f EMC";
        let mut session = open(lib, document(&[&word(20.0, 20.0, bars)]));
        let code = ids(&mut session, 0)[1];
        let mut spec = session.component(code).unwrap();
        assert_eq!(spec.kind, ComponentKind::Code128);
        assert!(spec.uses_placeholders());
        spec.content = "ABC".to_owned();
        assert_eq!(refusal(session.update_component(code, &spec)), REBUILD);

        let serial = ComponentSpec {
            kind: ComponentKind::Serial,
            content: ComponentKind::Serial.default_content(),
            size: ComponentKind::Serial.default_size(),
            ec_level: None,
            color: None,
            border: None,
            date_format: None,
            checkbox: None,
            extra: Default::default(),
        };
        assert_eq!(pixel(&shown(&session, 0), 22, 22), [0, 0, 0, 255]);
        session.place_component(0, &serial, (100.0, 190.0)).unwrap();
        assert_eq!(cut(&mut session, 0), [(1, vec![0])]);
        assert_eq!(pixel(&shown(&session, 0), 22, 22), [0, 0, 0, 255]);
        assert_eq!(session.component(code).unwrap().content, "NO-{n}");
    });
}

/// 页面上没有当剪切用的文字时不解析内容流：解释不了的页也查不出什么。有的时候，解释不了的页看不出谁剪着谁，删除
/// 照常不拦。
#[test]
fn pages_without_clip_text_are_not_parsed() {
    with_lib(|lib| {
        let page = "BT /F1 20 Tf 20 20 Td (XX) Tj ET q 20 120 60 60 re W n /Sh1 sh Q \
                    BI /W 1 /H 1 /CS /G /BPC 8 /F /DCT ID x EI";
        let mut session = open(lib, document(&[page]));
        assert!(session.parse_page(0).unwrap().is_none());
        assert_eq!(session.clip_layout(0).unwrap(), Some(Default::default()));
        let list = ids(&mut session, 0);
        session.ensure_deletion_keeps_clips(&list).unwrap();

        let cut = format!("q BT /F1 60 Tf 7 Tr 20 20 Td (XX) Tj ET Q {page}");
        let mut session = open(lib, document(&[&cut]));
        assert_eq!(session.clip_layout(0).unwrap(), None);
        let list = ids(&mut session, 0);
        session.ensure_deletion_keeps_clips(&list[..1]).unwrap();
    });
}
