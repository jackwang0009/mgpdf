//! 字体：系统字体列表（《接口协议》6.10 `font.system`）和文档里页面内容用到的字体（`font.document`）。
//!
//! ## 系统字体
//!
//! 常规、粗体、斜体的字体文件按族合成一项，族名的取法、排序、过滤都在 [`magpdf_text::fontmatch`] 里。
//! 列表在进程里只扫一次（[`FontLibrary::shared`]），之后直接用。第一次要扫描字体目录，花的时间和机器上装的
//! 字体多少有关，所以不要在 PDFium 线程里第一个去调它（先 [`prepare_system_fonts`]）。
//!
//! ## 文档里的字体
//!
//! 分两步做：
//!
//! 1. [`scan_page`] 在 PDFium 线程上走一遍页面对象（Form XObject 里面的递归进去），把用到的字体按（名字、
//!    是否嵌入、是否子集）归并，数出每款用了几次。结果按页放在 [`FontCache`] 里，页面内容变了（编辑、撤销、
//!    重做）按 [`Change`] 里的页失效；
//! 2. [`Classifier`] 把名字对上这台电脑上的字体，定下五种状态（[`FontState`]）。它要用系统字体库，所以在 PDFium
//!    线程外面做，做之前先 [`prepare_system_fonts`]。
//!
//! PDFium 的接口看不全字体字典，有两处要留心：
//!
//! - 嵌了字体文件的简单字体（TrueType、Type1），PDFium 读进来时把 `ABCDEF+` 子集前缀去掉了，从接口里看不出
//!   是不是子集。所以另外把打开时的文件读一遍（[`OriginalFonts`]），看这一页的字体字典里有没有带前缀的同名
//!   字体。复合字体（Type0）的名字 PDFium 原样给，带着前缀，不用这么查。后来插进来的页、新建的文档没有这份
//!   文件，只能按 PDFium 给的名字算。
//! - 没嵌入的 Type1 字体，名字是 14 款标准字体的别名（`Arial`、`Helvetica,Bold`）时，PDFium 把名字换成标准名
//!   （`Helvetica`、`Helvetica-Bold`），原来的名字找不回来，按 PDFium 给的名字算。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use magpdf_content::PdfDocument;
use magpdf_content::pdf::object::{PdfDict, PdfObject};
use magpdf_content::pdf::pages::{PageInfo, walk_pages};
pub use magpdf_text::fontmatch::SystemFamily;
use magpdf_text::fontmatch::{FontLibrary, split_subset_tag};
use pdfium_sys::{Document, ObjectKind, Page, PageObject};

use crate::edit::Change;

/// 可以选的字体族（`font.system`）：有常用汉字的系统字体、随程序带的内置字体、别的系统字体，各自按族名排，没有
/// 重复的族，不含 `@` 打头的竖排字体和符号字体。
pub fn system_families() -> &'static [SystemFamily] {
    FontLibrary::shared().families()
}

/// 系统字体库有没有建好（[`prepare_system_fonts`] 做完了）。
static SYSTEM_FONTS_READY: AtomicBool = AtomicBool::new(false);

/// 把系统字体库建好：第一次要扫描字体目录，花的时间和机器上装的字体多少有关，要放在 PDFium 线程之外
/// （阻塞线程里）做。做过之后再调用马上返回。
pub fn prepare_system_fonts() {
    let library = FontLibrary::shared();
    let _ = library.families();
    // 按 PDF 字体名找族的索引也在这里建好，之后的查找不用再算
    let _ = library.match_pdf_font("Arial");
    SYSTEM_FONTS_READY.store(true, Ordering::Release);
}

/// [`prepare_system_fonts`] 是不是已经做完了：做完了就不必再特意放到阻塞线程里。
pub fn system_fonts_ready() -> bool {
    SYSTEM_FONTS_READY.load(Ordering::Acquire)
}

// ---- 页面上的字体 ----

/// 字体在文档里和这台电脑上的状况（《接口协议》6.10）。顺序是同名字体在结果里的排列顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FontState {
    /// 字体嵌在文档里，名字没有子集前缀。
    Embedded,
    /// 字体嵌在文档里，名字带子集前缀（只嵌入了用到的字）。
    Subset,
    /// 没有嵌入，是 PDF 的 14 款标准字体（Helvetica、Times、Courier、Symbol、ZapfDingbats 各族），
    /// 阅读器都自带。
    Standard,
    /// 没有嵌入，这台电脑上有这款字体。
    System,
    /// 没有嵌入，这台电脑上也没有：现在显示用的是替代字体。
    Missing,
}

/// 页面上用到的一款字体：PDFium 给的事实，还没有和这台电脑上的字体对过。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFont {
    /// 字体名（BaseFont），去掉了子集前缀；Type3 之类没有名字的是空串。
    pub name: String,
    /// 字体嵌在文档里（Type3 字体的字形就在文档里，也算）。
    pub embedded: bool,
    /// 名字带子集前缀（只有嵌入的字体才有意义）。
    pub subset: bool,
    /// 这一页上用这款字体的文字对象个数（Form XObject 里面的也算，隐形文字也算）。
    pub uses: u32,
}

/// 一页上的一款字体，对上这台电脑之后的样子（`font.document` 的一项）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentFont {
    pub name: String,
    pub state: FontState,
    /// 名字对上的系统字体族名（和 `font.system` 的 `family` 同一个叫法）；对不上是 `None`。
    pub family: Option<String>,
    pub uses: u32,
}

/// 走 Form XObject 的最大深度，和页面种类判断（[`crate::scan_page`]）一样。
const MAX_FORM_DEPTH: usize = 8;

/// 数一页上每款字体用了几次时的中间结果。
#[derive(Debug, Default)]
struct Walk {
    /// 字体句柄 → `uses` 里的下标：一页上几千个文字对象只查一次字体名。
    by_handle: HashMap<usize, usize>,
    /// （PDFium 给的字体名，是否嵌入，用了几次）。
    uses: Vec<(String, bool, u32)>,
}

impl Walk {
    fn visit(&mut self, object: &PageObject<'_>, depth: usize) {
        match object.kind() {
            ObjectKind::Text => self.count(object),
            ObjectKind::Form if depth < MAX_FORM_DEPTH => {
                for child in object.form_objects() {
                    self.visit(&child, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn count(&mut self, object: &PageObject<'_>) {
        let Some(font) = object.font() else {
            return;
        };
        let handle = font.handle_id();
        let index = match self.by_handle.get(&handle) {
            Some(&index) => index,
            None => {
                self.uses
                    .push((font.base_name(), font.is_embedded() == Some(true), 0));
                self.by_handle.insert(handle, self.uses.len() - 1);
                self.uses.len() - 1
            }
        };
        if let Some(entry) = self.uses.get_mut(index) {
            entry.2 += 1;
        }
    }
}

/// 走一遍这一页的页面对象，数出用到的字体：按（名字，是否嵌入，是否子集）归并，按名字排。
/// 只算页面内容流里的文字对象；批注的外观流不在页面对象里，不算。
///
/// `tagged` 是这一页的字体字典里带子集前缀的简单字体的名字（[`OriginalFonts::tagged_names`]）：PDFium
/// 把嵌入的简单字体的前缀去掉了，名字在这里面的算子集。
pub fn scan_page(page: &Page<'_>, tagged: &BTreeSet<String>) -> Vec<PageFont> {
    let mut walk = Walk::default();
    for object in page.objects() {
        walk.visit(&object, 0);
    }
    let mut grouped: BTreeMap<(String, bool, bool), u32> = BTreeMap::new();
    for (raw, embedded, uses) in walk.uses {
        let (has_tag, name) = split_subset_tag(&raw);
        let subset = embedded && (has_tag || tagged.contains(name));
        *grouped
            .entry((name.to_owned(), embedded, subset))
            .or_default() += uses;
    }
    grouped
        .into_iter()
        .map(|((name, embedded, subset), uses)| PageFont {
            name,
            embedded,
            subset,
            uses,
        })
        .collect()
}

// ---- 打开时的文件里的字体字典 ----

/// 打开时的文件里每一页的字体字典（`/Resources /Font`，Form XObject 里的也算）。
///
/// 用它补上 PDFium 接口里看不到的子集前缀：PDFium 读嵌入的简单字体时把名字前面的 `ABCDEF+` 去掉了。
/// 页序号和 PDFium 的页序号（`pageId`）一样；文件加了密、读不了的时候没有这份东西。
#[derive(Debug)]
pub struct OriginalFonts {
    pdf: PdfDocument,
    pages: Vec<Option<PageInfo>>,
}

impl OriginalFonts {
    /// 读打开时的文件字节（和 PDFium 的文档共用同一块，不复制）。加了密的、读不了的返回 `None`。
    pub fn load(bytes: Arc<Vec<u8>>) -> Option<Self> {
        let pdf = PdfDocument::load_shared(bytes).ok()?;
        if pdf.encrypt.is_some() {
            return None;
        }
        let pages = walk_pages(&pdf);
        Some(Self { pdf, pages })
    }

    /// 文件里有几页（PDFium 眼里的页数）。
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// 这一页的字体字典里，嵌了字体文件、名字带子集前缀的简单字体，去掉前缀之后的名字（也就是 PDFium
    /// 给出的名字）。复合字体不算：PDFium 给的名字原样带着前缀。没有这一页时是空的。
    pub fn tagged_names(&self, page: usize) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        if let Some(Some(info)) = self.pages.get(page) {
            let mut visited = BTreeSet::new();
            self.collect(info.resources.as_ref(), 0, &mut visited, &mut names);
        }
        names
    }

    fn collect(
        &self,
        resources: Option<&PdfDict>,
        depth: usize,
        visited: &mut BTreeSet<u32>,
        names: &mut BTreeSet<String>,
    ) {
        let Some(resources) = resources else {
            return;
        };
        if let Some(PdfObject::Dict(fonts)) = self.pdf.resolve(resources.get(b"Font")) {
            for (_, value) in fonts.iter() {
                names.extend(self.tagged_simple_font(value));
            }
        }
        if depth >= MAX_FORM_DEPTH {
            return;
        }
        let Some(PdfObject::Dict(xobjects)) = self.pdf.resolve(resources.get(b"XObject")) else {
            return;
        };
        for (_, value) in xobjects.iter() {
            // 同一个 Form 在页面上用了好几次、或者 Form 里又引用了自己，都只看一遍
            if let Some((number, _)) = value.as_ref()
                && !visited.insert(number)
            {
                continue;
            }
            let Some(PdfObject::Stream(form)) = self.pdf.resolve(Some(value)) else {
                continue;
            };
            if form.dict.get(b"Subtype").and_then(PdfObject::as_name) != Some(b"Form".as_slice()) {
                continue;
            }
            // Form 没有自己的资源时用外面的
            let own = self.pdf.resolve(form.dict.get(b"Resources"));
            let inner = own
                .as_ref()
                .and_then(PdfObject::as_dict)
                .unwrap_or(resources);
            self.collect(Some(inner), depth + 1, visited, names);
        }
    }

    /// 一条字体资源是嵌了字体文件的简单字体、BaseFont 带着 PDFium 会去掉的前缀时，去掉前缀的名字。
    /// PDFium 去前缀的条件（`CPDF_SimpleFont::LoadCommon`）：有字体文件，名字多于七个字节，第七个字节是
    /// `+`；这里再要求前六个是大写字母（子集前缀的写法）。
    fn tagged_simple_font(&self, value: &PdfObject) -> Option<String> {
        let font = self.pdf.resolve(Some(value))?;
        let font = font.as_dict()?;
        let subtype = self.pdf.resolve(font.get(b"Subtype"))?;
        if matches!(subtype.as_name()?, b"Type0" | b"Type3") {
            return None;
        }
        let base = self.pdf.resolve(font.get(b"BaseFont"))?;
        let base = base.as_name()?;
        if base.len() <= 7
            || base.get(6) != Some(&b'+')
            || !base[..6].iter().all(u8::is_ascii_uppercase)
        {
            return None;
        }
        let descriptor = self.pdf.resolve(font.get(b"FontDescriptor"))?;
        let descriptor = descriptor.as_dict()?;
        let embedded = [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
            .into_iter()
            .any(|key| {
                matches!(
                    self.pdf.resolve(descriptor.get(key)),
                    Some(PdfObject::Stream(_))
                )
            });
        embedded.then(|| String::from_utf8_lossy(&base[7..]).into_owned())
    }
}

// ---- 按页缓存 ----

/// 一份文档里每一页的字体（[`scan_page`] 的结果），按 PDFium 的页序号放着。页面内容变了要失效
/// （[`FontCache::invalidate_change`]）。归 PDFium 线程上的那份文档，随文档一起关。
#[derive(Debug, Default)]
pub struct FontCache {
    pages: HashMap<usize, Vec<PageFont>>,
    original: OriginalSource,
}

/// 打开时的文件里的字体字典：第一次要用的时候才读。
#[derive(Debug, Default)]
enum OriginalSource {
    #[default]
    NotRead,
    /// 没有这份文件（新建的文档）、文件加了密或者读不了：只按 PDFium 给的名字算。
    Unavailable,
    Read(Box<OriginalFonts>),
}

impl FontCache {
    /// 这一页的结果在不在缓存里。
    pub fn contains(&self, page: usize) -> bool {
        self.pages.contains_key(&page)
    }

    /// 缓存里这一页的结果。
    pub fn cached(&self, page: usize) -> Option<&[PageFont]> {
        self.pages.get(&page).map(Vec::as_slice)
    }

    /// 这一页的字体：缓存里有就直接给，没有就走一遍页面对象再放进缓存。读页面是只读的：已经打开着的页（可能带着
    /// 没存盘的修改）给的就是那一份，没开着的加载一份，用完关掉，不挤掉打开着的页。
    pub fn fonts_of(
        &mut self,
        document: &Document<'_>,
        page: usize,
    ) -> Result<&[PageFont], pdfium_sys::Error> {
        if !self.pages.contains_key(&page) {
            let tagged = self.tagged_names(document, page);
            let fonts = scan_page(&document.page(page)?, &tagged);
            self.pages.insert(page, fonts);
        }
        match self.pages.get(&page) {
            Some(fonts) => Ok(fonts),
            None => Ok(&[]),
        }
    }

    fn tagged_names(&mut self, document: &Document<'_>, page: usize) -> BTreeSet<String> {
        if matches!(self.original, OriginalSource::NotRead) {
            // 文件里的页数比 PDFium 现在的页数还多：对不上，不用
            self.original = document
                .shared_bytes()
                .and_then(OriginalFonts::load)
                .filter(|original| original.page_count() <= document.page_count())
                .map_or(OriginalSource::Unavailable, |original| {
                    OriginalSource::Read(Box::new(original))
                });
        }
        match &self.original {
            OriginalSource::Read(original) => original.tagged_names(page),
            _ => BTreeSet::new(),
        }
    }

    /// 这些页的缓存作废。
    pub fn invalidate(&mut self, pages: impl IntoIterator<Item = usize>) {
        for page in pages {
            self.pages.remove(&page);
        }
    }

    /// 一次修改（命令、撤销、重做）动过的页的缓存作废。页面增删、调换次序不动页面内容，页序号（`pageId`）
    /// 在会话里一直不变，所以不用作废：删掉的页问不到，撤销回来的页内容没变。
    pub fn invalidate_change(&mut self, change: &Change) {
        self.invalidate(change.pages.iter().map(|page| page.page));
    }
}

// ---- 和这台电脑上的字体对 ----

/// 照 PDFium 认作 14 款标准字体的名字（`CFX_FontMapper` 的别名表，不分大小写）：规范里的 14 个名字，加上
/// PDFium 也认的写法（逗号、`Std`、样式词直接连在后面）。是拿没嵌入的 Type1 字体实测的：PDFium 认的名字会被
/// 换成标准名，不认的原样留着。
///
/// 不含 Windows 自带字体的名字（`Arial`、`CourierNew`、`TimesNewRoman` 各种写法）：PDFium 虽然认它们、
/// 画的时候用 Helvetica、Courier、Times 顶替，但这几款是这台电脑可能有的字体，要看机器上有没有，不当标准字体。
const STANDARD_FONT_NAMES: &[&str] = &[
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-Oblique",
    "Helvetica-BoldOblique",
    "Helvetica,Bold",
    "Helvetica,Italic",
    "Helvetica,BoldItalic",
    "Helvetica-Italic",
    "Helvetica-BoldItalic",
    "HelveticaBold",
    "HelveticaItalic",
    "HelveticaBoldItalic",
    "Times-Roman",
    "Times-Bold",
    "Times-Italic",
    "Times-BoldItalic",
    "TimesBold",
    "TimesItalic",
    "TimesBoldItalic",
    "Courier",
    "Courier-Bold",
    "Courier-Oblique",
    "Courier-BoldOblique",
    "Courier,Bold",
    "Courier,Italic",
    "Courier,BoldItalic",
    "CourierBold",
    "CourierItalic",
    "CourierBoldItalic",
    "CourierStd",
    "CourierStd-Bold",
    "CourierStd-BoldOblique",
    "CourierStd-Oblique",
    "Symbol",
    "SymbolMT",
    "ZapfDingbats",
];

/// 是不是 PDF 的 14 款标准字体的名字（[`STANDARD_FONT_NAMES`]）。名字要先去掉子集前缀。
pub fn is_standard_font_name(name: &str) -> bool {
    STANDARD_FONT_NAMES
        .iter()
        .any(|standard| standard.eq_ignore_ascii_case(name))
}

/// 把页面上的字体对上这台电脑上的字体，定下状态。
///
/// 状态：嵌入的看有没有子集前缀；没嵌入的先看是不是标准字体，再看这台电脑上有没有。有没有按
/// [`FontLibrary::match_pdf_font`] 的规矩（和界面的 `matchPdfFont` 一样）。
#[derive(Debug)]
pub struct Classifier<'a> {
    library: &'a FontLibrary,
    /// 名字 → 对上的系统字体族名：同一份文档里同一款字体在很多页上，只对一遍。
    families: HashMap<String, Option<String>>,
}

impl<'a> Classifier<'a> {
    pub fn new(library: &'a FontLibrary) -> Self {
        Self {
            library,
            families: HashMap::new(),
        }
    }

    /// 用这台电脑上的字体。字体库第一次建要扫描字体目录，先 [`prepare_system_fonts`]。
    pub fn system() -> Classifier<'static> {
        Classifier::new(FontLibrary::shared())
    }

    fn family_of(&mut self, name: &str) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        if let Some(known) = self.families.get(name) {
            return known.clone();
        }
        let family = self
            .library
            .match_pdf_font(name)
            .map(|found| found.family.family.clone());
        self.families.insert(name.to_owned(), family.clone());
        family
    }

    /// 一页的字体：同名又同状态的并成一项（`uses` 相加），按名字的码点顺序排，名字一样的按状态排。
    pub fn describe(&mut self, fonts: &[PageFont]) -> Vec<DocumentFont> {
        let mut merged: BTreeMap<(String, FontState), (Option<String>, u32)> = BTreeMap::new();
        for font in fonts {
            let family = self.family_of(&font.name);
            let state = if font.embedded {
                if font.subset {
                    FontState::Subset
                } else {
                    FontState::Embedded
                }
            } else if is_standard_font_name(&font.name) {
                FontState::Standard
            } else if family.is_some() {
                FontState::System
            } else {
                FontState::Missing
            };
            merged
                .entry((font.name.clone(), state))
                .or_insert((family, 0))
                .1 += font.uses;
        }
        merged
            .into_iter()
            .map(|((name, state), (family, uses))| DocumentFont {
                name,
                state,
                family,
                uses,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use magpdf_text::fontmatch::Candidate;
    use pdfium_sys::Library;

    use super::*;
    use crate::component::{ComponentKind, ComponentSpec, OwnedValue};
    use crate::edit::Session;

    fn corpus(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/synthetic")
            .join(name)
    }

    fn skip(why: &str) {
        eprintln!("跳过：{why}");
    }

    /// 假的字体库：只有这几个族（各一个常规体）。
    fn library(families: &[&str]) -> FontLibrary {
        FontLibrary::from_candidates(
            families
                .iter()
                .map(|family| Candidate {
                    name: family.replace(' ', ""),
                    family_name: (*family).to_owned(),
                    ..Candidate::default()
                })
                .collect(),
        )
    }

    fn font(name: &str, embedded: bool, subset: bool, uses: u32) -> PageFont {
        PageFont {
            name: name.to_owned(),
            embedded,
            subset,
            uses,
        }
    }

    fn described(name: &str, state: FontState, family: Option<&str>, uses: u32) -> DocumentFont {
        DocumentFont {
            name: name.to_owned(),
            state,
            family: family.map(str::to_owned),
            uses,
        }
    }

    /// 语料库里的文件第 0 页的字体（和协议里一样先查缓存、没有就扫），`tagged` 用文件里的字体字典补。
    fn page_fonts(name: &str) -> Vec<PageFont> {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let doc = Document::load_file(&lib, &corpus(name), None).expect("打开");
        FontCache::default()
            .fonts_of(&doc, 0)
            .expect("能查")
            .to_vec()
    }

    /// 一页的字体，对上 `library` 里的字体之后。
    fn described_page(name: &str, library: &FontLibrary) -> Vec<DocumentFont> {
        let fonts = page_fonts(name);
        Classifier::new(library).describe(&fonts)
    }

    /// 对象放进一份最小的 PDF（对象号从 1 起，1 是目录、2 是页树、3 是页）。
    fn minimal_pdf(objects: &[String]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    fn text_spec(content: &str, bold: bool) -> ComponentSpec {
        let mut spec = ComponentSpec {
            kind: ComponentKind::Text,
            content: content.to_owned(),
            size: 12.0,
            ec_level: None,
            color: None,
            border: None,
            date_format: None,
            checkbox: None,
            extra: Default::default(),
        };
        spec.extra.insert("bold".to_owned(), OwnedValue::Bool(bold));
        spec
    }

    // ---- 名字：标准字体、子集前缀 ----

    #[test]
    fn the_standard_font_names_are_the_ones_pdfium_recognizes() {
        for name in [
            "Helvetica",
            "Helvetica-Bold",
            "Helvetica-Oblique",
            "Helvetica-BoldOblique",
            "Times-Roman",
            "Times-Bold",
            "Times-Italic",
            "Times-BoldItalic",
            "Courier",
            "Courier-Bold",
            "Courier-Oblique",
            "Courier-BoldOblique",
            "Symbol",
            "ZapfDingbats",
            // 逗号写法、样式词直接连在后面、Std、SymbolMT：PDFium 也认
            "Helvetica,Bold",
            "Helvetica,BoldItalic",
            "Helvetica-BoldItalic",
            "HelveticaBold",
            "Courier,Italic",
            "CourierStd-Bold",
            "TimesBold",
            "SymbolMT",
            // 不分大小写
            "helvetica-bold",
            "HELVETICA",
        ] {
            assert!(is_standard_font_name(name), "{name}");
        }
        for name in [
            // Windows 自带字体的名字：要看机器上有没有，不当标准字体
            "Arial",
            "ArialMT",
            "Arial-BoldMT",
            "TimesNewRoman",
            "TimesNewRomanPSMT",
            "CourierNew",
            "CourierNewPS-BoldMT",
            // PDFium 不认的写法
            "Times",
            "Times,Bold",
            "TimesRoman",
            "Helvetica-Light",
            "HelveticaOblique",
            "Courier-Italic",
            "Symbol,Bold",
            "ZapfDingbatsITC",
            "Helvetica Bold",
            "",
        ] {
            assert!(!is_standard_font_name(name), "{name:?}");
        }
    }

    // ---- 分类 ----

    #[test]
    fn embedded_fonts_are_embedded_or_subset_and_the_rest_standard_system_or_missing() {
        let lib = library(&["Arial", "Times New Roman"]);
        let mut classifier = Classifier::new(&lib);
        let fonts = classifier.describe(&[
            font("Arial", true, false, 2),
            font("Calibri", true, true, 3),
            font("Helvetica-Bold", false, false, 1),
            font("ArialMT", false, false, 4),
            font("Verdana", false, false, 5),
            font("", true, false, 6),
        ]);
        // 按名字的码点顺序排；空名字（Type3）在最前面
        assert_eq!(
            fonts,
            vec![
                described("", FontState::Embedded, None, 6),
                described("Arial", FontState::Embedded, Some("Arial"), 2),
                described("ArialMT", FontState::System, Some("Arial"), 4),
                described("Calibri", FontState::Subset, None, 3),
                described("Helvetica-Bold", FontState::Standard, None, 1),
                described("Verdana", FontState::Missing, None, 5),
            ]
        );
    }

    #[test]
    fn the_family_is_given_whenever_the_name_matches_a_system_font() {
        let lib = library(&["Arial", "Times New Roman"]);
        let fonts = Classifier::new(&lib).describe(&[
            font("Arial-BoldMT", true, true, 1),
            font("TimesNewRomanPS-ItalicMT", false, false, 1),
            font("Courier", false, false, 1),
        ]);
        assert_eq!(
            fonts,
            vec![
                described("Arial-BoldMT", FontState::Subset, Some("Arial"), 1),
                described("Courier", FontState::Standard, None, 1),
                described(
                    "TimesNewRomanPS-ItalicMT",
                    FontState::System,
                    Some("Times New Roman"),
                    1
                ),
            ]
        );
    }

    #[test]
    fn a_standard_font_stays_standard_even_when_the_machine_has_a_font_of_that_name() {
        let lib = library(&["Courier", "Helvetica"]);
        let fonts = Classifier::new(&lib).describe(&[
            font("Courier", false, false, 1),
            font("Helvetica", false, false, 1),
        ]);
        assert_eq!(
            fonts,
            vec![
                described("Courier", FontState::Standard, Some("Courier"), 1),
                described("Helvetica", FontState::Standard, Some("Helvetica"), 1),
            ]
        );
    }

    #[test]
    fn the_same_name_and_state_make_one_entry_and_a_different_state_makes_another() {
        let lib = library(&[]);
        let fonts = Classifier::new(&lib).describe(&[
            font("Foo", false, false, 2),
            font("Foo", true, false, 5),
            font("Foo", false, false, 3),
            font("Foo", true, true, 7),
        ]);
        assert_eq!(
            fonts,
            vec![
                described("Foo", FontState::Embedded, None, 5),
                described("Foo", FontState::Subset, None, 7),
                described("Foo", FontState::Missing, None, 5),
            ]
        );
    }

    #[test]
    fn fonts_are_sorted_by_code_point_not_by_case() {
        let lib = library(&[]);
        let names: Vec<String> = Classifier::new(&lib)
            .describe(&[
                font("zeta", true, false, 1),
                font("Zeta", true, false, 1),
                font("宋体", true, false, 1),
                font("Alpha", true, false, 1),
                font("Alpha-Bold", true, false, 1),
            ])
            .into_iter()
            .map(|font| font.name)
            .collect();
        assert_eq!(names, ["Alpha", "Alpha-Bold", "Zeta", "zeta", "宋体"]);
    }

    #[test]
    fn a_page_without_text_has_no_fonts() {
        assert!(
            Classifier::new(&library(&["Arial"]))
                .describe(&[])
                .is_empty()
        );
    }

    // ---- 打开时的文件里的字体字典 ----

    #[test]
    fn original_fonts_find_the_subset_tag_of_embedded_simple_fonts_only() {
        let font_file = "<< /Length 4 >>\nstream\nJUNK\nendstream";
        let objects: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R \
             /Resources << /Font << /Embedded 5 0 R /Loose 6 0 R /Composite 7 0 R /Lower 8 0 R \
             /Type1 12 0 R /Short 15 0 R >> /XObject << /Fm 9 0 R /NoResources 16 0 R >> >> >>"
                .to_owned(),
            "<< /Length 0 >>\nstream\n\nendstream".to_owned(),
            // 5：嵌入的 TrueType，带前缀
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Foo /FontDescriptor 10 0 R >>"
                .to_owned(),
            // 6：带前缀，但没嵌入字体文件
            "<< /Type /Font /Subtype /TrueType /BaseFont /GHIJKL+Bar /FontDescriptor 13 0 R >>"
                .to_owned(),
            // 7：复合字体，PDFium 给的名字原样带前缀，不用查
            "<< /Type /Font /Subtype /Type0 /BaseFont /MNOPQR+Baz /Encoding /Identity-H \
             /DescendantFonts [] >>"
                .to_owned(),
            // 8：前缀是小写字母，不是子集前缀的写法
            "<< /Type /Font /Subtype /TrueType /BaseFont /abcdef+Low /FontDescriptor 10 0 R >>"
                .to_owned(),
            // 9：Form，自己有资源，里面又引用了自己
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 0 \
             /Resources << /Font << /Deep 14 0 R >> /XObject << /Self 9 0 R >> >> >>\n\
             stream\n\nendstream"
                .to_owned(),
            // 10：字体描述符，嵌入了 FontFile2
            "<< /Type /FontDescriptor /FontName /Foo /FontFile2 11 0 R >>".to_owned(),
            font_file.to_owned(),
            // 12：Type1，FontFile3
            "<< /Type /Font /Subtype /Type1 /BaseFont /STUVWX+Qux /FontDescriptor 17 0 R >>"
                .to_owned(),
            // 13：没有字体文件的描述符
            "<< /Type /FontDescriptor /FontName /Bar >>".to_owned(),
            // 14：Form 里的字体
            "<< /Type /Font /Subtype /TrueType /BaseFont /YZABCD+Deep /FontDescriptor 10 0 R >>"
                .to_owned(),
            // 15：名字只有前缀（PDFium 不去，名字没有剩下的部分）
            "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+ /FontDescriptor 10 0 R >>"
                .to_owned(),
            // 16：没有自己的资源的 Form
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 0 >>\nstream\n\nendstream"
                .to_owned(),
            "<< /Type /FontDescriptor /FontName /Qux /FontFile3 11 0 R >>".to_owned(),
        ];
        let original = OriginalFonts::load(Arc::new(minimal_pdf(&objects))).expect("能读");
        assert_eq!(original.page_count(), 1);
        assert_eq!(
            original.tagged_names(0).into_iter().collect::<Vec<_>>(),
            ["Deep", "Foo", "Qux"]
        );
        // 没有这一页
        assert!(original.tagged_names(1).is_empty());
    }

    #[test]
    fn original_fonts_cannot_be_read_from_something_that_is_not_a_pdf() {
        assert!(OriginalFonts::load(Arc::new(b"not a pdf".to_vec())).is_none());
    }

    // ---- 语料库里的文件 ----

    #[test]
    fn the_standard_14_sample_lists_only_standard_fonts() {
        let fonts = described_page("text-standard14.pdf", &library(&[]));
        let summary: Vec<(&str, FontState, u32)> = fonts
            .iter()
            .map(|font| (font.name.as_str(), font.state, font.uses))
            .collect();
        // 两个 Helvetica 字体字典（一个带 Differences）并成一项
        assert_eq!(
            summary,
            [
                ("Courier", FontState::Standard, 1),
                ("Helvetica", FontState::Standard, 2),
                ("Helvetica-Bold", FontState::Standard, 1),
                ("Symbol", FontState::Standard, 1),
                ("Times-BoldItalic", FontState::Standard, 1),
                ("Times-Roman", FontState::Standard, 1),
                ("ZapfDingbats", FontState::Standard, 1),
            ]
        );
    }

    #[test]
    fn an_embedded_simple_font_with_a_subset_tag_in_the_file_is_a_subset() {
        // 文件里是 /BaseFont /MAGSYN+MagSynthGeo（TrueType，FontFile2）；PDFium 给的名字没有前缀
        let fonts = page_fonts("text-truetype-embedded.pdf");
        assert_eq!(
            fonts,
            [
                font("Helvetica", false, false, 1),
                font("MagSynthGeo", true, true, 2),
            ]
        );
    }

    #[test]
    fn an_embedded_composite_font_keeps_its_subset_tag_in_pdfium() {
        let fonts = page_fonts("text-cid-truetype-identity.pdf");
        assert_eq!(
            fonts,
            [
                font("Helvetica", false, false, 1),
                font("MagSynthGeo", true, true, 2),
            ]
        );
    }

    #[test]
    fn a_non_embedded_cid_font_is_system_or_missing_depending_on_the_machine() {
        let fonts = described_page("text-cid-cjk-nonembedded.pdf", FontLibrary::shared());
        assert_eq!(fonts.len(), 2);
        assert_eq!(
            (fonts[0].name.as_str(), fonts[0].state, fonts[0].uses),
            ("Helvetica", FontState::Standard, 1)
        );
        let cjk = &fonts[1];
        assert_eq!((cjk.name.as_str(), cjk.uses), ("STSong-Light", 4));
        match FontLibrary::shared().match_pdf_font("STSong-Light") {
            Some(found) => {
                assert_eq!(cjk.state, FontState::System);
                assert_eq!(cjk.family.as_deref(), Some(found.family.family.as_str()));
            }
            None => {
                assert_eq!(cjk.state, FontState::Missing);
                assert_eq!(cjk.family, None);
            }
        }
    }

    #[test]
    fn type3_fonts_are_embedded_and_have_an_empty_name() {
        for name in ["text-type3.pdf", "text-type3-multistream.pdf"] {
            let fonts = described_page(name, &library(&[]));
            assert_eq!(
                fonts,
                [
                    described("", FontState::Embedded, None, 1),
                    described("Helvetica", FontState::Standard, None, 1),
                ],
                "{name}"
            );
        }
    }

    #[test]
    fn invisible_text_and_clip_modes_are_counted_like_any_other_text() {
        // 渲染模式 3 的两处文字也算，一页五个文字对象
        assert_eq!(
            page_fonts("text-render-modes.pdf"),
            [font("Helvetica-Bold", false, false, 5)]
        );
        assert_eq!(
            page_fonts("text-clip-modes.pdf"),
            [font("Helvetica-Bold", false, false, 7)]
        );
        assert_eq!(
            page_fonts("text-positioning-ops.pdf"),
            [font("Helvetica", false, false, 10)]
        );
    }

    // ---- 组件、缓存 ----

    #[test]
    fn text_inside_a_form_xobject_is_counted() {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let mut session = Session::create(&lib).expect("空文档");
        session.add_blank_page(200.0, 100.0).expect("空白页");
        session
            .place_component(0, &text_spec("Hello", false), (20.0, 20.0))
            .expect("放文本组件");
        {
            // 文字在组件（Form）里面：页面上只有这一个 Form，没有直接的文字对象
            let page = session.page(0).expect("页");
            assert_eq!(page.object_count(), 1);
            let form = page.object(0).expect("组件");
            assert_eq!(form.kind(), ObjectKind::Form);
            assert!(form.form_object_count() >= 1);
        }
        let fonts = FontCache::default()
            .fonts_of(session.document(), 0)
            .expect("能查")
            .to_vec();
        assert_eq!(fonts, [font("Helvetica", false, false, 1)]);
    }

    #[test]
    fn the_cache_is_filled_once_and_follows_edits_undo_and_redo() {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let mut session = Session::create(&lib).expect("空文档");
        session.add_blank_page(200.0, 100.0).expect("空白页");
        let (id, _) = session
            .place_component(0, &text_spec("Hello", false), (20.0, 20.0))
            .expect("放文本组件");
        let helvetica = [font("Helvetica", false, false, 1)];
        let bold = [font("Helvetica-Bold", false, false, 1)];

        let mut cache = FontCache::default();
        assert!(!cache.contains(0) && cache.cached(0).is_none());
        assert_eq!(
            cache.fonts_of(session.document(), 0).expect("能查"),
            helvetica
        );
        assert!(cache.contains(0));
        assert_eq!(cache.cached(0), Some(helvetica.as_slice()));

        // 改成粗体：组件重建，页面上的字体变了；缓存按这次修改动过的页作废
        let change = session
            .update_component(id, &text_spec("Hello", true))
            .expect("改成粗体");
        // 作废之前缓存还是旧的，作废之后重新查
        assert_eq!(cache.cached(0), Some(helvetica.as_slice()));
        cache.invalidate_change(&change);
        assert!(!cache.contains(0));
        assert_eq!(cache.fonts_of(session.document(), 0).expect("能查"), bold);

        let change = session.undo().expect("撤销");
        cache.invalidate_change(&change);
        assert_eq!(
            cache.fonts_of(session.document(), 0).expect("能查"),
            helvetica
        );

        let change = session.redo().expect("重做");
        cache.invalidate_change(&change);
        assert_eq!(cache.fonts_of(session.document(), 0).expect("能查"), bold);
    }

    #[test]
    fn invalidating_one_page_keeps_the_other_pages() {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let mut session = Session::create(&lib).expect("空文档");
        session.add_blank_page(200.0, 100.0).expect("第一页");
        session.add_blank_page(200.0, 100.0).expect("第二页");
        let mut cache = FontCache::default();
        for page in 0..2 {
            assert!(
                cache
                    .fonts_of(session.document(), page)
                    .expect("能查")
                    .is_empty()
            );
        }
        cache.invalidate([1]);
        assert!(cache.contains(0) && !cache.contains(1));
    }

    #[test]
    fn a_font_chosen_by_name_shows_up_as_an_embedded_font_with_its_family() {
        let _guard = crate::pdfium_lock::lock();
        if FontLibrary::shared().find_family("Arial").is_none() {
            return skip("这台机器上没有 Arial：不测选了字体的组件");
        }
        prepare_system_fonts();
        let lib = Library::init().expect("PDFium");
        let mut session = Session::create(&lib).expect("空文档");
        session.add_blank_page(200.0, 100.0).expect("空白页");
        let mut spec = text_spec("Hello", false);
        spec.extra
            .insert("font".to_owned(), OwnedValue::Str("Arial".to_owned()));
        session
            .place_component(0, &spec, (20.0, 20.0))
            .expect("放选了字体的文本组件");
        let fonts = FontCache::default()
            .fonts_of(session.document(), 0)
            .expect("能查")
            .to_vec();
        let listed = Classifier::system().describe(&fonts);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert!(listed[0].name.contains("Arial"), "{listed:?}");
        assert!(
            matches!(listed[0].state, FontState::Embedded | FontState::Subset),
            "{listed:?}"
        );
        assert_eq!(listed[0].family.as_deref(), Some("Arial"));
        assert_eq!(listed[0].uses, 1);
    }

    /// 一页上所有文字对象的个数（Form XObject 里面的也算），和 `scan_page` 各款字体的 `uses` 对账用。
    fn count_text_objects(object: &PageObject<'_>, depth: usize) -> u32 {
        match object.kind() {
            ObjectKind::Text => 1,
            ObjectKind::Form if depth < MAX_FORM_DEPTH => object
                .form_objects()
                .map(|child| count_text_objects(&child, depth + 1))
                .sum(),
            _ => 0,
        }
    }

    /// 语料库里的每份文件的每一页：扫得动，字体按（名字，是否嵌入，是否子集）排好、没有重复，`uses` 加起来等于
    /// 页上的文字对象个数；故意写坏、PDFium 也打不开的文件跳过。顺便把查到的字体打出来（`--nocapture`）。
    #[test]
    fn every_page_of_the_synthetic_corpus_scans_and_the_uses_add_up() {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let mut files: Vec<PathBuf> = std::fs::read_dir(corpus(""))
            .expect("语料库")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "pdf"))
            .collect();
        files.sort();
        assert!(files.len() > 50, "语料库里的文件太少：{}", files.len());
        let (mut opened, mut with_text) = (0, 0);
        for path in files {
            let Ok(doc) = Document::load_file(&lib, &path, None) else {
                continue;
            };
            opened += 1;
            let mut cache = FontCache::default();
            for index in 0..doc.page_count() {
                let Ok(page) = doc.page(index) else { continue };
                let expected: u32 = page
                    .objects()
                    .map(|object| count_text_objects(&object, 0))
                    .sum();
                drop(page);
                let fonts = cache.fonts_of(&doc, index).expect("能查").to_vec();
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                println!("{name} 第 {index} 页：{fonts:?}");
                assert_eq!(
                    fonts.iter().map(|font| font.uses).sum::<u32>(),
                    expected,
                    "{name} {index}"
                );
                assert!(
                    fonts.windows(2).all(|pair| {
                        (&pair[0].name, pair[0].embedded, pair[0].subset)
                            < (&pair[1].name, pair[1].embedded, pair[1].subset)
                    }),
                    "{name} {index}：{fonts:?}"
                );
                assert!(
                    fonts
                        .iter()
                        .all(|font| font.uses > 0 && !(font.subset && !font.embedded))
                );
                with_text += usize::from(!fonts.is_empty());
            }
        }
        assert!(opened > 50, "能打开的文件太少：{opened}");
        assert!(with_text > 10, "有文字的页太少：{with_text}");
    }

    #[test]
    fn preparing_the_system_fonts_twice_is_harmless() {
        prepare_system_fonts();
        assert!(system_fonts_ready());
        prepare_system_fonts();
        assert!(system_fonts_ready());
    }
}
