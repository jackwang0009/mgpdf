//! `page.deskew`：转的是扫描图和看不见的文字，后来放的组件、图片、看得见的字不动；几条图拼的、图包在内容组里的、
//! 带文字层的；撤销逐像素回到原样，重做、存盘重开画面一样；几页一起要么全做要么全不做；参数和不是扫描页的拒绝。

use pdfium_sys::{Bitmap, Matrix, PageGeometry, Rect, RenderOptions};

use super::{Part, rotation_about};
use crate::compare::{Thresholds, compare};
use crate::component::{ComponentKind, ComponentSpec};
use crate::edit::transforms::tests::{ids, labels, live, open, shown, with_lib};
use crate::edit::{EditError, ObjectId, Session};
use crate::image_component::{ImageAsset, ImageKind};
use crate::ocr_layer::{OcrLayer, OcrLayerLine};

/// 按先后编号（从 1 起）拼成一份文件，第一个是目录。
fn assemble(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).into_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).into_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").into_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .into_bytes(),
    );
    out
}

fn stream(dict: &str, data: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

/// 页面 200×200，资源：字体 F1、四色小图 Im1、整页铺着 Im1 的内容组 Fm2。`shared` 为真时几页共用第一页的内容流
/// （只能添加内容）。
fn scan_pdf(pages: &[&str], shared: bool) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
        stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /ASCIIHexDecode",
            "d0d0d0404040808080f0f0f0>",
        ),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 200 200] \
             /Resources << /XObject << /Im1 4 0 R >> >>",
            "q 180 0 0 180 10 10 cm /Im1 Do Q",
        ),
    ];
    let resources = "<< /Font << /F1 3 0 R >> /XObject << /Im1 4 0 R /Fm2 5 0 R >> >>".to_owned();
    let mut kids = Vec::new();
    let mut first_content = 0;
    for data in pages {
        let page = objects.len() + 1;
        kids.push(format!("{page} 0 R"));
        let content = if shared && first_content > 0 {
            first_content
        } else {
            page + 1
        };
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources {resources} \
             /Contents {content} 0 R >>"
        ));
        if content == page + 1 {
            objects.push(stream("", data));
            first_content = content;
        }
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        kids.len()
    );
    assemble(&objects)
}

/// 整页一张图，上面一个看得见的字、一行看不见的字。
const SCAN: &str = "q 200 0 0 200 0 0 cm /Im1 Do Q \
     BT /F1 12 Tf 3 Tr 30 100 Td (hidden words) Tj ET \
     BT /F1 12 Tf 0 Tr 1 0 0 rg 20 20 Td (Visible) Tj ET";
/// 三条横条拼起来盖住九成。
const STRIPS: &str = "q 200 0 0 60 0 10 cm /Im1 Do Q q 200 0 0 60 0 70 cm /Im1 Do Q \
     q 200 0 0 60 0 130 cm /Im1 Do Q";
/// 图包在内容组里。
const IN_FORM: &str = "q /Fm2 Do Q";
/// 只有字，不是扫描页。
const WORDS: &str = "BT /F1 12 Tf 20 100 Td (Just text) Tj ET";

/// 绕 200×200 页面的中心顺时针转 `degrees` 度以后 `before` 应该成为的矩阵。
fn turned(before: Matrix, degrees: f32) -> Matrix {
    crate::scan_page::concat(rotation_about((100.0, 100.0), degrees), before)
}

fn matrices(session: &Session<'_>, page: usize) -> Vec<Matrix> {
    live(session, page)
        .into_iter()
        .map(|(m, _)| m.expect("矩阵"))
        .collect()
}

fn assert_close(a: Matrix, b: Matrix, what: &str) {
    let pairs = [
        (a.a, b.a),
        (a.b, b.b),
        (a.c, b.c),
        (a.d, b.d),
        (a.e, b.e),
        (a.f, b.f),
    ];
    assert!(
        pairs.iter().all(|(x, y)| (x - y).abs() < 1e-2),
        "{what}：{a:?} 应为 {b:?}"
    );
}

fn same(a: &Bitmap, b: &Bitmap) -> bool {
    a.width() == b.width() && a.height() == b.height() && a.bgra() == b.bgra()
}

/// 存盘重开后第 `page` 页的画面。
fn reopened(session: &Session<'_>, page: usize) -> Bitmap {
    let saved = session.save_full().unwrap();
    let document = pdfium_sys::Document::load_shared(session.lib, saved.bytes, None).unwrap();
    let page = document.load_page(page).unwrap();
    page.render(RenderOptions::dpi(144.0)).unwrap()
}

fn argument(result: Result<crate::edit::Change, EditError>) -> String {
    match result {
        Err(EditError::Argument(reason)) => reason,
        other => panic!("应该是参数错误：{other:?}"),
    }
}

/// 纠偏 `pages`，撤销逐像素回到原样、重做一样、存盘重开一样。返回纠偏后这几页的画面。
fn deskew_and_check(session: &mut Session<'_>, pages: &[(usize, f32)]) -> Vec<Bitmap> {
    let before: Vec<Bitmap> = pages.iter().map(|&(p, _)| shown(session, p)).collect();
    let version = session.version();
    let change = session.deskew_pages(pages).unwrap();
    assert_eq!(change.version, version + 1);
    assert_eq!(labels(session).last().map(String::as_str), Some("纠偏"));
    let after: Vec<Bitmap> = pages.iter().map(|&(p, _)| shown(session, p)).collect();
    for (i, &(p, angle)) in pages.iter().enumerate() {
        assert!(
            !same(&before[i], &after[i]),
            "第 {p} 页画面没变（转 {angle}°）"
        );
    }
    session.undo().unwrap();
    for (i, &(p, _)) in pages.iter().enumerate() {
        assert!(
            same(&shown(session, p), &before[i]),
            "第 {p} 页撤销以后和原来不一样"
        );
    }
    session.redo().unwrap();
    for (i, &(p, _)) in pages.iter().enumerate() {
        assert!(
            same(&shown(session, p), &after[i]),
            "第 {p} 页重做以后不一样"
        );
        let limits = Thresholds::default();
        let saved = compare(&reopened(session, p), &after[i], &limits);
        assert!(
            saved.passes(&limits),
            "第 {p} 页存盘重开不一样：{}",
            saved.diff_ratio()
        );
    }
    after
}

#[test]
fn the_scan_and_hidden_text_turn_and_visible_text_stays() {
    with_lib(|lib| {
        let mut session = open(lib, scan_pdf(&[SCAN], false));
        let before = matrices(&session, 0);
        deskew_and_check(&mut session, &[(0, 3.0)]);
        let after = matrices(&session, 0);
        assert_close(after[0], turned(before[0], 3.0), "扫描图");
        assert_close(after[1], turned(before[1], 3.0), "看不见的字");
        assert_eq!(after[2], before[2], "看得见的字不动");
    });
}

#[test]
fn strips_and_pictures_inside_forms_turn_together() {
    with_lib(|lib| {
        let mut session = open(lib, scan_pdf(&[STRIPS, IN_FORM], false));
        let strips = matrices(&session, 0);
        let form = matrices(&session, 1);
        // 两页一起是一步
        deskew_and_check(&mut session, &[(0, -2.0), (1, 5.5)]);
        assert_eq!(labels(&session), ["纠偏"]);
        for (after, before) in matrices(&session, 0).into_iter().zip(strips) {
            assert_close(after, turned(before, -2.0), "横条");
        }
        assert_close(matrices(&session, 1)[0], turned(form[0], 5.5), "内容组");
    });
}

fn barcode() -> ComponentSpec {
    ComponentSpec {
        kind: ComponentKind::Code128,
        content: "DESKEW-1".to_owned(),
        size: 30.0,
        ec_level: None,
        color: None,
        border: None,
        date_format: None,
        checkbox: None,
        extra: Default::default(),
    }
}

/// 一张 8×8 的纯色图片。
fn picture() -> ImageAsset {
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &[30, 90, 200, 255].repeat(64),
            8,
            8,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    ImageAsset::decode("图.png", png).unwrap()
}

use image::ImageEncoder;

#[test]
fn things_added_later_stay_and_locked_scans_turn() {
    with_lib(|lib| {
        let mut session = open(lib, scan_pdf(&[SCAN], false));
        let scan = ids(&mut session, 0)[0];
        session.set_meta(&[scan], None, Some(true)).unwrap();
        let (code, _) = session
            .place_component(0, &barcode(), (20.0, 90.0))
            .unwrap();
        let (stamp, _) = session
            .place_image(0, ImageKind::Image, picture(), (120.0, 60.0))
            .unwrap();
        let line = OcrLayerLine {
            text: "扫描件上的字".to_owned(),
            quad: [(20.0, 50.0), (120.0, 50.0), (120.0, 62.0), (20.0, 62.0)],
            chars: Vec::new(),
        };
        let layer = OcrLayer {
            engine: "test".to_owned(),
            lang: "ch".to_owned(),
            lines: vec![line],
        };
        let (text_layer, _) = session.set_ocr_layer(0, &layer).unwrap();
        let all = ids(&mut session, 0);
        let before = matrices(&session, 0);
        deskew_and_check(&mut session, &[(0, 4.0)]);
        let after = matrices(&session, 0);
        let moved = |id: ObjectId| {
            let z = all.iter().position(|&x| x == id).unwrap();
            (before[z], after[z])
        };
        // 锁定的扫描图、这次写的识别文字层跟着转
        let (was, is) = moved(scan);
        assert_close(is, turned(was, 4.0), "锁定的扫描图");
        let (was, is) = moved(text_layer);
        assert_close(is, turned(was, 4.0), "识别文字层");
        // 后放的条码组件、图片不动
        for id in [code, stamp] {
            let (was, is) = moved(id);
            assert_eq!(is, was, "后来放的不动");
        }
    });
}

/// 带每个字位置的识别文字层跟着扫描图转：转完每个字还在它原来那个字上，文字一字不差。
#[test]
fn a_text_layer_with_character_positions_turns_with_the_scan() {
    with_lib(|lib| {
        let mut session = open(lib, scan_pdf(&[SCAN], false));
        let text = "DESKEW POSITIONS 2026";
        let n = text.chars().count();
        let line = OcrLayerLine {
            text: text.to_owned(),
            quad: [(20.0, 50.0), (170.0, 50.0), (170.0, 62.0), (20.0, 62.0)],
            chars: (0..n)
                .map(|i| [i as f32 / n as f32, (i + 1) as f32 / n as f32])
                .collect(),
        };
        let layer = OcrLayer {
            engine: "test".to_owned(),
            lang: "en".to_owned(),
            lines: vec![line],
        };
        session.set_ocr_layer(0, &layer).unwrap();
        // 存盘重开后这一行每个字的字框中心
        let centers = |session: &Session<'_>| {
            let saved = session.save_full().unwrap();
            let document =
                pdfium_sys::Document::load_shared(session.lib, saved.bytes, None).unwrap();
            let page = document.load_page(0).unwrap();
            let chars = page.text().unwrap();
            let hits = chars.find_all(text, true);
            assert_eq!(hits.len(), 1, "取出来的字和原文一样");
            (hits[0].0..hits[0].0 + hits[0].1)
                .map(|i| {
                    let b = chars.loose_char_box(i).unwrap();
                    ((b.left + b.right) * 0.5, (b.bottom + b.top) * 0.5)
                })
                .collect::<Vec<_>>()
        };
        let before = centers(&session);
        session.deskew_pages(&[(0, 4.0)]).unwrap();
        let after = centers(&session);
        assert_eq!(before.len(), after.len());
        let turn = rotation_about((100.0, 100.0), 4.0);
        for (i, (&(x, y), &(u, v))) in before.iter().zip(&after).enumerate() {
            let (p, q) = turn.apply(x, y);
            assert!(
                (u - p).hypot(v - q) < 0.1,
                "第 {i} 个字应在 ({p}, {q})，在 ({u}, {v})"
            );
        }
    });
}

#[test]
fn pages_that_are_not_scans_are_refused_and_nothing_turns() {
    with_lib(|lib| {
        let mut session = open(lib, scan_pdf(&[SCAN, WORDS], false));
        let before = shown(&session, 0);
        let reason = argument(session.deskew_pages(&[(0, 2.0), (1, 2.0)]));
        assert_eq!(reason, "第 2 页不是扫描页，不能纠偏");
        assert!(same(&shown(&session, 0), &before), "第 1 页也不转");
        assert_eq!(session.version(), 0);
        // 说的是显示出来的第几页
        session.move_pages(&[1], 0).unwrap();
        let reason = argument(session.deskew_pages(&[(1, 2.0)]));
        assert_eq!(reason, "第 1 页不是扫描页，不能纠偏");
        // 图只盖住一小块的不算扫描页
        let mut small = open(lib, scan_pdf(&["q 100 0 0 100 0 0 cm /Im1 Do Q"], false));
        assert!(argument(small.deskew_pages(&[(0, 1.0)])).contains("不是扫描页"));
    });
}

#[test]
fn pages_that_can_only_be_added_to_are_refused() {
    with_lib(|lib| {
        let mut session = open(lib, scan_pdf(&["q 200 0 0 200 0 0 cm /Im1 Do Q", ""], true));
        let result = session.deskew_pages(&[(0, 2.0)]);
        assert!(
            matches!(result, Err(EditError::PageNotEditable { page: 0, .. })),
            "{result:?}"
        );
        assert_eq!(session.version(), 0);
    });
}

#[test]
fn bad_angles_and_pages_are_refused() {
    with_lib(|lib| {
        let mut session = open(lib, scan_pdf(&[SCAN], false));
        assert_eq!(argument(session.deskew_pages(&[])), "pages 不能是空的");
        for angle in [0.0, 15.01, -15.01, f32::NAN, f32::INFINITY] {
            assert_eq!(
                argument(session.deskew_pages(&[(0, angle)])),
                "angle 要在 -15 到 15 度之间，不能是 0",
                "{angle}"
            );
        }
        assert_eq!(
            argument(session.deskew_pages(&[(0, 1.0), (0, 2.0)])),
            "同一页不能写两次"
        );
        assert_eq!(session.version(), 0);
        // 两头的角度可以
        session.deskew_pages(&[(0, 15.0)]).unwrap();
        session.deskew_pages(&[(0, -15.0)]).unwrap();
    });
}

#[test]
fn a_positive_angle_turns_clockwise_as_shown_on_every_rotation() {
    // 显示出来的页面正上方的点，顺时针转以后往右走
    let bounds = Rect {
        left: 0.0,
        bottom: 0.0,
        right: 200.0,
        top: 300.0,
    };
    for rotation in 0..4 {
        let (width, height) = if rotation % 2 == 0 {
            (200.0, 300.0)
        } else {
            (300.0, 200.0)
        };
        let geometry = PageGeometry {
            index: 0,
            width,
            height,
            rotation,
            bounds: Some(bounds),
        };
        let display = geometry.display_matrix().unwrap();
        let back = display.inverse().unwrap();
        let top = back.apply(width / 2.0, 0.0);
        let turned = rotation_about((100.0, 150.0), 10.0).apply(top.0, top.1);
        let (x, y) = display.apply(turned.0, turned.1);
        assert!(
            x > width / 2.0 + 1.0 && y > 0.0,
            "/Rotate {}：({x}, {y})",
            rotation * 90
        );
    }
}

#[test]
fn invisible_text_and_the_text_layer_are_told_from_visible_content() {
    with_lib(|lib| {
        let session = open(lib, scan_pdf(&[SCAN], false));
        let page = session.doc.page(0).unwrap();
        let page_box = page.bounding_box().unwrap();
        let parts: Vec<Part> = page
            .objects()
            .map(|object| super::part_of(&object, page_box))
            .collect();
        assert_eq!(
            parts,
            [Part::Picture(40000.0), Part::HiddenText, Part::Other]
        );
    });
}
