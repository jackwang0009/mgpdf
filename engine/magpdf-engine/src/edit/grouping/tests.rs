//! 编组、对象的名字和锁定（《接口协议》6.5 `edit.group`、`edit.ungroup`、`edit.setMeta`）：写进文件、保存重开、
//! 撤销；几个对象共用一份标记清单、带标签的 PDF、分成几条内容流的页、只能叠加内容的页；锁定拦哪些命令；复制
//! 粘贴、换对象的命令带着标记走；样本库整库编组再取消。

use std::cell::Cell;
use std::path::{Path, PathBuf};

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use magpdf_content::PdfDocument;
use magpdf_content::content::Content;
use magpdf_content::pdf::pages::walk_pages;
use magpdf_ipc::messages::{Color, ColorSpace, GroupInfo, LineDash, ShapeKind};
use pdfium_sys::{
    Bitmap, ContentMark, Document, Library, MarkValue, Matrix, PageObject, RenderOptions,
    TextRenderMode,
};

use super::UNKEPT;
use crate::component::{ComponentKind, ComponentSpec, OwnedValue};
use crate::edit::{
    EditError, ObjectId, ObjectSummary, Paint, PathStyle, Session, ShapeSpec, TextScope, ZOrder,
};
use crate::image_component::{ImageAsset, ImageKind, SealPicture, SeamEdge};

thread_local! {
    /// 下一次改完核对算没过（测撤回用）。
    static FAIL_CHECK: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn fail_check() -> bool {
    FAIL_CHECK.replace(false)
}

/// 四个互不重叠的对象：红、绿、蓝三个方块和一行字。
const FOUR: &str = "q 1 0 0 rg 10 150 30 30 re f Q q 0 1 0 rg 50 150 30 30 re f Q \
                    q 0 0 1 rg 90 150 30 30 re f Q BT /F1 16 Tf 0 0 0 rg 130 160 Td (Text) Tj ET";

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

/// 一份文件：每页给几条内容流，页面 200×200。资源里有字体 F1、图片 Im1、内容组 Fm0、图层属性 MC0。
fn document(pages: &[&[&str]]) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /ON [6 0 R] >> >> >>"
            .to_owned(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
        stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /ASCIIHexDecode",
            "ff000000ff000000ffffff00>",
        ),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 40 40]",
            "0 0.6 0 rg 0 0 18 40 re f 0 0 1 rg 22 0 18 40 re f",
        ),
        "<< /Type /OCG /Name (Layer1) >>".to_owned(),
    ];
    let resources = "<< /Font << /F1 3 0 R >> /XObject << /Im1 4 0 R /Fm0 5 0 R >> \
                     /Properties << /MC0 6 0 R >> >>";
    let mut kids = Vec::new();
    for streams in pages {
        let page = objects.len() + 1;
        kids.push(format!("{page} 0 R"));
        let contents: Vec<String> = (0..streams.len())
            .map(|i| format!("{} 0 R", page + 1 + i))
            .collect();
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources {resources} \
             /Contents [{}] >>",
            contents.join(" ")
        ));
        for data in *streams {
            objects.push(stream("", data));
        }
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        kids.len()
    );
    assemble(&objects)
}

/// 带标签的一页：第一段是两行字（MCID 0），第二段是两个方块（MCID 1），结构树引用这两个 MCID。
fn tagged() -> Vec<u8> {
    assemble(&[
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 6 0 R >>"
            .to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 5 0 R >> >> \
         /Contents 4 0 R /StructParents 0 >>"
            .to_owned(),
        stream(
            "",
            "/P << /MCID 0 >> BDC BT /F1 12 Tf 10 170 Td (First line) Tj ET \
             BT /F1 12 Tf 10 150 Td (Second line) Tj ET EMC\n\
             /P << /MCID 1 >> BDC q 1 0 0 rg 10 100 30 30 re f Q q 0 0 1 rg 50 100 30 30 re f Q EMC",
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        "<< /Type /StructTreeRoot /K [7 0 R 8 0 R] /ParentTree 9 0 R /ParentTreeNextKey 1 >>"
            .to_owned(),
        "<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 0 >>".to_owned(),
        "<< /Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 1 >>".to_owned(),
        "<< /Nums [0 [7 0 R 8 0 R]] >>".to_owned(),
    ])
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

fn picture(name: &str) -> ImageAsset {
    let bytes = png(16, 16, |x, y| [(x * 16) as u8, (y * 16) as u8, 60, 255]);
    ImageAsset::decode(name, bytes).unwrap()
}

fn component(kind: ComponentKind, content: &str) -> ComponentSpec {
    ComponentSpec {
        kind,
        content: content.to_owned(),
        size: kind.default_size(),
        ec_level: None,
        color: None,
        border: None,
        date_format: None,
        checkbox: None,
        extra: Default::default(),
    }
}

fn rectangle(x: f32, y: f32) -> ShapeSpec {
    ShapeSpec {
        kind: ShapeKind::Rect,
        from: (x, y),
        to: (x + 30.0, y + 20.0),
        radius: 0.0,
        fill: Some(Paint::Rgb([200, 120, 0])),
        stroke: Some(Paint::Rgb([0, 0, 0])),
        line_width: 1.0,
        dash: LineDash::Solid,
        opacity: 1.0,
    }
}

// ---- 小工具 ----

fn with_lib(f: impl FnOnce(&Library)) {
    let _guard = crate::pdfium_lock::lock();
    let lib = Library::init().unwrap();
    f(&lib);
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

fn object(session: &mut Session<'_>, page: usize, id: ObjectId) -> ObjectSummary {
    objects(session, page)
        .into_iter()
        .find(|o| o.id == id)
        .unwrap()
}

/// 每个对象所在的组，从最外层到最里层。
fn chains(session: &mut Session<'_>, page: usize) -> Vec<Vec<String>> {
    objects(session, page)
        .iter()
        .map(|o| o.groups.iter().map(|g| g.id.clone()).collect())
        .collect()
}

fn names(session: &mut Session<'_>, page: usize) -> Vec<Option<String>> {
    objects(session, page).into_iter().map(|o| o.name).collect()
}

fn locks(session: &mut Session<'_>, page: usize) -> Vec<bool> {
    objects(session, page).iter().map(|o| o.locked).collect()
}

/// 一层标记内容写成 `名字{键=值,…}`。
fn describe(mark: ContentMark<'_>) -> String {
    let params: Vec<String> = mark
        .keys()
        .into_iter()
        .map(|key| {
            let value = match mark.value(&key) {
                Some(MarkValue::Bytes(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                Some(MarkValue::Number(number)) => number.to_string(),
                _ => "?".to_owned(),
            };
            format!("{key}={value}")
        })
        .collect();
    if params.is_empty() {
        mark.name()
    } else {
        format!("{}{{{}}}", mark.name(), params.join(","))
    }
}

/// 按内容流重新解析，每个对象身上的标记内容（从外到内）。
fn marks(session: &Session<'_>, page: usize) -> Vec<Vec<String>> {
    let page = session.document().load_page(page).unwrap();
    page.objects()
        .map(|object| object.marks().map(describe).collect())
        .collect()
}

fn group_mark(id: &str) -> String {
    format!("MagGroup{{ID={id}}}")
}

/// 每个对象身上的 MCID。
fn mcids(session: &Session<'_>, page: usize) -> Vec<Vec<String>> {
    let page = session.document().load_page(page).unwrap();
    page.objects()
        .map(|object| {
            object
                .marks()
                .filter_map(|mark| mark.number(c"MCID"))
                .map(|number| number.to_string())
                .collect()
        })
        .collect()
}

fn page_text(session: &Session<'_>, page: usize) -> String {
    let page = session.document().load_page(page).unwrap();
    let text = page.text().unwrap();
    (0..text.char_count())
        .filter_map(|i| text.unicode(i).and_then(char::from_u32))
        .collect()
}

/// 存出来的文件里这一页的内容流，接在一起。
fn content(session: &Session<'_>, page: usize) -> String {
    let saved = session.save_full().unwrap();
    let pdf = PdfDocument::load_shared(saved.bytes).unwrap();
    let info = walk_pages(&pdf).swap_remove(page).unwrap();
    let content = Content::read(&pdf, &info.contents);
    String::from_utf8_lossy(&content.data).into_owned()
}

fn shown(session: &Session<'_>, page: usize) -> Bitmap {
    let page = session.document().load_page(page).unwrap();
    page.render(RenderOptions::dpi(144.0)).unwrap()
}

/// 完整保存、增量保存各存一份，分别重新打开。
fn reopened<'lib>(lib: &'lib Library, session: &Session<'_>) -> [Session<'lib>; 2] {
    let full = session.save_full().unwrap();
    let appended = session.save_incremental().unwrap();
    [
        open(lib, full.bytes.to_vec()),
        open(lib, appended.bytes.to_vec()),
    ]
}

fn last_label(session: &Session<'_>) -> String {
    let history = session.history();
    history.entries[history.applied - 1].label.clone()
}

#[track_caller]
fn refusal<T: std::fmt::Debug>(result: Result<T, EditError>) -> String {
    match result {
        Err(EditError::Argument(message)) => message,
        other => panic!("{other:?}"),
    }
}

#[track_caller]
fn assert_locked<T: std::fmt::Debug>(result: Result<T, EditError>, what: &str) {
    assert!(
        matches!(result, Err(EditError::UserLocked)),
        "{what}：{result:?}"
    );
}

fn shift(dx: f32, dy: f32) -> Matrix {
    Matrix {
        e: dx,
        f: dy,
        ..Matrix::IDENTITY
    }
}

// ---- 编组、取消 ----

#[test]
fn grouping_keeps_the_order_and_the_picture_and_is_saved() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR]]));
        let originals = ids(&mut session, 0);
        let before = shown(&session, 0);
        assert!(marks(&session, 0).iter().all(Vec::is_empty));

        // 中间夹着别的对象
        let (group, change) = session.group(&[originals[2], originals[0]]).unwrap();
        assert_eq!(group.len(), 8);
        assert!(
            group.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')),
            "{group}"
        );
        assert_eq!(change.pages.len(), 1);
        let mut modified = change.pages[0].modified.clone();
        modified.sort_unstable();
        assert_eq!(modified, [originals[0], originals[2]]);
        assert_eq!(last_label(&session), "编组 2 个对象");
        assert_eq!(ids(&mut session, 0), originals, "上下顺序、编号不变");
        assert_eq!(shown(&session, 0).bgra(), before.bgra(), "画面不变");
        let member = vec![group_mark(&group)];
        let grouped = vec![member.clone(), Vec::new(), member.clone(), Vec::new()];
        assert_eq!(marks(&session, 0), grouped);
        let summary = object(&mut session, 0, originals[0]);
        let info = GroupInfo {
            id: group.clone(),
            name: None,
            locked: None,
        };
        assert_eq!(summary.groups, [info]);
        assert!(summary.name.is_none() && !summary.locked);

        for mut again in reopened(lib, &session) {
            assert_eq!(marks(&again, 0), grouped);
            assert_eq!(shown(&again, 0).bgra(), before.bgra());
            assert_eq!(chains(&mut again, 0)[2], std::slice::from_ref(&group));
        }

        let done = content(&session, 0);
        session.undo().unwrap();
        assert!(marks(&session, 0).iter().all(Vec::is_empty));
        assert_eq!(ids(&mut session, 0), originals);
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
        let undone = content(&session, 0);
        assert!(!undone.contains("MagGroup"));
        session.redo().unwrap();
        assert_eq!(marks(&session, 0), grouped);
        assert_eq!(content(&session, 0), done, "重做和做完时一个字节不差");
        session.undo().unwrap();
        assert_eq!(content(&session, 0), undone, "撤销和上次撤销一个字节不差");
    });
}

#[test]
fn groups_nest_and_ungroup_takes_off_one_level() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR]]));
        let o = ids(&mut session, 0);
        let before = shown(&session, 0);
        let (inner, _) = session.group(&o[..2]).unwrap();
        let (outer, _) = session.group(&o[..3]).unwrap();
        assert_ne!(inner, outer);
        let both = vec![outer.clone(), inner.clone()];
        let nested = vec![both.clone(), both, vec![outer.clone()], Vec::new()];
        assert_eq!(chains(&mut session, 0), nested);
        assert_eq!(
            marks(&session, 0)[0],
            [group_mark(&outer), group_mark(&inner)]
        );
        // 写进文件：外面的组在外面，挨着的成员写成一段
        let written = content(&session, 0);
        assert!(written.find(&outer).unwrap() < written.find(&inner).unwrap());
        assert_eq!(written.matches(outer.as_str()).count(), 1, "{written}");
        assert_eq!(written.matches(inner.as_str()).count(), 1, "{written}");
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
        for mut again in reopened(lib, &session) {
            assert_eq!(chains(&mut again, 0), nested);
        }

        // 取消：去掉最外层，整组都去掉，不用把成员写全
        session.ungroup(&[o[2]]).unwrap();
        assert_eq!(last_label(&session), "取消编组");
        let only_inner = vec![
            vec![inner.clone()],
            vec![inner.clone()],
            Vec::new(),
            Vec::new(),
        ];
        assert_eq!(chains(&mut session, 0), only_inner);
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
        session.ungroup(&[o[1], o[3]]).unwrap();
        assert!(chains(&mut session, 0).iter().all(Vec::is_empty));
        assert!(!content(&session, 0).contains("MagGroup"));
        assert_eq!(refusal(session.ungroup(&[o[0]])), "选中的对象不在编组里");

        session.undo().unwrap();
        assert_eq!(chains(&mut session, 0), only_inner);
        session.undo().unwrap();
        assert_eq!(chains(&mut session, 0), nested);
        session.redo().unwrap();
        session.redo().unwrap();
        assert!(chains(&mut session, 0).iter().all(Vec::is_empty));
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
    });
}

#[test]
fn grouping_refuses_what_the_rules_forbid() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR], &[FOUR]]));
        let a = ids(&mut session, 0);
        let b = ids(&mut session, 1);
        let start = session.version();
        let too_few = "至少要选两个对象才能编组";
        assert_eq!(refusal(session.group(&[a[0]])), too_few);
        assert_eq!(refusal(session.group(&[a[0], a[0]])), too_few);
        assert_eq!(
            refusal(session.group(&[a[0], b[0]])),
            "只能把同一页上的对象编成一组"
        );
        assert_eq!(refusal(session.ungroup(&[a[0]])), "选中的对象不在编组里");
        assert!(matches!(
            session.group(&[a[0], ObjectId(999)]),
            Err(EditError::NoObject(_))
        ));
        assert_eq!(
            refusal(session.set_meta(&[a[0], b[0]], None, Some(true))),
            "只能一起改同一页上的对象"
        );
        assert_eq!(
            refusal(session.set_meta(&[a[0]], None, None)),
            "名称、锁定至少给一样"
        );
        assert_eq!(
            refusal(session.set_meta(&[a[0]], Some(&"字".repeat(201)), None)),
            "名称最长 200 个字"
        );
        assert_eq!(
            refusal(session.set_group_meta(0, "0123abcd", Some("x"), None)),
            "没有这个编组"
        );
        assert_eq!(session.version(), start);
        assert!(!session.can_undo());

        session.group(&a[..2]).unwrap();
        let version = session.version();
        let partly = "编组里的对象要一起选上";
        assert_eq!(refusal(session.group(&[a[0], a[2]])), partly);
        assert_eq!(refusal(session.group(&[a[2], a[1]])), partly);
        assert_eq!(session.version(), version);
        // 200 个字正好可以
        session
            .set_meta(&[a[0]], Some(&"字".repeat(200)), None)
            .unwrap();
        assert_eq!(object(&mut session, 0, a[0]).name, Some("字".repeat(200)));
    });
}

// ---- 名字、锁定 ----

#[test]
fn names_and_locks_are_written_into_the_file() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR]]));
        let o = ids(&mut session, 0);
        let before = shown(&session, 0);
        // 控制字符、首尾空白去掉
        session
            .set_meta(&[o[0]], Some("  毛重\u{7}标签\t\n"), None)
            .unwrap();
        assert_eq!(last_label(&session), "改对象名称");
        assert_eq!(
            object(&mut session, 0, o[0]).name.as_deref(),
            Some("毛重标签")
        );
        let written = content(&session, 0).to_uppercase();
        assert!(written.contains("<FEFF6BDB91CD68077B7E>"), "{written}");

        session.set_meta(&[o[0]], None, Some(true)).unwrap();
        assert_eq!(last_label(&session), "锁定 1 个对象");
        let summary = object(&mut session, 0, o[0]);
        assert!(summary.locked);
        assert_eq!(summary.name.as_deref(), Some("毛重标签"));
        assert_eq!(marks(&session, 0)[0].len(), 1);

        // 和现在一样时什么也不做
        let version = session.version();
        let change = session
            .set_meta(&[o[0]], Some("毛重标签"), Some(true))
            .unwrap();
        assert!(change.pages.is_empty());
        assert_eq!(session.version(), version);

        // 名字去掉，锁留着
        session.set_meta(&[o[0]], Some(""), None).unwrap();
        let summary = object(&mut session, 0, o[0]);
        assert!(summary.name.is_none() && summary.locked);
        assert_eq!(marks(&session, 0)[0], ["MagPDF{Lock=1}"]);
        session.set_meta(&[o[0]], None, Some(false)).unwrap();
        assert_eq!(last_label(&session), "解锁 1 个对象");
        assert!(marks(&session, 0)[0].is_empty(), "两样都没有就去掉这一层");
        assert!(!content(&session, 0).contains("MagPDF"));

        // 纯 ASCII 直接写；几个对象一起改，挨着的写成一段
        session
            .set_meta(&[o[1], o[2]], Some("pair"), Some(true))
            .unwrap();
        assert_eq!(last_label(&session), "改对象名称和锁定");
        let written = content(&session, 0);
        assert!(written.contains("(pair)"), "{written}");
        assert_eq!(written.matches("MagPDF").count(), 1, "{written}");
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
        let pair = Some("pair".to_owned());
        for mut again in reopened(lib, &session) {
            assert_eq!(
                names(&mut again, 0),
                [None, pair.clone(), pair.clone(), None]
            );
            assert_eq!(locks(&mut again, 0), [false, true, true, false]);
        }

        while session.can_undo() {
            session.undo().unwrap();
        }
        assert!(marks(&session, 0).iter().all(Vec::is_empty));
        while session.can_redo() {
            session.redo().unwrap();
        }
        assert_eq!(locks(&mut session, 0), [false, true, true, false]);
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
    });
}

#[test]
fn a_group_has_its_own_name_and_lock() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR]]));
        let o = ids(&mut session, 0);
        let before = shown(&session, 0);
        let (group, _) = session.group(&o[..2]).unwrap();
        session
            .set_group_meta(0, &group, Some("运单"), Some(true))
            .unwrap();
        assert_eq!(last_label(&session), "改编组名称和锁定");
        let info = GroupInfo {
            id: group.clone(),
            name: Some("运单".to_owned()),
            locked: Some(true),
        };
        let all = objects(&mut session, 0);
        for summary in &all[..2] {
            assert_eq!(summary.groups, std::slice::from_ref(&info));
            assert!(summary.locked, "组锁着，里面的对象也算锁着");
            assert!(summary.name.is_none(), "组名不是对象名");
        }
        assert!(!all[2].locked && all[2].groups.is_empty());

        let version = session.version();
        session
            .set_group_meta(0, &group, Some("运单"), None)
            .unwrap();
        assert_eq!(session.version(), version, "一样的不算改");
        for mut again in reopened(lib, &session) {
            assert_eq!(
                objects(&mut again, 0)[1].groups,
                std::slice::from_ref(&info)
            );
        }

        // 组锁着：里面的对象改不了，组外的照常
        assert_locked(session.transform(&[o[1]], shift(5.0, 0.0)), "移动");
        assert_locked(session.delete(&[o[0]]), "删除");
        assert_locked(session.ungroup(&[o[0]]), "取消编组");
        assert_locked(session.group(&[o[0], o[1], o[2]]), "编组");
        session.delete(&[o[2]]).unwrap();
        session.undo().unwrap();

        session
            .set_group_meta(0, &group, None, Some(false))
            .unwrap();
        assert_eq!(last_label(&session), "解锁编组");
        session.transform(&[o[1]], shift(5.0, 0.0)).unwrap();
        session.undo().unwrap();
        session.set_group_meta(0, &group, Some(""), None).unwrap();
        assert_eq!(last_label(&session), "改编组名称");
        let plain = GroupInfo {
            id: group.clone(),
            name: None,
            locked: None,
        };
        assert_eq!(objects(&mut session, 0)[0].groups, [plain]);
        assert_eq!(marks(&session, 0)[0], [group_mark(&group)]);
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
    });
}

#[test]
fn the_top_object_decides_group_settings_and_unknown_marks_stay() {
    let page = "\
        /MagGroup << /ID (0a0b0c0d) /Name (Old) /Lock (1) >> BDC q 1 0 0 rg 10 150 30 30 re f Q EMC\n\
        /MagGroup << /Note (x) >> BDC q 0 1 0 rg 50 150 30 30 re f Q EMC\n\
        /MagGroup << /ID (0a0b0c0d) /Name (New) >> BDC q 0 0 1 rg 90 150 30 30 re f Q EMC\n\
        /MagPDF << /Name (Int) /Lock 1 >> BDC q 0 g 130 150 30 30 re f Q EMC";
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[page]]));
        let all = objects(&mut session, 0);
        let new = GroupInfo {
            id: "0a0b0c0d".to_owned(),
            name: Some("New".to_owned()),
            locked: None,
        };
        assert_eq!(all[0].groups, std::slice::from_ref(&new));
        assert!(!all[0].locked, "以最上面那个对象的为准");
        assert!(all[1].groups.is_empty(), "没有 /ID 的不当编组");
        assert_eq!(all[2].groups, [new]);
        assert!(all[3].locked, "整数 1 也认");
        assert_eq!(all[3].name.as_deref(), Some("Int"));

        session.set_meta(&[all[3].id], None, Some(false)).unwrap();
        session.group(&[all[1].id, all[3].id]).unwrap();
        assert!(content(&session, 0).contains("/Note"), "原样留着");
        assert_eq!(marks(&session, 0)[1].len(), 2);
        // 整组取消：两份属性不一样的也都去掉
        session.ungroup(&[all[0].id]).unwrap();
        let marks = marks(&session, 0);
        assert!(marks[0].is_empty() && marks[2].is_empty(), "{marks:?}");
    });
}

// ---- 几个对象共用一份标记清单 ----

const SHARED: &str = "\
    /OC /MC0 BDC q 1 0 0 rg 10 150 30 30 re f Q q 0 1 0 rg 50 150 30 30 re f Q \
    q 0 0 1 rg 90 150 30 30 re f Q EMC\n\
    /P << /MCID 0 >> BDC q 0.5 g 10 100 30 30 re f Q q 0.2 g 50 100 30 30 re f Q EMC\n\
    /Artifact BMC q 1 1 0 rg 90 100 30 30 re f Q q 0 1 1 rg 130 100 30 30 re f Q EMC\n\
    q 0 g 10 50 30 30 re f Q q 0 g 50 50 30 30 re f Q";

#[test]
fn objects_sharing_one_mark_list_are_changed_one_by_one() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[SHARED]]));
        let o = ids(&mut session, 0);
        assert_eq!(o.len(), 9);
        let before = shown(&session, 0);
        let original = marks(&session, 0);
        assert!(original[0][0].starts_with("OC{"), "{original:?}");
        assert_eq!(original[3], ["P{MCID=0}"]);
        assert_eq!(original[5], ["Artifact"]);
        assert!(original[7].is_empty());

        // 只有点到的那个对象多一层，和它共用一份清单的不变
        let expect = |changed: &[(usize, &str)]| {
            let mut want = original.clone();
            for &(at, mark) in changed {
                want[at].push(mark.to_owned());
            }
            want
        };
        let (group, _) = session.group(&[o[0], o[3]]).unwrap();
        let member = group_mark(&group);
        assert_eq!(marks(&session, 0), expect(&[(0, &member), (3, &member)]));
        let written = content(&session, 0);
        assert!(
            written.contains("/OC /MC0 BDC"),
            "按资源名字写的照旧：{written}"
        );
        assert_eq!(written.matches("/MCID 0").count(), 1, "{written}");

        session.set_meta(&[o[1]], None, Some(true)).unwrap();
        session.set_meta(&[o[5]], Some("a"), None).unwrap();
        session.set_meta(&[o[7]], Some("b"), None).unwrap();
        session.set_meta(&[o[4]], Some("c"), None).unwrap();
        let lock = "MagPDF{Lock=1}";
        assert_eq!(
            marks(&session, 0),
            expect(&[
                (0, &member),
                (1, lock),
                (3, &member),
                (4, "MagPDF{Name=c}"),
                (5, "MagPDF{Name=a}"),
                (7, "MagPDF{Name=b}"),
            ])
        );
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
        let changed = marks(&session, 0);
        for again in reopened(lib, &session) {
            assert_eq!(marks(&again, 0), changed);
            assert_eq!(shown(&again, 0).bgra(), before.bgra());
        }

        // 去掉之后标记和原来一样，原来挨着写成一段的还是一段
        session.ungroup(&[o[3]]).unwrap();
        for at in [1, 5, 7, 4] {
            session.set_meta(&[o[at]], Some(""), Some(false)).unwrap();
        }
        assert_eq!(marks(&session, 0), original);
        let written = content(&session, 0);
        for tag in ["/OC /MC0 BDC", "/MCID 0", "/Artifact"] {
            assert_eq!(written.matches(tag).count(), 1, "{tag}：{written}");
        }
        while session.can_undo() {
            session.undo().unwrap();
        }
        assert_eq!(marks(&session, 0), original);
        assert_eq!(ids(&mut session, 0), o);
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
    });
}

#[test]
fn existing_groups_around_several_objects_nest_and_split_properly() {
    let page = "/MagGroup << /ID (0000000a) >> BDC q 1 0 0 rg 10 150 30 30 re f Q \
                q 0 1 0 rg 50 150 30 30 re f Q EMC q 0 0 1 rg 90 150 30 30 re f Q";
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[page]]));
        let o = ids(&mut session, 0);
        let old = group_mark("0000000a");
        let (new, _) = session.group(&o).unwrap();
        let outer = group_mark(&new);
        assert_eq!(
            marks(&session, 0),
            [
                vec![outer.clone(), old.clone()],
                vec![outer.clone(), old.clone()],
                vec![outer.clone()],
            ]
        );
        let written = content(&session, 0);
        assert_eq!(written.matches(new.as_str()).count(), 1, "{written}");
        assert_eq!(written.matches("0000000a").count(), 1, "{written}");

        session.set_meta(&[o[0]], Some("x"), None).unwrap();
        assert_eq!(marks(&session, 0)[1], [outer.clone(), old.clone()]);
        session.ungroup(&[o[2]]).unwrap();
        assert_eq!(
            marks(&session, 0),
            [
                vec![old.clone(), "MagPDF{Name=x}".to_owned()],
                vec![old],
                Vec::new()
            ]
        );
        session.ungroup(&[o[0]]).unwrap();
        assert_eq!(
            marks(&session, 0),
            [vec!["MagPDF{Name=x}".to_owned()], Vec::new(), Vec::new()]
        );
    });
}

// ---- 跨内容流、带标签、撤回、只能叠加内容的页 ----

#[test]
fn objects_in_different_content_streams_can_be_grouped() {
    let split = [
        "q 1 0 0 rg 10 150 30 30 re f Q q 0 1 0 rg 50 150 30 30 re f Q",
        "q 0 0 1 rg 90 150 30 30 re f Q",
        "BT /F1 16 Tf 0 g 130 160 Td (Text) Tj ET",
    ];
    // q 在一条流里、Q 在另一条里
    let across = [
        "q 1 0 0 rg 10 150 30 30 re f",
        "0 1 0 rg 50 150 30 30 re f Q q 0 0 1 rg 90 150 30 30 re f",
        "Q BT /F1 16 Tf 0 g 130 160 Td (Text) Tj ET",
    ];
    with_lib(|lib| {
        for streams in [split, across] {
            let mut session = open(lib, document(&[&streams]));
            let o = ids(&mut session, 0);
            let before = shown(&session, 0);
            let (group, _) = session.group(&[o[0], o[2], o[3]]).unwrap();
            session.set_meta(&[o[2]], Some("second"), None).unwrap();
            assert_eq!(shown(&session, 0).bgra(), before.bgra());
            let member = vec![group.clone()];
            let want = [member.clone(), Vec::new(), member.clone(), member];
            assert_eq!(chains(&mut session, 0), want);
            for mut again in reopened(lib, &session) {
                assert_eq!(chains(&mut again, 0), want);
                assert_eq!(names(&mut again, 0)[2].as_deref(), Some("second"));
                assert_eq!(shown(&again, 0).bgra(), before.bgra());
            }
            session.undo().unwrap();
            session.undo().unwrap();
            assert!(marks(&session, 0).iter().all(Vec::is_empty));
            assert_eq!(shown(&session, 0).bgra(), before.bgra());
        }
    });
}

#[test]
fn tagged_text_keeps_its_marked_content_ids() {
    with_lib(|lib| {
        let mut session = open(lib, tagged());
        let o = ids(&mut session, 0);
        assert_eq!(o.len(), 4);
        let ids_before = mcids(&session, 0);
        assert_eq!(ids_before, [["0"], ["0"], ["1"], ["1"]]);
        let text = page_text(&session, 0);
        let before = shown(&session, 0);

        let (group, _) = session.group(&[o[0], o[2]]).unwrap();
        session.set_meta(&[o[1]], None, Some(true)).unwrap();
        session.set_meta(&[o[3]], Some("box"), None).unwrap();
        assert_eq!(mcids(&session, 0), ids_before, "MCID 一个不多一个不少");
        assert_eq!(page_text(&session, 0), text);
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
        let member = group_mark(&group);
        assert_eq!(marks(&session, 0)[2], ["P{MCID=1}".to_owned(), member]);

        let full = session.save_full().unwrap().bytes;
        let written = String::from_utf8_lossy(&full);
        for part in ["/StructTreeRoot", "/ParentTree", "/StructElem"] {
            assert!(written.contains(part), "{part}");
        }
        for again in reopened(lib, &session) {
            assert_eq!(mcids(&again, 0), ids_before);
            assert_eq!(page_text(&again, 0), text);
        }
        while session.can_undo() {
            session.undo().unwrap();
        }
        assert_eq!(mcids(&session, 0), ids_before);
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
    });
}

#[test]
fn a_change_that_fails_the_check_is_undone() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[SHARED]]));
        let o = ids(&mut session, 0);
        let original = marks(&session, 0);
        let version = session.version();
        FAIL_CHECK.set(true);
        assert_eq!(refusal(session.group(&[o[0], o[3]])), UNKEPT);
        assert_eq!(session.version(), version);
        assert!(!session.can_undo());
        assert_eq!(marks(&session, 0), original);
        assert_eq!(ids(&mut session, 0), o);
        FAIL_CHECK.set(true);
        assert_eq!(refusal(session.set_meta(&[o[1]], Some("x"), None)), UNKEPT);
        assert!(object(&mut session, 0, o[1]).name.is_none());
        // 撤回以后照常能做
        session.group(&[o[0], o[3]]).unwrap();
        assert_eq!(marks(&session, 0)[0].len(), 2);
    });
}

/// 两页共用一条内容流：原有的对象改不了，只能往上加。
fn shared_stream() -> Vec<u8> {
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R >>".to_owned();
    assemble(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
        page.clone(),
        page,
        stream(
            "",
            "q 1 0 0 rg 10 150 30 30 re f Q q 0 1 0 rg 50 150 30 30 re f Q",
        ),
    ])
}

#[test]
fn pages_that_only_take_new_content_still_group_new_objects() {
    with_lib(|lib| {
        let mut session = open(lib, shared_stream());
        let old = ids(&mut session, 0);
        let other = shown(&session, 1);
        assert!(session.check_fidelity(0).unwrap().is_some());
        let overlay_only = |result: Result<(), EditError>| {
            assert!(
                matches!(result, Err(EditError::PageNotEditable { page: 0, .. })),
                "{result:?}"
            );
        };
        overlay_only(session.group(&old).map(drop));
        overlay_only(session.set_meta(&old[..1], None, Some(true)).map(drop));

        let new: Vec<ObjectId> = [(20.0, 40.0), (80.0, 40.0), (140.0, 40.0)]
            .map(|at| session.insert_shape(0, &rectangle(at.0, at.1)).unwrap().0)
            .to_vec();
        let (group, _) = session.group(&new[..2]).unwrap();
        session
            .set_group_meta(0, &group, Some("新加的"), None)
            .unwrap();
        session.set_meta(&new[..1], Some("甲"), Some(true)).unwrap();
        overlay_only(session.group(&[old[0], new[2]]).map(drop));
        for mut again in reopened(lib, &session) {
            assert_eq!(
                chains(&mut again, 0)[2..4],
                [[group.clone()], [group.clone()]]
            );
            assert_eq!(locks(&mut again, 0), [false, false, true, false, false]);
            assert_eq!(shown(&again, 1).bgra(), other.bgra(), "另一页没被带着改");
        }
    });
}

// ---- 锁定 ----

/// 一页：路径、图片、内容组、同一行的两段字、一个路径。
const MIXED: &str = "q 1 0 0 rg 10 150 30 30 re f Q q 40 0 0 40 60 150 cm /Im1 Do Q \
    q 1 0 0 1 120 150 cm /Fm0 Do Q BT /F1 12 Tf 0 g 10 100 Td (Hello) Tj ET \
    BT /F1 12 Tf 0 g 42 100 Td (World) Tj ET q 0.5 g 150 40 30 30 re f Q";

#[test]
fn locked_objects_refuse_every_change_the_rules_list() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[MIXED]]));
        let o = ids(&mut session, 0);
        assert_eq!(o.len(), 6);
        let [path, image, form, hello, world, shape] = [o[0], o[1], o[2], o[3], o[4], o[5]];
        for id in [path, image, form, hello, shape] {
            session.set_meta(&[id], None, Some(true)).unwrap();
        }
        let version = session.version();
        let gray = Paint::Other(Color {
            space: ColorSpace::Gray,
            components: vec![0.4],
            id: None,
        });
        assert_locked(session.transform(&[path], shift(1.0, 0.0)), "移动");
        assert_locked(
            session.transform(&[path, world], shift(1.0, 0.0)),
            "几个里有一个锁着",
        );
        assert_locked(
            session.transform(
                &[path],
                Matrix {
                    a: 2.0,
                    ..Matrix::IDENTITY
                },
            ),
            "缩放",
        );
        assert_locked(session.delete(&[path]), "删除");
        assert_locked(session.delete(&[world, path]), "一起删");
        assert_locked(session.delete_with_seam_group(&[path]), "删除（骑缝章）");
        assert_locked(session.reorder(&[path], ZOrder::Front), "排列");
        assert_locked(
            session.set_fill_paint(&[path], [0, 0, 255].into()),
            "改颜色",
        );
        assert_locked(session.set_fill_paint(&[path], gray), "改成灰");
        assert_locked(session.set_opacity(&[path], 0.5), "不透明度");
        assert_locked(session.set_opacity(&[image], 0.5), "图片不透明度");
        assert_locked(
            session.set_path_style(&[path], PathStyle::Stroke([0, 0, 0].into())),
            "描边",
        );
        assert_locked(session.set_text(hello, "Hi"), "改字");
        assert_locked(session.set_text_font(hello, None, Some(14.0)), "改字号");
        assert_locked(
            session.set_text_scoped(world, "Howdy World", TextScope::Line),
            "整行改字要改锁着的那一段",
        );
        assert_locked(session.set_clip(&[path], Some(world)), "剪切锁着的对象");
        assert_locked(session.set_clip(&[world], Some(shape)), "用锁着的形状剪切");
        assert_locked(
            session.crop_image(image, Some([0.0, 0.0, 0.5, 1.0])),
            "裁图",
        );
        assert_locked(session.replace_image(image, picture("新图.png")), "换图");
        assert_locked(session.explode_form(form), "拆内容组");
        assert_locked(session.group(&[path, world]), "编组");
        assert_eq!(session.version(), version);
        // 整行改字只动没锁的那一段可以；后面锁着的那一段要跟着挪时不行
        session.set_meta(&[hello], None, Some(false)).unwrap();
        session.set_meta(&[world], None, Some(true)).unwrap();
        assert_locked(
            session.set_text_scoped(hello, "Greetings World", TextScope::Line),
            "整行改字挪动锁着的那一段",
        );
        session.set_meta(&[hello], None, Some(true)).unwrap();
        session.set_meta(&[world], None, Some(false)).unwrap();
        session
            .set_text_scoped(world, "Hello Worlds", TextScope::Line)
            .unwrap();
        session.undo().unwrap();

        // 复制不拦，粘出来的不带锁
        let (copies, _) = session.duplicate(&[path, hello], (0.0, -60.0)).unwrap();
        assert!(copies.iter().all(|&id| !object(&mut session, 0, id).locked));
        session.undo().unwrap();
        // 解锁本身不拦
        session.set_meta(&[path], None, Some(false)).unwrap();
        session.transform(&[path], shift(1.0, 0.0)).unwrap();
        // 撤销、重做不拦
        session.set_meta(&[path], None, Some(true)).unwrap();
        session.undo().unwrap();
        session.undo().unwrap();
        session.redo().unwrap();
        session.redo().unwrap();
        assert!(object(&mut session, 0, path).locked);
    });
}

#[test]
fn locking_does_not_stop_filling_fields() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR]]));
        let (field, _) = session
            .place_component(0, &component(ComponentKind::Text, "收货人"), (10.0, 80.0))
            .unwrap();
        session.set_meta(&[field], Some("框"), Some(true)).unwrap();
        let spec = ComponentSpec {
            content: "发货人".to_owned(),
            ..session.component(field).unwrap()
        };
        session.update_component(field, &spec).unwrap();
        session.set_field(field, "shipper").unwrap();
        session.set_tab_order(0, &[field]).unwrap();
        let summary = object(&mut session, 0, field);
        assert!(summary.locked, "锁还在");
        assert_eq!(summary.name.as_deref(), Some("框"));
        assert_eq!(session.component(field).unwrap().content, "发货人");
        assert_eq!(summary.field.unwrap().name.as_deref(), Some("shipper"));
        assert_locked(session.transform(&[field], shift(1.0, 0.0)), "移动字段");
        assert_locked(session.delete(&[field]), "删除字段");
    });
}

#[test]
fn seam_seals_with_a_locked_part_cannot_be_deleted() {
    with_lib(|lib| {
        let mut session = Session::create(lib).unwrap();
        session.add_blank_page(300.0, 500.0).unwrap();
        session.add_blank_page(300.0, 500.0).unwrap();
        let bytes = png(32, 32, |_, _| [200, 0, 0, 255]);
        let seal = SealPicture::decode("章.png", &bytes).unwrap();
        let (placed, _) = session
            .place_seam_seal(&[0, 1], &seal, SeamEdge::Right, 90.0, None)
            .unwrap();
        session
            .set_meta(&placed.ids[1..], None, Some(true))
            .unwrap();
        let version = session.version();
        assert_locked(
            session.delete_with_seam_group(&placed.ids[..1]),
            "整组删除碰到锁着的一片",
        );
        assert_eq!(session.version(), version);
        // 只删没锁的那一片可以
        session.delete(&placed.ids[..1]).unwrap();
    });
}

// ---- 复制、粘贴 ----

#[test]
fn copies_keep_names_drop_locks_and_regroup_whole_groups() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR], &[""]]));
        let o = ids(&mut session, 0);
        let (inner, _) = session.group(&o[..2]).unwrap();
        let (outer, _) = session.group(&o[..3]).unwrap();
        session.set_meta(&o[..1], Some("甲"), Some(true)).unwrap();
        session.set_group_meta(0, &outer, Some("外"), None).unwrap();
        session
            .set_group_meta(0, &inner, Some("内"), Some(true))
            .unwrap();
        let before = marks(&session, 0);

        // 整个外层组：两层都换新的，名字带上，锁不带
        let clip = session.copy(&o[..3]).unwrap();
        let (pasted, _) = session.paste(1, &clip, None).unwrap();
        let all = objects(&mut session, 1);
        assert_eq!(all.len(), 3);
        let (new_outer, new_inner) = (all[0].groups[0].id.clone(), all[0].groups[1].id.clone());
        assert!(new_outer != outer && new_inner != inner && new_outer != new_inner);
        let groups: Vec<Vec<(String, Option<String>)>> = all
            .iter()
            .map(|o| {
                o.groups
                    .iter()
                    .map(|g| (g.id.clone(), g.name.clone()))
                    .collect()
            })
            .collect();
        let both = vec![
            (new_outer.clone(), Some("外".to_owned())),
            (new_inner, Some("内".to_owned())),
        ];
        assert_eq!(
            groups,
            [both.clone(), both, vec![(new_outer, Some("外".to_owned()))]]
        );
        assert!(all.iter().all(|o| !o.locked), "锁不带");
        assert_eq!(all[0].name.as_deref(), Some("甲"));
        assert!(
            all.iter()
                .all(|o| o.groups.iter().all(|g| g.locked.is_none()))
        );
        assert_eq!(marks(&session, 0), before, "原来的不变");
        assert_eq!(pasted.len(), 3);
        session.undo().unwrap();
        assert!(ids(&mut session, 1).is_empty());

        // 只有里层组是整组复制的
        let clip = session.copy(&o[..2]).unwrap();
        session.paste(1, &clip, None).unwrap();
        let chain = chains(&mut session, 1);
        assert!(chain[0].len() == 1 && chain[0] == chain[1] && chain[0][0] != inner);
        session.undo().unwrap();

        // 两层都只复制了一部分
        let clip = session.copy(&o[1..3]).unwrap();
        session.paste(1, &clip, None).unwrap();
        assert!(chains(&mut session, 1).iter().all(Vec::is_empty));
        session.undo().unwrap();

        // 粘到别的文档里也一样
        let mut other = open(lib, document(&[&[""]]));
        let clip = session.copy(&o[..3]).unwrap();
        other.paste(0, &clip, None).unwrap();
        assert_eq!(chains(&mut other, 0)[0].len(), 2);
        assert_eq!(names(&mut other, 0)[0].as_deref(), Some("甲"));

        // 复制对象（同一页）：新组和原来的不一样
        let (copies, _) = session.duplicate(&o[..3], (0.0, -60.0)).unwrap();
        let chain = chains(&mut session, 0);
        assert_eq!(copies.len(), 3);
        assert_eq!(chain[4].len(), 2);
        assert!(!chain[4].contains(&outer) && !chain[4].contains(&inner));
    });
}

// ---- 换对象的命令带着标记走 ----

#[test]
fn restyled_and_rebuilt_objects_keep_their_marks() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR]]));
        let (shape, _) = session.insert_shape(0, &rectangle(20.0, 30.0)).unwrap();
        let o = ids(&mut session, 0);
        let (red, text) = (o[0], o[3]);
        session.group(&[red, o[1], text, shape]).unwrap();
        session.set_meta(&[red], Some("红"), None).unwrap();
        session.set_meta(&[shape], Some("框"), None).unwrap();
        session.set_meta(&[text], Some("字"), None).unwrap();
        let want_marks = marks(&session, 0);
        let want_chains = chains(&mut session, 0);
        let want_names = names(&mut session, 0);
        let check = |session: &mut Session<'_>, what: &str| {
            assert_eq!(marks(session, 0), want_marks, "{what}");
            assert_eq!(chains(session, 0), want_chains, "{what}");
            assert_eq!(names(session, 0), want_names, "{what}");
        };
        session.set_fill_paint(&[red], [0, 0, 255].into()).unwrap();
        check(&mut session, "改填充色");
        let gray = Paint::Other(Color {
            space: ColorSpace::Gray,
            components: vec![0.4],
            id: None,
        });
        session.set_fill_paint(&[red], gray.clone()).unwrap();
        check(&mut session, "改成灰（重新解析）");
        session
            .set_path_style(&[red], PathStyle::Stroke([0, 0, 0].into()))
            .unwrap();
        check(&mut session, "描边");
        session.set_opacity(&[red, shape], 0.5).unwrap();
        check(&mut session, "不透明度");
        session.set_fill_paint(&[text], [0, 0, 255].into()).unwrap();
        check(&mut session, "文字颜色");
        session.set_fill_paint(&[shape], gray).unwrap();
        check(&mut session, "画的图形改灰");
        let widen = Matrix {
            a: 2.0,
            e: -20.0,
            ..Matrix::IDENTITY
        };
        session.transform(&[shape], widen).unwrap();
        check(&mut session, "缩放画的图形");
        session.transform(&[red], widen).unwrap();
        check(&mut session, "缩放路径");
        session.reorder(&[red], ZOrder::Forward).unwrap();
        let moved = object(&mut session, 0, red);
        assert_eq!(moved.z, 1);
        assert_eq!(moved.name.as_deref(), Some("红"), "换层级跟着走");
        assert_eq!(moved.groups.len(), 1);
        while session.can_undo() {
            session.undo().unwrap();
        }
        assert!(marks(&session, 0).iter().take(4).all(Vec::is_empty));
    });
}

#[test]
fn edited_text_keeps_its_clip_and_marks() {
    let page = "q 0 0 60 200 re W n BT /F1 12 Tf 0 g 10 100 Td (Hello World) Tj ET Q \
                q 0 0 200 68 re W n BT /F1 12 Tf 0 g 10 60 Td (Hello) Tj ET \
                BT /F1 12 Tf 0 g 42 60 Td (World) Tj ET Q q 1 0 0 rg 150 10 30 30 re f Q";
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[page]]));
        let o = ids(&mut session, 0);
        assert_eq!(o.len(), 4);
        session.group(&o).unwrap();
        session.set_meta(&o[..1], Some("一"), None).unwrap();
        session.set_meta(&o[1..2], Some("二"), None).unwrap();
        let want = chains(&mut session, 0);
        let want_names = names(&mut session, 0);
        let check = |session: &mut Session<'_>, what: &str| {
            assert_eq!(chains(session, 0), want, "{what}");
            assert_eq!(names(session, 0), want_names, "{what}");
            for o in &objects(session, 0)[..3] {
                assert!(o.clipped, "{what}：剪切丢了");
            }
        };
        check(&mut session, "开始");
        session.set_text(o[0], "Howdy partner").unwrap();
        check(&mut session, "改字");
        assert!(page_text(&session, 0).contains("Howdy"));
        session.set_text_font(o[0], None, Some(14.0)).unwrap();
        check(&mut session, "改字号");
        session
            .set_text_scoped(o[1], "Bye all", TextScope::Line)
            .unwrap();
        assert!(page_text(&session, 0).contains("Bye"));
        let chain = chains(&mut session, 0);
        assert!(chain.iter().all(|c| c.len() == 1), "整行改字：{chain:?}");
        for o in objects(&mut session, 0).iter().take(2) {
            assert!(o.clipped, "整行改字：剪切丢了");
        }
        for again in reopened(lib, &session) {
            assert_eq!(shown(&again, 0).bgra(), shown(&session, 0).bgra());
        }
        while session.can_undo() {
            session.undo().unwrap();
        }
        assert!(page_text(&session, 0).contains("Hello World"));
    });
}

#[test]
fn cropped_and_replaced_pictures_keep_their_marks() {
    let page = "/OC /MC0 BDC q 40 0 0 40 20 20 cm /Im1 Do Q EMC q 1 0 0 rg 150 10 30 30 re f Q";
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[page]]));
        let o = ids(&mut session, 0);
        let (group, _) = session.group(&o).unwrap();
        session.set_meta(&o[..1], Some("图"), None).unwrap();
        let oc = marks(&session, 0)[0][0].clone();
        let member = group_mark(&group);
        let check = |session: &mut Session<'_>, what: &str| {
            let found = &marks(session, 0)[0];
            assert_eq!(
                found[..2],
                [oc.clone(), member.clone()],
                "{what}：{found:?}"
            );
            assert_eq!(
                object(session, 0, o[0]).name.as_deref(),
                Some("图"),
                "{what}"
            );
            assert!(content(session, 0).contains("/OC /MC0 BDC"), "{what}");
        };
        session
            .crop_image(o[0], Some([0.0, 0.0, 0.5, 1.0]))
            .unwrap();
        check(&mut session, "裁图");
        session.replace_image(o[0], picture("新图.png")).unwrap();
        check(&mut session, "换图");
        session
            .crop_image(o[0], Some([0.0, 0.0, 1.0, 0.5]))
            .unwrap();
        check(&mut session, "换过再裁");
        for mut again in reopened(lib, &session) {
            assert_eq!(chains(&mut again, 0)[0], std::slice::from_ref(&group));
        }
        // 图章改不透明度、换图（`/MagImage` 是图片自己的标记）
        let (stamp, _) = session
            .place_image(0, ImageKind::Seal, picture("章.png"), (100.0, 100.0))
            .unwrap();
        let (with_stamp, _) = session.group(&[o[0], o[1], stamp]).unwrap();
        session.set_meta(&[stamp], Some("章"), None).unwrap();
        let stamped = |session: &mut Session<'_>, what: &str| {
            let summary = object(session, 0, stamp);
            assert_eq!(summary.name.as_deref(), Some("章"), "{what}");
            assert_eq!(summary.groups.len(), 1, "{what}");
            assert_eq!(summary.groups[0].id, with_stamp, "{what}");
            summary.image.unwrap()
        };
        assert_eq!(object(&mut session, 0, o[0]).groups.len(), 2);
        let was = stamped(&mut session, "开始").opacity;
        session.set_opacity(&[stamp], 0.5).unwrap();
        let opacity = stamped(&mut session, "不透明度").opacity.unwrap();
        assert!((opacity - 0.5).abs() < 1e-3);
        session.replace_image(stamp, picture("换的章.png")).unwrap();
        assert_eq!(stamped(&mut session, "换图").name, "换的章.png");
        session.undo().unwrap();
        session.undo().unwrap();
        assert_eq!(stamped(&mut session, "撤销").opacity, was);
    });
}

#[test]
fn regenerated_components_keep_their_marks() {
    with_lib(|lib| {
        let mut session = Session::create(lib).unwrap();
        session.add_blank_page(300.0, 300.0).unwrap();
        let serial = ComponentSpec {
            extra: [
                ("preview".to_owned(), OwnedValue::Number(7.0)),
                ("total".to_owned(), OwnedValue::Number(120.0)),
            ]
            .into(),
            ..component(ComponentKind::Serial, "C/NO. {n}/{N}")
        };
        let (serial_id, _) = session.place_component(0, &serial, (20.0, 250.0)).unwrap();
        let (label, _) = session
            .place_component(0, &component(ComponentKind::Text, "CTN {n}"), (20.0, 150.0))
            .unwrap();
        session.group(&[serial_id, label]).unwrap();
        session.set_meta(&[label], Some("箱号"), None).unwrap();
        session
            .set_meta(&[serial_id], Some("序号"), Some(true))
            .unwrap();
        let want = chains(&mut session, 0);
        let want_names = names(&mut session, 0);
        let spec = ComponentSpec {
            content: "BOX {n}".to_owned(),
            ..session.component(label).unwrap()
        };
        session.update_component(label, &spec).unwrap();
        assert_eq!(chains(&mut session, 0), want, "改参数");
        assert_eq!(names(&mut session, 0), want_names);
        // 序号变了，引用它的文本跟着重新生成
        let mut spec = session.component(serial_id).unwrap();
        spec.extra
            .insert("preview".to_owned(), OwnedValue::Number(8.0));
        session.update_component(serial_id, &spec).unwrap();
        assert!(page_text(&session, 0).contains("BOX 8"), "跟着变了");
        assert_eq!(chains(&mut session, 0), want, "跟着重新生成");
        assert_eq!(names(&mut session, 0), want_names);
        assert_eq!(locks(&mut session, 0), [true, false]);
    });
}

#[test]
fn exploded_content_groups_stay_in_their_group() {
    let page = "q 1 0 0 1 20 100 cm /Fm0 Do Q q 1 0 0 rg 150 10 30 30 re f Q";
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[page]]));
        let o = ids(&mut session, 0);
        let (group, _) = session.group(&o).unwrap();
        let before = shown(&session, 0);
        let (children, _) = session.explode_form(o[0]).unwrap();
        assert_eq!(children.len(), 2);
        let want = vec![vec![group.clone()]; 3];
        assert_eq!(chains(&mut session, 0), want);
        assert_eq!(shown(&session, 0).bgra(), before.bgra());
        for mut again in reopened(lib, &session) {
            assert_eq!(chains(&mut again, 0), want);
        }
        // 拆出来的整组一起取消
        session.ungroup(&children[..1]).unwrap();
        assert!(chains(&mut session, 0).iter().all(Vec::is_empty));
    });
}

#[test]
fn batches_keep_the_marks_of_the_template() {
    use crate::batch::{SerialBatch, generate};
    with_lib(|lib| {
        let mut session = Session::create(lib).unwrap();
        session.add_blank_page(283.0, 200.0).unwrap();
        let serial = ComponentSpec {
            extra: [("pad".to_owned(), OwnedValue::Number(3.0))].into(),
            ..component(ComponentKind::Serial, "C/NO. {n}/{N}")
        };
        let (serial_id, _) = session.place_component(0, &serial, (20.0, 180.0)).unwrap();
        let (label, _) = session
            .place_component(0, &component(ComponentKind::Text, "No.{n}"), (20.0, 120.0))
            .unwrap();
        let (group, _) = session.group(&[serial_id, label]).unwrap();
        session
            .set_group_meta(0, &group, Some("唛头"), None)
            .unwrap();
        session
            .set_meta(&[label], Some("箱号"), Some(true))
            .unwrap();
        let template = session.save_full().unwrap().bytes.to_vec();
        let batch = SerialBatch {
            total: 3,
            start: 1,
            step: 1,
        };
        let made = generate(lib, template, batch, |_, _| true).unwrap();
        let mut output = open(lib, made.bytes);
        assert_eq!(output.page_count(), 3);
        for page in 0..3 {
            let all = objects(&mut output, page);
            let grouped: Vec<_> = all.iter().filter(|o| !o.groups.is_empty()).collect();
            assert_eq!(grouped.len(), 2, "第 {page} 页");
            for object in &grouped {
                assert_eq!(object.groups[0].id, group);
                assert_eq!(object.groups[0].name.as_deref(), Some("唛头"));
            }
            let locked = grouped.iter().find(|o| o.locked).unwrap();
            assert_eq!(locked.name.as_deref(), Some("箱号"));
        }
    });
}

// ---- 样本库 ----

fn samples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/synthetic")
}

/// 当剪切用的文字（渲染模式 4–7）。几段当剪切的文字分开写成几段，画面就变了，编组核对不过。
fn is_clip_text(object: Option<PageObject<'_>>) -> bool {
    matches!(
        object.and_then(|object| object.text_render_mode()),
        Some(
            TextRenderMode::FillClip
                | TextRenderMode::StrokeClip
                | TextRenderMode::FillStrokeClip
                | TextRenderMode::Clip
        )
    )
}

/// 样本库里每一页：能改的对象全编成一组再取消、撤销、重做，画面、标记、MCID 不变。`MAGPDF_SAVE_CORPUS` 可以换成别的
/// 目录。
#[test]
fn the_sample_library_looks_the_same_grouped_and_ungrouped() {
    // 已知会让 PDFium 崩溃的文件（V14 报告）
    const SKIP: &[&str] = &["bad_page_type.pdf"];
    let root = std::env::var_os("MAGPDF_SAVE_CORPUS").map_or_else(samples, PathBuf::from);
    let mut files = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
                && !SKIP
                    .iter()
                    .any(|s| path.file_name().is_some_and(|n| n == *s))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    let (mut done, mut overlay, mut small) = (0, 0, 0);
    let mut without_clip_text = Vec::new();
    let mut problems = Vec::new();
    with_lib(|lib| {
        for path in &files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let Ok(mut session) = Session::open(lib, path, None) else {
                continue;
            };
            for page in 0..session.page_count() {
                let Ok(all) = session.objects(page) else {
                    continue;
                };
                let editable: Vec<&ObjectSummary> = all
                    .iter()
                    .filter(|o| !o.backdrop && !o.ocr_text && !o.locked)
                    .collect();
                if editable.len() < 2 {
                    small += 1;
                    continue;
                }
                let at = format!("{name} 第 {} 页", page + 1);
                let before = shown(&session, page);
                let before_marks = marks(&session, page);
                let before_mcids = mcids(&session, page);
                let mut picked: Vec<ObjectId> = editable.iter().map(|o| o.id).collect();
                let mut grouped = session.group(&picked);
                if matches!(&grouped, Err(EditError::Argument(message)) if message == UNKEPT) {
                    // 去掉当剪切用的文字再编
                    let page_obj = session.document().load_page(page).unwrap();
                    picked = editable
                        .iter()
                        .filter(|o| !is_clip_text(page_obj.object(o.z)))
                        .map(|o| o.id)
                        .collect();
                    drop(page_obj);
                    without_clip_text.push(at.clone());
                    grouped = session.group(&picked);
                }
                match grouped {
                    Ok(_) => {}
                    Err(EditError::PageNotEditable { .. }) => {
                        overlay += 1;
                        continue;
                    }
                    Err(error) => {
                        problems.push(format!("{at}：{error}"));
                        continue;
                    }
                }
                if shown(&session, page).bgra() != before.bgra() {
                    problems.push(format!("{at}：编组后画面变了"));
                }
                if mcids(&session, page) != before_mcids {
                    problems.push(format!("{at}：编组后 MCID 变了"));
                }
                if let Err(error) = session.ungroup(&picked[..1]) {
                    problems.push(format!("{at}：取消编组 {error}"));
                    continue;
                }
                if shown(&session, page).bgra() != before.bgra() {
                    problems.push(format!("{at}：取消编组后画面变了"));
                }
                if marks(&session, page) != before_marks {
                    problems.push(format!("{at}：取消编组后标记变了"));
                }
                for step in ["撤销", "撤销", "重做", "重做"] {
                    let result = if step == "撤销" {
                        session.undo()
                    } else {
                        session.redo()
                    };
                    result.unwrap();
                    if shown(&session, page).bgra() != before.bgra() {
                        problems.push(format!("{at}：{step}后画面变了"));
                    }
                }
                done += 1;
            }
        }
    });
    println!(
        "样本库：编组再取消 {done} 页，只能叠加内容 {overlay} 页，对象不到两个 {small} 页，去掉当剪切的文字才能编 \
         {without_clip_text:?}"
    );
    assert!(problems.is_empty(), "{problems:#?}");
    assert!(done > 20, "{done}");
}

#[test]
fn a_freshly_placed_seal_does_not_block_relabelling_or_reordering() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[FOUR]]));
        let session = &mut session;
        let (seal, _) = session
            .place_image(0, ImageKind::Seal, picture("章.png"), (100.0, 100.0))
            .unwrap();
        let all = ids(session, 0);
        // 置入时设过不透明度，内存里的章读得出填充色、按内容流重新解析的读不出，不能因此说改完对不上
        session.set_meta(&[all[0]], None, Some(true)).unwrap();
        session.set_meta(&[all[0]], None, Some(false)).unwrap();
        session.group(&[all[0], all[1]]).unwrap();
        session.reorder(&[all[2]], ZOrder::Front).unwrap();
        session.set_meta(&[seal], Some("章"), None).unwrap();
        assert_eq!(object(session, 0, seal).name.as_deref(), Some("章"));
    });
}

#[test]
fn a_freshly_placed_seal_does_not_block_exploding_a_group() {
    with_lib(|lib| {
        let page = "q 1 0 0 1 20 100 cm /Fm0 Do Q";
        let mut session = open(lib, document(&[&[page]]));
        session
            .place_image(0, ImageKind::Seal, picture("章.png"), (100.0, 100.0))
            .unwrap();
        let form = ids(&mut session, 0)[0];
        let (children, _) = session.explode_form(form).unwrap();
        assert_eq!(children.len(), 2);
    });
}

// ---- 图层面板拖进、拖出编组（`edit.regroup`） ----

/// 六个依次压着前一个的方块，颜色各不一样：层级一变，画面就变。
const STAIRS: &str = "q 1 0 0 rg 10 150 40 40 re f Q q 0 1 0 rg 30 135 40 40 re f Q \
    q 0 0 1 rg 50 120 40 40 re f Q q 1 1 0 rg 70 105 40 40 re f Q \
    q 1 0 1 rg 90 90 40 40 re f Q q 0 1 1 rg 110 75 40 40 re f Q";

/// 同一份文件开两个：一个做 `edit.regroup`，另一个只照 `edit.zOrder` 挪层级，两边的先后和画面应该一直一样（编组
/// 不改画面）。
struct Pair<'lib> {
    session: Session<'lib>,
    plain: Session<'lib>,
}

impl<'lib> Pair<'lib> {
    fn open(lib: &'lib Library, bytes: Vec<u8>) -> (Self, Vec<ObjectId>) {
        let mut session = open(lib, bytes.clone());
        let mut plain = open(lib, bytes);
        let o = ids(&mut session, 0);
        assert_eq!(ids(&mut plain, 0), o);
        (Self { session, plain }, o)
    }

    #[track_caller]
    fn regroup(
        &mut self,
        moved: &[ObjectId],
        from: Option<&str>,
        into: Option<&str>,
        index: usize,
    ) {
        self.session.regroup(moved, from, into, index).unwrap();
        self.plain.reorder(moved, ZOrder::Index(index)).unwrap();
        assert_eq!(ids(&mut self.session, 0), ids(&mut self.plain, 0));
        assert_eq!(shown(&self.session, 0).bgra(), shown(&self.plain, 0).bgra());
    }

    /// 各个对象（按 `of` 的先后）所在的组。
    fn chains_of(&mut self, of: &[ObjectId]) -> Vec<Vec<String>> {
        of.iter()
            .map(|&id| {
                let summary = object(&mut self.session, 0, id);
                summary.groups.into_iter().map(|g| g.id).collect()
            })
            .collect()
    }
}

fn chain(groups: &[&String]) -> Vec<String> {
    groups.iter().map(|&g| g.clone()).collect()
}

/// 页上的样子：先后、各个对象的标记、画面。
type Look = (Vec<ObjectId>, Vec<Vec<String>>, Vec<u8>);

fn look(session: &mut Session<'_>) -> Look {
    (
        ids(session, 0),
        marks(session, 0),
        shown(session, 0).bgra().to_vec(),
    )
}

/// 撤销 `steps` 步回到 `before`，重做回到现在；存盘重开（完整、增量）归属、层级、画面都对。
#[track_caller]
fn assert_round_trip(lib: &Library, session: &mut Session<'_>, before: &Look, steps: usize) {
    let after = look(session);
    let chains_now = chains(session, 0);
    for mut again in reopened(lib, session) {
        assert_eq!(chains(&mut again, 0), chains_now);
        assert_eq!(marks(&again, 0), after.1);
        assert_eq!(shown(&again, 0).bgra(), after.2);
    }
    for _ in 0..steps {
        session.undo().unwrap();
    }
    assert_eq!(&look(session), before);
    for _ in 0..steps {
        session.redo().unwrap();
    }
    assert_eq!(look(session), after);
}

#[test]
fn regroup_moves_objects_between_levels_and_puts_them_in_place() {
    with_lib(|lib| {
        let (mut pair, o) = Pair::open(lib, document(&[&[STAIRS]]));
        let (a, _) = pair.session.group(&o[..2]).unwrap();
        let (b, _) = pair.session.group(&o[3..5]).unwrap();
        pair.session
            .set_group_meta(0, &a, Some("甲组"), None)
            .unwrap();
        let start = look(&mut pair.session);
        let at = |ids: &[usize]| ids.iter().map(|&i| o[i]).collect::<Vec<_>>();
        let named = |pair: &mut Pair<'_>, members: &[usize]| {
            for &member in members {
                let summary = object(&mut pair.session, 0, o[member]);
                assert_eq!(summary.groups[0].name.as_deref(), Some("甲组"), "{member}");
            }
        };

        // 最外层 → 组
        pair.regroup(&[o[2]], None, Some(&a), 1);
        assert_eq!(last_label(&pair.session), "移进编组");
        assert_eq!(ids(&mut pair.session, 0), at(&[0, 2, 1, 3, 4, 5]));
        named(&mut pair, &[0, 1, 2]);
        // 组 → 最外层
        pair.regroup(&[o[0]], Some(&a), None, 5);
        assert_eq!(last_label(&pair.session), "移出编组");
        assert_eq!(ids(&mut pair.session, 0), at(&[2, 1, 3, 4, 5, 0]));
        // 组 → 另一组
        pair.regroup(&[o[3]], Some(&b), Some(&a), 0);
        assert_eq!(last_label(&pair.session), "移进编组");
        assert_eq!(ids(&mut pair.session, 0), at(&[3, 2, 1, 4, 5, 0]));
        named(&mut pair, &[1, 2, 3]);
        // 组里最后一个拿走，层级不动：组就没有了
        pair.regroup(&[o[4]], Some(&b), None, 3);
        assert_eq!(ids(&mut pair.session, 0), at(&[3, 2, 1, 4, 5, 0]));
        assert!(!content(&pair.session, 0).contains(b.as_str()));
        // `from`、`into` 一样：只调层级
        pair.regroup(&[o[1]], Some(&a), Some(&a), 5);
        assert_eq!(last_label(&pair.session), "调整层级");
        assert_eq!(ids(&mut pair.session, 0), at(&[3, 2, 4, 5, 0, 1]));
        // 几个一起，挨着放
        pair.regroup(&[o[2], o[3]], Some(&a), None, 2);
        assert_eq!(last_label(&pair.session), "移出编组");
        assert_eq!(ids(&mut pair.session, 0), at(&[4, 5, 3, 2, 0, 1]));
        // 放到最上面的那个，组的名字照旧
        pair.regroup(&[o[5]], None, Some(&a), 5);
        assert_eq!(ids(&mut pair.session, 0), at(&[4, 3, 2, 0, 1, 5]));
        named(&mut pair, &[1, 5]);
        let want = [vec![], chain(&[&a]), vec![], vec![], vec![], chain(&[&a])];
        assert_eq!(pair.chains_of(&o), want);
        assert_round_trip(lib, &mut pair.session, &start, 7);
    });
}

#[test]
fn regroup_takes_whole_subgroups_along() {
    with_lib(|lib| {
        let (mut pair, o) = Pair::open(lib, document(&[&[STAIRS]]));
        let (inner, _) = pair.session.group(&o[..2]).unwrap();
        let (outer, _) = pair.session.group(&o[..3]).unwrap();
        let (other, _) = pair.session.group(&o[3..5]).unwrap();
        let start = look(&mut pair.session);
        let sub = [o[0], o[1], o[5]];

        // 放进组里的小组：外面的组跟着一起
        pair.regroup(&[o[5]], None, Some(&inner), 3);
        assert_eq!(pair.chains_of(&[o[5]]), [chain(&[&outer, &inner])]);
        // 小组整个搬进别的组
        pair.regroup(&sub, Some(&outer), Some(&other), 0);
        let moved = chain(&[&other, &inner]);
        assert_eq!(pair.chains_of(&sub), [moved.clone(), moved.clone(), moved]);
        assert_eq!(pair.chains_of(&[o[2]]), [chain(&[&outer])]);
        // 搬到最外层
        pair.regroup(&sub, Some(&other), None, 6);
        let alone = chain(&[&inner]);
        assert_eq!(pair.chains_of(&sub), [alone.clone(), alone.clone(), alone]);
        // 父组的最后一个放进原来的小组，父组就没有了；再从小组里拿出来
        pair.regroup(&[o[2]], Some(&outer), Some(&inner), 1);
        assert_eq!(pair.chains_of(&[o[2]]), [chain(&[&inner])]);
        assert!(!content(&pair.session, 0).contains(outer.as_str()));
        pair.regroup(&[o[2]], Some(&inner), None, 1);
        assert_eq!(pair.chains_of(&[o[2]]), [Vec::<String>::new()]);
        // 从最外层整组放进别的组
        pair.regroup(&sub, None, Some(&other), 2);
        let inside = chain(&[&other, &inner]);
        assert_eq!(
            pair.chains_of(&sub),
            [inside.clone(), inside.clone(), inside]
        );
        // 从小组挪到它的父组
        pair.regroup(&[o[0]], Some(&inner), Some(&other), 0);
        assert_eq!(pair.chains_of(&[o[0]]), [chain(&[&other])]);
        assert_eq!(pair.chains_of(&[o[1]]), [chain(&[&other, &inner])]);
        assert_round_trip(lib, &mut pair.session, &start, 7);
    });
}

#[test]
fn regroup_changes_only_the_chosen_object_of_a_shared_mark_list() {
    with_lib(|lib| {
        let (mut pair, o) = Pair::open(lib, document(&[&[SHARED]]));
        let original = marks(&pair.session, 0);
        let (group, _) = pair.session.group(&[o[0], o[3]]).unwrap();
        let start = look(&mut pair.session);
        // o1 和 o0、o2 共用一份清单，o6 和 o5 共用一份
        pair.regroup(&[o[1], o[6]], None, Some(&group), 4);
        let mut want: Vec<Vec<String>> = ids(&mut pair.session, 0)
            .iter()
            .map(|id| original[o.iter().position(|other| other == id).unwrap()].clone())
            .collect();
        let now = ids(&mut pair.session, 0);
        for member in [o[0], o[3], o[1], o[6]] {
            let z = now.iter().position(|&id| id == member).unwrap();
            want[z].push(group_mark(&group));
        }
        assert_eq!(marks(&pair.session, 0), want);
        assert_round_trip(lib, &mut pair.session, &start, 1);
    });
}

#[test]
fn regroup_refuses_what_the_rules_forbid() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[STAIRS], &[STAIRS]]));
        let a = ids(&mut session, 0);
        let b = ids(&mut session, 1);
        let (inner, _) = session.group(&a[..2]).unwrap();
        let (outer, _) = session.group(&a[..3]).unwrap();
        let (other, _) = session.group(&a[3..5]).unwrap();
        let (far, _) = session.group(&b[..2]).unwrap();

        // 每条错误之后版本号、标记都没动
        let refused = |session: &mut Session<'_>,
                       moved: &[ObjectId],
                       from: Option<&str>,
                       into: Option<&str>|
         -> EditError {
            let before = (session.version(), marks(session, 0), ids(session, 0));
            let error = session.regroup(moved, from, into, 0).unwrap_err();
            let after = (session.version(), marks(session, 0), ids(session, 0));
            assert_eq!(after, before, "{error}");
            error
        };
        let message = |error: EditError| match error {
            EditError::Argument(message) => message,
            other => panic!("{other:?}"),
        };

        assert!(matches!(
            refused(&mut session, &[], None, None),
            EditError::NoTarget
        ));
        assert!(matches!(
            refused(&mut session, &[a[5], ObjectId(999_999)], None, None),
            EditError::NoObject(_)
        ));
        let error = refused(&mut session, &[a[5], b[5]], None, Some(&outer));
        assert_eq!(message(error), "只能挪同一页上的对象");
        for (moved, from) in [
            (vec![a[5]], outer.as_str()),
            (vec![a[0], a[3]], inner.as_str()),
            (vec![a[0]], "ffffffff"),
        ] {
            let error = refused(&mut session, &moved, Some(from), None);
            assert_eq!(message(error), "这些对象不在这一组里");
        }
        for (moved, from) in [
            (vec![a[0]], Some(outer.as_str())),
            (vec![a[0]], None),
            (vec![a[0], a[1]], None),
            (vec![a[3]], None),
        ] {
            let error = refused(&mut session, &moved, from, Some(&other));
            assert_eq!(message(error), "编组里的对象要一起选上", "{from:?}");
        }
        for into in ["ffffffff", far.as_str()] {
            let error = refused(&mut session, &[a[5]], None, Some(into));
            assert_eq!(message(error), "没有这个编组");
        }
        for (moved, from, into) in [
            (vec![a[0], a[1]], Some(outer.as_str()), inner.as_str()),
            (a[..3].to_vec(), None, inner.as_str()),
            (a[..3].to_vec(), None, outer.as_str()),
            (a[3..5].to_vec(), None, other.as_str()),
        ] {
            let error = refused(&mut session, &moved, from, Some(into));
            assert_eq!(message(error), "不能把编组放进它自己里面", "{into}");
        }

        // 锁定：对象自己锁着、从锁着的组里拿、放进锁着的组、放进外面锁着的组里的小组
        session.set_meta(&a[5..6], None, Some(true)).unwrap();
        assert_locked(
            Err::<(), _>(refused(&mut session, &[a[5]], None, Some(&other))),
            "对象锁着",
        );
        session.set_meta(&a[5..6], None, Some(false)).unwrap();
        session.set_group_meta(0, &other, None, Some(true)).unwrap();
        assert_locked(
            Err::<(), _>(refused(&mut session, &[a[5]], None, Some(&other))),
            "放进锁着的组",
        );
        assert_locked(
            Err::<(), _>(refused(&mut session, &[a[3]], Some(&other), None)),
            "从锁着的组里拿",
        );
        session
            .set_group_meta(0, &other, None, Some(false))
            .unwrap();
        session.set_group_meta(0, &outer, None, Some(true)).unwrap();
        assert_locked(
            Err::<(), _>(refused(&mut session, &[a[5]], None, Some(&inner))),
            "外面的组锁着",
        );
        assert_locked(
            Err::<(), _>(refused(&mut session, &a[..2], Some(&outer), None)),
            "里面的小组在锁着的组里",
        );
    });
}

#[test]
fn regroup_leaves_the_backdrop_and_recognized_text_alone() {
    with_lib(|lib| {
        let base = crate::overlay::Base::open(lib, document(&[&[FOUR]])).unwrap();
        let preview = base.preview(0, 100).unwrap();
        let cut = crate::overlay::BaseCut {
            page: 0,
            crop: [0.0, 0.0, preview.page_width, preview.page_height],
            scale: 1.0,
        };
        let mut session = open(lib, crate::overlay::create(lib, &base, &cut).unwrap());
        let backdrop = ids(&mut session, 0)[0];
        let (first, _) = session.insert_shape(0, &rectangle(20.0, 40.0)).unwrap();
        let (second, _) = session.insert_shape(0, &rectangle(30.0, 40.0)).unwrap();
        assert!(matches!(
            session.regroup(&[backdrop, first], None, None, 2),
            Err(EditError::Locked)
        ));
        // 放到底图下面：和 `edit.zOrder` 一样，最低到紧挨着底图上面
        session.regroup(&[second], None, None, 0).unwrap();
        assert_eq!(ids(&mut session, 0), [backdrop, second, first]);

        let line = crate::ocr_layer::OcrLayerLine {
            text: "abc".to_owned(),
            quad: [(10.0, 10.0), (60.0, 10.0), (60.0, 22.0), (10.0, 22.0)],
            chars: Vec::new(),
        };
        // 带每个字位置的行
        let placed = crate::ocr_layer::OcrLayerLine {
            text: "AB".to_owned(),
            quad: [(10.0, 30.0), (60.0, 30.0), (60.0, 42.0), (10.0, 42.0)],
            chars: vec![[0.0, 0.2], [0.8, 1.0]],
        };
        let layer = crate::ocr_layer::OcrLayer {
            engine: "PP-OCRv5_mobile".to_owned(),
            lang: "en".to_owned(),
            lines: vec![line, placed],
        };
        let (layer, _) = session.set_ocr_layer(0, &layer).unwrap();
        assert_eq!(
            refusal(session.regroup(&[layer], None, None, 0)),
            "识别出来的文字层不能编组"
        );
    });
}

#[test]
fn regroup_on_a_page_that_only_takes_new_content() {
    with_lib(|lib| {
        let mut session = open(lib, shared_stream());
        let old = ids(&mut session, 0);
        let new: Vec<ObjectId> = [(20.0, 40.0), (80.0, 40.0), (140.0, 40.0)]
            .map(|at| session.insert_shape(0, &rectangle(at.0, at.1)).unwrap().0)
            .to_vec();
        let (group, _) = session.group(&new[..2]).unwrap();
        let overlay_only = |result: Result<(), EditError>| {
            assert!(
                matches!(result, Err(EditError::PageNotEditable { page: 0, .. })),
                "{result:?}"
            );
        };
        overlay_only(session.regroup(&old[..1], None, Some(&group), 0).map(drop));
        // 只换归属：新加的对象照常
        session.regroup(&new[2..], None, Some(&group), 4).unwrap();
        assert_eq!(chains(&mut session, 0)[4], std::slice::from_ref(&group));
        // 挪层级和 `edit.zOrder` 一样，这一页写不了原有内容就不行
        overlay_only(
            session
                .regroup(&new[2..], Some(&group), Some(&group), 0)
                .map(drop),
        );
    });
}

#[test]
fn a_regroup_that_changes_nothing_records_nothing() {
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[STAIRS]]));
        let o = ids(&mut session, 0);
        let (group, _) = session.group(&o[..2]).unwrap();
        let version = session.version();
        for (moved, from, into, index) in [
            (vec![o[2]], None, None, 2),
            (vec![o[0]], Some(group.as_str()), Some(group.as_str()), 0),
            (o[..2].to_vec(), None, None, 0),
        ] {
            let change = session.regroup(&moved, from, into, index).unwrap();
            assert!(change.pages.is_empty(), "{index}");
            assert_eq!(session.version(), version);
        }
        assert_eq!(last_label(&session), "编组 2 个对象");
    });
}

#[test]
fn regroup_never_breaks_a_text_clip() {
    // 上下两个词各剪一块颜色，再加一个灰方块、一行字
    let page = "q BT /F1 60 Tf 7 Tr 20 20 Td (XX) Tj ET 1 0 0 rg 0 0 200 90 re f Q \
                q BT /F1 60 Tf 7 Tr 20 130 Td (XX) Tj ET 0 0 1 rg 0 110 200 90 re f Q \
                0.5 g 150 150 20 20 re f BT /F1 10 Tf 0 g 150 100 Td (ab) Tj ET";
    with_lib(|lib| {
        let mut session = open(lib, document(&[&[page]]));
        let o = ids(&mut session, 0);
        let (lower, red, upper, blue, grey, plain) = (o[0], o[1], o[2], o[3], o[4], o[5]);
        let (group, _) = session.group(&[grey, plain]).unwrap();
        let layout = session.clip_layout(0).unwrap().unwrap();
        assert_eq!(layout[&red], [[Some(lower)]]);
        assert_eq!(layout[&blue], [[Some(upper)]]);
        let start = look(&mut session);
        let version = session.version();

        // 拿出组、同时插到词和它剪的中间：归属、层级都不改
        assert_eq!(
            refusal(session.regroup(&[grey], Some(&group), None, 3)),
            "这样调整层级会丢掉文字剪切，没有改"
        );
        assert_eq!(session.version(), version);
        assert_eq!(look(&mut session), start);
        // 不拆开词和它剪的：照做
        session.regroup(&[grey], Some(&group), None, 0).unwrap();
        session.regroup(&[grey], None, Some(&group), 5).unwrap();
        let layout = session.clip_layout(0).unwrap().unwrap();
        assert_eq!(layout[&red], [[Some(lower)]]);
        assert_eq!(layout[&blue], [[Some(upper)]]);
        assert_round_trip(lib, &mut session, &start, 2);
    });
}

/// 转了 90° 的页，200×200。
fn rotated(content: &str) -> Vec<u8> {
    assemble(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Rotate 90 /Contents 4 0 R >>"
            .to_owned(),
        stream("", content),
    ])
}

#[test]
fn regroup_on_rotated_pages_and_across_content_streams() {
    let across = [
        "q 1 0 0 rg 10 150 40 40 re f q 0 1 0 rg 30 135 40 40 re f",
        "Q q 0 0 1 rg 50 120 40 40 re f Q Q q 1 1 0 rg 70 105 40 40 re f",
        "Q q 1 0 1 rg 90 90 40 40 re f Q q 0 1 1 rg 110 75 40 40 re f Q",
    ];
    with_lib(|lib| {
        for bytes in [rotated(STAIRS), document(&[&across])] {
            let (mut pair, o) = Pair::open(lib, bytes);
            assert_eq!(o.len(), 6);
            let (group, _) = pair.session.group(&o[1..3]).unwrap();
            let start = look(&mut pair.session);
            pair.regroup(&[o[5]], None, Some(&group), 1);
            pair.regroup(&[o[1]], Some(&group), None, 5);
            pair.regroup(&[o[0], o[4]], None, Some(&group), 3);
            assert_round_trip(lib, &mut pair.session, &start, 3);
        }
    });
}
