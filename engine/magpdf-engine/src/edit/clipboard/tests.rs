//! 复制、粘贴、复制对象（`clipboard.copy`、`edit.paste`、`edit.duplicate`）：各种对象跨页、跨文档、转过的页上画面
//! 和手写好的同一页比，摘要、撤销、存盘，组件参数和字段名，拒绝的情况。

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use magpdf_content::PdfDocument;
use magpdf_content::content::Content;
use magpdf_content::pdf::object::PdfObject;
use magpdf_content::pdf::ocg::reveal_view_layers;
use magpdf_content::pdf::pages::walk_pages;
use magpdf_content::rewrite::reachable_objects;
use magpdf_ipc::messages::{LineDash, ShapeKind};
use pdfium_sys::{Bitmap, Document, Library, Matrix, Rect, RenderOptions, render_with_matrix};

use crate::compare::{Thresholds, compare};
use crate::component::{CheckboxOptions, ComponentKind, ComponentSpec};
use crate::edit::{Clipboard, EditError, ObjectId, ObjectSummary, Paint, Session, ShapeSpec};
use crate::image_component::{ImageAsset, ImageKind, SealPicture, SeamEdge};
use crate::ocr_layer::{OcrLayer, OcrLayerLine};
use crate::overlay::{self, Base, BaseCut};

thread_local! {
    /// 接下来几次粘贴的核对说“不一样”：测撤回和套一层再试。
    pub(super) static FAIL_CHECKS: Cell<u32> = const { Cell::new(0) };
    /// 剪贴板的大小上限换成这个。
    pub(super) static LIMIT: Cell<Option<usize>> = const { Cell::new(None) };
}

/// 这一次核对要不要算不过。
pub(super) fn fail_check() -> bool {
    FAIL_CHECKS.with(|left| {
        let now = left.get();
        left.set(now.saturating_sub(1));
        now > 0
    })
}

const MEDIA: &str = "/MediaBox [0 0 200 200]";
const CHANGED: &str = "复制后外观会变，不能复制这几个对象";

/// 每种对象各一段，每段正好一个对象，200×200 的页上互不重叠（最后两个半透明的除外，它们盖在红方块上）。
const KINDS: &[(&str, &str)] = &[
    ("填充", "q 1 0 0 rg 10 150 40 40 re f Q"),
    ("文字", "q BT /F1 16 Tf 0 0 0.8 rg 58 165 Td (Text) Tj ET Q"),
    (
        "字距、描边的文字",
        "q BT /F1 14 Tf 2 Tc 4 Tw 1 Tr 0 0.5 0 RG 0.6 w 58 145 Td (A b) Tj ET Q",
    ),
    ("图像", "q 40 0 0 40 105 150 cm /Im1 Do Q"),
    ("带软蒙版的图像", "q 40 0 0 40 150 150 cm /Im2 Do Q"),
    ("内容组", "q 0.6 0 0 0.6 10 100 cm /Fm0 Do Q"),
    ("渐变", "q 55 100 40 40 re W n /Sh1 sh Q"),
    ("CMYK", "q 0 0.8 1 0 k 105 100 40 40 re f Q"),
    ("专色", "q /Sep cs 0.7 scn 150 100 40 40 re f Q"),
    ("图案", "q /Pattern cs /P1 scn 10 50 40 40 re f Q"),
    ("虚线", "q [4 2] 1 d 3 w 1 J 0 G 60 55 35 30 re S Q"),
    ("软蒙版", "q /GSsm gs 40 0 0 40 105 50 cm /Im1 Do Q"),
    (
        "剪切过的路径",
        "q 190 70 m 190 81 181 90 170 90 c 159 90 150 81 150 70 c 150 59 159 50 170 50 c \
         181 50 190 59 190 70 c h W n 1 0.5 0 rg 150 50 40 40 re f Q",
    ),
    (
        "曲线",
        "q 0.5 w 0 0.4 0.4 RG 10 10 m 60 30 l 120 5 180 40 190 20 c S Q",
    ),
    ("半透明", "q /GA gs 0 0 1 rg 20 160 40 20 re f Q"),
    ("正片叠底", "q /GB gs 0 1 0 rg 30 145 30 20 re f Q"),
];

fn all_kinds() -> String {
    KINDS
        .iter()
        .map(|(_, snippet)| *snippet)
        .collect::<Vec<_>>()
        .join("\n")
}

fn stream(dict: &str, data: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

/// 一份文件：每页是（页面框和旋转，内容），资源里有 [`KINDS`] 用到的全部东西。
fn file(pages: &[(&str, &str)]) -> Vec<u8> {
    file_with_pattern(pages, "1 0 0 1 0 0")
}

/// 同 [`file`]，图案的矩阵换成 `pattern`（手写“挪过以后”的页用）。
fn file_with_pattern(pages: &[(&str, &str)], pattern: &str) -> Vec<u8> {
    let rgb = |colors: [&str; 4]| {
        let mut pixels = String::new();
        for row in 0..4 {
            for col in 0..4 {
                pixels.push_str(colors[(row / 2) * 2 + col / 2]);
            }
        }
        pixels.push('>');
        pixels
    };
    let image = |extra: &str, pixels: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceRGB \
                 /BitsPerComponent 8 /Filter /ASCIIHexDecode {extra}"
            ),
            pixels,
        )
    };
    let shading = |space: &str, coords: &str, from: &str, to: &str| {
        format!(
            "<< /ShadingType 2 /ColorSpace {space} /Coords [{coords}] /Function << /FunctionType 2 \
             /Domain [0 1] /C0 {from} /C1 {to} /N 1 >> /Extend [true true] >>"
        )
    };
    let mut objects =
        vec![
        // 1
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        String::new(),
        // 3
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>"
            .to_owned(),
        // 4：四个色块
        image("", &rgb(["ff0000", "00ff00", "0000ff", "ffff00"])),
        // 5
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 60 60]",
            "0 0.6 0 rg 0 0 60 60 re f 0 0 1 rg 15 15 30 30 re f",
        ),
        // 6：带软蒙版的图像
        image("/SMask 11 0 R", &rgb(["800080", "008080", "808000", "000080"])),
        // 7
        shading("/DeviceRGB", "55 100 95 140", "[1 0 0]", "[0 0 1]"),
        // 8
        "[/Separation /MySpot /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] \
         /C1 [0.1 0.9 0.2 0] /N 1 >>]"
            .to_owned(),
        // 9
        stream(
            &format!(
                "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 8 8] \
                 /XStep 8 /YStep 8 /Resources << >> /Matrix [{pattern}]"
            ),
            "1 0 1 rg 1 1 5 5 re f",
        ),
        // 10：软蒙版用的灰度渐变
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 200 200] /Group << /S /Transparency \
             /CS /DeviceGray >> /Resources << /Shading << /G 12 0 R >> >>",
            "/G sh",
        ),
        // 11
        stream(
            "/Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceGray \
             /BitsPerComponent 8 /Filter /ASCIIHexDecode",
            "ffff8080ffff80804040202040402020>",
        ),
        // 12
        shading("/DeviceGray", "105 50 145 90", "[1]", "[0]"),
    ];
    let resources = "<< /Font << /F1 3 0 R >> /XObject << /Im1 4 0 R /Fm0 5 0 R /Im2 6 0 R >> \
         /Shading << /Sh1 7 0 R >> /ColorSpace << /Sep 8 0 R >> /Pattern << /P1 9 0 R >> \
         /ExtGState << /GA << /ca 0.5 /CA 0.5 >> /GB << /BM /Multiply >> /GSsm << /SMask \
         << /Type /Mask /S /Luminosity /G 10 0 R >> >> >> >>";
    let mut kids = Vec::new();
    for (boxes, content) in pages {
        let number = objects.len() + 1;
        kids.push(format!("{number} 0 R"));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R {boxes} /Resources {resources} /Contents {} 0 R >>",
            number + 1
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

fn with_lib(f: impl FnOnce(&Library)) {
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().unwrap();
    f(&lib);
}

fn load<'lib>(lib: &'lib Library, bytes: Vec<u8>) -> Document<'lib> {
    Document::load_bytes(lib, bytes, None).unwrap()
}

fn open<'lib>(lib: &'lib Library, bytes: Vec<u8>) -> Session<'lib> {
    Session::from_document(lib, load(lib, bytes))
}

/// 一页空白页的新文档。
fn blank(lib: &Library, width: f32, height: f32) -> Session<'_> {
    let mut session = Session::create(lib).unwrap();
    session.add_blank_page(width, height).unwrap();
    session
}

fn picture(doc: &Document<'_>, page: usize) -> Bitmap {
    let page = doc.load_page(page).unwrap();
    page.render(RenderOptions::dpi(144.0)).unwrap()
}

fn rendered(lib: &Library, bytes: Vec<u8>) -> Bitmap {
    picture(&load(lib, bytes), 0)
}

fn shown(session: &Session<'_>, page: usize) -> Bitmap {
    picture(session.document(), page)
}

/// 页面显示出来的样子里，从左上角 `(x, y)` 起 `width`×`height`（pt）那一块，2 倍。
fn corner(doc: &Document<'_>, page: usize, (x, y): (f32, f32), size: (f32, f32)) -> Bitmap {
    let page = doc.load_page(page).unwrap();
    let matrix = Matrix {
        a: 2.0,
        d: 2.0,
        e: -2.0 * x,
        f: -2.0 * y,
        ..Matrix::IDENTITY
    };
    let (width, height) = ((size.0 * 2.0) as u32, (size.1 * 2.0) as u32);
    render_with_matrix(
        &page,
        width,
        height,
        matrix,
        RenderOptions::default().flags,
        0xFFFF_FFFF,
    )
    .unwrap()
}

#[track_caller]
fn assert_same(got: &Bitmap, want: &Bitmap, what: &str) {
    let thresholds = Thresholds::default();
    let result = compare(got, want, &thresholds);
    assert!(result.passes(&thresholds), "{what}：{result:?}");
}

#[track_caller]
fn assert_near(got: Option<Rect>, want: Option<Rect>, what: &str) {
    let (Some(got), Some(want)) = (got, want) else {
        assert_eq!(got.is_some(), want.is_some(), "{what}");
        return;
    };
    let pairs = [
        (got.left, want.left),
        (got.bottom, want.bottom),
        (got.right, want.right),
        (got.top, want.top),
    ];
    assert!(
        pairs.iter().all(|(a, b)| (a - b).abs() < 0.05),
        "{what}：{got:?} 应是 {want:?}"
    );
}

/// 完整保存、增量保存各存一份，重新打开那一页的画面都要和 `want` 一样。
#[track_caller]
/// 每一页内容里 `gs` 用到的名字资源里都有。
fn assert_states_present(bytes: &Arc<Vec<u8>>) {
    let pdf = PdfDocument::load_shared(Arc::clone(bytes)).unwrap();
    for (page, info) in walk_pages(&pdf).into_iter().enumerate() {
        let info = info.unwrap();
        let states = info
            .resources
            .as_ref()
            .and_then(|resources| pdf.resolve(resources.get(b"ExtGState")));
        let data = Content::read(&pdf, &info.contents).data;
        let words: Vec<&[u8]> = data
            .split(u8::is_ascii_whitespace)
            .filter(|word| !word.is_empty())
            .collect();
        for pair in words.windows(2).filter(|pair| pair[1] == b"gs") {
            let name = &pair[0][1..];
            assert!(
                states
                    .as_ref()
                    .and_then(PdfObject::as_dict)
                    .is_some_and(|states| states.get(name).is_some()),
                "第 {page} 页的资源里没有图形状态 {}",
                String::from_utf8_lossy(name)
            );
        }
    }
}

fn assert_saved(lib: &Library, session: &Session<'_>, page: usize, want: &Bitmap) {
    let full = session.save_full().unwrap();
    assert_states_present(&full.bytes);
    assert_same(
        &picture(&load(lib, full.bytes.to_vec()), page),
        want,
        "完整保存",
    );
    if let Ok(appended) = session.save_incremental() {
        assert_states_present(&appended.bytes);
        assert_same(
            &picture(&load(lib, appended.bytes.to_vec()), page),
            want,
            "增量保存",
        );
    }
}

fn objects(session: &mut Session<'_>, page: usize) -> Vec<ObjectSummary> {
    session.objects(page).unwrap()
}

fn ids(session: &mut Session<'_>, page: usize) -> Vec<ObjectId> {
    objects(session, page).iter().map(|o| o.id).collect()
}

fn object(session: &mut Session<'_>, page: usize, id: ObjectId) -> ObjectSummary {
    objects(session, page)
        .into_iter()
        .find(|o| o.id == id)
        .unwrap()
}

/// 存出来的文件里这一页的各条内容流（空白的不算）。
fn contents(session: &Session<'_>, page: usize) -> Vec<Vec<u8>> {
    let saved = session.save_full().unwrap();
    let pdf = PdfDocument::load_shared(saved.bytes).unwrap();
    let info = walk_pages(&pdf).swap_remove(page).unwrap();
    let content = Content::read(&pdf, &info.contents);
    content
        .segments
        .iter()
        .map(|segment| content.data[segment.start..segment.end].to_vec())
        .filter(|data| !data.iter().all(u8::is_ascii_whitespace))
        .collect()
}

#[track_caller]
fn refusal<T: std::fmt::Debug>(result: Result<T, EditError>) -> String {
    match result {
        Err(EditError::Argument(message)) => message,
        other => panic!("{other:?}"),
    }
}

fn last_label(session: &Session<'_>) -> String {
    session.history().entries.last().unwrap().label.clone()
}

fn center(bounds: Rect) -> (f32, f32) {
    (
        (bounds.left + bounds.right) / 2.0,
        (bounds.bottom + bounds.top) / 2.0,
    )
}

fn samples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/synthetic")
}

#[test]
fn every_kind_of_object_pastes_alone_looking_the_same() {
    with_lib(|lib| {
        let mut source = open(lib, file(&[(MEDIA, &all_kinds())]));
        let originals = ids(&mut source, 0);
        assert_eq!(originals.len(), KINDS.len(), "每段正好一个对象");
        for (i, (name, snippet)) in KINDS.iter().enumerate() {
            let want = rendered(lib, file(&[(MEDIA, snippet)]));
            let clip = source
                .copy(&[originals[i]])
                .unwrap_or_else(|e| panic!("{name}：{e}"));
            assert_eq!(clip.count(), 1);
            let original = object(&mut source, 0, originals[i]);
            assert_near(Some(clip.bounds()), original.bounds, name);

            let mut other = blank(lib, 200.0, 200.0);
            let (new, _) = other
                .paste(0, &clip, None)
                .unwrap_or_else(|e| panic!("{name}：{e}"));
            assert_same(&shown(&other, 0), &want, name);
            assert_saved(lib, &other, 0, &want);
            let pasted = object(&mut other, 0, new[0]);
            assert!(pasted.added, "{name}");
            assert_eq!(
                (pasted.kind, pasted.clipped, pasted.pickable),
                (original.kind, original.clipped, original.pickable),
                "{name}"
            );
            assert_near(pasted.bounds, original.bounds, name);
        }
        assert_eq!(source.version(), 0, "复制不改文档");
        assert!(source.history().entries.is_empty());
    });
}

#[test]
fn all_kinds_pasted_together_move_as_one_on_this_document_and_another() {
    with_lib(|lib| {
        let all = all_kinds();
        let mut session = open(lib, file(&[(MEDIA, &all), (MEDIA, "")]));
        let originals = ids(&mut session, 0);
        let reversed: Vec<ObjectId> = originals.iter().rev().copied().collect();
        let clip = session.copy(&reversed).unwrap();
        assert_eq!(clip.count(), KINDS.len());

        let (dx, dy) = (12.0, -7.0);
        let (x, y) = center(clip.bounds());
        let at = Some((x + dx, y + dy));
        let moved = format!("q 1 0 0 1 {dx} {dy} cm\n{all}\nQ");
        let want = rendered(
            lib,
            file_with_pattern(&[(MEDIA, &moved)], &format!("1 0 0 1 {dx} {dy}")),
        );

        // 同一份文档的另一页
        let empty = shown(&session, 1);
        let before = contents(&session, 1);
        let (new, change) = session.paste(1, &clip, at).unwrap();
        assert_same(&shown(&session, 1), &want, "同一份文档");
        assert_eq!(new, ids(&mut session, 1), "返回从下到上的编号");
        assert_eq!(change.pages[0].added, new);
        assert_eq!(last_label(&session), format!("粘贴 {} 个对象", KINDS.len()));
        let kinds: Vec<_> = objects(&mut session, 0).iter().map(|o| o.kind).collect();
        let pasted = objects(&mut session, 1);
        assert_eq!(pasted.iter().map(|o| o.kind).collect::<Vec<_>>(), kinds);
        assert!(pasted.iter().all(|o| o.added));
        assert_saved(lib, &session, 1, &want);

        session.undo().unwrap();
        assert!(ids(&mut session, 1).is_empty());
        assert_eq!(shown(&session, 1).bgra(), empty.bgra(), "撤销");
        assert_eq!(contents(&session, 1), before, "撤销后内容和原来一样");
        assert_eq!(ids(&mut session, 0), originals);
        session.redo().unwrap();
        assert_eq!(ids(&mut session, 1), new);
        assert_same(&shown(&session, 1), &want, "重做");
        assert!(objects(&mut session, 1).iter().all(|o| o.added));
        assert_saved(lib, &session, 1, &want);

        // 另一份文档
        let mut other = blank(lib, 200.0, 200.0);
        let (new, _) = other.paste(0, &clip, at).unwrap();
        assert_eq!(new.len(), KINDS.len());
        assert_same(&shown(&other, 0), &want, "另一份文档");
        assert_saved(lib, &other, 0, &want);
        // 重开以后照样能认出来、能再复制
        let saved = other.save_full().unwrap();
        let mut again = open(lib, saved.bytes.to_vec());
        let reopened = ids(&mut again, 0);
        assert_eq!(reopened.len(), KINDS.len());
        again.duplicate(&reopened, (0.0, 0.0)).unwrap();
    });
}

#[test]
fn duplicates_go_on_top_of_the_same_page_moved_by_the_offset() {
    with_lib(|lib| {
        let all = all_kinds();
        let mut session = open(lib, file(&[(MEDIA, &all)]));
        let originals = ids(&mut session, 0);
        let picks = [0, 3, 7, 12];
        let targets: Vec<ObjectId> = picks.iter().map(|&i| originals[i]).collect();
        let before = shown(&session, 0);
        let content = contents(&session, 0);

        let (new, _) = session.duplicate(&targets, (20.0, -80.0)).unwrap();
        let copies: Vec<&str> = picks.iter().map(|&i| KINDS[i].1).collect();
        let expected = format!("{all}\nq 1 0 0 1 20 -80 cm\n{}\nQ", copies.join("\n"));
        let want = rendered(lib, file(&[(MEDIA, &expected)]));
        assert_same(&shown(&session, 0), &want, "复制对象");
        let both: Vec<ObjectId> = originals.iter().chain(&new).copied().collect();
        assert_eq!(ids(&mut session, 0), both);
        assert_eq!(last_label(&session), "复制 4 个对象");
        assert_saved(lib, &session, 0, &want);

        session.undo().unwrap();
        assert_eq!(ids(&mut session, 0), originals);
        assert_eq!(shown(&session, 0).bgra(), before.bgra(), "撤销");
        assert_eq!(contents(&session, 0), content, "撤销后内容和原来一样");
        session.redo().unwrap();
        assert_eq!(ids(&mut session, 0), both);
        assert_same(&shown(&session, 0), &want, "重做");
        assert_saved(lib, &session, 0, &want);

        // 复制出来的还能再复制、能单独改，原来的不动
        let (again, _) = session.duplicate(&new, (-20.0, 0.0)).unwrap();
        assert_eq!(again.len(), 4);
        session.delete(&new).unwrap();
        let expected = format!("{all}\nq 1 0 0 1 0 -80 cm\n{}\nQ", copies.join("\n"));
        assert_same(
            &shown(&session, 0),
            &rendered(lib, file(&[(MEDIA, &expected)])),
            "删掉第一份",
        );
    });
}

#[test]
fn turned_and_cropped_pages_keep_the_displayed_place_and_orientation() {
    with_lib(|lib| {
        // 内容挪进原页的裁剪框里
        let content = KINDS
            .iter()
            .map(|(_, snippet)| format!("q 1 0 0 1 20 30 cm {snippet} Q"))
            .collect::<Vec<_>>()
            .join("\n");
        let targets = [
            "/MediaBox [0 0 260 320] /CropBox [10 10 240 300] /Rotate 90",
            "/MediaBox [0 0 200 200]",
            "/MediaBox [0 0 400 400] /CropBox [50 50 350 350] /Rotate 270",
            "/MediaBox [-100 -100 200 200] /Rotate 180",
        ];
        for rotate in [0, 90, 180, 270] {
            let boxes =
                format!("/MediaBox [0 0 300 300] /CropBox [20 30 220 230] /Rotate {rotate}");
            let bytes = file(&[(&boxes, &content)]);
            let size = (200.0, 200.0);
            let want = corner(&load(lib, bytes.clone()), 0, (0.0, 0.0), size);
            let mut source = open(lib, bytes);
            let originals = ids(&mut source, 0);
            let clip = source.copy(&originals).unwrap();
            for target in targets {
                let what = format!("{rotate}° → {target}");
                let mut session = open(lib, file(&[(target, "")]));
                let (new, _) = session
                    .paste(0, &clip, None)
                    .unwrap_or_else(|e| panic!("{what}：{e}"));
                assert_eq!(new.len(), originals.len());
                let got = corner(session.document(), 0, (0.0, 0.0), size);
                assert_same(&got, &want, &what);
                let saved = session.save_full().unwrap();
                let reopened = load(lib, saved.bytes.to_vec());
                assert_same(&corner(&reopened, 0, (0.0, 0.0), size), &want, &what);
            }
            // 同一页上复制：按用户空间挪
            let (new, _) = source.duplicate(&originals[..1], (100.0, 0.0)).unwrap();
            let shifted = object(&mut source, 0, new[0]).bounds;
            let original = object(&mut source, 0, originals[0]).bounds.unwrap();
            assert_near(
                shifted,
                Some(Rect {
                    left: original.left + 100.0,
                    right: original.right + 100.0,
                    ..original
                }),
                "复制对象",
            );
        }
    });
}

#[test]
fn pasting_at_a_point_puts_the_middle_of_the_box_there() {
    with_lib(|lib| {
        let bytes = file(&[(MEDIA, &all_kinds())]);
        let mut source = open(lib, bytes.clone());
        let originals = ids(&mut source, 0);
        let clip = source.copy(&originals[..6]).unwrap();
        let target = "/MediaBox [0 0 300 300] /CropBox [10 20 290 280] /Rotate 90";
        let mut session = open(lib, file(&[(target, "")]));
        let at = (150.0, 140.0);
        let (new, _) = session.paste(0, &clip, Some(at)).unwrap();
        let union = objects(&mut session, 0)
            .iter()
            .filter(|o| new.contains(&o.id))
            .filter_map(|o| o.bounds)
            .reduce(|a, b| Rect {
                left: a.left.min(b.left),
                bottom: a.bottom.min(b.bottom),
                right: a.right.max(b.right),
                top: a.top.max(b.top),
            })
            .unwrap();
        let (x, y) = center(union);
        assert!(
            (x - at.0).abs() < 0.1 && (y - at.1).abs() < 0.1,
            "{union:?}"
        );

        // 转过 90° 的页上看起来还是正的：两边以外框显示出来的中心对齐比
        let (cx, cy) = center(clip.bounds());
        let from = load(lib, bytes)
            .page_geometry(0)
            .unwrap()
            .display_matrix()
            .unwrap()
            .apply(cx, cy);
        let to = session
            .document()
            .page_geometry(0)
            .unwrap()
            .display_matrix()
            .unwrap()
            .apply(at.0, at.1);
        let size = (100.0, 100.0);
        let six = KINDS[..6]
            .iter()
            .map(|kind| kind.1)
            .collect::<Vec<_>>()
            .join("\n");
        let want = load(lib, file(&[(MEDIA, &six)]));
        assert_same(
            &corner(session.document(), 0, (to.0 - 50.0, to.1 - 50.0), size),
            &corner(&want, 0, (from.0 - 50.0, from.1 - 50.0), size),
            "转过的页",
        );
    });
}

#[test]
fn what_was_copied_no_longer_depends_on_the_original() {
    with_lib(|lib| {
        let all = all_kinds();
        let want = rendered(lib, file(&[(MEDIA, &all)]));
        let mut other = blank(lib, 200.0, 200.0);
        let clip: Clipboard = {
            let mut source = open(lib, file(&[(MEDIA, &all)]));
            let originals = ids(&mut source, 0);
            let clip = source.copy(&originals).unwrap();
            source
                .transform(&originals, Matrix::translation(30.0, 0.0))
                .unwrap();
            source.delete(&originals).unwrap();
            let (new, _) = source.paste(0, &clip, None).unwrap();
            assert_eq!(new.len(), originals.len());
            assert_same(&shown(&source, 0), &want, "原来的删掉以后粘回去");
            clip
        };
        other.paste(0, &clip, None).unwrap();
        assert_same(&shown(&other, 0), &want, "原文档关掉以后");
        assert_saved(lib, &other, 0, &want);
    });
}

fn component_spec(kind: ComponentKind) -> ComponentSpec {
    let base = ComponentSpec {
        kind,
        content: kind.default_content(),
        size: kind.default_size(),
        ec_level: None,
        color: None,
        border: None,
        date_format: None,
        checkbox: None,
        extra: Default::default(),
    };
    match kind {
        ComponentKind::Date => ComponentSpec {
            date_format: Some("YYYY-MM-DD".to_owned()),
            content: "2026-05-06".to_owned(),
            ..base
        },
        ComponentKind::Checkbox => ComponentSpec {
            color: Some("#000000".to_owned()),
            checkbox: Some(CheckboxOptions::default()),
            content: String::new(),
            ..base
        },
        ComponentKind::Qr => ComponentSpec {
            ec_level: Some("M".to_owned()),
            ..base
        },
        ComponentKind::TextStamp => ComponentSpec {
            color: Some("#c62828".to_owned()),
            border: Some("double".to_owned()),
            content: "COPY".to_owned(),
            ..base
        },
        ComponentKind::Serial => ComponentSpec {
            content: "C/NO. {n}/{N}".to_owned(),
            ..base
        },
        _ => base,
    }
}

#[test]
fn every_component_keeps_its_parameters_but_not_its_field_name_and_edits_alone() {
    use ComponentKind::*;
    with_lib(|lib| {
        let kinds = [
            Text,
            Date,
            Checkbox,
            Code128,
            Qr,
            TextStamp,
            Container,
            BlNo,
            Awb,
            AmountWords,
            Serial,
            Gs1128,
            Code39,
            Ean13,
            UpcA,
            Itf14,
            DataMatrix,
            Pdf417,
        ];
        let mut session = blank(lib, 842.0, 1191.0);
        session.add_blank_page(842.0, 1191.0).unwrap();
        let mut originals = Vec::new();
        for (i, kind) in kinds.into_iter().enumerate() {
            let at = (
                20.0 + (i % 2) as f32 * 420.0,
                1180.0 - (i / 2) as f32 * 130.0,
            );
            let (id, _) = session
                .place_component(0, &component_spec(kind), at)
                .unwrap();
            originals.push(id);
        }
        session.set_field(originals[0], "shipper").unwrap();
        session
            .set_tab_order(0, &[originals[2], originals[0]])
            .unwrap();
        let specs: Vec<ComponentSpec> = originals
            .iter()
            .map(|&id| session.component(id).unwrap())
            .collect();
        let want = shown(&session, 0);

        let clip = session.copy(&originals).unwrap();
        let (new, _) = session.paste(1, &clip, None).unwrap();
        let mut other = blank(lib, 842.0, 1191.0);
        let (elsewhere, _) = other.paste(0, &clip, None).unwrap();
        assert_same(&shown(&session, 1), &want, "同一份文档");
        assert_same(&shown(&other, 0), &want, "另一份文档");
        for (i, spec) in specs.iter().enumerate() {
            let what = format!("{:?}", spec.kind);
            assert_eq!(&session.component(new[i]).unwrap(), spec, "{what}");
            assert_eq!(&other.component(elsewhere[i]).unwrap(), spec, "{what}");
            assert_eq!(object(&mut session, 1, new[i]).field, None, "{what}");
            assert_eq!(object(&mut other, 0, elsewhere[i]).field, None, "{what}");
        }
        assert!(object(&mut session, 0, originals[0]).field.is_some());
        let saved = other.save_full().unwrap();
        let mut again = open(lib, saved.bytes.to_vec());
        let reopened: Vec<_> = objects(&mut again, 0)
            .into_iter()
            .map(|o| o.component)
            .collect();
        assert_eq!(
            reopened,
            specs.iter().cloned().map(Some).collect::<Vec<_>>(),
            "重开以后"
        );

        // 改粘出来的，原来的不动
        let changed = ComponentSpec {
            content: "CHANGED".to_owned(),
            ..specs[0].clone()
        };
        session.update_component(new[0], &changed).unwrap();
        let checked = ComponentSpec {
            checkbox: Some(CheckboxOptions {
                state: "check".to_owned(),
                ..CheckboxOptions::default()
            }),
            ..specs[2].clone()
        };
        session.update_component(new[2], &checked).unwrap();
        assert_eq!(session.component(originals[0]).unwrap(), specs[0]);
        assert_eq!(session.component(originals[2]).unwrap(), specs[2]);
        assert_same(&shown(&session, 0), &want, "原来的没变");

        // 一页只能有一个序号组件
        let taken = "这一页已经有序号组件了，一页只能放一个";
        assert_eq!(
            refusal(session.duplicate(&[originals[10]], (10.0, 10.0))),
            taken
        );
        assert_eq!(refusal(other.paste(0, &clip, None)), taken);
    });
}

#[test]
fn pasting_a_serial_number_updates_the_text_that_refers_to_it() {
    use crate::component::OwnedValue;
    with_lib(|lib| {
        let mut session = blank(lib, 300.0, 300.0);
        session.add_blank_page(300.0, 300.0).unwrap();
        let serial = ComponentSpec {
            extra: [
                ("preview".to_owned(), OwnedValue::Number(7.0)),
                ("total".to_owned(), OwnedValue::Number(120.0)),
            ]
            .into(),
            ..component_spec(ComponentKind::Serial)
        };
        let (serial_id, _) = session.place_component(0, &serial, (20.0, 250.0)).unwrap();
        let label = ComponentSpec {
            content: "CTN {n}".to_owned(),
            ..component_spec(ComponentKind::Text)
        };
        session.place_component(1, &label, (20.0, 100.0)).unwrap();
        let text_of = |session: &Session<'_>| {
            let page = session.document().load_page(1).unwrap();
            let text = page.text().unwrap();
            (0..text.char_count())
                .filter_map(|i| text.unicode(i).and_then(char::from_u32))
                .collect::<String>()
        };
        assert!(!text_of(&session).contains("CTN 7"));
        let clip = session.copy(&[serial_id]).unwrap();
        session.paste(1, &clip, None).unwrap();
        assert!(text_of(&session).contains("CTN 7"), "{}", text_of(&session));
        session.undo().unwrap();
        assert!(!text_of(&session).contains("CTN 7"));
    });
}

fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::new();
    for y in 0..height {
        for x in 0..width {
            rgba.extend(pixel(x, y));
        }
    }
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(&rgba, width, height, ExtendedColorType::Rgba8)
        .unwrap();
    out
}

/// 一张带透明的图章：左半红，右半蓝（半透明），四周透明。
fn stamp_png() -> Vec<u8> {
    png(32, 16, |x, y| {
        if !(2..30).contains(&x) || !(2..14).contains(&y) {
            [0, 0, 0, 0]
        } else if x < 16 {
            [220, 0, 0, 255]
        } else {
            [0, 0, 220, 160]
        }
    })
}

#[test]
fn drawn_shapes_stamps_and_cropped_pictures_stay_what_they_were() {
    with_lib(|lib| {
        let mut session = blank(lib, 300.0, 500.0);
        let photo = png(96, 96, |x, y| [(x * 2) as u8, (y * 2) as u8, 128, 255]);
        let (photo, _) = session
            .place_image(
                0,
                ImageKind::Image,
                ImageAsset::decode("照片.png", photo).unwrap(),
                (200.0, 100.0),
            )
            .unwrap();
        session
            .crop_image(photo, Some([0.25, 0.0, 1.0, 0.75]))
            .unwrap();
        let paint = |r, g, b| Some(Paint::Rgb([r, g, b]));
        let shape = |kind, from, to| ShapeSpec {
            kind,
            from,
            to,
            radius: 6.0,
            fill: paint(240, 200, 0),
            stroke: paint(0, 0, 0),
            line_width: 4.0,
            dash: LineDash::Dashed,
            opacity: 1.0,
        };
        let (rect, _) = session
            .insert_shape(0, &shape(ShapeKind::RoundRect, (20.0, 20.0), (100.0, 80.0)))
            .unwrap();
        let ellipse = ShapeSpec {
            opacity: 0.6,
            ..shape(ShapeKind::Ellipse, (120.0, 20.0), (200.0, 80.0))
        };
        let (ellipse, _) = session.insert_shape(0, &ellipse).unwrap();
        let line = ShapeSpec {
            fill: None,
            ..shape(ShapeKind::Line, (220.0, 20.0), (280.0, 80.0))
        };
        let (line, _) = session.insert_shape(0, &line).unwrap();
        let (seal, _) = session
            .place_image(
                0,
                ImageKind::Seal,
                ImageAsset::decode("章.png", stamp_png()).unwrap(),
                (60.0, 120.0),
            )
            .unwrap();
        session.set_image_opacity(&[seal], 0.5).unwrap();

        // 从下到上
        let originals = vec![photo, rect, ellipse, line, seal];
        assert!(
            objects(&mut session, 0)
                .iter()
                .all(|o| o.bounds.is_some_and(|b| b.bottom > 250.0)),
            "原来的都在上半页"
        );
        let (new, _) = session.duplicate(&originals, (0.0, -250.0)).unwrap();
        // 上下两半画得一样
        let doc = session.document();
        let half = (300.0, 250.0);
        assert_same(
            &corner(doc, 0, (0.0, 250.0), half),
            &corner(doc, 0, (0.0, 0.0), half),
            "复制出来的",
        );
        for (&old, &new) in originals.iter().zip(&new) {
            let (a, b) = (object(&mut session, 0, old), object(&mut session, 0, new));
            assert_eq!(
                (a.kind, a.image.clone(), a.cropped, a.outset.is_some()),
                (b.kind, b.image.clone(), b.cropped, b.outset.is_some()),
                "{old:?}"
            );
            assert!(b.added);
        }
        for i in 1..4 {
            assert_eq!(
                session.style(originals[i]).unwrap(),
                session.style(new[i]).unwrap(),
                "画的图形照样能改线型、颜色"
            );
        }
        let crop = session.image_crop(new[0]).unwrap().rect;
        let original = session.image_crop(photo).unwrap().rect;
        assert!(
            crop.iter().zip(original).all(|(a, b)| (a - b).abs() < 1e-3),
            "{crop:?} {original:?}"
        );
        // 复制出来的章单独改不透明度
        session.set_image_opacity(&[new[4]], 1.0).unwrap();
        assert_eq!(
            object(&mut session, 0, seal).image.unwrap().opacity,
            Some(0.5)
        );
        let want = shown(&session, 0);
        assert_saved(lib, &session, 0, &want);
    });
}

#[test]
fn a_seam_strip_is_copied_as_an_ordinary_seal() {
    with_lib(|lib| {
        let mut session = blank(lib, 300.0, 400.0);
        session.add_blank_page(300.0, 400.0).unwrap();
        session.add_blank_page(300.0, 400.0).unwrap();
        let seal = png(90, 90, |x, _| {
            if x % 30 < 15 {
                [200, 0, 0, 255]
            } else {
                [200, 0, 0, 0]
            }
        });
        let picture = SealPicture::decode("公章.png", &seal).unwrap();
        let (placed, _) = session
            .place_seam_seal(&[0, 1, 2], &picture, SeamEdge::Right, 90.0, None)
            .unwrap();
        let clip = session.copy(&placed.ids[..1]).unwrap();
        let (new, _) = session.paste(1, &clip, Some((100.0, 100.0))).unwrap();
        let pasted = object(&mut session, 1, new[0]).image.unwrap();
        assert_eq!((pasted.kind, pasted.seam), (ImageKind::Seal, None));
        for (page, &id) in placed.ids.iter().enumerate() {
            assert!(object(&mut session, page, id).image.unwrap().seam.is_some());
        }
        // 删整组骑缝章不带走粘出来的那一片
        session.delete_with_seam_group(&placed.ids[..1]).unwrap();
        assert_eq!(ids(&mut session, 1), new);
    });
}

/// 有图层的文件：第 1 页的蓝方块在图层里（默认看不见），右边的图像自己带 `/OC`；第 2 页同一个图层叫别的名字；第 3
/// 页没有图层。
fn layered() -> Vec<u8> {
    let pixels = "0000ff0000ff0000ff0000ff>";
    let page = |resources: &str, contents: u32| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << {resources} >> \
             /Contents {contents} 0 R >>"
        )
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [3 0 R] /D << /OFF [3 0 R] >> >> >>"
            .to_owned(),
        "<< /Type /Pages /Kids [5 0 R 7 0 R 9 0 R] /Count 3 >>".to_owned(),
        "<< /Type /OCG /Name (L) /Usage << /View << /ViewState /OFF >> >> >>".to_owned(),
        stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /ASCIIHexDecode /OC 3 0 R",
            pixels,
        ),
        page("/Properties << /L1 3 0 R >> /XObject << /ImL 4 0 R >>", 6),
        stream(
            "",
            "q 1 0 0 rg 10 10 50 50 re f Q\n/OC /L1 BDC q 0 0 1 rg 70 10 50 50 re f Q EMC\n\
             q 50 0 0 50 140 10 cm /ImL Do Q",
        ),
        page("/Properties << /Other 3 0 R >>", 8),
        stream("", ""),
        page("", 10),
        stream("", ""),
    ];
    assemble(&objects)
}

#[test]
fn layers_are_kept_in_the_same_document_and_dropped_in_another() {
    with_lib(|lib| {
        let mut session = open(lib, layered());
        let originals = ids(&mut session, 0);
        assert_eq!(originals.len(), 3);

        let in_layer = session.copy(&originals[1..2]).unwrap();
        session.paste(1, &in_layer, None).unwrap();
        let joined = contents(&session, 1).concat();
        let joined = String::from_utf8_lossy(&joined);
        assert!(joined.contains("/OC /Other BDC"), "还在图层里：{joined}");
        assert_eq!(
            shown(&session, 1).bgra(),
            picture(&load(lib, layered()), 2).bgra(),
            "图层默认看不见"
        );
        assert_eq!(
            refusal(session.paste(2, &in_layer, None)),
            "这几个对象在图层里，目标页上没有这个图层，只能粘回原来那一页"
        );
        // 粘回原来那一页
        session.paste(0, &in_layer, Some((95.0, 80.0))).unwrap();

        let own = session.copy(&originals[2..]).unwrap();
        assert_eq!(
            refusal(session.paste(1, &own, None)),
            "这几个对象自带图层设置，在本文档里复制会脱离图层，不能复制"
        );

        // 别的文档：看得见
        let mut other = blank(lib, 200.0, 100.0);
        other.paste(0, &in_layer, None).unwrap();
        other.paste(0, &own, None).unwrap();
        let visible = "q 0 0 1 rg 70 10 50 50 re f Q q 0 0 1 rg 140 10 50 50 re f Q";
        let want = rendered(lib, file(&[("/MediaBox [0 0 200 100]", visible)]));
        assert_same(&shown(&other, 0), &want, "跨文档");
        assert_saved(lib, &other, 0, &want);
    });
}

#[test]
fn refusals_leave_the_document_as_it_was() {
    with_lib(|lib| {
        let mut session = open(
            lib,
            file(&[
                (MEDIA, &all_kinds()),
                (MEDIA, "q 1 0 0 rg 0 0 10 10 re f Q"),
            ]),
        );
        let first = ids(&mut session, 0);
        let second = ids(&mut session, 1);
        let before = shown(&session, 0);

        assert!(matches!(session.copy(&[]), Err(EditError::NoTarget)));
        assert_eq!(
            refusal(session.copy(&[first[0], first[0]])),
            "ids 里有重复的对象"
        );
        assert!(matches!(
            session.copy(&[ObjectId(9999)]),
            Err(EditError::NoObject(_))
        ));
        assert_eq!(
            refusal(session.copy(&[first[0], second[0]])),
            "只能复制同一页上的对象"
        );
        assert_eq!(
            refusal(session.duplicate(&second, (f32::NAN, 0.0))),
            "偏移要是数"
        );
        let clip = session.copy(&second).unwrap();
        assert_eq!(
            refusal(session.paste(0, &clip, Some((f32::INFINITY, 0.0)))),
            "位置要是数"
        );
        assert!(session.paste(9, &clip, None).is_err());
        LIMIT.set(Some(10));
        let too_big = refusal(session.copy(&second));
        LIMIT.set(None);
        assert_eq!(too_big, "选中的内容太大，不能复制");
        assert_eq!(session.version(), 0);
        assert!(session.history().entries.is_empty());
        assert_eq!(shown(&session, 0).bgra(), before.bgra());

        // 识别出的文字层（一行整行拉伸，一行带每个字的位置）
        let layer = OcrLayer {
            engine: "test".to_owned(),
            lang: "en".to_owned(),
            lines: vec![
                OcrLayerLine {
                    text: "hidden".to_owned(),
                    quad: [(10.0, 10.0), (60.0, 10.0), (60.0, 20.0), (10.0, 20.0)],
                    chars: Vec::new(),
                },
                OcrLayerLine {
                    text: "AB".to_owned(),
                    quad: [(10.0, 30.0), (60.0, 30.0), (60.0, 40.0), (10.0, 40.0)],
                    chars: vec![[0.0, 0.2], [0.8, 1.0]],
                },
            ],
        };
        let (ocr, _) = session.set_ocr_layer(1, &layer).unwrap();
        assert_eq!(refusal(session.copy(&[ocr])), "识别出的文字层不能复制");

        // 套打底图不能复制，底图上面的可以
        let base = Base::open(lib, png(200, 100, |_, _| [200, 200, 200, 255])).unwrap();
        let preview = base.preview(0, 64).unwrap();
        let cut = BaseCut {
            page: 0,
            crop: [0.0, 0.0, preview.page_width, preview.page_height],
            scale: 1.0,
        };
        let mut form = open(lib, overlay::create(lib, &base, &cut).unwrap());
        let backdrop = objects(&mut form, 0)
            .into_iter()
            .find(|o| o.backdrop)
            .unwrap()
            .id;
        assert!(matches!(form.copy(&[backdrop]), Err(EditError::Locked)));
        let (new, _) = form.paste(0, &clip, Some((30.0, 30.0))).unwrap();
        form.duplicate(&new, (10.0, 10.0)).unwrap();
    });
}

#[test]
fn a_failed_check_takes_the_paste_back_and_tries_once_more_with_the_page_wrapped() {
    with_lib(|lib| {
        let all = all_kinds();
        let mut session = open(lib, file(&[(MEDIA, &all)]));
        let originals = ids(&mut session, 0);
        let before = shown(&session, 0);

        // 两次都不过：报错，和原来一样
        FAIL_CHECKS.set(2);
        assert_eq!(
            refusal(session.duplicate(&originals[..2], (10.0, -10.0))),
            CHANGED
        );
        assert_eq!(ids(&mut session, 0), originals);
        assert_eq!(session.version(), 0);
        assert!(session.history().entries.is_empty());
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
        assert_saved(lib, &session, 0, &before);

        // 第一次不过：套一层再试
        let mut session = open(lib, file(&[(MEDIA, &all)]));
        let originals = ids(&mut session, 0);
        FAIL_CHECKS.set(1);
        let (new, _) = session.duplicate(&originals[..1], (20.0, -80.0)).unwrap();
        assert_eq!(FAIL_CHECKS.get(), 0);
        let expected = format!("{all}\nq 1 0 0 1 20 -80 cm {} Q", KINDS[0].1);
        let want = rendered(lib, file(&[(MEDIA, &expected)]));
        assert_same(&shown(&session, 0), &want, "套一层以后");
        assert_saved(lib, &session, 0, &want);
        session.undo().unwrap();
        assert_same(&shown(&session, 0), &before, "撤销");
        assert_eq!(ids(&mut session, 0), originals);
        session.redo().unwrap();
        assert_eq!(ids(&mut session, 0).last(), new.first());
        assert_saved(lib, &session, 0, &want);

        // 没有内容的页套不上
        let clip = session.copy(&originals[..1]).unwrap();
        let mut empty = blank(lib, 200.0, 200.0);
        let version = empty.version();
        FAIL_CHECKS.set(1);
        assert_eq!(refusal(empty.paste(0, &clip, None)), CHANGED);
        assert!(ids(&mut empty, 0).is_empty());
        assert_eq!(empty.version(), version);
    });
}

/// 存出来的文件里嵌入的字体程序、图像各有几个。
fn embedded(bytes: &Arc<Vec<u8>>) -> (usize, usize) {
    let pdf = PdfDocument::load_shared(Arc::clone(bytes)).unwrap();
    let mut fonts = BTreeSet::new();
    let mut images = 0;
    for number in reachable_objects(&pdf) {
        let Some(object) = pdf.object(number) else {
            continue;
        };
        let Some(dict) = object.as_dict() else {
            continue;
        };
        for key in [&b"FontFile"[..], b"FontFile2", b"FontFile3"] {
            if let Some(PdfObject::Ref(file, _)) = dict.get(key) {
                fonts.insert(*file);
            }
        }
        if dict.get(b"Subtype").and_then(PdfObject::as_name) == Some(b"Image") {
            images += 1;
        }
    }
    (fonts.len(), images)
}

#[test]
fn pasting_ten_times_stores_fonts_and_pictures_once() {
    with_lib(|lib| {
        let page = "q 40 0 0 40 10 10 cm /Im1 Do Q\nq 40 0 0 40 60 10 cm /Im2 Do Q\n\
                    BT /F1 12 Tf 10 190 Td (form) Tj ET";
        // 中文要嵌字体；机器上没有覆盖中文的字体时只查图像
        let chinese = ComponentSpec {
            content: "提单号：BL-0042".to_owned(),
            ..component_spec(ComponentKind::Text)
        };
        let mut session = open(lib, file(&[("/MediaBox [0 0 600 800]", page)]));
        let embedded_font = session.place_component(0, &chinese, (20.0, 700.0)).is_ok();
        session
            .place_image(
                0,
                ImageKind::Seal,
                ImageAsset::decode("章.png", stamp_png()).unwrap(),
                (300.0, 300.0),
            )
            .unwrap();
        let base = session.save_full().unwrap().bytes;
        let once = embedded(&base);
        assert!(
            once.0 >= usize::from(embedded_font) && once.1 >= 4,
            "{once:?}"
        );
        println!("嵌入字体程序 {} 个、图像 {} 个", once.0, once.1);

        let mut session = open(lib, base.to_vec());
        let all = ids(&mut session, 0);
        let clip = session.copy(&all).unwrap();
        session.add_blank_page(600.0, 800.0).unwrap();
        let spot = |i: u32| (100.0 + 40.0 * i as f32, 100.0 + 60.0 * i as f32);
        for i in 0..10 {
            session.paste(1, &clip, Some(spot(i))).unwrap();
            session
                .duplicate(&all[..1], (0.0, 10.0 * i as f32))
                .unwrap();
        }
        let full = session.save_full().unwrap().bytes;
        let appended = session.save_incremental().unwrap().bytes;
        println!(
            "原文件 {} 字节；粘贴 10 次、复制 10 次以后完整保存 {}、增量保存 {}",
            base.len(),
            full.len(),
            appended.len()
        );
        assert_eq!(embedded(&full), once, "完整保存");
        assert_eq!(embedded(&appended), once, "增量保存");

        let mut other = blank(lib, 600.0, 800.0);
        for i in 0..10 {
            other.paste(0, &clip, Some(spot(i))).unwrap();
        }
        let full = other.save_full().unwrap().bytes;
        println!("粘到新文档 10 次：{} 字节", full.len());
        assert_eq!(embedded(&full), once, "另一份文档");
        assert_same(
            &picture(&load(lib, full.to_vec()), 0),
            &shown(&other, 0),
            "并起来以后画面不变",
        );
    });
}

#[test]
fn copying_a_few_objects_off_a_crowded_page_is_quick() {
    with_lib(|lib| {
        for count in [100, 10_000] {
            let content = (0..count)
                .map(|i| {
                    let gray = (i % 7) as f32 / 10.0;
                    format!("q {gray} g {} {} 1 1 re f Q", i % 190, (i / 190) % 190)
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut session = open(lib, file(&[(MEDIA, &content)]));
            let all = ids(&mut session, 0);
            assert_eq!(all.len(), count);
            let started = Instant::now();
            let clip = session.copy(&all[..3]).unwrap();
            let copied = started.elapsed();
            let started = Instant::now();
            session.paste(0, &clip, Some((100.0, 100.0))).unwrap();
            let pasted = started.elapsed();
            println!("{count} 个对象的页上复制 3 个：复制 {copied:?}，粘贴 {pasted:?}");
            assert!(copied.as_secs() < 20 && pasted.as_secs() < 20);
        }
    });
}

#[test]
fn pasting_onto_a_page_that_only_takes_additions_keeps_what_was_there() {
    with_lib(|lib| {
        let type3 = std::fs::read(samples().join("text-type3.pdf")).unwrap();
        let original = picture(&load(lib, type3.clone()), 0);
        let mut target = open(lib, type3);
        assert!(
            target.check_fidelity(0).unwrap().is_some(),
            "只能叠加内容的页"
        );

        let mut source = open(lib, file(&[(MEDIA, "q 1 0 0 rg 20 20 40 40 re f Q")]));
        let all = ids(&mut source, 0);
        let clip = source.copy(&all).unwrap();
        let (new, _) = target.paste(0, &clip, Some((270.0, 100.0))).unwrap();
        let got = shown(&target, 0);
        // 只多了一个红方块（页面高 200：图上是 500..580 × 160..240）：其它地方一个像素也没变
        for y in 0..got.height() {
            for x in 0..got.width() {
                if (500..580).contains(&x) && (160..240).contains(&y) {
                    assert_eq!(got.pixel(x, y), [0, 0, 255, 255], "({x}, {y})");
                } else if !((499..581).contains(&x) && (159..241).contains(&y)) {
                    assert_eq!(got.pixel(x, y), original.pixel(x, y), "({x}, {y})");
                }
            }
        }
        assert_saved(lib, &target, 0, &got);
        target.duplicate(&new, (-30.0, 0.0)).unwrap();
        target.undo().unwrap();
        target.undo().unwrap();
        assert_eq!(shown(&target, 0).bgra(), original.bgra());
        assert!(target.check_fidelity(0).unwrap().is_some());
    });
}

/// 把样本里每一页的对象全部复制、原位粘到一页同样大的空白页上，画面和原页（隐藏图层打开）一样。
#[test]
fn every_sample_page_pastes_into_a_blank_page_looking_the_same() {
    with_lib(|lib| {
        let mut files: Vec<_> = std::fs::read_dir(samples())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "pdf"))
            .collect();
        files.sort();
        let mut report = Vec::new();
        let mut refused = Vec::new();
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let bytes = std::fs::read(&path).unwrap();
            let Ok(doc) = Document::load_bytes(lib, bytes.clone(), None) else {
                continue;
            };
            let mut source = Session::from_document(lib, doc);
            // 粘到别的文档里的东西总是看得见
            let visible = reveal_view_layers(&bytes).unwrap().unwrap_or(bytes);
            let visible = load(lib, visible);
            for page in 0..source.page_count() {
                let ids: Vec<ObjectId> = source
                    .objects(page)
                    .unwrap()
                    .into_iter()
                    .filter(|object| !object.backdrop && !object.ocr_text)
                    .map(|object| object.id)
                    .collect();
                if ids.is_empty() {
                    continue;
                }
                let clip = match source.copy(&ids) {
                    Ok(clip) => clip,
                    Err(error) => {
                        refused.push(format!("{name} 第 {page} 页：{error}"));
                        continue;
                    }
                };
                let geometry = source.document().page_geometry(page).unwrap();
                let mut target = blank(lib, geometry.width, geometry.height);
                if let Err(error) = target.paste(0, &clip, None) {
                    report.push(format!("{name} 第 {page} 页粘贴：{error}"));
                    continue;
                }
                let thresholds = Thresholds::default();
                let result = compare(&shown(&target, 0), &picture(&visible, page), &thresholds);
                if !result.passes(&thresholds) {
                    report.push(format!("{name} 第 {page} 页画面不一样：{result:?}"));
                }
            }
        }
        assert!(report.is_empty(), "{}", report.join("\n"));
        // PDFium 重新生成内容流时写不出 Type3 字体的字，这种页上的文字不能复制
        assert_eq!(
            refused,
            [
                format!("text-type3-multistream.pdf 第 0 页：{CHANGED}"),
                format!("text-type3.pdf 第 0 页：{CHANGED}"),
            ]
        );
    });
}

#[test]
fn saved_pages_keep_every_graphics_state_their_content_names() {
    with_lib(|lib| {
        // 对象自己的图形状态把默认值全设了一遍：生成的流开头那句默认状态没有对象记着，PDFium 下次生成时就删
        let parts = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
             /Resources << /ExtGState << /Full 5 0 R >> >> /Contents 4 0 R >>"
                .to_owned(),
            stream("", "q /Full gs 1 0 0 rg 10 150 40 40 re f Q"),
            "<< /Type /ExtGState /BM /Normal /CA 1 /ca 1 /SA true >>".to_owned(),
        ];
        let mut session = open(lib, assemble(&parts));
        let original: Vec<ObjectId> = objects(&mut session, 0).iter().map(|o| o.id).collect();
        let clip = session.copy(&original).unwrap();
        session.paste(0, &clip, Some((50.0, 50.0))).unwrap();
        session.paste(0, &clip, Some((100.0, 50.0))).unwrap();
        let want = shown(&session, 0);
        assert_saved(lib, &session, 0, &want);

        // 存盘重开以后再往这一页加东西
        let mut again = open(lib, session.save_full().unwrap().bytes.to_vec());
        again
            .insert_shape(
                0,
                &ShapeSpec {
                    kind: ShapeKind::Rect,
                    from: (150.0, 20.0),
                    to: (190.0, 60.0),
                    radius: 0.0,
                    fill: Some(Paint::Rgb([0, 128, 0])),
                    stroke: None,
                    line_width: 1.0,
                    dash: LineDash::Solid,
                    opacity: 1.0,
                },
            )
            .unwrap();
        let want = shown(&again, 0);
        assert_saved(lib, &again, 0, &want);
    });
}

#[test]
fn a_page_whose_forms_borrow_its_resources_takes_pastes_and_copies() {
    with_lib(|lib| {
        // 内容组没带资源，用页面的字体。打开时给它补了自己的一份（[`crate::prepare`]），往页上加东西、复制它都照常
        let parts = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 5 0 R >> \
             /XObject << /Fm 6 0 R >> >> /Contents 4 0 R >>"
                .to_owned(),
            stream("", "q /Fm Do Q"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Courier-Bold >>".to_owned(),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 200]",
                "BT /F1 40 Tf 10 100 Td (Hello) Tj ET",
            ),
        ];
        let mut session = open(lib, assemble(&parts));
        let want = shown(&session, 0);
        let form: Vec<ObjectId> = objects(&mut session, 0).iter().map(|o| o.id).collect();
        let clip = {
            let mut source = blank(lib, 200.0, 200.0);
            let id = source
                .insert_shape(
                    0,
                    &ShapeSpec {
                        kind: ShapeKind::Rect,
                        from: (10.0, 10.0),
                        to: (40.0, 30.0),
                        radius: 0.0,
                        fill: Some(Paint::Rgb([0, 128, 0])),
                        stroke: None,
                        line_width: 1.0,
                        dash: LineDash::Solid,
                        opacity: 1.0,
                    },
                )
                .unwrap()
                .0;
            source.copy(&[id]).unwrap()
        };
        session.paste(0, &clip, None).unwrap();
        let pasted = shown(&session, 0);
        // 内容组画的字在页面中间，粘上的方块在左上角
        let word = |bitmap_of: &Document<'_>| corner(bitmap_of, 0, (0.0, 60.0), (150.0, 60.0));
        assert_same(
            &word(session.document()),
            &word(&load(lib, assemble(&parts))),
            "内容组不变",
        );
        assert_saved(lib, &session, 0, &pasted);
        // 复制内容组本身，粘到空白页上画得一样
        let copied = session.copy(&form).unwrap();
        let mut other = blank(lib, 200.0, 200.0);
        other.paste(0, &copied, None).unwrap();
        assert_same(&shown(&other, 0), &want, "复制到别的文档");
    });
}
