//! 设为不打印的对象（方案 10.6，《接口协议》`edit.setMeta` 的 `noPrint`）：画面不变、打印时不出来；保存重开、恢复打印、
//! 复制粘贴、编组、改字、拆开、解散、批量生成、拆分以后照旧；组件不被当成别的软件改过。写出文件的每条路在引擎进程的
//! 测试里另有一遍。

use std::sync::Arc;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use magpdf_content::PdfDocument;
use magpdf_content::content::Content;
use magpdf_content::pdf::object::PdfObject;
use magpdf_content::pdf::pages::walk_pages;
use magpdf_ipc::messages::{LineDash, ShapeKind};
use pdfium_sys::{Bitmap, Document, Library, Matrix, RenderFlags, RenderOptions};

use crate::batch::{self, SerialBatch};
use crate::component::{ComponentKind, ComponentSpec, OwnedValue};
use crate::edit::{
    EditError, ObjectId, ObjectSummary, Paint, PathStyle, Session, ShapeSpec, TextScope, ZOrder,
};
use crate::image_component::{ImageAsset, ImageKind};
use crate::overlay::{self, Base, BaseCut};
use crate::split::{self, Grid, Margins};

fn with_lib(f: impl FnOnce(&Library)) {
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().expect("PDFium");
    f(&lib);
}

// ---- 样本 ----

fn stream(dict: &str, data: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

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

/// 每页 200×200。资源里有字体 F1、内容组 Fm0（一个红方块）。
fn document(pages: &[&str]) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 40 40]",
            "1 0 0 rg 0 0 40 40 re f",
        ),
    ];
    let resources = "<< /Font << /F1 3 0 R >> /XObject << /Fm0 4 0 R >> >>";
    let mut kids = Vec::new();
    for content in pages {
        let page = objects.len() + 1;
        kids.push(format!("{page} 0 R"));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources {resources} \
             /Contents {} 0 R >>",
            page + 1
        ));
        objects.push(stream("", content));
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        kids.len()
    );
    assemble(&objects)
}

/// 一张纯色的图。
fn picture([r, g, b]: [u8; 3]) -> ImageAsset {
    let mut rgba = Vec::new();
    for _ in 0..16 * 16 {
        rgba.extend([r, g, b, 255]);
    }
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(&rgba, 16, 16, ExtendedColorType::Rgba8)
        .unwrap();
    ImageAsset::decode("图.png", out).unwrap()
}

/// 红方块、蓝方块、一行品红的字。
const THREE: &str = "q 1 0 0 rg 10 150 30 30 re f Q q 0 0 1 rg 90 150 30 30 re f Q \
                     BT /F1 24 Tf 0.8 0 0.8 rg 10 80 Td (MARK) Tj ET";

// ---- 小工具 ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ink {
    Red,
    Green,
    Blue,
    Magenta,
    Black,
}

fn ink([b, g, r, _]: [u8; 4]) -> Option<Ink> {
    let (high, low) = (|v: u8| v > 180, |v: u8| v < 90);
    match (r, g, b) {
        _ if low(r) && low(g) && low(b) && r.max(g).max(b) < 70 => Some(Ink::Black),
        _ if high(r) && low(g) && low(b) => Some(Ink::Red),
        _ if high(r) && low(g) && high(b) => Some(Ink::Magenta),
        _ if low(r) && low(g) && high(b) => Some(Ink::Blue),
        _ if low(r) && g > 90 && low(b) => Some(Ink::Green),
        _ => None,
    }
}

/// 画面上出现过哪几种颜色（几个像素以上才算，抗锯齿的边不算）。
fn inks(bitmap: &Bitmap) -> Vec<Ink> {
    let mut count = std::collections::BTreeMap::new();
    for y in 0..bitmap.height() {
        for x in 0..bitmap.width() {
            if let Some(ink) = ink(bitmap.pixel(x, y)) {
                *count.entry(ink).or_insert(0) += 1;
            }
        }
    }
    count
        .into_iter()
        .filter(|&(_, n)| n > 4)
        .map(|(ink, _)| ink)
        .collect()
}

fn render(lib: &Library, bytes: &[u8], page: usize, flags: RenderFlags) -> Bitmap {
    let doc = Document::load_bytes(lib, bytes.to_vec(), None).unwrap();
    let page = doc.load_page(page).unwrap();
    page.render(RenderOptions {
        flags,
        ..RenderOptions::dpi(144.0)
    })
    .unwrap()
}

/// 打印时画出来的颜色。
fn printed(lib: &Library, bytes: &[u8], page: usize) -> Vec<Ink> {
    inks(&render(lib, bytes, page, RenderFlags::PRINTING))
}

/// 屏幕上画出来的颜色。
fn shown(lib: &Library, bytes: &[u8], page: usize) -> Vec<Ink> {
    inks(&render(lib, bytes, page, RenderFlags::NONE))
}

fn open(lib: &Library, bytes: Vec<u8>) -> Session<'_> {
    Session::from_document(lib, Document::load_bytes(lib, bytes, None).unwrap())
}

fn objects(session: &mut Session<'_>, page: usize) -> Vec<ObjectSummary> {
    session.objects(page).unwrap()
}

fn ids(session: &mut Session<'_>, page: usize) -> Vec<ObjectId> {
    objects(session, page).iter().map(|o| o.id).collect()
}

fn flags(session: &mut Session<'_>, page: usize) -> Vec<bool> {
    objects(session, page).iter().map(|o| o.no_print).collect()
}

fn hide(session: &mut Session<'_>, ids: &[ObjectId]) {
    session
        .set_meta_with_print(ids, None, None, Some(true))
        .unwrap();
}

fn last_label(session: &Session<'_>) -> String {
    let history = session.history();
    history.entries[history.applied - 1].label.clone()
}

fn saved(session: &Session<'_>) -> Vec<u8> {
    session.save_full().unwrap().bytes.to_vec()
}

/// 第 `page` 页的内容流（接在一起）。
fn content(bytes: &[u8], page: usize) -> String {
    let pdf = PdfDocument::load(bytes.to_vec()).unwrap();
    let info = walk_pages(&pdf).swap_remove(page).unwrap();
    String::from_utf8_lossy(&Content::read(&pdf, &info.contents).data).into_owned()
}

/// 登记在目录里的可选内容组个数。
fn groups(bytes: &[u8]) -> usize {
    let pdf = PdfDocument::load(bytes.to_vec()).unwrap();
    let catalog = pdf.root().unwrap();
    let Some(properties) = pdf.resolve(catalog.get(b"OCProperties")) else {
        return 0;
    };
    let properties = properties.as_dict().cloned().unwrap();
    match pdf.resolve(properties.get(b"OCGs")) {
        Some(PdfObject::Array(groups)) => groups.len(),
        _ => 0,
    }
}

fn wraps(bytes: &[u8], page: usize) -> usize {
    content(bytes, page)
        .matches("/OC /MagPDFNoPrint BDC")
        .count()
}

fn component(kind: ComponentKind, content: &str, color: Option<&str>) -> ComponentSpec {
    ComponentSpec {
        kind,
        content: content.to_owned(),
        size: kind.default_size(),
        ec_level: None,
        color: color.map(str::to_owned),
        border: None,
        date_format: None,
        checkbox: None,
        extra: Default::default(),
    }
}

/// 品红。
const MAGENTA: Option<&str> = Some("#CC00CC");

// ---- 设、恢复、撤销 ----

#[test]
fn marked_objects_stay_on_screen_but_are_left_off_printed_files() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[THREE]));
        let o = ids(&mut session, 0);
        let start = session.version();
        hide(&mut session, &[o[0], o[2]]);
        assert_eq!(last_label(&session), "设为不打印");
        assert_eq!(flags(&mut session, 0), [true, false, true]);
        assert!(objects(&mut session, 0).iter().all(|o| o.layer.is_none()));
        let version = session.version();
        assert_eq!(version, start + 1);
        // 同一个值什么也不做
        hide(&mut session, &[o[0]]);
        assert_eq!(session.version(), version);

        let full = saved(&session);
        let appended = session.save_incremental().unwrap().bytes.to_vec();
        for bytes in [full, appended] {
            assert_eq!(printed(lib, &bytes, 0), [Ink::Blue]);
            assert_eq!(shown(lib, &bytes, 0), [Ink::Red, Ink::Blue, Ink::Magenta]);
            assert_eq!(groups(&bytes), 1);
            assert_eq!(wraps(&bytes, 0), 2, "{}", content(&bytes, 0));

            // 重开以后认得出，再存一次不会套两层
            let mut again = open(lib, bytes);
            assert_eq!(flags(&mut again, 0), [true, false, true]);
            assert!(objects(&mut again, 0).iter().all(|o| o.layer.is_none()));
            let twice = saved(&again);
            assert_eq!(wraps(&twice, 0), 2, "{}", content(&twice, 0));
            // 已经套好、登记好的，不再追加增量更新
            assert_eq!(
                String::from_utf8_lossy(&twice).matches("startxref").count(),
                1
            );
            assert_eq!(groups(&twice), 1);
            assert_eq!(printed(lib, &twice, 0), [Ink::Blue]);

            // 恢复打印：不留组、不留标记
            let back = ids(&mut again, 0);
            again
                .set_meta_with_print(&[back[0], back[2]], None, None, Some(false))
                .unwrap();
            assert_eq!(last_label(&again), "恢复打印");
            assert_eq!(flags(&mut again, 0), [false; 3]);
            let cleared = saved(&again);
            assert_eq!(
                printed(lib, &cleared, 0),
                [Ink::Red, Ink::Blue, Ink::Magenta]
            );
            let text = String::from_utf8_lossy(&cleared);
            assert!(!text.contains("MagPDFNoPrint"));
            assert!(!text.contains("OCProperties"));
            assert!(!content(&cleared, 0).contains("NoPrint"));
        }

        session.undo().unwrap();
        assert_eq!(flags(&mut session, 0), [false; 3]);
        assert_eq!(
            printed(lib, &saved(&session), 0),
            [Ink::Red, Ink::Blue, Ink::Magenta]
        );
        session.redo().unwrap();
        assert_eq!(flags(&mut session, 0), [true, false, true]);
        assert_eq!(printed(lib, &saved(&session), 0), [Ink::Blue]);
    });
}

#[test]
fn incremental_saves_one_after_another_keep_a_single_group() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[THREE, "q 0 0.5 0 rg 10 10 50 50 re f Q"]));
        let first = ids(&mut session, 0);
        hide(&mut session, &first[..1]);
        let one = session.save_incremental().unwrap();
        session.mark_saved(&one);
        let second = ids(&mut session, 1);
        hide(&mut session, &second);
        let two = session.save_incremental().unwrap();
        session.mark_saved(&two);
        // 又加一个对象再存：PDFium 给它的号可能和上次追加的组撞上
        session
            .place_component(
                1,
                &component(ComponentKind::Text, "X", MAGENTA),
                (60.0, 100.0),
            )
            .unwrap();
        let three = session.save_incremental().unwrap();
        for bytes in [&one.bytes, &two.bytes, &three.bytes] {
            assert_eq!(groups(bytes), 1);
            assert_eq!(wraps(bytes, 0), 1);
        }
        assert_eq!(printed(lib, &two.bytes, 0), [Ink::Blue, Ink::Magenta]);
        assert_eq!(printed(lib, &two.bytes, 1), []);
        assert_eq!(printed(lib, &three.bytes, 1), [Ink::Magenta]);
        assert_eq!(shown(lib, &three.bytes, 1), [Ink::Green, Ink::Magenta]);
        let mut again = open(lib, three.bytes.to_vec());
        assert_eq!(flags(&mut again, 1), [true, false]);
    });
}

#[test]
fn locked_objects_can_be_marked_but_backdrop_and_ocr_text_cannot() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[THREE]));
        let o = ids(&mut session, 0);
        session.set_meta(&[o[0]], None, Some(true)).unwrap();
        hide(&mut session, &[o[0]]);
        let summary = objects(&mut session, 0)[0].clone();
        assert!(summary.locked && summary.no_print);
        // 名字和不打印一起改
        session
            .set_meta_with_print(&[o[1]], Some("章"), None, Some(true))
            .unwrap();
        let summary = objects(&mut session, 0)[1].clone();
        assert_eq!(summary.name.as_deref(), Some("章"));
        assert!(summary.no_print);
        let bytes = saved(&session);
        assert_eq!(printed(lib, &bytes, 0), [Ink::Magenta]);

        let line = crate::ocr_layer::OcrLayerLine {
            text: "abc".to_owned(),
            quad: [(10.0, 10.0), (60.0, 10.0), (60.0, 30.0), (10.0, 30.0)],
            chars: Vec::new(),
        };
        let layer = crate::ocr_layer::OcrLayer {
            engine: "test".to_owned(),
            lang: "en".to_owned(),
            lines: vec![line],
        };
        let (ocr, _) = session.set_ocr_layer(0, &layer).unwrap();
        let refused = session.set_meta_with_print(&[ocr], None, None, Some(true));
        assert!(
            matches!(&refused, Err(EditError::Argument(m)) if m == "识别出来的文字层不能设为不打印"),
            "{refused:?}"
        );

        // 套打底图不能设；底图和不打印的对象一起时两个图层都在，打印时都不出来
        let base = Base::open(lib, document(&[THREE])).unwrap();
        let cut = BaseCut {
            page: 0,
            crop: [0.0, 0.0, 200.0, 200.0],
            scale: 1.0,
        };
        let mut overlay = open(lib, overlay::create(lib, &base, &cut).unwrap());
        let backdrop = objects(&mut overlay, 0)[0].clone();
        assert!(backdrop.backdrop && !backdrop.no_print);
        let refused = overlay.set_meta_with_print(&[backdrop.id], None, None, Some(true));
        assert!(matches!(refused, Err(EditError::Locked)), "{refused:?}");
        let (stamp, _) = overlay
            .place_component(
                0,
                &component(ComponentKind::Text, "AB", MAGENTA),
                (60.0, 60.0),
            )
            .unwrap();
        let (kept, _) = overlay
            .place_component(
                0,
                &component(ComponentKind::Text, "CD", MAGENTA),
                (60.0, 120.0),
            )
            .unwrap();
        hide(&mut overlay, &[stamp]);
        let bytes = saved(&overlay);
        assert_eq!(groups(&bytes), 2);
        assert_eq!(printed(lib, &bytes, 0), [Ink::Magenta]);
        assert_eq!(shown(lib, &bytes, 0), [Ink::Red, Ink::Blue, Ink::Magenta]);
        let mut again = open(lib, bytes);
        let listed = objects(&mut again, 0);
        assert_eq!(
            listed
                .iter()
                .map(|o| (o.backdrop, o.no_print))
                .collect::<Vec<_>>(),
            [(true, false), (false, true), (false, false)]
        );
        assert_ne!(listed[2].id, stamp, "新会话里的编号另给：{kept:?}");
        again
            .set_meta_with_print(&[listed[1].id], None, None, Some(false))
            .unwrap();
        let bytes = saved(&again);
        assert_eq!(groups(&bytes), 1);
        assert_eq!(printed(lib, &bytes, 0), [Ink::Magenta]);
    });
}

// ---- 换对象、搬对象以后照旧 ----

#[test]
fn the_mark_follows_copies_groups_and_text_edits_and_new_files() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[THREE, ""]));
        let o = ids(&mut session, 0);
        hide(&mut session, &[o[0], o[2]]);
        // 从存出来的文件里打开的对象带着图层标记，复制、搬页时一样算
        let mut session = open(lib, saved(&session));
        let o = ids(&mut session, 0);
        session.group(&o[..2]).unwrap();
        assert_eq!(flags(&mut session, 0), [true, false, true]);
        session.set_text(o[2], "KRAM").unwrap();
        assert_eq!(flags(&mut session, 0), [true, false, true]);

        let (copy, _) = session.duplicate(&[o[0]], (50.0, 0.0)).unwrap();
        assert!(objects(&mut session, 0).last().unwrap().no_print);
        assert_eq!(copy.len(), 1);
        let clip = session.copy(&[o[0], o[2]]).unwrap();
        session.paste(1, &clip, None).unwrap();
        assert_eq!(flags(&mut session, 1), [true, true]);
        let mut other = open(lib, document(&[""]));
        other.paste(0, &clip, None).unwrap();
        assert_eq!(flags(&mut other, 0), [true, true]);

        let bytes = saved(&session);
        assert_eq!(printed(lib, &bytes, 0), [Ink::Blue]);
        assert_eq!(printed(lib, &bytes, 1), []);
        assert_eq!(shown(lib, &bytes, 1), [Ink::Red, Ink::Magenta]);
        let bytes = saved(&other);
        assert_eq!(printed(lib, &bytes, 0), []);
        assert_eq!(shown(lib, &bytes, 0), [Ink::Red, Ink::Magenta]);

        // 提取页面、插入别的文件的页
        let extracted = session.extract_pages(&[1, 0]).unwrap();
        assert_eq!(printed(lib, &extracted, 0), []);
        assert_eq!(printed(lib, &extracted, 1), [Ink::Blue]);
        let mut target = open(lib, document(&["q 0 0.5 0 rg 10 10 50 50 re f Q"]));
        target
            .insert_document_pages(1, Arc::new(extracted), None)
            .unwrap();
        let bytes = saved(&target);
        assert_eq!(printed(lib, &bytes, 0), [Ink::Green]);
        assert_eq!(printed(lib, &bytes, 1), []);
        assert_eq!(printed(lib, &bytes, 2), [Ink::Blue]);
        assert_eq!(shown(lib, &bytes, 2), [Ink::Red, Ink::Blue, Ink::Magenta]);
        assert_eq!(groups(&bytes), 1);
    });
}

#[test]
fn exploded_forms_and_dissolved_components_keep_not_printing() {
    with_lib(|lib| {
        let page = "q 1 0 0 1 100 50 cm /Fm0 Do Q q 0 0 1 rg 90 150 30 30 re f Q";
        let mut session = open(lib, document(&[page]));
        let o = ids(&mut session, 0);
        hide(&mut session, &[o[0]]);
        let mut reopened = open(lib, saved(&session));
        let form = ids(&mut reopened, 0)[0];
        // 存出来的内容组套着不打印图层，照样能拆
        reopened.explode_form(form).unwrap();
        assert_eq!(flags(&mut reopened, 0), [true, false]);
        let bytes = saved(&reopened);
        assert_eq!(printed(lib, &bytes, 0), [Ink::Blue]);
        assert_eq!(shown(lib, &bytes, 0), [Ink::Red, Ink::Blue]);
        assert_eq!(wraps(&bytes, 0), 1);

        let (text, _) = session
            .place_component(
                0,
                &component(ComponentKind::Text, "AB", MAGENTA),
                (10.0, 100.0),
            )
            .unwrap();
        hide(&mut session, &[text]);
        let (dissolved, _) = session.dissolve(&[text]).unwrap();
        assert!(!dissolved.ids.is_empty());
        let after = objects(&mut session, 0);
        assert!(
            after
                .iter()
                .filter(|o| dissolved.ids.contains(&o.id))
                .all(|o| o.no_print)
        );
        let bytes = saved(&session);
        assert_eq!(printed(lib, &bytes, 0), [Ink::Blue]);
        assert_eq!(shown(lib, &bytes, 0), [Ink::Red, Ink::Blue, Ink::Magenta]);
    });
}

#[test]
fn components_that_do_not_print_are_not_reported_as_modified() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[THREE]));
        let (text, _) = session
            .place_component(
                0,
                &component(ComponentKind::Text, "AB", MAGENTA),
                (10.0, 120.0),
            )
            .unwrap();
        let (code, _) = session
            .place_component(
                0,
                &component(ComponentKind::Code128, "NP1", None),
                (10.0, 20.0),
            )
            .unwrap();
        let hashes = |session: &Session<'_>| -> Vec<Option<String>> {
            let page = session.document().load_page(0).unwrap();
            page.objects()
                .map(|object| object.mark_string(crate::component::MARK, "hash"))
                .collect()
        };
        let before = hashes(&session);
        hide(&mut session, &[text, code]);
        assert_eq!(hashes(&session), before);
        let full = saved(&session);
        let appended = session.save_incremental().unwrap().bytes.to_vec();
        for bytes in [full, appended] {
            let mut again = open(lib, bytes);
            let listed = objects(&mut again, 0);
            assert!(listed.iter().all(|o| !o.modified), "{listed:?}");
            assert_eq!(listed.iter().filter(|o| o.component.is_some()).count(), 2);
            assert_eq!(hashes(&again), before);
        }
    });
}

// ---- 批量生成、拆分 ----

#[test]
fn batch_and_split_output_keeps_the_marked_content_off_the_paper() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[THREE]));
        let o = ids(&mut session, 0);
        let mut serial = component(ComponentKind::Serial, "NO {n}", MAGENTA);
        serial.extra = [
            ("pad".to_owned(), OwnedValue::Number(3.0)),
            ("total".to_owned(), OwnedValue::Number(2.0)),
        ]
        .into();
        let (serial, _) = session.place_component(0, &serial, (10.0, 30.0)).unwrap();
        let (code, _) = session
            .place_component(
                0,
                &component(ComponentKind::Code128, "B{n}", None),
                (110.0, 40.0),
            )
            .unwrap();
        hide(&mut session, &[o[0], o[2], serial, code]);
        let source = session.extract_pages(&[0]).unwrap();
        assert_eq!(printed(lib, &source, 0), [Ink::Blue]);
        let generated = batch::generate(
            lib,
            source.clone(),
            SerialBatch {
                total: 2,
                start: 1,
                step: 1,
            },
            |_, _| true,
        )
        .unwrap();
        for page in 0..2 {
            assert_eq!(
                printed(lib, &generated.bytes, page),
                [Ink::Blue],
                "第 {page} 张"
            );
            assert_eq!(
                shown(lib, &generated.bytes, page),
                [Ink::Red, Ink::Blue, Ink::Magenta, Ink::Black]
            );
        }
        assert_eq!(groups(&generated.bytes), 1);
        let mut result = open(lib, generated.bytes.clone());
        let listed = objects(&mut result, 1);
        assert!(listed.iter().all(|o| !o.modified), "{listed:?}");
        assert_eq!(
            listed.iter().filter(|o| o.no_print).count(),
            2,
            "{listed:?}"
        );
        // 固定内容合成一个内容组：拆开以后里面的照样不打印
        let fixed = listed
            .iter()
            .find(|o| o.kind == pdfium_sys::ObjectKind::Form && o.component.is_none())
            .unwrap()
            .id;
        result.explode_form(fixed).unwrap();
        let bytes = saved(&result);
        assert_eq!(printed(lib, &bytes, 1), [Ink::Blue]);

        let grid = Grid {
            cols: 2,
            rows: 1,
            margins: Margins {
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            },
            label: None,
        };
        let cut = split::split(lib, source, grid, |_, _| true).unwrap();
        assert_eq!(cut.pages, 2);
        let printed_left = printed(lib, &cut.bytes, 0);
        let printed_right = printed(lib, &cut.bytes, 1);
        assert!(
            printed_left
                .iter()
                .chain(&printed_right)
                .all(|&c| c == Ink::Blue),
            "{printed_left:?} {printed_right:?}"
        );
        assert!(shown(lib, &cut.bytes, 0).contains(&Ink::Red));
    });
}

#[test]
fn a_text_scoped_edit_of_a_marked_line_keeps_not_printing() {
    with_lib(|lib| {
        let line = "BT /F1 16 Tf 0.8 0 0.8 rg 10 80 Td (Hello ) Tj (World) Tj ET";
        let mut session = open(lib, document(&[line]));
        let o = ids(&mut session, 0);
        hide(&mut session, &o);
        session
            .set_text_scoped(o[0], "Howdy World", TextScope::Line)
            .unwrap();
        assert!(flags(&mut session, 0).iter().all(|&hidden| hidden));
        let bytes = saved(&session);
        assert_eq!(printed(lib, &bytes, 0), []);
        assert_eq!(shown(lib, &bytes, 0), [Ink::Magenta]);
    });
}

/// 换样子、换对象的命令在从存出来的文件里打开的对象（身上两样标记都有）上照样做得了，做完还是不打印。
#[test]
fn restyling_and_replacing_marked_objects_from_a_saved_file_works() {
    with_lib(|lib| {
        let page = "q 1 0 0 rg 10 150 30 30 re f Q q 0 0 1 rg 90 150 30 30 re f Q";
        let mut session = open(lib, document(&[page]));
        let green = || picture([0, 160, 0]);
        let (seal, _) = session
            .place_image(0, ImageKind::Seal, green(), (100.0, 100.0))
            .unwrap();
        let (code, _) = session
            .place_component(
                0,
                &component(ComponentKind::Code128, "NP1", None),
                (20.0, 140.0),
            )
            .unwrap();
        let o = ids(&mut session, 0);
        assert_eq!(o, [o[0], o[1], seal, code]);
        hide(&mut session, &[o[0], seal, code]);
        let mut session = open(lib, saved(&session));
        let o = ids(&mut session, 0);
        let (red, seal, code) = (o[0], o[2], o[3]);
        let check = |session: &mut Session<'_>, what: &str| {
            assert_eq!(
                flags(session, 0).iter().filter(|&&f| f).count(),
                3,
                "{what}"
            );
            let bytes = saved(session);
            assert_eq!(printed(lib, &bytes, 0), [Ink::Blue], "{what}");
            assert_eq!(groups(&bytes), 1, "{what}");
        };

        session
            .set_fill_paint(&[red], Paint::Rgb([200, 0, 200]))
            .unwrap();
        check(&mut session, "改填充色");
        session
            .set_path_style(&[red], PathStyle::Stroke(Paint::Rgb([0, 0, 0])))
            .unwrap();
        session
            .set_path_style(&[red], PathStyle::LineWidth(3.0))
            .unwrap();
        session.set_opacity(&[red], 0.95).unwrap();
        check(&mut session, "描边、线宽、不透明度");
        session
            .transform(
                &[red],
                Matrix {
                    e: 20.0,
                    ..Matrix::IDENTITY
                },
            )
            .unwrap();
        session.reorder(&[red], ZOrder::Front).unwrap();
        check(&mut session, "移动、层级");
        session.set_image_opacity(&[seal], 0.9).unwrap();
        session
            .crop_image(seal, Some([0.0, 0.0, 0.5, 1.0]))
            .unwrap();
        check(&mut session, "图片不透明度、裁剪");
        session.replace_image(seal, green()).unwrap();
        check(&mut session, "换图");
        session
            .update_component(code, &component(ComponentKind::Code128, "NP2", None))
            .unwrap();
        check(&mut session, "改组件参数");

        let (shape, _) = session
            .insert_shape(
                0,
                &ShapeSpec {
                    kind: ShapeKind::Rect,
                    from: (25.0, 20.0),
                    to: (60.0, 60.0),
                    radius: 0.0,
                    fill: Some(Paint::Rgb([0, 0, 0])),
                    stroke: None,
                    line_width: 1.0,
                    dash: LineDash::Solid,
                    opacity: 1.0,
                },
            )
            .unwrap();
        session.set_clip(&[red], Some(shape)).unwrap();
        check(&mut session, "剪切");
        session.set_clip(&[red], None).unwrap();
        check(&mut session, "去掉剪切");
        while session.history().applied > 0 {
            session.undo().unwrap();
        }
        check(&mut session, "全部撤销");
    });
}
