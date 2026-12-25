//! 编辑服务（方案 4.2、4.3）：点选，变换、改填充色、删除，以及撤销和重做。
//!
//! 对象用会话内稳定的 [`ObjectId`] 指代（《接口协议》5.1）：编辑后不变，删除后不复用，撤销删除时
//! 回到原来的编号。PDFium 的页面对象没有稳定编号，页面每次重新加载都会重建，所以这里按页维护一张
//! “层级序号 → 编号”的表，第一次列出某页的对象时分配。
//!
//! 一条命令可以作用于多个对象，记成一步撤销。命令是原子的：中途失败时把已经做了的部分撤回去，
//! 文档和版本号都不变。撤销按后进先出；删除把对象摘下交给撤销记录，撤销时插回原来的层级。
//! 历史步数默认 50，超出后丢掉最早的一步，那一步如果还握着已删除的对象，对象随之销毁。
//!
//! 组件（[`crate::component`]）置入时作为新对象插在页面最上面；改参数时生成一个新对象换掉旧的，编号不变。
//! 本次会话里新加的对象不受页面保真校验限制：PDFium 把新对象写进追加的内容流，改它们只重新生成那一条流，
//! 原有的流不动，所以只能叠加内容的页上也能放组件、移动组件。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use magpdf_content::PdfDocument;
use magpdf_content::map::map_page;
use magpdf_content::map::ops::{OpParams, compare_pages};
use magpdf_content::pdf::noprint::NoPrintError;
use magpdf_content::pdf::object::{PdfObject, PdfStreamRef};
use magpdf_content::pdf::ocg::reveal_view_layers;
use magpdf_content::pdf::overlay::{OverlayLayerError, register};
use magpdf_content::pdf::pages::{PageInfo, walk_pages};
use magpdf_ipc::messages::{BlendMode, GroupInfo, LineDash, TransformLabel};
use pdfium_sys::{
    Bitmap, ClipBoxes, DetachedObject, Document, FormEnvironment, Library, Matrix, ObjectKind,
    Page, PageGeometry, PageObject, Rect, RenderOptions, Rgba, SaveFlags,
};

use crate::compare::{Thresholds, compare};
use crate::component::{
    BoxMarks, BuildError, ComponentKind, ComponentProblem, ComponentSpec, FIELD_NAME_MARK,
    FieldMarks, MARK, Placement, Substitution, TAB_MARK, upright_turn,
};
use crate::component_digest::HASH;
use crate::image_component::{ImageAsset, ImageInfo, ImageKind, check_opacity};
use crate::ocr_layer::{self, LayerError, OcrLayer, is_ocr_layer};
use crate::overlay::is_backdrop;
use crate::print_forms;
use crate::serial_component;
use magpdf_components::template::Vars;

mod barcode_subject;
mod blend;
mod clipboard;
mod colors;
mod deskew;
mod dissolve;
mod form_explode;
mod grouping;
mod image_edit;
mod integrity;
mod layers;
mod line_edit;
mod reading;
mod repaint;
mod seam;
mod set_clip;
mod shape;
mod streams;
mod text_clips;
mod transforms;

use grouping::{Groups, Meta, page_metas};

pub use clipboard::Clipboard;
pub use colors::Paint;
pub use dissolve::Dissolved;
pub use form_explode::FORM_EXPLODE_MAX_OBJECTS;
pub(crate) use grouping::LayerCopy;
pub use image_edit::{ImageCropView, OriginalData, visible_bounds};
pub use line_edit::{LineSegment, LineText, TextCheck, TextScope};
pub use seam::{
    SEAM_MAX_PAGES, SEAM_STRIP_MIN_MM, SEAM_WIDTH_MAX_MM, SEAM_WIDTH_MIN_MM, SeamPlaced,
    check_seam_numbers,
};
pub use shape::{PathStyle, SHAPE_MARK, ShapeSpec};

/// 字段名最多多少个字（和协议里的 `FIELD_NAME_MAX_CHARS` 一样）。
pub const FIELD_NAME_MAX_CHARS: usize = 40;

/// 一次最多给几个字段排填写顺序（和协议里的 `TAB_ORDER_MAX` 一样）。
pub const TAB_ORDER_MAX: usize = 500;

/// 改参数时给的锚点和现在的差这么多以内算没挪（pt）。
const SAME_PLACE: f32 = 0.01;

/// 对象在一次会话内的稳定编号（《接口协议》5.1）。只在会话内有效，不写进文件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId(pub u64);

/// 点选模式。`Top` 跳过看不见的对象；`All` 返回光标下的全部对象，供右键菜单使用（方案 4.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitMode {
    Top,
    All,
}

/// 对象摘要，图层面板和命中测试都用它。
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectSummary {
    pub id: ObjectId,
    pub page: usize,
    /// 页内层级：0 在最下面。
    pub z: usize,
    pub kind: ObjectKind,
    /// 有剪切时是看得见的那一块（包围盒和剪切外框的交集）。
    pub bounds: Option<Rect>,
    /// 在画布上点选、框选时算不算数。不可见文字、完全透明的对象、铺满页面的白底、整个剪没了的不算（方案
    /// 4.3），它们仍然列在图层面板里，可以从那里选中。
    pub pickable: bool,
    /// 对象是组件时的参数。
    pub component: Option<ComponentSpec>,
    /// 文本组件选的字体里缺字、换了别的字体的字（生成时记在组件的标记内容里，存盘再打开还在）。
    pub substituted: Option<Substitution>,
    /// 图片组件保留的显示名、像素与当前置入分辨率。
    pub image: Option<ImageInfo>,
    /// 本次会话里新加的：只能叠加内容的页上也能改它。
    pub added: bool,
    /// MagPDF 写的 OCR 文字层（[`crate::ocr_layer`]）。看不见，点选、框选都跳过它。
    pub ocr_text: bool,
    /// 套打底图（[`crate::overlay`]）：打印不出来、锁定，点选、框选都跳过它。
    pub backdrop: bool,
    /// 设为不打印（[`grouping`]）：画布照常画、能选能改，打印时跳过。
    pub no_print: bool,
    /// 有框的文本现在排成什么样；这时 `bounds` 是框，不是字的墨迹。
    pub text_box: Option<BoxState>,
    /// 设过名字或者填写顺序的字段才有（套打，方案 10.6）。
    pub field: Option<FieldMarks>,
    /// 裁过的图（[`image_edit`]）；这时 `bounds` 是露出来那一块。
    pub cropped: bool,
    /// 有剪切路径（[`set_clip`]）。
    pub clipped: bool,
    /// 形状工具画的图形（[`shape`]）描边伸出 `bounds` 外面多少；这时 `bounds` 是图形本身的外框，不含线宽。
    /// 剪切过、还看得见的图形没有：`bounds` 是看得见的那一块，含描边。
    pub outset: Option<f32>,
    /// 对象自己的名字（[`grouping`]）。
    pub name: Option<String>,
    /// 所在的编组，从最外层到最里层。
    pub groups: Vec<GroupInfo>,
    /// 用户锁定：自己锁着，或在锁着的组里。套打底图另看 `backdrop`。
    pub locked: bool,
    /// 斜着放的条码：按页面方向单向拉长会斜（[`transforms`] 里拒绝）。
    pub tilted: bool,
    /// 组件里的内容和生成时对不上：被别的软件改过（《私有数据格式》4.5）。
    pub modified: bool,
    /// 组件是用更新版本的软件做的（《私有数据格式》第 8 节，协议的 `comp.tooNew`）：只能整体挪、删、复制，参数和
    /// 颜色改不了，不查校验值（`modified` 一定是 `false`）。
    pub too_new: bool,
    /// 所在的 PDF 图层的名字（[`layers`]），几层套着时是最里面那一层；套打底图不给。
    pub layer: Option<String>,
}

/// 有框的文本现在排成什么样（对象摘要里，协议的 `comp.box`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxState {
    /// 实际用的字号（pt，组件自己的坐标里）。
    pub size: f32,
    /// 缩到最小字号（或者只提醒时）仍然超出框。
    pub overflow: bool,
    /// 组件整体放大到几倍；在页面显示方向上转过、翻转过、两个方向缩放不一样时是 `None`。
    pub scale: Option<f32>,
}

/// 一页上的变化。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageChange {
    pub page: usize,
    pub added: Vec<ObjectId>,
    pub removed: Vec<ObjectId>,
    pub modified: Vec<ObjectId>,
    /// 这一页画面可能变了的地方（PDF 用户空间）：动过的对象改之前和改之后包围盒的并集。界面只重画和它
    /// 相交的瓦片。`None` 表示说不准（有对象没有包围盒），整页都要重画。
    pub area: Option<Rect>,
}

/// 一条命令（或一次撤销、重做）之后文档的变化，对应 `doc.changed` 事件（《接口协议》第 7 节）。
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// 变化之后的文档版本号。
    pub version: u64,
    /// 按页序号从小到大。
    pub pages: Vec<PageChange>,
    /// 页面本身变了（旋转、尺寸），不只是页面上的对象：界面要重新取页面的尺寸和旋转。
    pub pages_changed: bool,
}

/// 编辑错误。
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error(transparent)]
    Pdfium(#[from] pdfium_sys::Error),
    #[error("没有可撤销的操作")]
    NothingToUndo,
    #[error("没有可重做的操作")]
    NothingToRedo,
    #[error("对象 {} 不存在", .0.0)]
    NoObject(ObjectId),
    /// 锁定的对象（套打底图，[`crate::overlay`]）不能改：移动、改色、删除、调层级、拆开都不行。
    #[error("底图是锁定的，不能修改")]
    Locked,
    /// 用户锁定的对象（自己锁着，或在锁着的组里，[`grouping`]）不能改，解锁再改。
    #[error("对象已锁定，先解锁再改")]
    UserLocked,
    #[error("命令没有指定对象")]
    NoTarget,
    /// 套打底图的图层没能登记进提取出的文件（[`magpdf_content::pdf::overlay::register`]），说明是给开发看的。
    #[error("套打图层写不进文件：{0}")]
    Layers(#[from] OverlayLayerError),
    /// 设为不打印的内容没能包进提取出的文件里的图层（[`magpdf_content::pdf::noprint`]），说明是给开发看的。
    #[error("不打印的设置写不进文件：{0}")]
    NoPrint(#[from] NoPrintError),
    /// 这一页重新生成内容流后对象会变，不能修改原有对象（方案 2.3 的降级）。
    #[error("第 {} 页不能修改原有对象：{reason}", .page + 1)]
    PageNotEditable { page: usize, reason: &'static str },
    #[error("变换矩阵不可逆")]
    SingularMatrix,
    #[error("对象没有可恢复的填充色")]
    NoFill,
    /// 组件参数不合法。
    #[error("{}", .0.message)]
    Component(ComponentProblem),
    #[error("对象 {} 不是组件", .0.0)]
    NotComponent(ObjectId),
    /// 组件是用更新版本的软件做的（《私有数据格式》第 8 节）：参数读不准，不能按它重新生成，也不能改颜色。
    #[error("这个组件是用更新版本的 MagPDF 做的，需要更新软件才能修改")]
    ComponentTooNew,
    /// 不是普通的文字对象（不是文字，或者是文本组件：组件改参数）。
    #[error("对象 {} 不是能直接改字的文字对象", .0.0)]
    NotText(ObjectId),
    /// 这段文字改不了，内容是给用户看的说明。
    #[error("{0}")]
    Text(String),
    /// 参数不合法（改字体、字号时什么都没给、字号超出范围），内容是给用户看的说明。
    #[error("{0}")]
    Argument(String),
    /// 选的字体写不了这段文字：系统里没有这款字体、没有要的粗体斜体，或者字体里缺这段文字里的字。
    /// 内容是给用户看的说明，写清楚是哪一种。
    #[error("{0}")]
    FontUnusable(String),
    /// 选的字体的许可不允许嵌入，内容是给用户看的说明。
    #[error("{0}")]
    FontNotEmbeddable(String),
    /// 要插入页面的那份文件打不开（不存在、要密码、坏了）。
    #[error("要插入的文件打不开：{0}")]
    Source(pdfium_sys::Error),
    /// 要插入页面的那份文件作者不许复制内容。
    #[error("作者不允许复制要插入的文件的内容")]
    SourceProtected,
    #[error("历史记录只有 {total} 步，跳不到第 {applied} 步")]
    NoHistoryStep { applied: usize, total: usize },
    /// 调完层级以后，写进内容流的先后和页面上的对不上（见 `Session::order_written`）。
    #[error("第 {} 页上这几个对象调整层级以后，存下来的先后对不上，没有改", .page + 1)]
    OrderNotWritten { page: usize },
    /// OCR 文字层写不成，内容是给用户看的说明。
    #[error("{0}")]
    OcrLayer(String),
    /// 页面命令做不了，内容是给用户看的说明。
    #[error("{0}")]
    Pages(String),
    /// 内容组拆不开（组件、OCR 文字层、空的、太大的，或者拆开后画面会变），内容是给用户看的说明
    /// （《接口协议》第 8 节的 `E_FORM_NOT_EXPLODABLE`）。出现时文档什么都没变。
    #[error("{0}")]
    FormNotExplodable(String),
}

pub use magpdf_text::retext::ObjectText;

/// 对象画出来的样子（属性面板显示，《接口协议》6.4 `obj.get` 的 `style`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectStyle {
    /// 填充色（文字的颜色）；不填充的路径、图像这类对象为 `None`
    pub fill: Option<Rgba>,
    /// 描边色；不描边时为 `None`
    pub stroke: Option<Rgba>,
    /// 页面上看到的线宽（pt，四舍五入到 0.01）；不描边的路径、别的对象为 `None`
    pub line_width: Option<f32>,
    /// 线型；不描边的路径、别的对象为 `None`
    pub dash: Option<LineDash>,
    /// 路径的不透明度（0–1）；别的对象为 `None`
    pub opacity: Option<f32>,
    /// 混合模式（[`blend`]）；不能改的对象（组件、印章、签名、套打底图、渐变）和查不出来时为 `None`
    pub blend_mode: Option<BlendMode>,
}

/// 改字的结果（方案 5.2 的哪一级）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextOutcome {
    /// 用到的最高一级：1 用原字体，2 补字形，3 换字体
    pub tier: u8,
    /// 有字换了字体：界面提示“字体已替换”
    pub font_replaced: bool,
    /// 主要用的字体：新字用的，没有新字时是第一段用的
    pub font: String,
    /// 改完以后这一行（`scope` 是对象时是这个对象）里的全部对象，按阅读顺序：没动的、平移的、重新生成的、新加的
    pub ids: Vec<ObjectId>,
    /// 换了字体的字（不含空白），按出现的先后，不重复
    pub substituted: Vec<char>,
    /// 第一个换了字体的字用的字体（给用户看的名字）
    pub substitute_font: Option<String>,
}

/// 改字体时要换成的字体：族名（`font.system` 里的名字，大小写不分，别名也行）和要不要粗体、斜体。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontRequest {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
}

/// 改字体、字号之后文字对象的样子，和再读一次 [`Session::text_info`] 一样。
#[derive(Debug, Clone, PartialEq)]
pub struct TextFontOutcome {
    /// 字体名（去掉子集前缀）
    pub font: String,
    /// 页面上看到的字号（pt）
    pub size: f32,
}

/// 改字号允许的范围（pt），和文本组件的字号参数一样。
const TEXT_SIZE_RANGE: std::ops::RangeInclusive<f32> = 4.0..=200.0;

/// 换字体时缺字的说明里最多列几个字。
const LISTED_MISSING: usize = 10;

/// 新的文字对象带不过原来的剪切时的说法。
fn clip_refused() -> EditError {
    EditError::Text("这段文字的剪切带不过去（剪切里有文字或者内容流解释不了），没有改".to_owned())
}

/// 改字失败时给用户看的说法。
fn text_problem(error: &magpdf_text::EditError) -> String {
    match error {
        magpdf_text::EditError::NotEditable => {
            "这段文字没有 Unicode 映射，读不出原来的字，改不了".to_owned()
        }
        magpdf_text::EditError::Type3Font => "这段文字用的是 Type3 字体，改不了".to_owned(),
        // 读回核对（magpdf_text::verify）：各种写字的办法都试过了，写进去的字还是会读成别的字，文档没动
        magpdf_text::EditError::Unreadable => error.to_string(),
        magpdf_text::EditError::NoTier(detail) => format!("找不到能显示这些字的字体（{detail}）"),
        magpdf_text::EditError::MissingGlyphs(missing) => {
            let listed: String = missing.iter().take(LISTED_MISSING).collect();
            if missing.len() > LISTED_MISSING {
                format!(
                    "找不到能显示这些字的字体（{listed} 等 {} 个字）",
                    missing.len()
                )
            } else {
                format!("找不到能显示这些字的字体（{listed}）")
            }
        }
        other => format!("改不了：{other}"),
    }
}

/// 按名字选字体选不了的原因换成接口的错误：许可不让嵌入是 [`EditError::FontNotEmbeddable`]，别的（系统里没有这款字体、
/// 没有要的粗体斜体）是 [`EditError::FontUnusable`]。说法是 `FontProblem` 自己的，写给用户看。
fn font_error(problem: magpdf_text::fontmatch::FontProblem) -> EditError {
    use magpdf_text::fontmatch::FontProblem;

    match problem {
        FontProblem::NotEmbeddable { .. } => EditError::FontNotEmbeddable(problem.to_string()),
        FontProblem::NotFound { .. } | FontProblem::NoStyle { .. } => {
            EditError::FontUnusable(problem.to_string())
        }
    }
}

/// 按名字挑一款字体：找得到、有要的粗体斜体、许可允许嵌入才行。返回字体文件和给用户看的族名。
fn chosen_face(request: &FontRequest) -> Result<(Arc<magpdf_text::FontFace>, String)> {
    use magpdf_text::fontmatch::FontLibrary;

    let lib = FontLibrary::shared();
    let resolved = lib
        .resolve(&request.family, request.bold, request.italic)
        .map_err(font_error)?;
    let family = resolved.family.family.clone();
    let face = lib.face(resolved.candidate).map_err(|error| {
        EditError::FontUnusable(format!("“{family}”的字体文件读不出来：{error}"))
    })?;
    Ok((face, family))
}

/// 换字体失败时给用户看的说法：字体里缺字要说清楚缺哪几个（最多列 [`LISTED_MISSING`] 个），别的原因同改字。
fn restyle_problem(family: &str, error: &magpdf_text::EditError) -> EditError {
    if matches!(error, magpdf_text::EditError::Unreadable) {
        return EditError::FontUnusable(format!(
            "“{family}”写进文件之后有的字会读成别的字，这次没有改字体"
        ));
    }
    let magpdf_text::EditError::MissingGlyphs(missing) = error else {
        return EditError::Text(text_problem(error));
    };
    let listed: Vec<String> = missing
        .iter()
        .take(LISTED_MISSING)
        .map(char::to_string)
        .collect();
    let listed = listed.join("、");
    EditError::FontUnusable(if missing.len() > LISTED_MISSING {
        format!("“{family}”里没有这些字：{listed} 等 {} 个字", missing.len())
    } else {
        format!("“{family}”里没有这些字：{listed}")
    })
}

pub type Result<T> = std::result::Result<T, EditError>;

impl From<LayerError> for EditError {
    fn from(error: LayerError) -> Self {
        match error {
            LayerError::Pdfium(error) => Self::Pdfium(error),
            LayerError::Invalid(message) => Self::OcrLayer(message),
        }
    }
}

impl From<BuildError> for EditError {
    fn from(error: BuildError) -> Self {
        match error {
            BuildError::Pdfium(error) => Self::Pdfium(error),
            BuildError::Parameter(problem) => Self::Component(problem),
            BuildError::Font(message) => Self::Component(ComponentProblem {
                key: "content",
                message,
            }),
        }
    }
}

const DEFAULT_LIMIT: usize = 50;

/// 一份文档最多让几页一直开着（方案第 7 节：可见页和有未保存修改的页常驻内存）。一直开着的页渲染、列对象、
/// 修改都不用再解析内容流；超出的按最近用过的先后关掉，下次用到时重新加载。屏幕上同时看得到的页一般不超过
/// 这个数。一页 5000 个对象约占几 MB，扫描页还要加上解码后的图像。
const KEPT_PAGES: usize = 8;

/// 作用在一个对象上的一步。
enum Atom {
    Transform {
        id: ObjectId,
        forward: Matrix,
        /// `forward` 的逆。对象的矩阵读不出来（渐变）时，撤销乘它；剪切路径只能乘它撤回。
        inverse: Matrix,
        /// 变换之前对象的矩阵，往前执行时记下：撤销把它原样写回去，浮点数逐位还原（乘逆矩阵会差最后几位）。
        before: Option<Matrix>,
        /// 剪切路径一起变换（见 [`Session::clip_stays`]）。
        clip: bool,
    },
    /// 把文字对象的矩阵整个换掉（改字时平移后面没碰到的对象）。撤销写回原来的矩阵，浮点数逐位还原。
    SetMatrix {
        id: ObjectId,
        before: Matrix,
        after: Matrix,
    },
    Fill {
        id: ObjectId,
        /// 改之前的颜色，第一次执行时记下。
        before: Option<Rgba>,
        after: Rgba,
        /// 为真时沿用对象原来的不透明度；第一次执行后 `after` 里就是最终的颜色。
        keep_alpha: bool,
    },
    /// 图片印章、签名的不透明度（0.3–1）。
    Opacity {
        id: ObjectId,
        /// 改之前的值，第一次执行时记下。
        before: Option<f32>,
        after: f32,
    },
    Delete {
        id: ObjectId,
        /// 删除那一刻对象所在的页和层级，撤销时插回这里。
        slot: Option<(usize, usize)>,
        /// `Some` 表示对象当前不在页面上。
        object: Option<DetachedObject>,
    },
    /// 插入新对象，和删除正好相反。
    Insert {
        id: ObjectId,
        slot: (usize, usize),
        /// `Some` 表示对象当前不在页面上。
        object: Option<DetachedObject>,
    },
    /// 换掉对象，编号不变（组件改参数）。正着做、反着做都是把页面上的和 `spare` 对调。
    Replace {
        id: ObjectId,
        spare: Option<DetachedObject>,
    },
    /// 同 `Replace`，换上去的是新建的对象（缩放画的图形时重新生成的路径），没有所在的内容流：先插在原对象前面
    /// 沿用它的内容流，再摘原来的。反过来（先摘后插）它会挪到上面对象的流或者新开的流里，原来那条流空了会被删掉，
    /// 撤销以后原来的对象也回不到自己那条流里。
    Reshape {
        id: ObjectId,
        spare: Option<DetachedObject>,
    },
    /// 改组件标记内容里的一项（字段名、填写顺序），不重新生成组件。`None` 是没有这一项。
    Mark {
        id: ObjectId,
        key: &'static str,
        before: Option<String>,
        after: Option<String>,
    },
    /// 调整一页上几个对象的层级。`before`、`after` 是整页从下到上的顺序，只有 `moved` 里的对象位置变了，
    /// 别的对象之间的先后不变。
    Reorder {
        page: usize,
        moved: Vec<ObjectId>,
        before: Vec<ObjectId>,
        after: Vec<ObjectId>,
    },
    /// 改一页的旋转（0–3 个 90°）。
    Rotate {
        page: usize,
        before: i32,
        after: i32,
    },
    /// 改一页的可见区域：写进页面字典的 `/CropBox`（PDF 用户空间，未经旋转）。`before` 是改之前的可见区域
    /// （CropBox 与 MediaBox 的交集）：原来没有 CropBox 的页撤销后写的是整个 MediaBox，看上去一样。
    Crop {
        page: usize,
        before: Rect,
        after: Rect,
    },
    /// 改页面的先后（删除、重排页面）：整份页序换成另一份（见 `Session::order`）。
    Order {
        before: Vec<usize>,
        after: Vec<usize>,
    },
    /// 拆开内容组（见 [`form_explode`]）：页面上的 Form 换成它里面的对象，各有自己的编号，放在 Form 原来的层级
    /// 位置。正着做、反着做都是换句柄，Form 和子对象总有一边在 `held` 里。
    Explode {
        form: ObjectId,
        /// 子对象的编号，从下到上；撤销重做之后不变。
        children: Vec<ObjectId>,
        held: form_explode::Held,
    },
}

/// 调整层级（《接口协议》6.5 `edit.zOrder`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZOrder {
    /// 上移一层：越过上面紧挨着的一个对象
    Forward,
    /// 下移一层
    Backward,
    /// 置于顶层
    Front,
    /// 置于底层
    Back,
    /// 放到这一层（从下往上数，从 0 起），几个对象按原来的先后挨着放
    Index(usize),
}

impl ZOrder {
    /// 历史记录里的说法，和界面“对象”菜单的叫法一样。
    fn label(self) -> &'static str {
        match self {
            Self::Forward => "上移一层",
            Self::Backward => "下移一层",
            Self::Front => "置顶",
            Self::Back => "置底",
            Self::Index(_) => "调整层级",
        }
    }

    /// 一页从下到上的顺序 `order` 里，`selected` 这几个对象按本操作挪过之后的顺序。
    fn arrange(self, order: &[ObjectId], selected: &BTreeSet<ObjectId>) -> Vec<ObjectId> {
        let (chosen, others): (Vec<ObjectId>, Vec<ObjectId>) =
            order.iter().partition(|id| selected.contains(id));
        match self {
            Self::Front => others.into_iter().chain(chosen).collect(),
            Self::Back => chosen.into_iter().chain(others).collect(),
            Self::Index(index) => {
                let at = index.min(others.len());
                let mut arranged = others;
                arranged.splice(at..at, chosen);
                arranged
            }
            // 从上往下看：选中的对象上面紧挨着的不是选中的，就和它对调。挨着的几个选中对象一起上去。
            Self::Forward => {
                let mut arranged = order.to_vec();
                for i in (0..arranged.len().saturating_sub(1)).rev() {
                    if selected.contains(&arranged[i]) && !selected.contains(&arranged[i + 1]) {
                        arranged.swap(i, i + 1);
                    }
                }
                arranged
            }
            Self::Backward => {
                let mut arranged = order.to_vec();
                for i in 1..arranged.len() {
                    if selected.contains(&arranged[i]) && !selected.contains(&arranged[i - 1]) {
                        arranged.swap(i, i - 1);
                    }
                }
                arranged
            }
        }
    }
}

impl Atom {
    /// 这一步要改的、原来就在页面上的对象（`forward` 为假是反着做）。插入、按撤销删除放回来的是新对象或者
    /// 删掉时已经查过的对象。
    fn changed_objects(&self, forward: bool) -> &[ObjectId] {
        match self {
            Self::Transform { id, .. }
            | Self::SetMatrix { id, .. }
            | Self::Fill { id, .. }
            | Self::Opacity { id, .. }
            | Self::Replace { id, .. }
            | Self::Reshape { id, .. }
            | Self::Mark { id, .. } => std::slice::from_ref(id),
            Self::Delete { id, .. } | Self::Explode { form: id, .. } if forward => {
                std::slice::from_ref(id)
            }
            Self::Reorder { moved, .. } => moved,
            Self::Delete { .. }
            | Self::Explode { .. }
            | Self::Insert { .. }
            | Self::Rotate { .. }
            | Self::Crop { .. }
            | Self::Order { .. } => &[],
        }
    }
}

/// 一条命令：若干步，撤销时整体撤回。
struct Command {
    /// 历史记录面板上显示的说法
    label: String,
    /// 做这一步的时刻，Unix 毫秒
    at_ms: u64,
    atoms: Vec<Atom>,
}

/// 历史记录里的一步（《接口协议》6.8 `history.list`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub label: String,
    /// 做这一步的时刻，Unix 毫秒
    pub at_ms: u64,
}

/// 撤销栈的样子：做过的几步在前（从早到晚），撤销了的几步接在后面（下一个要重做的在前）。
/// `applied` 是做过的步数，也就是 `entries` 里前 `applied` 条现在生效。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
    pub applied: usize,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// 几次撤销、重做合成一个变化（历史记录面板一次跳几步）。
#[derive(Default)]
struct MergedChange {
    pages: BTreeMap<usize, PageChange>,
    pages_changed: bool,
}

impl MergedChange {
    fn add(&mut self, change: Change) {
        self.pages_changed |= change.pages_changed;
        for page in change.pages {
            match self.pages.entry(page.page) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(page);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    let merged = slot.get_mut();
                    for (into, from) in [
                        (&mut merged.added, page.added),
                        (&mut merged.removed, page.removed),
                        (&mut merged.modified, page.modified),
                    ] {
                        for id in from {
                            if !into.contains(&id) {
                                into.push(id);
                            }
                        }
                    }
                    merged.area = match (merged.area, page.area) {
                        (Some(a), Some(b)) => Some(union(a, b)),
                        _ => None,
                    };
                }
            }
        }
    }

    fn finish(self, version: u64) -> Change {
        Change {
            version,
            pages: self.pages.into_values().collect(),
            pages_changed: self.pages_changed,
        }
    }
}

/// 边执行边攒变化，最后按页整理成 [`Change`]。
#[derive(Default)]
struct ChangeLog {
    pages: BTreeMap<usize, PageChange>,
    /// 各页画过对象的地方；有对象没有包围盒的页记 `None`（整页）。
    areas: BTreeMap<usize, Option<Rect>>,
    /// 有页面转了（见 [`Change::pages_changed`]）
    pages_changed: bool,
}

impl ChangeLog {
    fn page(&mut self, page: usize) -> &mut PageChange {
        self.pages.entry(page).or_insert_with(|| PageChange {
            page,
            ..PageChange::default()
        })
    }

    /// 这一页上，某个对象改之前或改之后画在 `bounds` 这里。
    fn painted(&mut self, page: usize, bounds: Option<Rect>) {
        let area = self.areas.entry(page).or_insert(bounds);
        *area = match (*area, bounds) {
            (Some(a), Some(b)) => Some(union(a, b)),
            _ => None,
        };
    }

    fn finish(mut self, version: u64) -> Change {
        for (page, change) in &mut self.pages {
            change.area = self.areas.get(page).copied().flatten();
        }
        Change {
            version,
            pages: self.pages.into_values().collect(),
            pages_changed: self.pages_changed,
        }
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect {
        left: a.left.min(b.left),
        bottom: a.bottom.min(b.bottom),
        right: a.right.max(b.right),
        top: a.top.max(b.top),
    }
}

/// 打开过几份文档，给每份一个编号。
static INSTANCES: AtomicU64 = AtomicU64::new(1);

/// 一份打开的文档和它的撤销栈。文档是数据的唯一来源（方案 3.1）。
pub struct Session<'lib> {
    lib: &'lib Library,
    doc: Document<'lib>,
    /// 打开加密文档时用的口令；保真校验用同一口令重新打开只读副本。
    password: Option<String>,
    /// 页面的先后（方案 4.2）：显示出来的第 i 页是 PDFium 的第 `order[i]` 页。页面命令只改它，不动 PDFium 的
    /// 页树：删掉的页还在 PDFium 的文档里，撤销时放回页序；保存时按它重写页树（[`crate::save`]）。所以 PDFium
    /// 的页序号在会话里不变，它就是《接口协议》的 `pageId`。本类型别的地方说的“页序号”都是 PDFium 的页序号。
    order: Vec<usize>,
    /// 已经列过对象的页：页序号 → 按层级排列的对象编号。
    ids: BTreeMap<usize, Vec<ObjectId>>,
    next_id: u64,
    /// 保真校验和打开的文件原来的样子比（见 [`Original`]）。按 PDFium 的页序号对应到正在用的文档，只管文件里
    /// 本来就有的页（打开时的那几页）；页面命令不改 PDFium 的页序（见 `order`）。
    original: Original<'lib>,
    /// 从别的文件插入页面时，每次一份：和那份文件原来的样子比。
    imports: Vec<Original<'lib>>,
    /// 从别的文件插入的页：PDFium 的页序号 → (`imports` 里的第几份, 在那份文件里是第几页)。
    imported: BTreeMap<usize, (usize, usize)>,
    /// 校验过的页：`None` 表示可以修改，`Some` 是不能修改的原因。
    fidelity: BTreeMap<usize, Option<&'static str>>,
    /// 刚校验出来、还没有被 [`Session::take_new_verdicts`] 取走的结论，按得出的先后。
    new_verdicts: Vec<(usize, Option<&'static str>)>,
    /// 本次会话里新加的对象。改它们不用过保真校验。
    created: BTreeSet<ObjectId>,
    /// 引擎知道的骑缝章分片（见 [`seam`]），删分片时用它找同一组的别的分片。
    seams: seam::SeamRegistry,
    undo: Vec<Command>,
    redo: Vec<Command>,
    limit: usize,
    version: u64,
    /// 上次存盘写出去的字节：下次增量保存跟它比、追加在它后面。没存过时用打开时读进来的字节。
    saved_bytes: Option<Arc<Vec<u8>>>,
    /// 几次增量保存之间要记住的对象号（[`crate::save::Numbering`]）。
    numbering: crate::save::Numbering,
    /// 成批做几步时（[`Session::batch`]）改过、还没生成内容流的页。`None` 是不在批里：每一步改完马上生成。
    pending: std::cell::RefCell<Option<BTreeSet<usize>>>,
    /// 颜色面板、吸管要记的（见 [`colors`]）。
    colors: colors::ColorState,
    /// 改剪切时经草稿页复制过字体、图像这些资源（见 [`set_clip`]）：存盘时把内容相同的副本并起来。
    copied_resources: bool,
    /// 各条内容流已经互不依赖的页（见 [`streams`]）。
    untangled: BTreeSet<usize>,
    /// 原来的内容影响不到后加的东西的页（见 [`streams`]）。
    fenced: BTreeSet<usize>,
    /// 可能带着不打印标记的页：PDFium 的页序号。写出文件时这些页和改过的页里带标记的内容补上图层
    /// （[`crate::save`]）。
    no_print_pages: BTreeSet<usize>,
    /// 这份打开的文档的编号（进程里不重复）：剪贴板靠它认出是不是粘回了同一份文档（见 [`clipboard`]）。
    instance: u64,
    /// 打开时补过什么、哪些地方不能改（见 [`crate::prepare`]）。
    source: crate::prepare::Source,
    /// 看过内容流解不解得开的页：PDFium 的页序号 → 是不是乱码。
    garbled: BTreeMap<usize, bool>,
    /// 组件有没有被别的软件改过（见 [`integrity`]），查过的按对象编号记着。
    checked: BTreeMap<ObjectId, integrity::Checked>,
    /// 解过内容流的页：图层名、混合模式（见 [`reading`]）。
    readings: std::cell::RefCell<reading::ReadingCache>,
}

impl std::fmt::Debug for Session<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("pages", &self.doc.page_count())
            .field("undo", &self.undo.len())
            .field("redo", &self.redo.len())
            .field("version", &self.version)
            .finish()
    }
}

/// 某页的编号表；第一次用到时按当前的对象个数分配。
fn page_ids<'a>(
    ids: &'a mut BTreeMap<usize, Vec<ObjectId>>,
    next_id: &mut u64,
    page: usize,
    count: usize,
) -> &'a [ObjectId] {
    ids.entry(page).or_insert_with(|| {
        (0..count)
            .map(|_| {
                *next_id += 1;
                ObjectId(*next_id)
            })
            .collect()
    })
}

impl<'lib> Session<'lib> {
    /// 打开磁盘上的文档。版本号从 0 开始，每条成功的命令、每次撤销或重做加 1。
    pub fn open(lib: &'lib Library, path: &Path, password: Option<&str>) -> Result<Self> {
        let doc = crate::prepare::open_file(lib, path, password)?;
        let mut session = Self::from_document(lib, doc);
        session.password = password.map(str::to_owned);
        Ok(session)
    }

    /// 记下打开文档时用的口令（文档是别处打开好交进来的时候）。保真校验的副本、保存后的自检要用同一口令重新打开。
    pub fn remember_password(&mut self, password: Option<&str>) {
        self.password = password.map(str::to_owned);
    }

    /// 空文档，用来建测试页或以后的“新建”。
    pub fn create(lib: &'lib Library) -> Result<Self> {
        Ok(Self::from_document(lib, Document::create(lib)?))
    }

    /// 接管一份已经打开的文档。里面有改了会画坏的东西时换成补好的那一份（见 [`crate::prepare`]）。
    pub fn from_document(lib: &'lib Library, doc: Document<'lib>) -> Self {
        let (doc, mut source) = crate::prepare::prepare(lib, doc);
        if source.catalog.is_none() && doc.is_encrypted() {
            source.catalog = crate::prepare::decrypted_catalog(&doc);
        }
        let file_pages = doc.page_count();
        Self {
            lib,
            doc,
            order: (0..file_pages).collect(),
            password: None,
            ids: BTreeMap::new(),
            next_id: 0,
            original: Original::new(None, file_pages),
            imports: Vec::new(),
            imported: BTreeMap::new(),
            fidelity: BTreeMap::new(),
            new_verdicts: Vec::new(),
            created: BTreeSet::new(),
            seams: seam::SeamRegistry::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            limit: DEFAULT_LIMIT,
            version: 0,
            saved_bytes: None,
            numbering: crate::save::Numbering::default(),
            pending: std::cell::RefCell::new(None),
            colors: colors::ColorState::default(),
            copied_resources: false,
            untangled: BTreeSet::new(),
            fenced: BTreeSet::new(),
            no_print_pages: BTreeSet::new(),
            instance: INSTANCES.fetch_add(1, Ordering::Relaxed),
            source,
            garbled: BTreeMap::new(),
            checked: BTreeMap::new(),
            readings: std::cell::RefCell::default(),
        }
    }

    /// 打开的文件带着无障碍标签（目录里有 `/StructTreeRoot`，《接口协议》的 `tagged`）。
    pub fn tagged(&self) -> bool {
        self.source.catalog.is_some_and(|catalog| catalog.tagged)
    }

    /// 打开的文件里有能填的表单域（《接口协议》的 `formFields`，打印“仅表单域内容”看它）。
    pub fn has_form_fields(&self) -> bool {
        self.source
            .catalog
            .is_some_and(|catalog| catalog.form_fields)
    }

    /// 底下的文档，查询页面尺寸、另开页面句柄做分层渲染时用。修改要走本类型的命令，否则撤销记录和编号表会
    /// 对不上。
    pub fn document(&self) -> &Document<'lib> {
        &self.doc
    }

    /// 取一页来渲染。这一页会一直开着（最多 [`KEPT_PAGES`] 页），和列对象、修改用的是同一份页面句柄，
    /// 下次再画不用重新解析内容流。
    pub fn page(&mut self, index: usize) -> Result<Page<'_>> {
        self.doc.release_pages(KEPT_PAGES);
        Ok(self.doc.keep_page(index)?)
    }

    pub fn history_limit(&self) -> usize {
        self.limit
    }

    /// 调整撤销步数上限。已经超出的最早记录会被丢掉。
    pub fn set_history_limit(&mut self, limit: usize) {
        self.limit = limit;
        self.trim();
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// 显示出来有几页（删掉的页不算）。
    pub fn page_count(&self) -> usize {
        self.order.len()
    }

    /// 显示出来的各页依次是 PDFium 的第几页（页面编号，见 `order`）。
    pub fn pages(&self) -> &[usize] {
        &self.order
    }

    /// 这一页（PDFium 的页序号）现在在不在文档里：删掉的页不在。
    pub fn has_page(&self, page: usize) -> bool {
        self.order.contains(&page)
    }

    /// 页面的先后改过没有（删过、挪过页）：没改过时保存不用重写页树。
    pub fn pages_reordered(&self) -> bool {
        self.order.len() != self.doc.page_count()
            || self.order.iter().enumerate().any(|(i, &page)| i != page)
    }

    /// 在最后加一页空白页（建测试文档、新建文档用，不进撤销记录）。
    pub fn add_blank_page(&mut self, width: f32, height: f32) -> Result<()> {
        let index = self.doc.page_count();
        let _page = self.doc.add_blank_page(index, width, height)?;
        self.order.push(index);
        Ok(())
    }

    /// 一页上的全部对象，按层级从下到上。
    pub fn objects(&mut self, page: usize) -> Result<Vec<ObjectSummary>> {
        self.doc.release_pages(KEPT_PAGES);
        let page_obj = self.doc.keep_page(page)?;
        let count = page_obj.object_count();
        // 编组的名字、锁定要看整页才知道，先把每个对象身上记的东西读出来
        let metas = page_metas(&page_obj);
        if metas.iter().any(|meta| meta.no_print) {
            self.no_print_pages.insert(page);
        }
        let xobjects = self.source.layered_xobjects;
        let parse = metas.iter().enumerate().any(|(z, meta)| {
            page_obj
                .object(z)
                .is_some_and(|object| layers::needs_parse(meta, object.kind(), xobjects))
        });
        drop(page_obj);
        let reading = if parse { self.reading(page)? } else { None };
        let page_obj = self.doc.keep_page(page)?;
        let view = PageView::of(page, &page_obj);
        let ids = page_ids(&mut self.ids, &mut self.next_id, page, count);
        let created = &self.created;
        let mut clips = ClipBoxes::default();
        let groups = Groups::of(&metas);
        let mut summaries: Vec<ObjectSummary> = (0..count)
            .filter_map(|z| {
                let object = page_obj.object(z)?;
                let id = *ids.get(z)?;
                let added = created.contains(&id);
                let labels = Labels {
                    meta: &metas[z],
                    groups: &groups,
                    layers: reading.as_ref().map(|reading| reading.layers.as_slice()),
                };
                Some(summary(id, z, &object, &view, added, &mut clips, labels))
            })
            .collect();
        drop(page_obj);
        self.find_modified(page, &mut summaries);
        Ok(summaries)
    }

    /// 点选。`Top` 只返回最上面一个可见对象；`All` 自上而下返回光标下的全部对象。
    pub fn hit_test(
        &mut self,
        page: usize,
        x: f32,
        y: f32,
        mode: HitMode,
    ) -> Result<Vec<ObjectSummary>> {
        self.doc.release_pages(KEPT_PAGES);
        let page_obj = self.doc.keep_page(page)?;
        let count = page_obj.object_count();
        let view = PageView::of(page, &page_obj);
        let ids = page_ids(&mut self.ids, &mut self.next_id, page, count);
        let mut hits = Vec::new();
        let mut clips = ClipBoxes::default();
        for z in (0..count).rev() {
            let (Some(object), Some(id)) = (page_obj.object(z), ids.get(z)) else {
                continue;
            };
            if !object_bounds(&object, &mut clips).is_some_and(|b| b.contains(x, y)) {
                continue;
            }
            let added = self.created.contains(id);
            let meta = Meta::read(&object);
            // 组的名字、锁定要看整页，点中了组里的对象再去读；要解内容流的图层名最后一起取
            let labels = Labels {
                meta: &meta,
                groups: &Groups::default(),
                layers: None,
            };
            let hit = summary(*id, z, &object, &view, added, &mut clips, labels);
            if mode == HitMode::Top && !hit.pickable {
                continue;
            }
            hits.push((hit, meta));
            if mode == HitMode::Top {
                break;
            }
        }
        // 点中的对象在组里时，组的名字、锁定要看整页
        if hits.iter().any(|(_, meta)| !meta.groups.is_empty()) {
            let metas = page_metas(&page_obj);
            let groups = Groups::of(&metas);
            for (hit, meta) in &mut hits {
                hit.groups = groups.info(meta);
                hit.locked = groups.locks(meta);
            }
        }
        drop(page_obj);
        let xobjects = self.source.layered_xobjects;
        if hits
            .iter()
            .any(|(hit, meta)| layers::needs_parse(meta, hit.kind, xobjects))
            && let Some(reading) = self.reading(page)?
        {
            for (hit, meta) in &mut hits {
                hit.layer = layers::name_of(meta, hit.z, Some(&reading.layers));
            }
        }
        let mut hits: Vec<ObjectSummary> = hits.into_iter().map(|(hit, _)| hit).collect();
        self.find_modified(page, &mut hits);
        Ok(hits)
    }

    /// 一页能不能修改原有对象（方案 2.3 的保真校验）。返回 `None` 表示可以，`Some` 是原因。
    ///
    /// 做法：先用自研只读对象层检查两类 PDFium 自己比不出来的情况——
    /// 1. 这一页的内容流没能完整解码（不认得的过滤器或解码失败，方案 2.3、V17 报告 9.8）；
    /// 2. 这一页的内容流或页对象与别的页、外部对象（XObject）共用，生成器就地改写会连带改坏别处（方案 2.1）；
    ///
    /// 再在文档的副本上把这一页的对象全部标记为已修改、重新生成内容流，重新加载，比较前后对象的个数、
    /// 种类和包围盒（对象比对），最后比较前后渲染出来的画面（像素比对，判定规则同往返测试）。
    /// PDFium 的生成器写不出来的对象会消失、挪位置或者变色，这样的页一旦改了任何对象，整页的内容流
    /// 都要重写，别的对象也跟着坏，所以只允许在上面叠加内容。结果按页记住，只校验一次。
    ///
    /// 文件里有默认隐藏的可选内容组时，默认状态比一遍，再在把 View 下的组打开的副本上比一遍
    /// （方案 2.3）。隐藏图层打不开的文件（加了密，或者有“组关闭才显示”的可选内容成员字典），整份
    /// 按不能改原有对象处理。
    ///
    /// 最后做操作符级比对：颜色空间、图形状态参数（叠印、软蒙版……）、文字状态、剪切。灰度被换算成画面相同的
    /// RGB、叠印参数丢了、剪切没写回这类变化，对象和像素都一样，要比内容流里的操作符。
    ///
    /// 修改命令执行前会自己调用它；也可以提前调用（页面显示之后、引擎空闲时），这样用户第一次修改
    /// 时不用等。
    pub fn check_fidelity(&mut self, page: usize) -> Result<Option<&'static str>> {
        if let Some(known) = self.fidelity.get(&page) {
            return Ok(*known);
        }
        // 页号越界直接返回错误，不记为保真结论。
        if page >= self.doc.page_count() {
            self.doc.page_size(page)?;
        }
        // 不能写的页不用比，有坏页的文件比了还会让进程中止
        let verdict = match self.write_block(page)? {
            Some(reason) => Some(reason),
            None => {
                // 打不开的页同样返回错误，不记结论
                let _ = self.doc.page_size(page)?;
                match self.imported.get(&page) {
                    Some(&(source, at)) => {
                        self.imports[source].verdict(self.lib, at, None, None)?
                    }
                    None => self.original.verdict(
                        self.lib,
                        page,
                        self.password.as_deref(),
                        Some(&self.doc),
                    )?,
                }
            }
        };
        self.fidelity.insert(page, verdict);
        self.new_verdicts.push((page, verdict));
        Ok(verdict)
    }

    /// 这一页的内容流为什么不能写（加东西、改东西都一样）：打开时补不了的内容组、坏页。见 [`crate::prepare`]。
    fn write_block(&mut self, page: usize) -> Result<Option<&'static str>> {
        if self.source.read_only {
            return Ok(Some(crate::prepare::BROKEN));
        }
        if self.source.check_each
            && page < self.doc.page_count()
            && !self.imported.contains_key(&page)
            && !self.source.checked.contains(&page)
        {
            if crate::prepare::breaks(self.export_page(page)?) {
                self.source.blocked.insert(page);
            }
            self.source.checked.insert(page);
        }
        if self.source.blocked.contains(&page) {
            return Ok(Some(crate::prepare::BORROWED));
        }
        Ok(self.garbled(page)?.then_some(crate::prepare::UNDECODED))
    }

    /// 这一页原来的内容流有没有解出来是乱码的。第一次往这一页写之前才看，只看这一页，看过的记着。
    fn garbled(&mut self, page: usize) -> Result<bool> {
        if let Some(&known) = self.garbled.get(&page) {
            return Ok(known);
        }
        // 页号越界的不记
        if page >= self.doc.page_count() {
            return Ok(false);
        }
        let known = match self.imported.get(&page) {
            Some(&(source, at)) => self.imports[source].garbled(at, None),
            None => self.original.garbled(page, Some(&self.doc)),
        };
        let garbled = match known {
            Some(garbled) => garbled,
            // 读写层读不了原来的字节（加了密之类）：单独导出这一页来看。还没写过的页，导出来的就是原来的样子
            None => {
                // 打不开的页也导不出来。这里不下结论，让后面加载它的地方照常报加载失败
                if self.doc.load_page(page).is_err() {
                    return Ok(false);
                }
                crate::prepare::exported_garbled(self.export_page(page)?)
            }
        };
        self.garbled.insert(page, garbled);
        Ok(garbled)
    }

    /// 这一页已经有的校验结论，不做校验。外层的 `None` 表示还没有校验过。整份文件都不能写的，打开就有结论：
    /// 坏页画不出来，等不到“显示过了再校验”。
    pub fn known_fidelity(&self, page: usize) -> Option<Option<&'static str>> {
        if self.source.read_only {
            return Some(Some(crate::prepare::BROKEN));
        }
        self.fidelity.get(&page).copied()
    }

    /// 取走上次调用以来新得出的校验结论（页序号，结论），按得出的先后。
    /// 修改命令会顺带校验它碰到的页，调用方靠这个知道哪些页刚有了结论，好通知界面。
    pub fn take_new_verdicts(&mut self) -> Vec<(usize, Option<&'static str>)> {
        std::mem::take(&mut self.new_verdicts)
    }

    /// 把矩阵左乘到每个对象上，剪切路径跟着走（方案 4.1）：露出来的还是原来那一块。撤销时写回原来的矩阵。
    /// 缩放画的图形不乘矩阵，按变换后的点重新生成（[`shape`]），线的粗细不变；撤销换回原来那个。条码翻转、
    /// 斜切拒绝（[`transforms`]）。
    pub fn transform(&mut self, ids: &[ObjectId], matrix: Matrix) -> Result<Change> {
        transforms::check_matrix(matrix)?;
        self.doc.release_pages(KEPT_PAGES);
        let clips = self.text_clips(ids.iter().copied())?;
        let moves: Vec<(ObjectId, Matrix)> = ids.iter().map(|&id| (id, matrix)).collect();
        let stays = self.stays_in(&clips, &moves)?;
        let label = transforms::move_label([matrix]);
        let targets = self.targets(ids)?;
        let moves: Vec<(ObjectId, Matrix)> = targets.into_iter().map(|id| (id, matrix)).collect();
        let atoms = self.transform_atoms(&moves, &stays, &clips, TransformLabel::Transform)?;
        self.commit(label, atoms)
    }

    /// 改填充色，颜色和不透明度都按 `color` 设。撤销恢复改之前的颜色。
    pub fn set_fill(&mut self, ids: &[ObjectId], color: Rgba) -> Result<Change> {
        self.ensure_not_too_new(ids)?;
        self.execute("改 {n} 个对象的填充色", ids, |id| Atom::Fill {
            id,
            before: None,
            after: color,
            keep_alpha: false,
        })
    }

    /// 改填充色，只换颜色，各个对象的不透明度不动。没有填充的路径同时开始填充（非零缠绕）。路径换上改好的
    /// 副本（见 [`shape`]），撤销逐位还原。
    pub fn set_fill_rgb(&mut self, ids: &[ObjectId], r: u8, g: u8, b: u8) -> Result<Change> {
        self.set_fill_paint(ids, Paint::Rgb([r, g, b]))
    }

    /// 同 [`Self::set_fill_rgb`]，颜色可以是任何颜色空间的（`edit.setStyle` 的 `fill`）：路径照原样写进去，
    /// 文字、组件只能记 RGB，换成看到的颜色。一步撤销。
    pub fn set_fill_paint(&mut self, ids: &[ObjectId], paint: Paint) -> Result<Change> {
        self.restyle(ids, shape::Restyle::Fill(paint))
    }

    /// 删除对象。对象留在撤销记录里，直到这一步被丢掉。删掉剪别人的文字、留下被它剪的对象的拒绝。
    pub fn delete(&mut self, ids: &[ObjectId]) -> Result<Change> {
        self.remove("删除 {n} 个对象", ids)
    }

    /// 删掉 `ids`，记成一步撤销，叫 `label`。
    fn remove(&mut self, label: &str, ids: &[ObjectId]) -> Result<Change> {
        let targets = self.targets(ids)?;
        let layouts = self.ensure_deletion_keeps_clips(&targets)?;
        let atoms = targets
            .into_iter()
            .map(|id| Atom::Delete {
                id,
                slot: None,
                object: None,
            })
            .collect();
        self.commit_verified(label, atoms, |session| {
            session.ensure_layouts(&layouts, text_clips::DELETE_BREAKS_CLIP)
        })
    }

    /// 调整层级。几页上都有对象时每页各排各的，是一步撤销。所在的页都要过保真校验，本次新加的对象也一样：
    /// 新对象在 PDFium 追加的内容流里，挪到原有对象下面就要重写原有的流。
    /// 顺序本来就是那样（比如已经在最上面）时什么也不做：不记撤销、版本号不变、返回的变化里没有页。
    pub fn reorder(&mut self, ids: &[ObjectId], op: ZOrder) -> Result<Change> {
        let selected: BTreeSet<ObjectId> = ids.iter().copied().collect();
        if selected.is_empty() {
            return Err(EditError::NoTarget);
        }
        self.doc.release_pages(KEPT_PAGES);
        let mut pages: Vec<usize> = Vec::new();
        for id in &selected {
            let (page, _) = self.locate(*id)?;
            self.ensure_unlocked(*id)?;
            if !pages.contains(&page) {
                pages.push(page);
            }
        }
        self.ensure_not_locked(&selected.iter().copied().collect::<Vec<_>>())?;
        pages.sort_unstable();
        for &page in &pages {
            if let Some(reason) = self.check_fidelity(page)? {
                return Err(EditError::PageNotEditable { page, reason });
            }
        }
        let mut atoms = Vec::new();
        // 有文字剪切的页记下挪之前谁被哪些文字剪着：挪完对一遍
        let mut layouts = BTreeMap::new();
        for page in pages {
            let before = self.ids.get(&page).cloned().unwrap_or_default();
            let after = self.arrange_above_backdrop(page, op, &before, &selected)?;
            if after == before {
                continue;
            }
            if let Some(layout) = self.clip_layout(page)?
                && !layout.is_empty()
            {
                layouts.insert(page, layout);
            }
            // 这一页上选中的都摘下来再插回去：没选中的对象之间先后不变，按新顺序插回就对
            let moved: Vec<ObjectId> = before
                .iter()
                .copied()
                .filter(|id| selected.contains(id))
                .collect();
            atoms.push(Atom::Reorder {
                page,
                moved,
                before,
                after,
            });
        }
        if atoms.is_empty() {
            return Ok(Change {
                version: self.version,
                pages: Vec::new(),
                pages_changed: false,
            });
        }
        let mut log = ChangeLog::default();
        for i in 0..atoms.len() {
            let applied = self.apply(&mut atoms[i], true, &mut log);
            let moved = applied.is_ok();
            let checked = applied.and_then(|()| {
                let Atom::Reorder { page, .. } = &atoms[i] else {
                    return Ok(());
                };
                let page = *page;
                if !self.order_written(page)? {
                    return Err(EditError::OrderNotWritten { page });
                }
                if let Some(before) = layouts.get(&page)
                    && self.clip_layout(page)?.as_ref() != Some(before)
                {
                    return Err(EditError::Argument(
                        "这样调整层级会丢掉文字剪切，没有改".to_owned(),
                    ));
                }
                Ok(())
            });
            if let Err(err) = checked {
                // 这一页挪过了（不管写没写对）也要挪回去
                let undone = if moved { i + 1 } else { i };
                let mut scratch = ChangeLog::default();
                for atom in atoms[..undone].iter_mut().rev() {
                    let _ = self.apply(atom, false, &mut scratch);
                }
                return Err(err);
            }
        }
        let mut label = op.label().to_owned();
        if selected.len() > 1 {
            label.push_str(&format!("（{} 个对象）", selected.len()));
        }
        self.record(label, atoms);
        Ok(log.finish(self.version))
    }

    /// 一页上按 `op` 挪过之后的顺序。底图（和它下面的东西）不动，别的对象只在底图上面排：置底、下移一层、
    /// 指定位置最低到紧挨着底图上面。
    fn arrange_above_backdrop(
        &self,
        page: usize,
        op: ZOrder,
        before: &[ObjectId],
        selected: &BTreeSet<ObjectId>,
    ) -> Result<Vec<ObjectId>> {
        let page_obj = self.doc.keep_page(page)?;
        let floor = (0..page_obj.object_count())
            .rev()
            .find(|&z| {
                page_obj
                    .object(z)
                    .is_some_and(|object| is_backdrop(&object))
            })
            .map_or(0, |z| (z + 1).min(before.len()));
        let (below, above) = before.split_at(floor);
        let op = match op {
            ZOrder::Index(index) => ZOrder::Index(index.saturating_sub(floor)),
            other => other,
        };
        Ok(below
            .iter()
            .copied()
            .chain(op.arrange(above, selected))
            .collect())
    }

    /// 内容流里写下来的先后和页面上的一样吗：按现在的内容流重新解析一份这一页，逐个比对象的种类、包围盒和
    /// 颜色（叠在一起的同样大小的方块只差颜色；哪些颜色能比见 [`same_paint`]）。
    ///
    /// PDFium 重新生成内容流时只重写改过的那几条流，每个对象写回它记着的那条，流和流在 `/Contents` 里的先后
    /// 不变。摘下再插回的对象，记着的流和新位置对不上时跟着旁边的对象走（分支上的补丁，原版不核对，跨流调
    /// 层级写下来的还是原来的先后）。按理不会对不上了，留着核对：存盘再打开就变回去的话，不如当场不改。
    ///
    /// Form（置入的组件、内容组）换成比里面的东西，同样大小的两个章叠在一起也分得出来。
    fn order_written(&self, page: usize) -> Result<bool> {
        self.order_written_after(page, &[])
    }

    /// 同 [`Self::order_written`]。`reclipped`（页面上第几个）是刚套了剪切插回页面的对象：其中的渐变对象，
    /// PDFium 插回时把包围盒记成剪切的外框，重新解析出来的网格渐变却还要和网格本身的范围取交集，两边对不上，
    /// 这几个改比剪切的外框。
    fn order_written_after(&self, page: usize, reclipped: &[usize]) -> Result<bool> {
        let rounded =
            |b: Rect| [b.left, b.bottom, b.right, b.top].map(|v| (v * 10.0).round() as i64);
        let shape = |o: &PageObject<'_>| (o.kind(), o.bounds().map(rounded));
        let same = |z: usize, now: &PageObject<'_>, written: &PageObject<'_>| {
            let own = |o: &PageObject<'_>| {
                let mut shape = shape(o);
                if o.kind() == ObjectKind::Shading && reclipped.contains(&z) {
                    shape.1 = o.clip_box(&mut ClipBoxes::default()).map(rounded);
                }
                shape
            };
            let (inside, written_inside): (Vec<_>, Vec<_>) = (
                now.form_objects().collect(),
                written.form_objects().collect(),
            );
            own(now) == own(written)
                && same_paint(now, written)
                && inside.len() == written_inside.len()
                && inside
                    .iter()
                    .zip(&written_inside)
                    .all(|(a, b)| shape(a) == shape(b) && same_paint(a, b))
        };
        let kept = self.doc.keep_page(page)?;
        // `page` 给的是一直开着的那一份；要另外加载一份才是按内容流重新解析的
        let fresh = self.doc.load_page(page)?;
        let count = kept.object_count();
        Ok(count == fresh.object_count()
            && (0..count).all(|z| match (kept.object(z), fresh.object(z)) {
                (Some(now), Some(written)) => same(z, &now, &written),
                _ => false,
            }))
    }

    /// 把一页上 `moved` 这几个对象摘下来，按 `target`（整页从下到上的顺序）插回去。
    fn arrange(
        &mut self,
        page: usize,
        moved: &[ObjectId],
        target: &[ObjectId],
        log: &mut ChangeLog,
    ) -> Result<()> {
        let current = self.ids.get(&page).cloned().unwrap_or_default();
        let mut taken: Vec<(usize, ObjectId)> = moved
            .iter()
            .map(|id| {
                current
                    .iter()
                    .position(|x| x == id)
                    .map(|z| (z, *id))
                    .ok_or(EditError::NoObject(*id))
            })
            .collect::<Result<_>>()?;
        // 从上往下摘，下面的序号不变
        taken.sort_unstable_by_key(|&(z, _)| std::cmp::Reverse(z));
        let painted = self.with_page(page, |page_obj| {
            let mut held: BTreeMap<ObjectId, DetachedObject> = BTreeMap::new();
            let mut painted: Option<Option<Rect>> = None;
            for &(z, id) in &taken {
                let bounds = page_obj.object(z).and_then(|o| o.bounds());
                painted = Some(match (painted, bounds) {
                    (None, b) => b,
                    (Some(Some(a)), Some(b)) => Some(union(a, b)),
                    _ => None,
                });
                held.insert(id, page_obj.detach_at(z)?);
            }
            for (z, id) in target.iter().enumerate() {
                if let Some(object) = held.get_mut(id) {
                    page_obj.attach(object, z)?;
                }
            }
            Ok(painted.flatten())
        })?;
        self.ids.insert(page, target.to_vec());
        let change = log.page(page);
        change.modified.extend(moved.iter().copied());
        log.painted(page, painted);
        Ok(())
    }

    /// 置入组件：左上角放在 `at`（PDF 用户空间），插在页面最上面。返回新对象的编号。
    ///
    /// 页面的 `/Rotate` 不是 0 时，组件先照没转的方向在 `at` 生成，再绕 `at` 转到显示出来是正的
    /// （[`upright_turn`]）：显示出来左上角还在 `at` 换到显示坐标的那一点上，往右、往下展开，和没转过的页一样。
    /// 做法同自由变换里的旋转（对象的矩阵左乘一个绕 `at` 的旋转），所以改参数时保留左上角、旋转和缩放的
    /// 办法（[`Placement`]）照样管用。
    pub fn place_component(
        &mut self,
        page: usize,
        spec: &ComponentSpec,
        at: (f32, f32),
    ) -> Result<(ObjectId, Change)> {
        spec.validate().map_err(EditError::Component)?;
        self.writable(page)?;
        // 一页最多一个序号组件（《组件参数定义》2.3）；放上去之后，这一页引用了 {n}、{N} 的组件跟着变
        let follow = match spec.serial_vars() {
            Some(vars) => {
                self.doc.release_pages(KEPT_PAGES);
                if serial_component::find_serial(&self.doc.keep_page(page)?).is_some() {
                    return Err(EditError::Component(ComponentProblem {
                        key: "type",
                        message: "这一页已经有序号组件了，一页只能放一个".to_owned(),
                    }));
                }
                self.follow_serial(page, None, &vars)?
            }
            None => Vec::new(),
        };
        let label = format!("置入{}", spec.kind.display_name());
        self.place_object(page, label.trim_end().to_owned(), follow, |page_obj| {
            let object = spec.build(page_obj, at.0, at.1)?;
            if page_obj.rotation().rem_euclid(4) != 0 {
                let geometry = PageGeometry {
                    index: page,
                    width: page_obj.width(),
                    height: page_obj.height(),
                    rotation: page_obj.rotation(),
                    bounds: page_obj.bounding_box(),
                };
                if let Some(turn) = geometry
                    .display_matrix()
                    .and_then(|display| upright_turn(display, at))
                {
                    object.as_object().transform(turn)?;
                }
            }
            Ok::<_, BuildError>(object)
        })
    }

    /// 画一条黑色的直线（内置模板的分栏线和边框），插在页面最上面：一条只描边的路径，不是组件。
    /// 两端 `from`、`to` 在 PDF 用户空间，`width` 是线宽（pt），线头是平的。
    pub(crate) fn place_rule(
        &mut self,
        page: usize,
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
    ) -> Result<(ObjectId, Change)> {
        self.place_object(page, "画线".to_owned(), Vec::new(), |_| {
            let line = DetachedObject::adopt(
                PageObject::new_path(from.0, from.1).ok_or(pdfium_sys::Error::PageObject)?,
            );
            let path = line.as_object();
            path.line_to(to.0, to.1)?;
            path.set_path_stroke(
                width,
                Rgba {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 255,
                },
            )?;
            Ok::<_, pdfium_sys::Error>(line)
        })
    }

    /// 置入图片，左上角放在页面显示坐标 `at`，单位 pt。
    pub fn place_image(
        &mut self,
        page: usize,
        kind: ImageKind,
        image: ImageAsset,
        at: (f32, f32),
    ) -> Result<(ObjectId, Change)> {
        self.writable(page)?;
        let geometry = self.doc.page_geometry(page)?;
        self.place_object(
            page,
            kind.placement_label().to_owned(),
            Vec::new(),
            |page| image.build(kind, page, geometry, at),
        )
    }

    /// 调整图片印章或签名的不透明度（0.3–1），对象、图像流和变换都不动。
    pub fn set_image_opacity(&mut self, ids: &[ObjectId], opacity: f32) -> Result<Change> {
        check_opacity(opacity).map_err(EditError::Component)?;
        self.doc.release_pages(KEPT_PAGES);
        self.ensure_not_locked(ids)?;
        for &id in ids {
            self.ensure_unlocked(id)?;
            let (page, z) = self.locate(id)?;
            let page = self.doc.keep_page(page)?;
            let object = page.object(z).ok_or(EditError::NoObject(id))?;
            if ImageInfo::read(&object).is_none_or(|image| image.kind == ImageKind::Image) {
                return Err(EditError::Component(ComponentProblem {
                    key: "opacity",
                    message: "请选择图片印章或签名".to_owned(),
                }));
            }
        }
        self.execute("调整不透明度", ids, |id| Atom::Opacity {
            id,
            before: None,
            after: opacity,
        })
    }

    /// 新对象插在页面最上面，和 `follow`（同时要做的别的几步）记成一步撤销。
    fn place_object<E: Into<EditError>>(
        &mut self,
        page: usize,
        label: String,
        follow: Vec<Atom>,
        build: impl FnOnce(&Page<'_>) -> std::result::Result<DetachedObject, E>,
    ) -> Result<(ObjectId, Change)> {
        self.doc.release_pages(KEPT_PAGES);
        let (count, object) = {
            let page_obj = self.doc.keep_page(page)?;
            (
                page_obj.object_count(),
                build(&page_obj).map_err(Into::into)?,
            )
        };
        let _ = page_ids(&mut self.ids, &mut self.next_id, page, count);
        self.next_id += 1;
        let id = ObjectId(self.next_id);
        let mut atoms = vec![Atom::Insert {
            id,
            slot: (page, count),
            object: Some(object),
        }];
        // 刚生成的组件：放上去以后记校验值
        let mut made = vec![id];
        made.extend(
            follow
                .iter()
                .flat_map(|atom| atom.changed_objects(true))
                .copied(),
        );
        atoms.extend(follow);
        let mut log = ChangeLog::default();
        self.apply_all(&mut atoms, &mut log)?;
        self.created.insert(id);
        self.stamp(&made);
        self.record(label, atoms);
        Ok((id, log.finish(self.version)))
    }

    /// 依次做这几步；有一步失败就把做了的撤回去。
    fn apply_all(&mut self, atoms: &mut [Atom], log: &mut ChangeLog) -> Result<()> {
        self.run(atoms, true, log)
    }

    /// 把这几步做一遍：`forward` 为真时从头到尾做，为假时从尾到头撤。成批做（见 [`Self::batch`]）；有一步失败，
    /// 或者最后内容流生成不出来，就把做了的几步按相反的次序退回去，文档和没动过一样，调用方的撤销记录才对得上。
    fn run(&mut self, atoms: &mut [Atom], forward: bool, log: &mut ChangeLog) -> Result<()> {
        let count = atoms.len();
        let index = |step: usize| if forward { step } else { count - 1 - step };
        let mut done = 0;
        let result = self.batch(|session| {
            while done < count {
                session.apply(&mut atoms[index(done)], forward, log)?;
                done += 1;
            }
            Ok(())
        });
        if result.is_err() {
            let mut scratch = ChangeLog::default();
            let _ = self.batch(|session| {
                for step in (0..done).rev() {
                    let _ = session.apply(&mut atoms[index(step)], !forward, &mut scratch);
                }
                Ok(())
            });
        }
        result
    }

    /// 序号组件变了（置入、改参数）：这一页上引用了 `{n}`、`{N}` 的组件按新的 `vars` 重新生成（《组件参数定义》
    /// 2.3），返回换掉它们的几步，和序号组件的那一步记在一起。`skip` 是序号组件自己的层级序号。
    /// 只能叠加内容的页上，打开时就有的组件不动（改不了），显示的还是原来的序号；被文字剪着的、太新的组件同样不动。
    fn follow_serial(
        &mut self,
        page: usize,
        skip: Option<usize>,
        vars: &Vars,
    ) -> Result<Vec<Atom>> {
        let candidates: Vec<(usize, ObjectId)> = {
            let page_obj = self.doc.keep_page(page)?;
            let count = page_obj.object_count();
            let ids = page_ids(&mut self.ids, &mut self.next_id, page, count).to_vec();
            page_obj
                .objects()
                .enumerate()
                // 太新的组件照旧留着原来的样子：按这一版的规矩重新生成会把内容改错
                .filter(|(z, object)| {
                    Some(*z) != skip
                        && !crate::component::too_new(object)
                        && ComponentSpec::read(object).is_some_and(|spec| spec.uses_placeholders())
                })
                .filter_map(|(z, _)| Some((z, *ids.get(z)?)))
                .collect()
        };
        let editable = candidates.iter().all(|(_, id)| self.created.contains(id))
            || self.check_fidelity(page)?.is_none();
        // 被文字剪着的组件重新生成会丢剪切，一样不动
        let clips = self.text_clips(candidates.iter().map(|&(_, id)| id))?;
        let page_obj = self.doc.keep_page(page)?;
        let mut atoms = Vec::new();
        for (z, id) in candidates {
            if (!editable && !self.created.contains(&id)) || clips.is_clipped(id) {
                continue;
            }
            let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
            let current = ComponentSpec::read(&object).ok_or(EditError::NotComponent(id))?;
            let replacement = Placement::of(&page_obj, &object, &current)?.rebuild(
                &page_obj,
                &current,
                Some(vars),
            )?;
            grouping::carry_marks(&object, &replacement.as_object(), &[MARK])?;
            atoms.push(Atom::Replace {
                id,
                spare: Some(replacement),
            });
        }
        Ok(atoms)
    }

    /// 这几页是不是扫描页（方案 6.1，见 [`crate::scan_page`]）。有修改的页按修改后的样子判断。
    /// 只读：没有一直开着的页读完就关掉，不挤掉编辑用的页。
    pub fn page_kinds(&self, pages: &[usize]) -> Result<Vec<crate::scan_page::PageKind>> {
        pages
            .iter()
            .map(|&page| Ok(crate::scan_page::classify(&self.doc.page(page)?)))
            .collect()
    }

    /// 把识别结果写成这一页的 OCR 文字层（方案 6.2 第 4 步）。这一页已经有 MagPDF 写的文字层时换掉它
    /// （规范 4.4：重新识别只替换 `/Role (OCRText)` 的层），没有就加在最上面。是一步可以撤销的修改。
    /// 只能叠加内容的页上也能加；换掉打开时就有的文字层要改原有内容，那样的页不行。
    /// 返回文字层的对象编号。
    pub fn set_ocr_layer(&mut self, page: usize, layer: &OcrLayer) -> Result<(ObjectId, Change)> {
        self.writable(page)?;
        self.doc.release_pages(KEPT_PAGES);
        let (mut atom, id, added) = self.ocr_layer_atom(page, layer)?;
        let mut log = ChangeLog::default();
        self.apply(&mut atom, true, &mut log)?;
        if added {
            self.created.insert(id);
        }
        let label = if added {
            "加入识别文字层"
        } else {
            "更新识别文字层"
        };
        self.record(label.to_owned(), vec![atom]);
        Ok((id, log.finish(self.version)))
    }

    /// 几页的 OCR 文字层一起写（保存时自动写入文字层，方案 6.2 第 5 步）：每一页和 [`Self::set_ocr_layer`]
    /// 一样加上或者换掉，合起来是一步可以撤销的修改。有一页写不了就都不写。页不能重复。
    pub fn set_ocr_layers(&mut self, layers: &[(usize, &OcrLayer)]) -> Result<Change> {
        if layers.is_empty() {
            return Err(EditError::OcrLayer("没有要写文字层的页".to_owned()));
        }
        for (i, (page, _)) in layers.iter().enumerate() {
            if layers[..i].iter().any(|(other, _)| other == page) {
                return Err(EditError::OcrLayer(format!("第 {} 页写了两次", page + 1)));
            }
        }
        self.doc.release_pages(KEPT_PAGES);
        let mut atoms = Vec::with_capacity(layers.len());
        let mut added = Vec::new();
        for (page, layer) in layers {
            self.writable(*page)?;
            let (atom, id, new) = self.ocr_layer_atom(*page, layer)?;
            atoms.push(atom);
            if new {
                added.push(id);
            }
        }
        let mut log = ChangeLog::default();
        for i in 0..atoms.len() {
            if let Err(err) = self.apply(&mut atoms[i], true, &mut log) {
                let mut scratch = ChangeLog::default();
                for atom in atoms[..i].iter_mut().rev() {
                    let _ = self.apply(atom, false, &mut scratch);
                }
                return Err(err);
            }
        }
        self.created.extend(added);
        let label = match layers {
            [(page, _)] => format!("写入第 {} 页识别文字层", page + 1),
            _ => format!("写入 {} 页识别文字层", layers.len()),
        };
        self.record(label, atoms);
        Ok(log.finish(self.version))
    }

    /// 写一页文字层的那一步（还没有做）：这一页已经有 MagPDF 写的文字层时换掉它，没有就加在最上面。
    /// 返回这一步、文字层的对象编号、是不是新加的。
    fn ocr_layer_atom(&mut self, page: usize, layer: &OcrLayer) -> Result<(Atom, ObjectId, bool)> {
        if !layer.has_text() {
            return Err(EditError::OcrLayer(format!(
                "第 {} 页没有识别出文字",
                page + 1
            )));
        }
        let geometry = self.doc.page_geometry(page)?;
        let (count, existing) = {
            let page_obj = self.doc.keep_page(page)?;
            let count = page_obj.object_count();
            let ids = page_ids(&mut self.ids, &mut self.next_id, page, count);
            let existing = (0..count)
                .rev()
                .find(|&z| page_obj.object(z).is_some_and(|o| is_ocr_layer(&o)))
                .and_then(|z| ids.get(z).copied());
            (count, existing)
        };
        if let Some(id) = existing
            && !self.created.contains(&id)
            && let Some(reason) = self.check_fidelity(page)?
        {
            return Err(EditError::PageNotEditable { page, reason });
        }
        let object = {
            let page_obj = self.doc.keep_page(page)?;
            ocr_layer::build(&page_obj, geometry, layer)?
        };
        Ok(match existing {
            Some(id) => (
                Atom::Replace {
                    id,
                    spare: Some(object),
                },
                id,
                false,
            ),
            None => {
                self.next_id += 1;
                let id = ObjectId(self.next_id);
                (
                    Atom::Insert {
                        id,
                        slot: (page, count),
                        object: Some(object),
                    },
                    id,
                    true,
                )
            }
        })
    }

    /// 旋转这几页（《接口协议》6.2 `page.rotate`）：`quarter_turns` 个 90°，正的顺时针。只改页面的 `/Rotate`，
    /// 内容不动，所以只能叠加内容的页也能转。转整圈（4 的倍数）什么也不做。页序号要在范围内（调用方查过）。
    pub fn rotate_pages(&mut self, pages: &[usize], quarter_turns: i32) -> Result<Change> {
        let mut unique: Vec<usize> = pages.to_vec();
        unique.sort_unstable();
        unique.dedup();
        if quarter_turns.rem_euclid(4) == 0 || unique.is_empty() {
            return Ok(Change {
                version: self.version,
                pages: Vec::new(),
                pages_changed: false,
            });
        }
        let mut atoms = Vec::with_capacity(unique.len());
        for &page in &unique {
            let before = self.doc.page_geometry(page)?.rotation;
            atoms.push(Atom::Rotate {
                page,
                before,
                after: (before + quarter_turns).rem_euclid(4),
            });
        }
        let mut log = ChangeLog::default();
        for i in 0..atoms.len() {
            if let Err(error) = self.apply(&mut atoms[i], true, &mut log) {
                let mut scratch = ChangeLog::default();
                for atom in atoms[..i].iter_mut().rev() {
                    let _ = self.apply(atom, false, &mut scratch);
                }
                return Err(error);
            }
        }
        let label = match unique.as_slice() {
            [page] => format!("旋转第 {} 页", page + 1),
            _ => format!("旋转 {} 页", unique.len()),
        };
        self.record(label, atoms);
        Ok(log.finish(self.version))
    }

    /// 裁剪这几页（《接口协议》6.2 `page.setCropBox`）：可见区域改成 `rect`（PDF 用户空间，未经旋转）和 MediaBox
    /// 的交集；`rect` 为 `None` 时取消裁剪，可见区域回到整个 MediaBox。只改页面字典的 `/CropBox`，内容不动，所以
    /// 只能叠加内容的页也能裁。和现在一样的页跳过，都一样时什么也不做；交集不到 3pt 宽或高的报错（ISO 32000-1
    /// 附录 C：页面的边长至少 3 个单位）。页序号要在范围内（调用方查过）。
    pub fn crop_pages(&mut self, pages: &[usize], rect: Option<Rect>) -> Result<Change> {
        let mut unique: Vec<usize> = pages.to_vec();
        unique.sort_unstable();
        unique.dedup();
        let wanted = rect.map(|r| Rect {
            left: r.left.min(r.right),
            bottom: r.bottom.min(r.top),
            right: r.left.max(r.right),
            top: r.bottom.max(r.top),
        });
        let mut atoms = Vec::with_capacity(unique.len());
        for &page in &unique {
            self.doc.release_pages(KEPT_PAGES);
            let handle = self.doc.keep_page(page)?;
            let media = handle.media_box();
            let before = handle.bounding_box().unwrap_or(media);
            let after = match wanted {
                None => media,
                Some(r) => Rect {
                    left: r.left.max(media.left),
                    bottom: r.bottom.max(media.bottom),
                    right: r.right.min(media.right),
                    top: r.top.min(media.top),
                },
            };
            if after.width() < 3.0 || after.height() < 3.0 {
                return Err(EditError::Pages(format!(
                    "第 {} 页裁剪后太小了：至少要 3pt 宽、3pt 高",
                    page + 1
                )));
            }
            let same = |a: f32, b: f32| (a - b).abs() < 0.01;
            if same(before.left, after.left)
                && same(before.bottom, after.bottom)
                && same(before.right, after.right)
                && same(before.top, after.top)
            {
                continue;
            }
            atoms.push(Atom::Crop {
                page,
                before,
                after,
            });
        }
        if atoms.is_empty() {
            return Ok(Change {
                version: self.version,
                pages: Vec::new(),
                pages_changed: false,
            });
        }
        let mut log = ChangeLog::default();
        for i in 0..atoms.len() {
            if let Err(error) = self.apply(&mut atoms[i], true, &mut log) {
                let mut scratch = ChangeLog::default();
                for atom in atoms[..i].iter_mut().rev() {
                    let _ = self.apply(atom, false, &mut scratch);
                }
                return Err(error);
            }
        }
        let verb = if rect.is_some() {
            "裁剪"
        } else {
            "取消裁剪"
        };
        let label = match atoms.as_slice() {
            [Atom::Crop { page, .. }] => format!("{verb}第 {} 页", page + 1),
            _ => format!("{verb} {} 页", atoms.len()),
        };
        self.record(label, atoms);
        Ok(log.finish(self.version))
    }

    /// 在第 `at` 页插入一页空白页（《接口协议》6.2 `page.insert`），`width`、`height` 是页面的宽高（pt）。新页加在
    /// PDFium 文档的最后，再排进页序（见 `order`）；撤销时从页序里拿掉，页面留在 PDFium 的文档里，重做时放回来。
    /// 新页是自己建的，上面的对象都能改：不用做保真校验。
    pub fn insert_blank_page(&mut self, at: usize, width: f32, height: f32) -> Result<Change> {
        if at > self.order.len() {
            return Err(EditError::Pages(format!(
                "插不到第 {} 页：只有 {} 页",
                at + 1,
                self.order.len()
            )));
        }
        // ISO 32000-1 附录 C：页面的边长在 3 到 14400 个单位之间
        let fits = |side: f32| (3.0..=14_400.0).contains(&side);
        if !fits(width) || !fits(height) {
            return Err(EditError::Pages(format!(
                "页面尺寸 {width}×{height} pt 不行：边长要在 3 到 14400 pt 之间"
            )));
        }
        let page = self.doc.page_count();
        // 页面句柄当场放掉：要用的时候再按页序号取
        drop(self.doc.add_blank_page(page, width, height)?);
        self.fidelity.insert(page, None);
        let mut after = self.order.clone();
        after.insert(at, page);
        self.reorder_pages("插入空白页".to_owned(), after)
    }

    /// 从别的 PDF 插入页面（《接口协议》6.2 `page.insert` 的 `file`）：`bytes` 是那份文件，`pages` 是要它的哪几页
    ///（它的页序号，按给的先后；`None` 是全部），插在第 `at` 页。页面复制到 PDFium 文档的最后，再排进页序（见
    /// `order`）；撤销时从页序里拿掉。插进来的页做保真校验时和那份文件原来的样子比，所以它的字节留到会话结束。
    /// 要密码才能打开的文件插不了。
    pub fn insert_document_pages(
        &mut self,
        at: usize,
        bytes: Arc<Vec<u8>>,
        pages: Option<&[usize]>,
    ) -> Result<Change> {
        if at > self.order.len() {
            return Err(EditError::Pages(format!(
                "插不到第 {} 页：只有 {} 页",
                at + 1,
                self.order.len()
            )));
        }
        let source = Document::load_shared(self.lib, bytes, None).map_err(EditError::Source)?;
        // 把它的页插进来是复制它的内容，要那一份自己许可复制（《接口协议》12.1）
        if !crate::permissions::of(&source).copy {
            return Err(EditError::SourceProtected);
        }
        // 那份文件里有改了会画坏的东西时用补好的那一份，保真校验也和它比
        let (source, record) = crate::prepare::imported(self.lib, source);
        let count = source.page_count();
        let chosen: Vec<usize> = match pages {
            Some(pages) => pages.to_vec(),
            None => (0..count).collect(),
        };
        if chosen.is_empty() {
            return Err(EditError::Pages("要插入的文件里没有页面".to_owned()));
        }
        if let Some(&missing) = chosen.iter().find(|&&page| page >= count) {
            return Err(EditError::Pages(format!(
                "要插入的文件只有 {count} 页，没有第 {} 页",
                missing + 1
            )));
        }
        let from = self.imports.len();
        self.imports
            .push(Original::new(source.shared_bytes(), count));
        let first = self.doc.page_count();
        self.source.layered_xobjects |= record.layered_xobjects;
        for (i, &page) in chosen.iter().enumerate() {
            // 中途失败的话，已经复制进来的页没排进页序，和删掉的页一样留在 PDFium 的文档里
            self.doc.import_page(&source, page)?;
            self.imported.insert(first + i, (from, page));
            if record.blocked.contains(&page) {
                self.source.blocked.insert(first + i);
            }
        }
        let mut after = self.order.clone();
        after.splice(at..at, first..first + chosen.len());
        self.reorder_pages(format!("插入 {} 页", chosen.len()), after)
    }

    /// 把这几页（PDFium 的页序号，按给的先后）另存成一份新的 PDF（《接口协议》6.2 `page.extract`），返回它的字节。
    /// 不是修改：文档、撤销记录都不变。页面是现在的样子（改过的内容流随改随生成），连同继承来的属性一起复制。
    /// 页要都在文档里（调用方查过）。
    pub fn extract_pages(&self, pages: &[usize]) -> Result<Vec<u8>> {
        self.pages_from(&self.doc, pages)
    }

    /// 同 [`Self::extract_pages`]，给打印用（打印副本里的表单域由 [`crate::print_forms`] 画进页面）。页面上有没有
    /// 外观流的表单域，或者文档要求重画外观（`/NeedAppearances`）时，先在整份文档的一份副本上按域的值生成，再从
    /// 副本里取页：取出来的页不带表单字典，在那上面生成的字号、字体和原来对不上。打开着的文档不动。
    pub fn extract_pages_for_print(&self, pages: &[usize]) -> Result<Vec<u8>> {
        let redraw = self.redraws_forms();
        let mut wanted = false;
        for &page in pages {
            wanted |= self
                .doc
                .load_page(page)?
                .annotations()
                .iter()
                .any(|a| a.widget && (redraw || !a.has_appearance));
        }
        if !wanted {
            return self.extract_pages(pages);
        }
        let copy = self.with_appearances(pages)?;
        self.pages_from(&copy, pages)
    }

    /// 屏幕上画表单域用的一层：第 `page` 页（PDFium 的页序号）上要显示的表单域画进一份只有这一页的文件里，页面尺寸、
    /// 旋转和原页一样（见 [`crate::print_forms::screen_layer`]）；没有要画的时是 `None`。没有外观流的照值生成，和打印
    /// 同一套。打开着的文档不动。调用方手里有这一页的句柄时，先看 [`pdfium_sys::Annotation::shown_on_screen`]，没有
    /// 要画的就不用调这里（页面没一直开着时，这里要重新解析一遍）。
    pub fn screen_forms(&self, page: usize) -> Result<Option<Vec<u8>>> {
        let redraw = self.redraws_forms();
        let shown: Vec<bool> = self
            .doc
            .page(page)?
            .annotations()
            .iter()
            .filter(|a| a.shown_on_screen())
            .map(|a| redraw || !a.has_appearance)
            .collect();
        if shown.is_empty() {
            return Ok(None);
        }
        let regenerated = if shown.contains(&true) {
            Some(self.with_appearances(&[page])?)
        } else {
            None
        };
        print_forms::screen_layer(self.lib, regenerated.as_ref().unwrap_or(&self.doc), page)
    }

    /// 文档要求打开时重画表单域的外观（`/NeedAppearances`）。
    fn redraws_forms(&self) -> bool {
        self.source
            .catalog
            .as_ref()
            .is_some_and(|catalog| catalog.need_appearances)
    }

    /// 整份文档的一份副本，这几页上没有外观流的表单域按域的值生成好了（要求重画时全部重画）。打开着的文档不动。
    fn with_appearances(&self, pages: &[usize]) -> Result<Document<'lib>> {
        let bytes = self.doc.save_to_vec(SaveFlags::REMOVE_SECURITY)?;
        let copy = Document::load_bytes(self.lib, bytes, None).map_err(EditError::Source)?;
        {
            let forms = FormEnvironment::new(&copy)?;
            for &page in pages {
                forms.generate_appearances(&copy.load_page(page)?);
            }
        }
        Ok(copy)
    }

    /// 把 `source`（这份文档，或者它的一份副本）的这几页另存成新的一份。
    fn pages_from(&self, source: &Document<'_>, pages: &[usize]) -> Result<Vec<u8>> {
        let out = Document::create(self.lib)?;
        for &page in pages {
            out.import_page(source, page)?;
        }
        let bytes = Arc::new(out.save_to_vec(SaveFlags::NO_INCREMENTAL)?);
        // 和存盘一样：改过内容的页里，生成器删掉的图形状态名字补回去
        let touched = self.touched_pages();
        let changed = (0..pages.len())
            .filter(|&at| touched.contains(&pages[at]))
            .collect();
        let bytes = crate::save::restore_states(&bytes, &changed)
            .unwrap_or_else(|| Arc::unwrap_or_clone(bytes));
        // 导入页面不带文档目录里的图层登记，套打底图、不打印的内容要补上
        let bytes = Arc::new(register(&bytes)?.unwrap_or(bytes));
        let marked = (0..pages.len())
            .filter(|&at| touched.contains(&pages[at]) || self.no_print_pages.contains(&pages[at]))
            .collect();
        // 新的一份没有加密
        let used = !self.no_print_pages.is_empty();
        let hidden = crate::save::hide_from_print(&bytes, &marked, used, "")?;
        Ok(hidden.unwrap_or_else(|| Arc::unwrap_or_clone(bytes)))
    }

    /// 删掉这几页（《接口协议》6.2 `page.delete`）：页面从页序里拿掉，还留在 PDFium 的文档里，撤销时放回原处
    ///（见 `order`）。不能删掉全部页面。页要都在文档里（调用方查过）；`doc.changed` 不列哪几页变了，
    /// 只说页面变了（`pages_changed`）。
    pub fn delete_pages(&mut self, pages: &[usize]) -> Result<Change> {
        let gone: BTreeSet<usize> = pages.iter().copied().collect();
        let after: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|page| !gone.contains(page))
            .collect();
        if after.is_empty() {
            return Err(EditError::Pages("不能删掉全部页面".to_owned()));
        }
        let label = match gone.iter().next() {
            Some(page) if gone.len() == 1 => {
                let at = self.order.iter().position(|p| p == page).unwrap_or(0);
                format!("删除第 {} 页", at + 1)
            }
            _ => format!("删除 {} 页", gone.len()),
        };
        self.reorder_pages(label, after)
    }

    /// 把这几页挪到第 `to` 位（《接口协议》6.2 `page.move`）：挪过去之后这几页按原来的先后挨着，第一页在第
    /// `to` 位（0 起，最大是页数减去挪的页数），和 PDFium 的 `FPDF_MovePages` 一样。先后没变时什么也不做。
    /// 页要都在文档里（调用方查过）。
    pub fn move_pages(&mut self, pages: &[usize], to: usize) -> Result<Change> {
        let moving: BTreeSet<usize> = pages.iter().copied().collect();
        let moved: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|page| moving.contains(page))
            .collect();
        let mut after: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|page| !moving.contains(page))
            .collect();
        if to > after.len() {
            return Err(EditError::Pages(format!(
                "挪不到第 {} 页：只有 {} 页",
                to + 1,
                self.order.len()
            )));
        }
        let label = match moved.as_slice() {
            [page] => {
                let at = self.order.iter().position(|p| p == page).unwrap_or(0);
                format!("移动第 {} 页", at + 1)
            }
            _ => format!("移动 {} 页", moved.len()),
        };
        after.splice(to..to, moved);
        self.reorder_pages(label, after)
    }

    /// 页序换成 `after`，记一步撤销。和现在一样时什么也不做。
    fn reorder_pages(&mut self, label: String, after: Vec<usize>) -> Result<Change> {
        if after == self.order {
            return Ok(Change {
                version: self.version,
                pages: Vec::new(),
                pages_changed: false,
            });
        }
        let mut atom = Atom::Order {
            before: self.order.clone(),
            after,
        };
        let mut log = ChangeLog::default();
        self.apply(&mut atom, true, &mut log)?;
        self.record(label, vec![atom]);
        Ok(log.finish(self.version))
    }

    /// 完整重写成一份新文件的字节（方案 9.1，见 [`crate::save`]）。不改文档，撤销记录照旧。
    pub fn save_full(&self) -> std::result::Result<crate::save::Saved, crate::save::SaveError> {
        let touched = self.touched_pages();
        let password = self.password.as_deref();
        crate::save::full_save(
            self.lib,
            &self.doc,
            self.page_edits(&touched),
            self.merge_from(),
            password,
        )
    }

    /// 这次会话里改过内容的页：加过东西或者改过原有对象。
    fn touched_pages(&self) -> BTreeSet<usize> {
        self.fenced.union(&self.untangled).copied().collect()
    }

    fn page_edits<'a>(&'a self, touched: &'a BTreeSet<usize>) -> crate::save::PageEdits<'a> {
        crate::save::PageEdits {
            order: self.pages_reordered().then_some(self.order.as_slice()),
            touched,
            no_print: &self.no_print_pages,
        }
    }

    /// 记下第 `page` 页上可能有不打印的对象。
    fn hides_on(&mut self, page: usize) {
        self.no_print_pages.insert(page);
    }

    /// 存盘时并不并定义的副本：写过文件里定义的颜色空间、改剪切时复制过字体和图像时，从打开的文件里最大的号
    /// 之后并起（新建的文档从 1 起）；都没有不并。
    fn merge_from(&self) -> Option<crate::save::Merge> {
        if !self.colors.copied_definitions && !self.copied_resources {
            return None;
        }
        let first_new = match self.doc.shared_bytes() {
            Some(bytes) => PdfDocument::load_shared(bytes)
                .map_or(u32::MAX, |doc| doc.max_object_number().saturating_add(1)),
            None => 1,
        };
        Some(crate::save::Merge {
            first_new,
            resources: self.copied_resources,
        })
    }

    /// 把现在的内容完整重写到 `path`（`doc.writeCopy`，优化保存的任务进程从这里读），返回写了多少字节。不改
    /// 会话：撤销记录、版本号、下次增量保存接在哪份字节上都照旧。已签名、加了密的文档不写。
    pub fn write_copy(&self, path: &Path) -> std::result::Result<u64, crate::save::SaveError> {
        if self.doc.is_encrypted() {
            return Err(crate::save::SaveError::Encrypted);
        }
        let saved = self.save_full()?;
        crate::save::write_replacing(path, &saved.bytes)?;
        Ok(saved.bytes.len() as u64)
    }

    /// 增量保存（方案 9.1、9.2，见 [`crate::save::incremental_save`]）：上次存盘写出去的字节（没存过就是打开时
    /// 读进来的）原样留着，追加改过的对象。不改文档；存好之后要调 [`Self::mark_saved`]。
    /// 新建的空文档没有底子，写不了增量。
    pub fn save_incremental(
        &self,
    ) -> std::result::Result<crate::save::Saved, crate::save::SaveError> {
        // 打开时补过的话，底子还是磁盘上那一份
        let base = self
            .saved_bytes
            .clone()
            .or_else(|| self.source.original.clone())
            .or_else(|| self.doc.shared_bytes())
            .ok_or_else(|| {
                crate::save::SaveError::NotIncremental("文档不是从文件打开的".to_owned())
            })?;
        let touched = self.touched_pages();
        let patched = self.doc.shared_bytes();
        let repaired = self.source.original.as_ref().zip(patched.as_ref());
        crate::save::incremental_save(
            self.lib,
            &self.doc,
            &base,
            &self.numbering,
            self.page_edits(&touched),
            self.merge_from(),
            self.password.as_deref(),
            repaired.map(|(original, patched)| crate::save::Repaired {
                original,
                patched,
                record: &self.source.record,
            }),
        )
    }

    /// 存盘写好了：记下写出去的字节和对象号，下次增量保存追加在它后面。
    pub fn mark_saved(&mut self, saved: &crate::save::Saved) {
        self.saved_bytes = Some(Arc::clone(&saved.bytes));
        self.numbering = saved.numbering.clone().unwrap_or_default();
    }

    /// 文字对象现在的文字和能不能改（属性面板显示用）。文本组件不算：它的文字是组件参数。
    pub fn text_info(&mut self, id: ObjectId) -> Result<ObjectText> {
        self.doc.release_pages(KEPT_PAGES);
        let (page, z) = self.locate(id)?;
        let page_obj = self.doc.keep_page(page)?;
        let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
        if !object.is_text() || ComponentSpec::read(&object).is_some() {
            return Err(EditError::NotText(id));
        }
        magpdf_text::retext::object_text(&page_obj, &object)
            .map_err(|error| EditError::Text(text_problem(&error)))
    }

    /// 把文字对象的文字换成 `text`（方案 5.2 三级回退）：生成新的文字对象换掉旧的，编号不变，撤销换回旧对象。
    /// 范围是这一个对象（[`TextScope::Object`]）；按整行改用 [`Self::set_text_scoped`]。
    /// 原有的对象要过保真校验（同移动、删除）。
    pub fn set_text(&mut self, id: ObjectId, text: &str) -> Result<(Change, TextOutcome)> {
        self.set_text_scoped(id, text, TextScope::Object)
    }

    /// 改文字对象的字体、字号：文字、基线起点、颜色、渲染模式不变，生成新的文字对象换掉旧的，编号不变，撤销换回
    /// 旧对象。`font`、`size` 至少给一样，两样都给时算一步。原有的对象要过保真校验（同 [`Self::set_text`]）。
    ///
    /// 字号是页面上看到的大小（[`magpdf_text::retext::visible_size`]，也是 [`Self::text_info`] 读到的）：新对象的
    /// `Tf` 字号是它除以文字矩阵的竖向缩放，矩阵（起点、宽高比）原样带过去，所以只改字号时起点不动、字不会变形。
    /// 只改字号用原来的字体，换字体只按名字找：找不到、没有要的粗体斜体、缺这段文字里的字都报错，不悄悄换成别的字体。
    pub fn set_text_font(
        &mut self,
        id: ObjectId,
        font: Option<&FontRequest>,
        size: Option<f32>,
    ) -> Result<(Change, TextFontOutcome)> {
        if font.is_none() && size.is_none() {
            return Err(EditError::Argument("字体和字号至少要给一样".to_owned()));
        }
        if let Some(size) = size
            && !TEXT_SIZE_RANGE.contains(&size)
        {
            return Err(EditError::Argument(format!(
                "字号要在 {}–{} pt 之间",
                TEXT_SIZE_RANGE.start(),
                TEXT_SIZE_RANGE.end()
            )));
        }
        self.doc.release_pages(KEPT_PAGES);
        self.ensure_unlocked(id)?;
        self.ensure_not_locked(&[id])?;
        let (page, z) = self.locate(id)?;
        if !self.created.contains(&id)
            && let Some(reason) = self.check_fidelity(page)?
        {
            return Err(EditError::PageNotEditable { page, reason });
        }
        let (replacement, planned) = {
            let page_obj = self.doc.keep_page(page)?;
            let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
            if !object.is_text() || ComponentSpec::read(&object).is_some() {
                return Err(EditError::NotText(id));
            }
            let made = match (font, size) {
                (Some(request), size) => {
                    let (face, family) = chosen_face(request)?;
                    magpdf_text::retext::restyle_object(&self.doc, &page_obj, &object, &face, size)
                        .map_err(|error| restyle_problem(&family, &error))?
                }
                (None, Some(size)) => {
                    magpdf_text::retext::resize_object(&self.doc, &page_obj, &object, size)
                        .map_err(|error| EditError::Text(text_problem(&error)))?
                }
                (None, None) => {
                    return Err(EditError::Argument("字体和字号至少要给一样".to_owned()));
                }
            };
            let planned = TextFontOutcome {
                font: made.font,
                size: magpdf_text::retext::visible_size(&made.object),
            };
            (DetachedObject::adopt(made.object), planned)
        };
        // 新对象带不过文字剪切；剪别人的文字换了字体、字号，被剪的对象丢剪切
        self.ensure_rewrite_keeps_clips(&[id], &[], &[], text_clips::EDIT_CLIPPED)?;
        let replacement = self.inherit(id, page, z, replacement)?;
        let mut atom = Atom::Replace {
            id,
            spare: Some(replacement),
        };
        let mut log = ChangeLog::default();
        self.apply(&mut atom, true, &mut log)?;
        self.record(
            if font.is_some() {
                "改字体"
            } else {
                "改字号"
            }
            .to_owned(),
            vec![atom],
        );
        let change = log.finish(self.version);
        // 返回值按再读一次对象得到的写：界面拿它直接更新显示，和下次 obj.get 读到的不能有出入
        let outcome = self.text_info(id).map_or(planned, |now| TextFontOutcome {
            font: now.font,
            size: now.size,
        });
        Ok((change, outcome))
    }

    /// 换上去的新文字 `made` 接着原来那个对象（第 `page` 页第 `z` 个，编号 `id`）身上的剪切和标记内容（编组、
    /// 名字和锁定、`/OC`、`/P`……）。
    fn inherit(
        &mut self,
        id: ObjectId,
        page: usize,
        z: usize,
        made: DetachedObject,
    ) -> Result<DetachedObject> {
        let clipped = {
            let page_obj = self.doc.keep_page(page)?;
            let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
            object.clip_path_count() > 0
        };
        let made = if clipped {
            self.clip_like(id, page, z, made)?
        } else {
            made
        };
        let page_obj = self.doc.keep_page(page)?;
        let original = page_obj.object(z).ok_or(EditError::NoObject(id))?;
        grouping::carry_marks(&original, &made.as_object(), &[])?;
        Ok(made)
    }

    /// [`Self::inherit`] 会不会因为剪切带不过去而拒绝：只做不动文档的那几样检查（`text.checkText` 用）。
    fn ensure_inheritable(&mut self, id: ObjectId, page: usize, z: usize) -> Result<()> {
        let clipped = {
            let page_obj = self.doc.keep_page(page)?;
            let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
            object.clip_path_count() > 0
        };
        if clipped {
            self.ensure_clip_not_stuck(id)?;
            self.clip_stream(page, z)?;
        }
        Ok(())
    }

    /// 第 `id` 个对象的剪切要跟着新对象走：被文字剪着、跟不了的拒绝。
    fn ensure_clip_not_stuck(&mut self, id: ObjectId) -> Result<()> {
        if self.clip_stays(&[id])?.contains(&id) {
            return Err(clip_refused());
        }
        Ok(())
    }

    /// 第 `z` 个对象的剪切写在第几条内容流里；剪切里有文字、内容解释不了的拒绝。
    fn clip_stream(&mut self, page: usize, z: usize) -> Result<usize> {
        let (_, _, map) = self.parse_page(page)?.ok_or_else(clip_refused)?;
        if map
            .objects
            .get(z)
            .is_none_or(|object| !object.params.clip_texts.is_empty())
        {
            return Err(clip_refused());
        }
        set_clip::stream_of(&map, z)
    }

    /// 给 `made` 套上第 `z` 个对象的剪切，写进那个对象所在的内容流（经临时页重新解析，见
    /// [`Document::reparse_in_stream`]）。带不过去（剪切里有文字）就拒绝。
    fn clip_like(
        &mut self,
        id: ObjectId,
        page: usize,
        z: usize,
        made: DetachedObject,
    ) -> Result<DetachedObject> {
        let refuse = clip_refused;
        self.ensure_clip_not_stuck(id)?;
        // 内容分成几条流的原有页先理顺（本来写进页面时也要做），流的序号才对得上
        if !self.created.contains(&id) {
            self.untangle(page)?;
        }
        let stream = self.clip_stream(page, z)?;
        let before = {
            let object = made.as_object();
            (object.matrix(), (object.kind(), object.bounds()))
        };
        let page_obj = self.doc.keep_page(page)?;
        let source = page_obj.object(z).ok_or(EditError::NoObject(id))?;
        let media = page_obj.media_box();
        let crop = page_obj.bounding_box().unwrap_or(media);
        let mut placed =
            self.doc
                .reparse_in_stream(vec![made], stream, media, crop, Some(&source))?;
        let made = placed.pop().ok_or_else(refuse)?;
        // 重新解析出来的还是那个文字对象
        let object = made.as_object();
        let same_matrix = object.matrix().zip(before.0).is_some_and(|(a, b)| {
            [
                (a.a, b.a),
                (a.b, b.b),
                (a.c, b.c),
                (a.d, b.d),
                (a.e, b.e),
                (a.f, b.f),
            ]
            .iter()
            .all(|(x, y)| (x - y).abs() <= 1e-3 * y.abs().max(1.0))
        });
        if !same_matrix || !same_shape(&(object.kind(), object.bounds()), &before.1) {
            return Err(refuse());
        }
        Ok(made)
    }

    /// 对象现在的样子。路径看它画的时候填不填充、描不描边，另给线宽、线型、不透明度；文字按渲染模式；别的
    /// 对象没有颜色可改。
    pub fn style(&mut self, id: ObjectId) -> Result<ObjectStyle> {
        self.doc.release_pages(KEPT_PAGES);
        let (page, z) = self.locate(id)?;
        let page_obj = self.doc.keep_page(page)?;
        let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
        let (filled, stroked) = colors::painted(&object);
        let (line_width, dash, opacity) = shape::path_appearance(&object);
        let blendable = blend::blendable(&object).is_ok();
        let style = ObjectStyle {
            fill: filled.then(|| object.fill_color()).flatten(),
            stroke: stroked.then(|| object.stroke_color()).flatten(),
            line_width,
            dash,
            opacity,
            blend_mode: None,
        };
        drop(page_obj);
        let blend_mode = if blendable {
            self.reading(page)?
                .and_then(|reading| reading.blends.get(z).copied())
        } else {
            None
        };
        Ok(ObjectStyle {
            blend_mode,
            ..style
        })
    }

    /// `ids` 里有用更新版本的软件做的组件时报 [`EditError::ComponentTooNew`]。找不到的对象不管，由后面照原来的
    /// 办法报。
    fn ensure_not_too_new(&mut self, ids: &[ObjectId]) -> Result<()> {
        self.doc.release_pages(KEPT_PAGES);
        for &id in ids {
            let Ok((page, z)) = self.locate(id) else {
                continue;
            };
            let page_obj = self.doc.keep_page(page)?;
            if page_obj
                .object(z)
                .is_some_and(|object| crate::component::too_new(&object))
            {
                return Err(EditError::ComponentTooNew);
            }
        }
        Ok(())
    }

    /// 组件现在的参数。
    pub fn component(&mut self, id: ObjectId) -> Result<ComponentSpec> {
        self.doc.release_pages(KEPT_PAGES);
        let (page, z) = self.locate(id)?;
        let page_obj = self.doc.keep_page(page)?;
        let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
        ComponentSpec::read(&object).ok_or(EditError::NotComponent(id))
    }

    /// 改组件参数：按新参数重新生成，放在原来放置的位置（锚点），编号不变。参数实际起作用的部分和现在一样时
    /// 什么也不做；组件被别的软件改过（[`ObjectSummary::modified`]）时例外，照样重新生成。
    pub fn update_component(&mut self, id: ObjectId, spec: &ComponentSpec) -> Result<Change> {
        self.update_component_at(id, spec, None)
    }

    /// 同 [`Self::update_component`]，`at`（PDF 用户空间）给了的话同时把锚点挪到那里，算一步。参数和现在一样、
    /// 锚点也不挪时什么也不做：版本号不变，不记历史。
    pub fn update_component_at(
        &mut self,
        id: ObjectId,
        spec: &ComponentSpec,
        at: Option<(f32, f32)>,
    ) -> Result<Change> {
        // 太新的组件先拦下：新版本的参数照这一版的规矩可能通不过检查，不该报成参数错误
        self.ensure_not_too_new(&[id])?;
        spec.validate().map_err(EditError::Component)?;
        if at.is_some_and(|(x, y)| !x.is_finite() || !y.is_finite()) {
            return Err(EditError::Argument("at 要是页面上的一个点".to_owned()));
        }
        self.doc.release_pages(KEPT_PAGES);
        self.ensure_unlocked(id)?;
        let (page, z) = self.locate(id)?;
        let same = {
            let page_obj = self.doc.keep_page(page)?;
            let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
            let current = ComponentSpec::read(&object).ok_or(EditError::NotComponent(id))?;
            current.same_effect(spec)
                && match at {
                    None => true,
                    Some((x, y)) => {
                        let (now_x, now_y) = Placement::of(&page_obj, &object, &current)?.anchor();
                        (now_x - x).abs() <= SAME_PLACE && (now_y - y).abs() <= SAME_PLACE
                    }
                }
        };
        // 参数、位置都没变：只有被别的软件改过的要照样重新生成
        if same && !self.is_modified(id)? {
            return Ok(self.unchanged());
        }
        if !self.created.contains(&id)
            && let Some(reason) = self.check_fidelity(page)?
        {
            return Err(EditError::PageNotEditable { page, reason });
        }
        self.ensure_rewrite_keeps_clips(&[id], &[], &[], text_clips::REBUILD_CLIPPED)?;
        let replacement = {
            let page_obj = self.doc.keep_page(page)?;
            let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
            let current = ComponentSpec::read(&object).ok_or(EditError::NotComponent(id))?;
            let mut placement = Placement::of(&page_obj, &object, &current)?;
            if let Some(at) = at {
                placement.move_to(at);
            }
            let made = placement.rebuild(&page_obj, spec, None)?;
            // 编组、名字和锁定带到新生成的对象上
            grouping::carry_marks(&object, &made.as_object(), &[MARK])?;
            made
        };
        let mut atoms = vec![Atom::Replace {
            id,
            spare: Some(replacement),
        }];
        if let Some(vars) = spec.serial_vars() {
            atoms.extend(self.follow_serial(page, Some(z), &vars)?);
        }
        let made: Vec<ObjectId> = atoms
            .iter()
            .flat_map(|atom| atom.changed_objects(true))
            .copied()
            .collect();
        let mut log = ChangeLog::default();
        self.apply_all(&mut atoms, &mut log)?;
        self.stamp(&made);
        let name = spec.kind.display_name();
        let label = if same {
            format!("重新生成{name}")
        } else {
            format!("改{name}参数")
        };
        self.record(label, atoms);
        Ok(log.finish(self.version))
    }

    /// 什么都没改：版本号不变、不记历史。
    fn unchanged(&self) -> Change {
        Change {
            version: self.version,
            pages: Vec::new(),
            pages_changed: false,
        }
    }

    /// 给字段起名字（`comp.setField`，套打方案 10.6）：去掉首尾空白，空的是去掉名字。只改标记内容，不重新
    /// 生成组件。名字和原来一样时什么也不做。
    pub fn set_field(&mut self, id: ObjectId, name: &str) -> Result<Change> {
        let name = name.trim();
        if name.chars().count() > FIELD_NAME_MAX_CHARS {
            return Err(EditError::Argument(format!(
                "字段名最多 {FIELD_NAME_MAX_CHARS} 个字"
            )));
        }
        if name.chars().any(char::is_control) {
            return Err(EditError::Argument(
                "字段名里不能有换行这类控制字符".to_owned(),
            ));
        }
        self.doc.release_pages(KEPT_PAGES);
        self.ensure_unlocked(id)?;
        let (page, z) = self.locate(id)?;
        let before = {
            let page_obj = self.doc.keep_page(page)?;
            let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
            ensure_field(&object, id)?;
            FieldMarks::read(&object).name
        };
        let after = (!name.is_empty()).then(|| name.to_owned());
        if before == after {
            return Ok(self.unchanged());
        }
        let atom = Atom::Mark {
            id,
            key: FIELD_NAME_MARK,
            before,
            after,
        };
        self.execute_marks("改字段名称", page, vec![atom])
    }

    /// 设置一页上字段的填写顺序（`comp.setTabOrder`）：`ids` 依次编成 1、2、3……，这一页上没有列出来的字段
    /// 去掉编号。只改标记内容。编号和原来一样时什么也不做。
    pub fn set_tab_order(&mut self, page: usize, ids: &[ObjectId]) -> Result<Change> {
        if ids.is_empty() || ids.len() > TAB_ORDER_MAX {
            return Err(EditError::Argument(format!(
                "一次要排 1–{TAB_ORDER_MAX} 个字段"
            )));
        }
        let mut wanted = BTreeMap::new();
        for (tab, &id) in (1_u32..).zip(ids) {
            if wanted.insert(id, tab).is_some() {
                return Err(EditError::Argument("同一个字段列了两次".to_owned()));
            }
        }
        self.doc.release_pages(KEPT_PAGES);
        for &id in ids {
            self.ensure_unlocked(id)?;
            if self.locate(id)?.0 != page {
                return Err(EditError::Argument(
                    "要排填写顺序的字段得在同一页上".to_owned(),
                ));
            }
        }
        let mut atoms = Vec::new();
        {
            let page_obj = self.doc.keep_page(page)?;
            let count = page_obj.object_count();
            let on_page = page_ids(&mut self.ids, &mut self.next_id, page, count);
            for (z, &id) in on_page.iter().enumerate() {
                let Some(object) = page_obj.object(z) else {
                    continue;
                };
                let tab = wanted.get(&id);
                // 列出来的必须是字段；没列出来的、不是字段的不管
                if let Err(error) = ensure_field(&object, id) {
                    if tab.is_some() {
                        return Err(error);
                    }
                    continue;
                }
                let before = FieldMarks::read(&object).tab;
                if before != tab.copied() {
                    atoms.push(Atom::Mark {
                        id,
                        key: TAB_MARK,
                        before: before.map(|tab| tab.to_string()),
                        after: tab.map(u32::to_string),
                    });
                }
            }
        }
        if atoms.is_empty() {
            return Ok(self.unchanged());
        }
        self.execute_marks("设置填写顺序", page, atoms)
    }

    /// 执行一组只改一页上组件标记内容的步骤：有原来就在文件里的对象时这一页要过保真校验（同改参数）。
    fn execute_marks(&mut self, label: &str, page: usize, mut atoms: Vec<Atom>) -> Result<Change> {
        let mut original = false;
        for atom in &atoms {
            for &id in atom.changed_objects(true) {
                self.ensure_unlocked(id)?;
                original |= !self.created.contains(&id);
            }
        }
        if original && let Some(reason) = self.check_fidelity(page)? {
            return Err(EditError::PageNotEditable { page, reason });
        }
        let mut log = ChangeLog::default();
        self.apply_all(&mut atoms, &mut log)?;
        self.record(label.to_owned(), atoms);
        Ok(log.finish(self.version))
    }

    pub fn undo(&mut self) -> Result<Change> {
        self.doc.release_pages(KEPT_PAGES);
        let mut command = self.undo.pop().ok_or(EditError::NothingToUndo)?;
        let mut log = ChangeLog::default();
        if let Err(err) = self.run(&mut command.atoms, false, &mut log) {
            // 撤到一半失败：已经撤回的几步重新做过了，这条记录仍然留在撤销栈里。
            self.undo.push(command);
            return Err(err);
        }
        self.redo.push(command);
        self.version += 1;
        Ok(log.finish(self.version))
    }

    pub fn redo(&mut self) -> Result<Change> {
        self.doc.release_pages(KEPT_PAGES);
        let mut command = self.redo.pop().ok_or(EditError::NothingToRedo)?;
        let mut log = ChangeLog::default();
        if let Err(err) = self.run(&mut command.atoms, true, &mut log) {
            self.redo.push(command);
            return Err(err);
        }
        self.undo.push(command);
        self.trim();
        self.version += 1;
        Ok(log.finish(self.version))
    }

    /// 执行一条命令：对 `ids` 里的每个对象各做一步，全部成功才记进撤销栈、版本号加 1。
    fn execute(
        &mut self,
        label: &'static str,
        ids: &[ObjectId],
        make: impl Fn(ObjectId) -> Atom,
    ) -> Result<Change> {
        let targets = self.targets(ids)?;
        self.commit(label, targets.into_iter().map(make).collect())
    }

    /// 命令要改的对象：去掉重复的，确认都在、都没锁定、所在的页都能改（只动了本次会话新加的对象的页不用校验）。
    fn targets(&mut self, ids: &[ObjectId]) -> Result<Vec<ObjectId>> {
        let mut targets: Vec<ObjectId> = Vec::with_capacity(ids.len());
        for id in ids {
            if !targets.contains(id) {
                targets.push(*id);
            }
        }
        if targets.is_empty() {
            return Err(EditError::NoTarget);
        }
        self.doc.release_pages(KEPT_PAGES);
        // 先确认对象都在、都没锁定、所在的页都能改，再动文档。只动了本次会话新加的对象的页不用校验。
        let mut pages: Vec<usize> = Vec::new();
        for id in &targets {
            let (page, _) = self.locate(*id)?;
            self.ensure_unlocked(*id)?;
            if !pages.contains(&page) && !self.created.contains(id) {
                pages.push(page);
            }
        }
        self.ensure_not_locked(&targets)?;
        for page in pages {
            if let Some(reason) = self.check_fidelity(page)? {
                return Err(EditError::PageNotEditable { page, reason });
            }
        }
        Ok(targets)
    }

    /// 依次做完这几步记成一步撤销，`label` 里的 `{n}` 换成步数。
    fn commit(&mut self, label: &str, atoms: Vec<Atom>) -> Result<Change> {
        self.commit_verified(label, atoms, |_| Ok(()))
    }

    /// 同 [`Self::commit`]，做完过一遍 `check`，不过就撤回。
    fn commit_verified(
        &mut self,
        label: &str,
        mut atoms: Vec<Atom>,
        check: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Change> {
        let mut log = ChangeLog::default();
        // 改色会让直接画在页面上的组件对不上校验值，原来对得上的改完跟着重记
        let restamp = self.restampable(&atoms);
        // 命令是原子的：有一步失败就把已经做了的几步撤回去。
        self.apply_all(&mut atoms, &mut log)?;
        if let Err(err) = check(self) {
            let _ = self.run(&mut atoms, false, &mut ChangeLog::default());
            return Err(err);
        }
        let label = label.replace("{n}", &atoms.len().to_string());
        self.restamp(&restamp, &mut atoms);
        self.record(label, atoms);
        Ok(log.finish(self.version))
    }

    /// 一条做成了的命令记进撤销栈：重做的那几步作废，版本号加 1。
    fn record(&mut self, label: String, atoms: Vec<Atom>) {
        self.redo.clear();
        self.undo.push(Command {
            label,
            at_ms: now_ms(),
            atoms,
        });
        self.trim();
        self.version += 1;
    }

    /// 撤销栈的样子（历史记录面板，《接口协议》6.8 `history.list`）。
    pub fn history(&self) -> History {
        let entry = |command: &Command| HistoryEntry {
            label: command.label.clone(),
            at_ms: command.at_ms,
        };
        History {
            entries: self
                .undo
                .iter()
                .map(entry)
                .chain(self.redo.iter().rev().map(entry))
                .collect(),
            applied: self.undo.len(),
        }
    }

    /// 撤销或重做到 [`History::entries`] 里只有前 `applied` 步生效（历史记录面板点了一条，
    /// 《接口协议》6.8 `history.jump`）。几步合成一个变化；版本号每一步都加 1，和逐步撤销一样。
    /// 中途有一步撤不回去就停在那里，返回已经走了的几步（一步也没走成时报错）。
    pub fn jump(&mut self, applied: usize) -> Result<Change> {
        let total = self.undo.len() + self.redo.len();
        if applied > total {
            return Err(EditError::NoHistoryStep { applied, total });
        }
        let mut merged = MergedChange::default();
        let mut moved = false;
        while self.undo.len() != applied {
            let step = if self.undo.len() > applied {
                self.undo()
            } else {
                self.redo()
            };
            match step {
                Ok(change) => {
                    merged.add(change);
                    moved = true;
                }
                Err(err) if !moved => return Err(err),
                Err(_) => break,
            }
        }
        Ok(merged.finish(self.version))
    }

    /// 锁定的对象（套打底图，[`crate::overlay`]）一样也改不了。改原有对象的每一步都在 [`Session::apply`]
    /// 里过这一关，哪个命令都漏不掉；会先报别的错（不是文字、不是组件……）的命令另外在开头查一次。
    fn ensure_unlocked(&self, id: ObjectId) -> Result<()> {
        let (page, z) = self.locate(id)?;
        let page_obj = self.doc.keep_page(page)?;
        if page_obj
            .object(z)
            .is_some_and(|object| is_backdrop(&object))
        {
            return Err(EditError::Locked);
        }
        Ok(())
    }

    /// 往内容流里写的步骤（转页面、裁剪、改页序不写）要那一页写得了（见 [`Session::write_block`]）。
    fn ensure_writable(&mut self, atom: &Atom) -> Result<()> {
        let page = match atom {
            Atom::Insert { slot, .. } => slot.0,
            _ => match atom.changed_objects(true).first() {
                Some(&id) => self.locate(id)?.0,
                None => return Ok(()),
            },
        };
        self.writable(page)
    }

    fn writable(&mut self, page: usize) -> Result<()> {
        match self.write_block(page)? {
            Some(reason) => Err(EditError::PageNotEditable { page, reason }),
            None => Ok(()),
        }
    }

    /// 正向（`forward` 为真）或反向执行一步，并把变化记进 `log`。
    fn apply(&mut self, atom: &mut Atom, forward: bool, log: &mut ChangeLog) -> Result<()> {
        for &id in atom.changed_objects(forward) {
            self.ensure_unlocked(id)?;
        }
        // 撤销不用查：做得了的那一步才记得下来
        if forward {
            self.ensure_writable(atom)?;
        }
        self.prepare_streams(atom, forward)?;
        // 对象换掉、改色、改了校验值：查过有没有被改过的结果作废
        if let Atom::Replace { id, .. }
        | Atom::Reshape { id, .. }
        | Atom::Fill { id, .. }
        | Atom::Mark { id, key: HASH, .. } = atom
        {
            self.checked.remove(id);
        }
        match atom {
            Atom::Transform {
                id,
                forward: matrix,
                inverse,
                before,
                clip,
            } => {
                let (page, z) = self.locate(*id)?;
                let clip = *clip;
                let step = if forward { *matrix } else { *inverse };
                let (was, now) = self.with_object(page, z, *id, |object| {
                    let was = object.bounds();
                    match *before {
                        Some(original) if !forward => {
                            object.set_matrix(original)?;
                            // 图像设回解析时的矩阵时 PDFium 不记“改过”，照样要重写这条内容流
                            object.mark_modified()?;
                        }
                        _ => {
                            if forward {
                                *before = object.matrix();
                            }
                            object.transform(step)?;
                        }
                    }
                    if clip {
                        object.transform_clip_path(step);
                    }
                    Ok((was, object.bounds()))
                })?;
                log.page(page).modified.push(*id);
                log.painted(page, was);
                log.painted(page, now);
            }
            Atom::SetMatrix { id, before, after } => {
                let (page, z) = self.locate(*id)?;
                let matrix = if forward { *after } else { *before };
                let (was, now) = self.with_object(page, z, *id, |object| {
                    let was = object.bounds();
                    object.set_matrix(matrix)?;
                    Ok((was, object.bounds()))
                })?;
                log.page(page).modified.push(*id);
                log.painted(page, was);
                log.painted(page, now);
            }
            Atom::Fill {
                id,
                before,
                after,
                keep_alpha,
            } => {
                let (page, z) = self.locate(*id)?;
                let bounds = if forward {
                    let (was, now, bounds) = self.with_object(page, z, *id, |object| {
                        let was = object.fill_color();
                        let mut now = *after;
                        if *keep_alpha && let Some(was) = was {
                            now.a = was.a;
                        }
                        object.set_fill_color(now)?;
                        Ok((was, now, object.bounds()))
                    })?;
                    if before.is_none() {
                        *before = was;
                    }
                    *after = now;
                    *keep_alpha = false;
                    bounds
                } else {
                    let color = before.ok_or(EditError::NoFill)?;
                    self.with_object(page, z, *id, |object| {
                        object.set_fill_color(color)?;
                        Ok(object.bounds())
                    })?
                };
                log.page(page).modified.push(*id);
                log.painted(page, bounds);
            }
            Atom::Opacity { id, before, after } => {
                let id = *id;
                let (page, z) = self.locate(id)?;
                let target = if forward {
                    *after
                } else {
                    before.ok_or(EditError::NoFill)?
                };
                let (was, bounds) = self.with_page(page, |page_obj| {
                    let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
                    let was = ImageInfo::read(&object).and_then(|image| image.opacity);
                    crate::image_component::set_opacity(page_obj.document(), &object, target)?;
                    Ok((was, object.bounds()))
                })?;
                if forward && before.is_none() {
                    *before = was;
                }
                log.page(page).modified.push(id);
                log.painted(page, bounds);
            }
            Atom::Delete { id, slot, object } => {
                if forward {
                    let (page, z) = self.locate(*id)?;
                    *object = Some(self.take_out(*id, page, z, log)?);
                    *slot = Some((page, z));
                } else {
                    let slot = slot.ok_or(EditError::NoObject(*id))?;
                    self.put_back(*id, slot, object, log)?;
                }
            }
            Atom::Insert { id, slot, object } => {
                if forward {
                    self.put_back(*id, *slot, object, log)?;
                } else {
                    let (page, z) = self.locate(*id)?;
                    *object = Some(self.take_out(*id, page, z, log)?);
                    *slot = (page, z);
                }
            }
            Atom::Replace { id, spare } => {
                let (page, z) = self.locate(*id)?;
                let incoming = spare.as_mut().ok_or(EditError::NoObject(*id))?;
                let (outgoing, was, now) = self.with_page(page, |page_obj| {
                    let was = page_obj.object(z).and_then(|o| o.bounds());
                    let mut outgoing = page_obj.detach_at(z)?;
                    if let Err(err) = page_obj.attach(incoming, z) {
                        let _ = page_obj.attach(&mut outgoing, z);
                        return Err(err.into());
                    }
                    let now = page_obj.object(z).and_then(|o| o.bounds());
                    Ok((outgoing, was, now))
                })?;
                *spare = Some(outgoing);
                log.page(page).modified.push(*id);
                log.painted(page, was);
                log.painted(page, now);
            }
            Atom::Reshape { id, spare } => {
                let (page, z) = self.locate(*id)?;
                let incoming = spare.as_mut().ok_or(EditError::NoObject(*id))?;
                let (outgoing, was, now) = self.with_page(page, |page_obj| {
                    let was = page_obj.object(z).and_then(|o| o.bounds());
                    // 原对象挪到 z + 1
                    page_obj.attach(incoming, z)?;
                    let outgoing = match page_obj.detach_at(z + 1) {
                        Ok(outgoing) => outgoing,
                        Err(err) => {
                            *incoming = page_obj.detach_at(z)?;
                            return Err(err.into());
                        }
                    };
                    let now = page_obj.object(z).and_then(|o| o.bounds());
                    Ok((outgoing, was, now))
                })?;
                *spare = Some(outgoing);
                log.page(page).modified.push(*id);
                log.painted(page, was);
                log.painted(page, now);
            }
            Atom::Mark {
                id,
                key,
                before,
                after,
            } => {
                let (page, z) = self.locate(*id)?;
                let value = if forward { after } else { before };
                let bounds = self.with_object(page, z, *id, |object| {
                    match value.as_deref() {
                        Some(value) => object.set_mark_string(&self.doc, MARK, key, value)?,
                        None => object.remove_mark_param(MARK, key)?,
                    }
                    // 只改了标记内容，也要让这条内容流重写
                    object.mark_modified()?;
                    Ok(object.bounds())
                })?;
                // 只换校验值画面不变，和它记在一步里的改色已经报过这个对象
                if *key != HASH {
                    log.page(page).modified.push(*id);
                    log.painted(page, bounds);
                }
            }
            Atom::Reorder {
                page,
                moved,
                before,
                after,
            } => {
                let target = if forward { &*after } else { &*before };
                let (page, moved, target) = (*page, moved.clone(), target.clone());
                self.arrange(page, &moved, &target, log)?;
            }
            Atom::Rotate {
                page,
                before,
                after,
            } => {
                let page = *page;
                let rotation = if forward { *after } else { *before };
                self.settle()?;
                self.doc.release_pages(KEPT_PAGES);
                self.doc.keep_page(page)?.set_rotation(rotation);
                log.page(page);
                log.painted(page, None);
                log.pages_changed = true;
            }
            Atom::Crop {
                page,
                before,
                after,
            } => {
                let page = *page;
                let rect = if forward { *after } else { *before };
                self.settle()?;
                self.doc.release_pages(KEPT_PAGES);
                self.doc.keep_page(page)?.set_crop_box(rect);
                log.page(page);
                log.painted(page, None);
                log.pages_changed = true;
            }
            Atom::Order { before, after } => {
                self.order = if forward {
                    after.clone()
                } else {
                    before.clone()
                };
                log.pages_changed = true;
            }
            Atom::Explode {
                form,
                children,
                held,
            } => self.apply_explode(*form, children, held, forward, log)?,
        }
        Ok(())
    }

    /// 把对象从页面上摘下来交给调用方，编号表跟着改。
    fn take_out(
        &mut self,
        id: ObjectId,
        page: usize,
        z: usize,
        log: &mut ChangeLog,
    ) -> Result<DetachedObject> {
        let (detached, was) = self.with_page(page, |page_obj| {
            let was = page_obj.object(z).and_then(|o| o.bounds());
            Ok((page_obj.detach_at(z)?, was))
        })?;
        if let Some(ids) = self.ids.get_mut(&page) {
            ids.remove(z);
        }
        log.page(page).removed.push(id);
        log.painted(page, was);
        Ok(detached)
    }

    /// 把对象插到 `(页, 层级)`。插进去以后 `object` 变成 `None`。
    fn put_back(
        &mut self,
        id: ObjectId,
        (page, z): (usize, usize),
        object: &mut Option<DetachedObject>,
        log: &mut ChangeLog,
    ) -> Result<()> {
        let detached = object.as_mut().ok_or(EditError::NoObject(id))?;
        let page_obj = self.doc.keep_page(page)?;
        page_obj.attach(detached, z)?;
        // 句柄已经归页面。生成内容流即使失败，撤销记录也不能再销毁它。
        *object = None;
        if let Some(ids) = self.ids.get_mut(&page) {
            ids.insert(z.min(ids.len()), id);
        }
        let now = page_obj.object(z).and_then(|o| o.bounds());
        self.generate(page, &page_obj)?;
        log.page(page).added.push(id);
        log.painted(page, now);
        Ok(())
    }

    /// 对象现在在哪一页、第几层。没列过对象的页上的对象还没有编号，自然也找不到。
    /// 这些对象在页内的层级序号，顺序和 `ids` 一致。分层渲染（方案 3.2）按序号告诉 PDFium 留哪些对象。
    /// 有对象不在这一页上，或者这一页的对象还没有列过，报 [`EditError::NoObject`]。
    pub fn z_indices(&self, page: usize, ids: &[ObjectId]) -> Result<Vec<usize>> {
        let on_page = self.ids.get(&page).map_or(&[][..], Vec::as_slice);
        ids.iter()
            .map(|id| {
                on_page
                    .iter()
                    .position(|known| known == id)
                    .ok_or(EditError::NoObject(*id))
            })
            .collect()
    }

    /// `ids` 里在这一页上的对象的页内层级序号，从小到大。别的页上的、对不上的（刚删掉、撤销掉）当没有，不报错：
    /// 打印预览、条码检查、打印跳过界面上隐藏着的对象时用它，隐藏是界面记的，可能比文档慢一步。
    ///
    /// 序号在另开的页面句柄（[`Document::load_page`]）上、在 [`Session::extract_pages`] 写出来的文件里都指同一个
    /// 对象：页面内容流改过就随手生成，重新解析出来的对象和一直开着的那一份一一对应。
    pub fn present_z_indices(&self, page: usize, ids: &BTreeSet<ObjectId>) -> Vec<usize> {
        let on_page = self.ids.get(&page).map_or(&[][..], Vec::as_slice);
        on_page
            .iter()
            .enumerate()
            .filter(|(_, id)| ids.contains(id))
            .map(|(z, _)| z)
            .collect()
    }

    /// 这一页上设为不打印的对象现在的层级（打印预览、打印检查照它跳过）。
    pub fn no_print_z_indices(&self, page: usize) -> Result<Vec<usize>> {
        let page_obj = self.doc.keep_page(page)?;
        Ok(page_metas(&page_obj)
            .iter()
            .enumerate()
            .filter(|(_, meta)| meta.no_print)
            .map(|(z, _)| z)
            .collect())
    }

    /// 对象在哪一页（PDFium 的页序号）、第几层。删掉的页上的对象当作不存在：撤销记录里碰到它们的步骤，
    /// 总是在那一页放回来之后才会重做或撤销。
    fn locate(&self, id: ObjectId) -> Result<(usize, usize)> {
        self.ids
            .iter()
            .filter(|(page, _)| self.order.contains(page))
            .find_map(|(page, ids)| ids.iter().position(|x| *x == id).map(|z| (*page, z)))
            .ok_or(EditError::NoObject(id))
    }

    /// 改的是一直开着的那一份页面。改完马上 `generate_content`：页面随时可能被关掉（超出 [`KEPT_PAGES`]），
    /// 关掉之前没写进内容流的改动就没了；保存、保真校验用的副本看的也是内容流。
    ///
    /// 在 [`Session::batch`] 里只记下这一页改过，批做完再生成一次：一页上几千个对象时，每挪一个对象就重新生成一遍内容流
    /// （同一行平移二十几个对象就是二十几遍）要几百毫秒。
    fn with_page<T>(&self, page: usize, f: impl FnOnce(&Page<'_>) -> Result<T>) -> Result<T> {
        let page_obj = self.doc.keep_page(page)?;
        let value = f(&page_obj)?;
        self.generate(page, &page_obj)?;
        Ok(value)
    }

    /// 内存里这一页现在的画面（主解析，编辑器里看到的就是它），参数同页面保真校验。
    fn render_live(&self, page: usize) -> Result<Bitmap> {
        let page_obj = self.doc.keep_page(page)?;
        Ok(page_obj.render(fidelity_render(&page_obj))?)
    }

    /// 这一页导出、存出来、重新读入后的画面（打开存盘的文件看到的样子），参数同页面保真校验。
    fn render_exported(&self, page: usize) -> Result<Bitmap> {
        let bytes = self.export_page(page)?;
        let reopened = Document::load_bytes(self.lib, bytes, None).map_err(EditError::Source)?;
        let page_obj = reopened.page(0)?;
        Ok(page_obj.render(fidelity_render(&page_obj))?)
    }

    /// 把这一页单独导成一份文档（只导这一页，不整份存），返回存出来的字节。
    fn export_page(&self, page: usize) -> Result<Vec<u8>> {
        let single = Document::create(self.lib)?;
        single.import_page(&self.doc, page)?;
        Ok(single.save_to_vec(SaveFlags::NO_INCREMENTAL)?)
    }

    /// 改过 `page_obj` 之后生成内容流；在批里就只记下。
    fn generate(&self, page: usize, page_obj: &Page<'_>) -> Result<()> {
        self.colors.touch(page);
        if let Some(pending) = self.pending.borrow_mut().as_mut() {
            pending.insert(page);
            return Ok(());
        }
        page_obj.generate_content()?;
        Ok(())
    }

    /// 成批做几步：里面每一步改完不马上生成内容流，整批做完（不管成败）每个改过的页生成一次。已经在批里就直接做。
    /// 批里要关页面（[`Document::release_pages`]）的步骤，关之前先 [`Self::settle`]，没写进内容流的改动才不会丢。
    fn batch<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.pending.borrow().is_some() {
            return f(self);
        }
        *self.pending.borrow_mut() = Some(BTreeSet::new());
        let result = f(self);
        let settled = self.settle();
        *self.pending.borrow_mut() = None;
        let value = result?;
        settled?;
        Ok(value)
    }

    /// 给批里改过、还没生成内容流的页生成内容流。有一页生成不出来，别的页照样生成，最后报第一个错。不在批里时什么也不做。
    fn settle(&self) -> Result<()> {
        let pages = match self.pending.borrow_mut().as_mut() {
            Some(pending) => std::mem::take(pending),
            None => return Ok(()),
        };
        let mut settled = Ok(());
        for page in pages {
            #[cfg(test)]
            if tests::FAIL_SETTLE.replace(false) {
                settled = Err(EditError::from(pdfium_sys::Error::PageObject));
                continue;
            }
            let generated = self
                .doc
                .keep_page(page)
                .and_then(|page_obj| page_obj.generate_content())
                .map_err(EditError::from);
            if settled.is_ok() {
                settled = generated;
            }
        }
        settled
    }

    fn with_object<T>(
        &self,
        page: usize,
        z: usize,
        id: ObjectId,
        f: impl FnOnce(&PageObject<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_page(page, |page_obj| {
            let object = page_obj.object(z).ok_or(EditError::NoObject(id))?;
            f(&object)
        })
    }

    fn trim(&mut self) {
        while self.undo.len() > self.limit {
            self.undo.remove(0);
        }
    }
}

/// 保真校验用的副本。`revealed` 只在文件里有默认隐藏的可选内容组时才有：同一份文件把 View 下的组
/// 都打开了。两份都要比：只比打开的那份，生成器把 `/OC` 标记写丢、隐藏的内容重写之后露出来，
/// 这种变化两边都看得见就比不出来；只比默认的那份，隐藏图层里被写坏的对象又看不见。
struct Scratch<'lib> {
    default: Document<'lib>,
    revealed: Option<Document<'lib>>,
}

/// 保真校验比对用的“原来的样子”（方案 2.3，见 [`Session::check_fidelity`]）：一份文件，和第一次校验时在它上面
/// 建的检查器、副本。打开的文件一份；从别的文件插入页面时那份文件也一份，插进来的页和它比。
struct Original<'lib> {
    /// 文件的字节。打开的文件不在这里记，用正在用的文档的（新建的文档没有）。
    bytes: Option<Arc<Vec<u8>>>,
    /// 文件里有几页。
    pages: usize,
    /// 流级检查器，第一次校验时按文件字节建：专门拦 PDFium 自己比不出来的两类情况（内容流没能完整解码；
    /// 内容流或页对象与别处共用，生成器就地改写会连带改坏别处）。
    stream_guard: Option<Option<StreamGuard>>,
    /// 副本，第一次校验时建：文件原来的样子，在它上面试着重写页面，不碰正在用的这份。`Err` 表示建不出来。
    scratch: Option<std::result::Result<Scratch<'lib>, ()>>,
    /// 隐藏图层打不开时的结论。有它就不再做对象和像素比对：比了也看不到那些图层。
    hidden_layers: Option<&'static str>,
}

impl<'lib> Original<'lib> {
    fn new(bytes: Option<Arc<Vec<u8>>>, pages: usize) -> Self {
        Self {
            bytes,
            pages,
            stream_guard: None,
            scratch: None,
            hidden_layers: None,
        }
    }

    /// 文件里第 `page` 页有没有解出来是乱码的内容流（见 [`crate::prepare::UNDECODED`]）。不是文件里的页（会话里
    /// 插的空白页）没有；读写层读不了这份文件时是 `None`。
    fn garbled(&mut self, page: usize, live: Option<&Document<'lib>>) -> Option<bool> {
        if page >= self.pages {
            return Some(false);
        }
        let bytes = self
            .bytes
            .clone()
            .or_else(|| live.and_then(Document::shared_bytes));
        let pages = self.pages;
        let guard = self
            .stream_guard
            .get_or_insert_with(|| StreamGuard::from_doc(bytes, pages))
            .as_ref()?;
        let info = guard.pages.get(page)?.as_ref()?;
        Some(crate::prepare::garbled(&guard.pdf, info))
    }

    /// 文件里第 `page` 页能不能修改原有对象（做法见 [`Session::check_fidelity`]）。`live` 是打开的那份文档：
    /// 文件字节用它的，新建的文档没有字节时把它现在的样子存一份出来比。
    fn verdict(
        &mut self,
        lib: &'lib Library,
        page: usize,
        password: Option<&str>,
        live: Option<&Document<'lib>>,
    ) -> Result<Option<&'static str>> {
        let bytes = self
            .bytes
            .clone()
            .or_else(|| live.and_then(Document::shared_bytes));
        let pages = self.pages;
        let guard_bytes = bytes.clone();
        let guard = self
            .stream_guard
            .get_or_insert_with(|| StreamGuard::from_doc(guard_bytes, pages));
        if let Some(reason) = guard.as_ref().and_then(|g| g.check_page(page)) {
            return Ok(Some(reason));
        }
        if self.scratch.is_none() {
            self.scratch = Some(self.open_scratch(lib, bytes.as_ref(), password, live));
        }
        if let Some(reason) = self.hidden_layers {
            return Ok(Some(reason));
        }
        Ok(match &self.scratch {
            Some(Ok(scratch)) => match roundtrip_verdict(&scratch.default, page)? {
                Some(reason) => Some(reason),
                None => match &scratch.revealed {
                    Some(revealed) => roundtrip_verdict(revealed, page)?,
                    None => None,
                },
            }
            .or_else(|| {
                // 上面已经在 `default` 上重写过这一页，这里接着比它写出来的操作符。
                let guard = self.stream_guard.as_ref().and_then(Option::as_ref);
                ops_verdict(lib, guard, &scratch.default, page)
            }),
            _ => Some("校验用的文档副本建不出来"),
        })
    }

    /// 建校验用的副本。有隐藏图层时另建一份打开了图层的；打不开就记结论，不再比对。
    fn open_scratch(
        &mut self,
        lib: &'lib Library,
        shared_bytes: Option<&Arc<Vec<u8>>>,
        password: Option<&str>,
        live: Option<&Document<'lib>>,
    ) -> std::result::Result<Scratch<'lib>, ()> {
        const LAYERS_UNOPENED: &str = "默认隐藏的可选内容图层打不开，没法比较重写前后的画面";
        let revealed = match shared_bytes.map(|bytes| reveal_view_layers(bytes)) {
            Some(Ok(Some(bytes))) => match Document::load_bytes(lib, bytes, password) {
                Ok(doc) => Some(doc),
                Err(_) => {
                    self.hidden_layers = Some(LAYERS_UNOPENED);
                    return Err(());
                }
            },
            Some(Err(_)) => {
                self.hidden_layers = Some(LAYERS_UNOPENED);
                return Err(());
            }
            Some(Ok(None)) | None => None,
        };
        let default = match live {
            // 打开的文件：把文件的数据再解析一遍。要校验的页还没有被改过（改之前必须先过校验），所以文件原来的
            // 样子就是它现在的样子；两份文档共用同一块数据，不复制，文件再大也只花解析的时间。新建的文档没有
            // 文件数据，只能把当前的样子存一份出来再读回去。
            Some(live) => live.reopen(lib, password).unwrap_or_else(|| {
                live.save_to_vec(SaveFlags::NO_INCREMENTAL)
                    .and_then(|bytes| Document::load_bytes(lib, bytes, password))
            }),
            // 插入页面的那份文件：它的字节留着
            None => match shared_bytes {
                Some(bytes) => Document::load_shared(lib, Arc::clone(bytes), password),
                None => return Err(()),
            },
        }
        .map_err(|_| ())?;
        Ok(Scratch { default, revealed })
    }
}

/// 流级保真检查：读原始 PDF 的页树与流字典，拦下“内容流解不开”与“内容流 / 页对象被多处共用”。
struct StreamGuard {
    pdf: PdfDocument,
    pages: Vec<Option<PageInfo>>,
    stream_uses: BTreeMap<u32, usize>,
    page_uses: BTreeMap<u32, usize>,
}

impl StreamGuard {
    fn from_doc(bytes: Option<Arc<Vec<u8>>>, expected_pages: usize) -> Option<Self> {
        let pdf = PdfDocument::load_shared(bytes?).ok()?;
        if pdf.encrypt.is_some() {
            return None;
        }
        let pages = walk_pages(&pdf);
        if pages.len() != expected_pages {
            return None;
        }
        let mut stream_uses: BTreeMap<u32, usize> = BTreeMap::new();
        let mut page_uses: BTreeMap<u32, usize> = BTreeMap::new();
        for info in pages.iter().flatten() {
            for number in info.contents.stream_numbers() {
                *stream_uses.entry(number).or_default() += 1;
            }
            if info.number != 0 {
                *page_uses.entry(info.number).or_default() += 1;
            }
        }
        Some(Self {
            pdf,
            pages,
            stream_uses,
            page_uses,
        })
    }

    fn check_page(&self, page: usize) -> Option<&'static str> {
        let info = self.pages.get(page)?.as_ref()?;
        for number in info.contents.stream_numbers() {
            if let Some(PdfObject::Stream(stream)) = self.pdf.object(number)
                && !self.pdf.decode_stream_checked(&stream).1
            {
                return Some("这一页的内容流没能完整解码");
            }
        }
        if info.number != 0 && self.page_uses.get(&info.number).copied().unwrap_or(0) > 1 {
            return Some("这一页与别的页共用同一个页对象");
        }
        for number in info.contents.stream_numbers() {
            if self.stream_uses.get(&number).copied().unwrap_or(0) > 1 {
                return Some("这一页的内容流与别处共用");
            }
            if let Some(PdfObject::Stream(stream)) = self.pdf.object(number)
                && stream_also_an_xobject(&self.pdf, &stream)
            {
                return Some("这一页的内容流同时被当作外部对象引用");
            }
        }
        None
    }
}

fn stream_also_an_xobject(pdf: &PdfDocument, stream: &PdfStreamRef) -> bool {
    stream.dict.get(b"Subtype").is_some()
        || matches!(
            pdf.resolve(stream.dict.get(b"Type")),
            Some(PdfObject::Name(ref name)) if name.as_slice() == b"XObject"
        )
}

/// 包围盒各边允许的偏差（pt）。生成器把坐标写成十进制小数再读回，会有很小的舍入误差。
const BOUNDS_TOLERANCE: f32 = 0.5;

/// 一个页面对象的种类和包围盒（比两份解析是不是同一页、改前改后位置对不对用）。
type Shape = (ObjectKind, Option<Rect>);

fn page_shape(page: &Page<'_>) -> Vec<Shape> {
    page.objects().map(|o| (o.kind(), o.bounds())).collect()
}

fn same_shape(a: &Shape, b: &Shape) -> bool {
    a.0 == b.0
        && match (&a.1, &b.1) {
            (None, None) => true,
            (Some(a), Some(b)) => [
                a.left - b.left,
                a.bottom - b.bottom,
                a.right - b.right,
                a.top - b.top,
            ]
            .iter()
            .all(|d| d.abs() <= BOUNDS_TOLERANCE),
            _ => false,
        }
}

/// 内存里的对象和按内容流重新解析出来的那一个，颜色一样吗。
///
/// Form 自己不画颜色，不比：刚置入的读不出颜色，重新解析出来的是图形状态里的默认黑色。图片只在两边都读得出
/// 颜色时比：重新解析出来的图片读不出颜色（蒙版除外），刚置入的印章、签名设不透明度时写过填充色。
fn same_paint(now: &PageObject<'_>, written: &PageObject<'_>) -> bool {
    match now.kind() {
        ObjectKind::Form => true,
        ObjectKind::Image if now.fill_color().is_none() || written.fill_color().is_none() => true,
        _ => {
            now.fill_color() == written.fill_color() && now.stroke_color() == written.stroke_color()
        }
    }
}

fn same_shapes(a: &[Shape], b: &[Shape]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_shape(x, y))
}

/// 保真校验渲染一页最多用多少像素。超过的大幅面页面降低比对的分辨率，而不是直接判为不能改。
const FIDELITY_MAX_PIXELS: f32 = 16_000_000.0;

/// 保真校验的渲染参数：2 倍分辨率（144 dpi），和往返测试用的一样（方案 13.2）；页面太大时降低倍率。
fn fidelity_render(page: &Page<'_>) -> RenderOptions {
    let area = (page.width() * page.height()).max(1.0);
    RenderOptions {
        scale: (FIDELITY_MAX_PIXELS / area).sqrt().min(2.0),
        ..RenderOptions::default()
    }
}

/// 在副本上重写一页的内容流，比较前后的对象和画面。`None` 表示没有变化。
fn roundtrip_verdict(scratch: &Document<'_>, page: usize) -> Result<Option<&'static str>> {
    const UNRENDERABLE: &str = "页面渲染不出来，没法比较重写前后的画面";
    let (before, picture_before) = {
        let page_obj = scratch.page(page)?;
        let shape = page_shape(&page_obj);
        let Ok(picture) = page_obj.render(fidelity_render(&page_obj)) else {
            return Ok(Some(UNRENDERABLE));
        };
        // 内容流重新生成不出来的页，当然也不能改。
        let regenerated = page_obj
            .objects()
            .try_for_each(|object| object.mark_modified())
            .and_then(|()| page_obj.generate_content());
        if regenerated.is_err() {
            return Ok(Some("这一页的内容流重新生成不出来"));
        }
        (shape, picture)
    };
    let rewritten = scratch.page(page)?;
    let after = page_shape(&rewritten);
    if before.len() != after.len() {
        return Ok(Some("重新生成内容流后对象的个数变了"));
    }
    for ((kind_a, bounds_a), (kind_b, bounds_b)) in before.iter().zip(&after) {
        if kind_a != kind_b {
            return Ok(Some("重新生成内容流后对象的种类变了"));
        }
        let same = match (bounds_a, bounds_b) {
            (None, None) => true,
            (Some(a), Some(b)) => [
                a.left - b.left,
                a.bottom - b.bottom,
                a.right - b.right,
                a.top - b.top,
            ]
            .iter()
            .all(|d| d.abs() <= BOUNDS_TOLERANCE),
            _ => false,
        };
        if !same {
            return Ok(Some("重新生成内容流后对象的位置变了"));
        }
    }
    // 对象一个没少、位置也没动，画面仍然可能变：生成器把 CMYK、专色这些颜色写丢了，对象就变黑。
    // 判定规则和往返测试相同（方案 2.3、13.2）。
    let Ok(picture_after) = rewritten.render(fidelity_render(&rewritten)) else {
        return Ok(Some(UNRENDERABLE));
    };
    let thresholds = Thresholds::default();
    if !compare(&picture_before, &picture_after, &thresholds).passes(&thresholds) {
        return Ok(Some("重新生成内容流后页面的画面变了"));
    }
    Ok(None)
}

/// 操作符级比对（方案 2.3）：PDFium 把灰度、CMYK、专色换算成画面相同的 RGB，或者丢了叠印、软蒙版、
/// 字距这些参数时，对象和像素往往都一样，只有内容流里的操作符变了。把原文件的这一页和副本里重写过的
/// 这一页各用自研的解释器读一遍（对象下标和 PDFium 的一一对应），逐个对象比颜色空间、图形状态参数和
/// 文字状态（[`magpdf_content::map::ops`]，口径同每晚往返测试的 `ops_diff.py`）。
///
/// 没有原始字节可读（新建的文档、加密文件）时不比；原页上没有可丢的东西时（没有文字，画的颜色都是
/// DeviceRGB，图形状态参数都是默认值）也不比，省掉存一份副本。解释器读不下去、两边对象个数对不上的，
/// 按比不了处理，不能改。
fn ops_verdict(
    lib: &Library,
    guard: Option<&StreamGuard>,
    scratch: &Document<'_>,
    page: usize,
) -> Option<&'static str> {
    const UNCOMPARABLE: &str = "重新生成内容流后没法逐个对象做操作符级比对";
    let guard = guard?;
    let info = guard.pages.get(page)?.as_ref()?;
    let before = map_page(&guard.pdf, info);
    let lossy = before.objects.iter().any(|object| {
        let (fill, stroke) = object.painted_spaces();
        let mut params = object.params.clone();
        params.font.clear();
        object.kind == magpdf_content::map::ObjKind::Text
            || params != OpParams::default()
            || [fill, stroke]
                .into_iter()
                .flatten()
                .any(|space| space != "DeviceRGB")
    });
    if before.blocked.is_none() && !lossy {
        return None;
    }
    if before.blocked.is_some() {
        return Some(UNCOMPARABLE);
    }
    // 只把这一页复制到一份空文档里再存：存整份副本的话，副本里重写过的页越来越多，越存越慢。
    let saved = Document::create(lib).and_then(|single| {
        single.import_page(scratch, page)?;
        single.save_to_vec(SaveFlags::NO_INCREMENTAL)
    });
    let Ok(saved) = saved else {
        return Some(UNCOMPARABLE);
    };
    let Ok(pdf) = PdfDocument::load(saved) else {
        return Some(UNCOMPARABLE);
    };
    let Some(Some(info)) = walk_pages(&pdf).into_iter().next() else {
        return Some(UNCOMPARABLE);
    };
    let Some(diff) = compare_pages(&before, &map_page(&pdf, &info)) else {
        return Some(UNCOMPARABLE);
    };
    if diff.color > 0 {
        Some("重新生成内容流后对象的颜色空间变了")
    } else if diff.gs > 0 {
        Some("重新生成内容流后对象的图形状态参数变了")
    } else if diff.text > 0 {
        Some("重新生成内容流后文字的状态变了")
    } else if diff.clip > 0 {
        Some("重新生成内容流后对象的剪切变了")
    } else {
        None
    }
}

/// 列对象摘要要的页面信息。
struct PageView {
    page: usize,
    /// 页面的可见区域（PDF 用户空间），用来认出铺满页面的底块。
    page_box: Option<Rect>,
    /// PDF 用户空间到显示坐标的矩阵。
    display: Option<Matrix>,
}

impl PageView {
    fn of(page: usize, page_obj: &Page<'_>) -> Self {
        let page_box = page_obj.bounding_box();
        let geometry = PageGeometry {
            index: page,
            width: page_obj.width(),
            height: page_obj.height(),
            rotation: page_obj.rotation(),
            bounds: page_box,
        };
        Self {
            page,
            page_box,
            display: geometry.display_matrix(),
        }
    }
}

/// 一个对象身上记的东西，和看它所在组的名字、锁定要用的整页编组表。
#[derive(Clone, Copy)]
struct Labels<'a> {
    meta: &'a Meta,
    groups: &'a Groups<'a>,
    /// 这一页解内容流认出来的图层名（用不着解时是 `None`）。
    layers: Option<&'a [Option<String>]>,
}

fn summary(
    id: ObjectId,
    z: usize,
    object: &PageObject<'_>,
    view: &PageView,
    added: bool,
    clips: &mut ClipBoxes,
    labels: Labels<'_>,
) -> ObjectSummary {
    let Labels {
        meta,
        groups,
        layers,
    } = labels;
    let ocr_text = meta.is_ocr_text();
    let backdrop = meta.is_backdrop();
    // 身上没有对应标记的对象不用一层层找
    let component = meta
        .component
        .then(|| ComponentSpec::read(object))
        .flatten();
    let substituted = component.as_ref().and_then(|_| Substitution::read(object));
    let boxed = component
        .as_ref()
        .filter(|spec| spec.kind == ComponentKind::Text)
        .and_then(|_| BoxMarks::read(object));
    let too_new = component.is_some() && crate::component::too_new(object);
    let matrix = object.matrix();
    let tilted = component
        .as_ref()
        .is_some_and(|spec| spec.kind.is_barcode())
        && matrix.is_some_and(transforms::tilted);
    let drawn = meta.drawn.then(|| shape::drawn_box(object)).flatten();
    let (full, cropped) = match (boxed, drawn) {
        (Some(marks), _) => (matrix.map(|matrix| box_bounds(marks, matrix)), false),
        (None, Some((bounds, _))) => (Some(bounds), false),
        (None, None) => image_edit::shown_bounds(object),
    };
    // 剪切过的包围盒是看得见的那一块；画的图形按墨迹（含描边）算
    let ink = match (boxed, drawn) {
        (None, Some(_)) => object.bounds(),
        _ => full,
    };
    let (part, clipped, hidden) = set_clip::visible_part(object, ink, clips);
    let shows_part = clipped && !hidden;
    let bounds = if shows_part { part } else { full };
    let pickable =
        !ocr_text && !backdrop && !hidden && !skipped_when_picking(object, bounds, view.page_box);
    let text_box = boxed.map(|marks| BoxState {
        size: marks.size,
        overflow: marks.overflow,
        scale: view
            .display
            .zip(matrix)
            .and_then(|(display, matrix)| upright_scale(display, matrix)),
    });
    let field = component
        .as_ref()
        .filter(|spec| spec.kind.is_field())
        .map(|_| FieldMarks::read(object))
        .filter(|field| !field.is_empty());
    ObjectSummary {
        id,
        page: view.page,
        z,
        kind: object.kind(),
        bounds,
        pickable,
        component,
        substituted,
        image: meta.image.then(|| ImageInfo::read(object)).flatten(),
        added,
        ocr_text,
        backdrop,
        no_print: meta.no_print,
        text_box,
        field,
        cropped,
        clipped,
        outset: drawn
            .map(|(_, outset)| outset)
            .filter(|&outset| outset > 0.0 && !shows_part),
        name: meta.name.clone(),
        groups: groups.info(meta),
        locked: groups.locks(meta),
        tilted,
        modified: false,
        too_new,
        layer: layers::name_of(meta, z, layers),
    }
}

/// 点选用的包围盒：有框的文本是框（不是字的墨迹），裁过的图是露出来那一块，别的是对象的包围盒（画的图形含描边，
/// 和摘要里的不一样，粗线的边上也点得中）。剪切过的只算看得见的那一块。
fn object_bounds(object: &PageObject<'_>, clips: &mut ClipBoxes) -> Option<Rect> {
    let full = match BoxMarks::read(object) {
        Some(marks) => object.matrix().map(|matrix| box_bounds(marks, matrix)),
        None => image_edit::shown_bounds(object).0,
    };
    set_clip::visible_part(object, full, clips).0
}

/// 有框文本的框在页面上的包围盒（转过时是四个角的外接矩形）。
fn box_bounds(marks: BoxMarks, matrix: Matrix) -> Rect {
    let (left, right) = (marks.left, marks.left + marks.width);
    let (bottom, top) = (marks.top - marks.height, marks.top);
    let corners = [(left, bottom), (right, bottom), (right, top), (left, top)]
        .map(|(x, y)| matrix.apply(x, y));
    corners.iter().fold(
        Rect {
            left: f32::MAX,
            bottom: f32::MAX,
            right: f32::MIN,
            top: f32::MIN,
        },
        |all, &(x, y)| Rect {
            left: all.left.min(x),
            bottom: all.bottom.min(y),
            right: all.right.max(x),
            top: all.top.max(y),
        },
    )
}

/// 对象在页面上显示出来没转过、没翻转、两个方向缩放一样时的缩放倍数。`display` 是页面的显示矩阵（旋转只有
/// 90° 的整数倍，不缩放）。
fn upright_scale(display: Matrix, object: Matrix) -> Option<f32> {
    // 对象自己的 x、y 方向显示出来是什么；显示坐标的 y 向下
    let a = display.a * object.a + display.c * object.b;
    let b = display.b * object.a + display.d * object.b;
    let c = display.a * object.c + display.c * object.d;
    let d = display.b * object.c + display.d * object.d;
    // 存盘再读回来的矩阵有一点小数位上的误差
    const SLACK: f32 = 1e-3;
    let slack = SLACK * a;
    let upright = a > 0.0 && b.abs() <= slack && c.abs() <= slack && (a + d).abs() <= slack;
    upright.then(|| (a * 10_000.0).round() / 10_000.0)
}

/// 这个对象是不是字段组件（套打）。不是组件、序号和文字章都不行。
fn ensure_field(object: &PageObject<'_>, id: ObjectId) -> Result<()> {
    let spec = ComponentSpec::read(object).ok_or(EditError::NotComponent(id))?;
    if !spec.kind.is_field() {
        return Err(EditError::Argument(format!(
            "{}不是字段",
            spec.kind.display_name().trim()
        )));
    }
    Ok(())
}

/// 点选、框选要跳过的对象：不可见文字、完全透明、铺满页面的白底（方案 4.3）。
/// 对象的包围盒和页面的可见区域都在 PDF 用户空间里，所以页面旋转、可见区域不从原点开始都不影响判断。
fn skipped_when_picking(
    object: &PageObject<'_>,
    bounds: Option<Rect>,
    page_box: Option<Rect>,
) -> bool {
    if object
        .text_render_mode()
        .is_some_and(pdfium_sys::TextRenderMode::is_invisible)
    {
        return true;
    }
    let fill = object.fill_color();
    let stroke = object.stroke_color();
    let fill_clear = fill.is_none_or(|c| c.a == 0);
    let stroke_clear = stroke.is_none_or(|c| c.a == 0);
    if fill_clear && stroke_clear && (fill.is_some() || stroke.is_some()) {
        return true;
    }
    if let (Some(bounds), Some(page_box), Some(color)) = (bounds, page_box, fill) {
        let covers = bounds.left <= page_box.left + 1.0
            && bounds.bottom <= page_box.bottom + 1.0
            && bounds.right >= page_box.right - 1.0
            && bounds.top >= page_box.top - 1.0;
        if covers && color.r == 255 && color.g == 255 && color.b == 255 && color.a == 255 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod clip_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pdfium_sys::{Library, Matrix, PageObject, Rect, Rgba};

    use super::{EditError, HitMode, ObjectId, ObjectStyle, Session, ZOrder, font_error};
    use crate::component::{ComponentKind, ComponentSpec};

    thread_local! {
        /// 让下一次成批生成内容流（[`Session::settle`]）失败一次：正常不会失败，要靠它测失败时有没有整批退回去。
        pub(super) static FAIL_SETTLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    const DARK: Rgba = Rgba {
        r: 10,
        g: 20,
        b: 30,
        a: 255,
    };

    /// 一页 200×100，上面一个 40×20 的深色矩形，左下角在 (10, 10)。
    fn with_session(f: impl FnOnce(&mut Session<'_>)) {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let mut session = Session::create(&lib).expect("空文档");
        session.add_blank_page(200.0, 100.0).expect("空白页");
        add_rect(&session, 10.0, 10.0, 40.0, 20.0, DARK);
        f(&mut session);
    }

    fn add_rect(session: &Session<'_>, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        let page = session.doc.page(0).expect("页");
        let path = PageObject::new_path(x, y).expect("路径");
        path.line_to(x + w, y).unwrap();
        path.line_to(x + w, y + h).unwrap();
        path.line_to(x, y + h).unwrap();
        path.close_path().unwrap();
        path.set_fill_color(color).unwrap();
        path.set_path_fill(true, false).unwrap();
        let index = page.object_count();
        page.insert_object_at(path, index).unwrap();
        page.generate_content().unwrap();
    }

    fn left_of(session: &mut Session<'_>, id: ObjectId) -> f32 {
        let object = session
            .objects(0)
            .unwrap()
            .into_iter()
            .find(|o| o.id == id)
            .expect("对象还在");
        object.bounds.unwrap().left
    }

    fn fill_of(session: &Session<'_>, z: usize) -> Rgba {
        let page = session.doc.page(0).unwrap();
        page.object(z).unwrap().fill_color().unwrap()
    }

    /// 旋转页面：宽高对调、`pages_changed`、对象原样；撤销、重做；转整圈什么也不做。
    /// 选字体选不了：不许嵌入和别的原因分成两个错误（接口的 4002 和 4003），说法是写给用户看的。
    /// 这台机器上不一定装着许可禁止嵌入的字体，所以直接拿伪造的原因测这段判断。
    #[test]
    fn font_problems_become_the_two_font_errors() {
        use magpdf_text::fontmatch::FontProblem;

        match font_error(FontProblem::NotEmbeddable {
            family: "某某体".to_owned(),
        }) {
            EditError::FontNotEmbeddable(text) => {
                assert_eq!(text, "“某某体”这款字体的许可不允许嵌入，换一款");
            }
            other => panic!("{other:?}"),
        }
        match font_error(FontProblem::NotFound {
            family: "某某体".to_owned(),
        }) {
            EditError::FontUnusable(text) => assert_eq!(text, "系统里没有“某某体”这款字体"),
            other => panic!("{other:?}"),
        }
        match font_error(FontProblem::NoStyle {
            family: "宋体".to_owned(),
            style: "斜体",
            bold: false,
            italic: true,
        }) {
            EditError::FontUnusable(text) => assert_eq!(text, "宋体 没有斜体"),
            other => panic!("{other:?}"),
        }
    }

    /// 几步都做完了、内容流却生成不出来：整批退回去，不留下没有撤销记录的改动；撤销、重做也一样，记录还在原来的栈里。
    #[test]
    fn a_batch_that_cannot_be_written_is_rolled_back() {
        with_session(|session| {
            add_rect(session, 100.0, 10.0, 40.0, 20.0, DARK);
            let ids: Vec<ObjectId> = session.objects(0).unwrap().iter().map(|o| o.id).collect();
            assert_eq!(ids.len(), 2);
            let lefts = |session: &mut Session<'_>| {
                [left_of(session, ids[0]), left_of(session, ids[1])].map(f32::round)
            };
            let right = Matrix {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                e: 5.0,
                f: 0.0,
            };
            assert_eq!(lefts(session), [10.0, 100.0]);

            FAIL_SETTLE.set(true);
            session.transform(&ids, right).unwrap_err();
            assert_eq!(lefts(session), [10.0, 100.0], "退回去了");
            assert!(!session.can_undo(), "没做成的不进撤销记录");

            session.transform(&ids, right).unwrap();
            assert_eq!(lefts(session), [15.0, 105.0]);

            FAIL_SETTLE.set(true);
            session.undo().unwrap_err();
            assert_eq!(lefts(session), [15.0, 105.0], "没撤成，还是改过的样子");
            session.undo().unwrap();
            assert_eq!(lefts(session), [10.0, 100.0]);

            FAIL_SETTLE.set(true);
            session.redo().unwrap_err();
            assert_eq!(lefts(session), [10.0, 100.0], "没重做成");
            session.redo().unwrap();
            assert_eq!(lefts(session), [15.0, 105.0]);
        });
    }

    /// 一批里先改对象、再做会关页面的步骤（旋转很多页）：关页面之前先写进内容流，改动不丢。
    #[test]
    fn edits_survive_pages_being_closed_in_the_same_batch() {
        with_session(|session| {
            let id = session.objects(0).unwrap()[0].id;
            let pages = super::KEPT_PAGES * 2;
            for _ in 0..pages {
                session.add_blank_page(200.0, 100.0).unwrap();
            }
            let shift = |e: f32| Matrix {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                e,
                f: 0.0,
            };
            let mut atoms = vec![super::Atom::Transform {
                id,
                forward: shift(30.0),
                inverse: shift(-30.0),
                before: None,
                clip: true,
            }];
            atoms.extend((1..=pages).map(|page| super::Atom::Rotate {
                page,
                before: 0,
                after: 1,
            }));
            let mut log = super::ChangeLog::default();
            session.run(&mut atoms, true, &mut log).unwrap();
            assert!(
                !session.doc.kept_pages().contains(&0),
                "第 0 页中途关掉了，才测得到"
            );
            assert_eq!(left_of(session, id).round(), 40.0);
        });
    }

    #[test]
    fn pages_rotate_and_undo() {
        with_session(|session| {
            let id = session.objects(0).unwrap()[0].id;
            let bounds = session.objects(0).unwrap()[0].bounds;
            let size = |session: &Session<'_>| {
                let page = session.doc.page(0).unwrap();
                (page.width().round(), page.height().round(), page.rotation())
            };
            assert_eq!(size(session), (200.0, 100.0, 0));

            let change = session.rotate_pages(&[0, 0], 1).unwrap();
            assert!(change.pages_changed);
            assert_eq!(change.version, 1);
            assert_eq!(change.pages.len(), 1);
            assert_eq!(change.pages[0].area, None, "整页重画");
            assert_eq!(size(session), (100.0, 200.0, 1));
            // 对象在 PDF 用户空间里没动
            assert_eq!(session.objects(0).unwrap()[0].id, id);
            assert_eq!(session.objects(0).unwrap()[0].bounds, bounds);
            assert_eq!(
                session.history().entries.last().unwrap().label,
                "旋转第 1 页"
            );

            session.rotate_pages(&[0], -3).unwrap();
            assert_eq!(size(session), (200.0, 100.0, 2));
            assert!(session.undo().unwrap().pages_changed);
            assert_eq!(size(session), (100.0, 200.0, 1));
            session.undo().unwrap();
            assert_eq!(size(session), (200.0, 100.0, 0));
            session.redo().unwrap();
            assert_eq!(size(session), (100.0, 200.0, 1));

            let version = session.version();
            let nothing = session.rotate_pages(&[0], 4).unwrap();
            assert!(nothing.pages.is_empty() && !nothing.pages_changed);
            assert_eq!(session.version(), version);
        });
    }

    /// 裁剪页面：显示尺寸跟着可见区域变、`pages_changed`、对象在用户空间里没动；超出 MediaBox 的部分去掉；
    /// 撤销、重做；取消裁剪回到整个 MediaBox；和现在一样什么也不做；太小的报错。
    #[test]
    fn pages_are_cropped_and_restored() {
        with_session(|session| {
            let bounds = session.objects(0).unwrap()[0].bounds;
            let shown = |session: &Session<'_>| {
                let page = session.doc.page(0).unwrap();
                let b = page.bounding_box().unwrap();
                (
                    page.width().round(),
                    page.height().round(),
                    [b.left, b.bottom, b.right, b.top].map(f32::round),
                )
            };
            assert_eq!(shown(session), (200.0, 100.0, [0.0, 0.0, 200.0, 100.0]));
            let rect = |left, bottom, right, top| Rect {
                left,
                bottom,
                right,
                top,
            };

            // 角点写反了也行；右边超出 MediaBox 的部分去掉
            let change = session
                .crop_pages(&[0, 0], Some(rect(250.0, 80.0, 5.0, 20.0)))
                .unwrap();
            assert!(change.pages_changed);
            assert_eq!(change.version, 1);
            assert_eq!(change.pages.len(), 1);
            assert_eq!(change.pages[0].area, None, "整页重画");
            assert_eq!(shown(session), (195.0, 60.0, [5.0, 20.0, 200.0, 80.0]));
            assert_eq!(session.objects(0).unwrap()[0].bounds, bounds);
            assert_eq!(
                session.history().entries.last().unwrap().label,
                "裁剪第 1 页"
            );

            // 转过的页：显示尺寸是转过之后的
            session.rotate_pages(&[0], 1).unwrap();
            assert_eq!(shown(session).0, 60.0);
            session.undo().unwrap();

            session.undo().unwrap();
            assert_eq!(shown(session), (200.0, 100.0, [0.0, 0.0, 200.0, 100.0]));
            session.redo().unwrap();
            assert_eq!(shown(session).2, [5.0, 20.0, 200.0, 80.0]);

            let version = session.version();
            let nothing = session
                .crop_pages(&[0], Some(rect(5.0, 20.0, 200.0, 80.0)))
                .unwrap();
            assert!(nothing.pages.is_empty() && !nothing.pages_changed);
            assert_eq!(session.version(), version);

            assert!(matches!(
                session.crop_pages(&[0], Some(rect(10.0, 10.0, 12.0, 90.0))),
                Err(EditError::Pages(_))
            ));
            assert!(matches!(
                session.crop_pages(&[0], Some(rect(300.0, 0.0, 400.0, 100.0))),
                Err(EditError::Pages(_))
            ));
            assert_eq!(session.version(), version);

            session.crop_pages(&[0], None).unwrap();
            assert_eq!(shown(session), (200.0, 100.0, [0.0, 0.0, 200.0, 100.0]));
            assert_eq!(
                session.history().entries.last().unwrap().label,
                "取消裁剪第 1 页"
            );
            let nothing = session.crop_pages(&[0], None).unwrap();
            assert!(!nothing.pages_changed);
        });
    }

    /// 删页：页序里拿掉，PDFium 的页还在；删掉的页上的对象改不了；撤销放回原处；不能删掉全部页面。
    #[test]
    fn pages_are_deleted_and_restored() {
        with_session(|session| {
            session.add_blank_page(100.0, 50.0).unwrap();
            session.add_blank_page(120.0, 60.0).unwrap();
            let id = session.objects(0).unwrap()[0].id;
            assert_eq!(session.pages(), &[0, 1, 2]);
            assert!(!session.pages_reordered());

            let change = session.delete_pages(&[0, 2]).unwrap();
            assert!(change.pages_changed);
            assert!(change.pages.is_empty(), "页面上的内容没变");
            assert_eq!(change.version, 1);
            assert_eq!(session.pages(), &[1]);
            assert_eq!(session.page_count(), 1);
            assert!(!session.has_page(0) && session.has_page(1));
            assert!(session.pages_reordered());
            assert_eq!(session.document().page_count(), 3, "PDFium 的页还在");
            assert_eq!(session.history().entries.last().unwrap().label, "删除 2 页");
            assert!(matches!(
                session.transform(&[id], Matrix::translation(5.0, 0.0)),
                Err(EditError::NoObject(_))
            ));
            assert!(matches!(
                session.delete_pages(&[1]),
                Err(EditError::Pages(_))
            ));
            assert_eq!(session.version(), 1, "删不成不算一步");

            assert!(session.undo().unwrap().pages_changed);
            assert_eq!(session.pages(), &[0, 1, 2]);
            session
                .transform(&[id], Matrix::translation(5.0, 0.0))
                .unwrap();
            session.delete_pages(&[1]).unwrap();
            assert_eq!(
                session.history().entries.last().unwrap().label,
                "删除第 2 页"
            );
            session.undo().unwrap();
            session.undo().unwrap();
            session.redo().unwrap();
            session.redo().unwrap();
            assert_eq!(session.pages(), &[0, 2]);
        });
    }

    /// 插入空白页：加在 PDFium 文档的最后、排在第 `at` 页；能改，不用校验；撤销拿掉、重做放回；位置、尺寸不对拒绝。
    #[test]
    fn blank_pages_are_inserted_and_taken_out() {
        with_session(|session| {
            // 一开始有一页
            session.add_blank_page(100.0, 50.0).unwrap();
            let change = session.insert_blank_page(1, 300.0, 200.0).unwrap();
            assert!(change.pages_changed && change.pages.is_empty());
            assert_eq!(session.pages(), &[0, 2, 1]);
            assert_eq!(session.document().page_size(2).unwrap(), (300.0, 200.0));
            assert_eq!(session.known_fidelity(2), Some(None));
            assert_eq!(session.check_fidelity(2).unwrap(), None);
            assert_eq!(
                session.history().entries.last().unwrap().label,
                "插入空白页"
            );
            session.insert_blank_page(3, 300.0, 200.0).unwrap();
            assert_eq!(session.pages(), &[0, 2, 1, 3]);
            for (at, width) in [(5, 300.0), (0, 2.0), (0, 20_000.0)] {
                assert!(matches!(
                    session.insert_blank_page(at, width, 200.0),
                    Err(EditError::Pages(_))
                ));
            }
            session.undo().unwrap();
            session.undo().unwrap();
            assert_eq!(session.pages(), &[0, 1]);
            assert!(!session.has_page(2));
            assert_eq!(session.document().page_count(), 4, "PDFium 的页还在");
            session.redo().unwrap();
            assert_eq!(session.pages(), &[0, 2, 1]);
        });
    }

    /// 从别的文件插入页面：复制进来排在第 `at` 页；保真校验和那份文件原来的样子比（流级检查用它的字节）；
    /// 页号不对、文件打不开拒绝；撤销拿掉。
    #[test]
    fn pages_from_another_file_are_checked_against_it() {
        let editable = single_page_pdf(
            b"1 0 0 rg 10 10 40 20 re f 0 0 1 RG 2 w 60 10 40 20 re S",
            "<< >>",
            &[],
        );
        // 第一页的内容流解出来是乱码；第二页只是写了 /Crypt（PDFium 跳过它，读到的是正常内容）
        let payload = "unrecognized compressed payload";
        let content = "0 0 200 100 re f";
        let undecodable = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_vec(),
            format!(
                "<< /Filter /BrotliDecode /Length {} >>\nstream\n{payload}\nendstream",
                payload.len()
            )
            .into_bytes(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 6 0 R >>".to_vec(),
            format!(
                "<< /Filter /Crypt /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            )
            .into_bytes(),
        ]);
        with_session(|session| {
            // 一开始有一页
            session
                .insert_document_pages(0, Arc::new(editable), None)
                .unwrap();
            assert_eq!(session.pages(), &[1, 0]);
            assert_eq!(session.history().entries.last().unwrap().label, "插入 1 页");
            assert_eq!(session.check_fidelity(1).unwrap(), None);
            let objects = session.objects(1).unwrap();
            assert_eq!(objects.len(), 2);
            session
                .transform(&[objects[0].id], Matrix::translation(3.0, 0.0))
                .unwrap();

            session
                .insert_document_pages(2, Arc::new(undecodable.clone()), Some(&[0, 1]))
                .unwrap();
            assert_eq!(session.pages(), &[1, 0, 2, 3]);
            assert_eq!(session.history().entries.last().unwrap().label, "插入 2 页");
            // 按那份文件的字节看
            assert_eq!(
                session.check_fidelity(2).unwrap(),
                Some(crate::prepare::UNDECODED)
            );
            assert_eq!(
                session.check_fidelity(3).unwrap(),
                Some("这一页的内容流没能完整解码")
            );
            assert!(matches!(
                session.insert_document_pages(0, Arc::new(undecodable), Some(&[2])),
                Err(EditError::Pages(_))
            ));
            assert!(matches!(
                session.insert_document_pages(0, Arc::new(b"not a pdf".to_vec()), None),
                Err(EditError::Source(_))
            ));
            for _ in 0..3 {
                session.undo().unwrap();
            }
            assert_eq!(session.pages(), &[0]);
        });
    }

    /// 提取页面：按给的先后存成新文件，页面是改过之后的样子；文档和撤销记录不变。
    #[test]
    fn pages_are_extracted_as_they_are_now() {
        with_session(|session| {
            // 一开始有一页，上面一个方块
            session.add_blank_page(300.0, 150.0).unwrap();
            let rect = session.objects(0).unwrap()[0].clone();
            session
                .transform(&[rect.id], Matrix::translation(5.0, 0.0))
                .unwrap();
            let version = session.version();
            let bytes = session.extract_pages(&[1, 0]).unwrap();
            assert_eq!(session.version(), version);
            assert_eq!(session.history().entries.len(), 1);

            let lib = session.lib;
            let doc = pdfium_sys::Document::load_bytes(lib, bytes, None).unwrap();
            let mut extracted = Session::from_document(lib, doc);
            assert_eq!(extracted.page_count(), 2);
            assert_eq!(extracted.document().page_size(0).unwrap(), (300.0, 150.0));
            let moved = extracted.objects(1).unwrap()[0].clone();
            assert!(
                (moved.bounds.unwrap().left - (rect.bounds.unwrap().left + 5.0)).abs() < 0.01,
                "方块挪过之后的位置"
            );
        });
    }

    /// 挪页：挪过去之后挨着、按原来的先后；位置没变什么也不做；挪不到页数之外；撤销回原来的先后。
    #[test]
    fn pages_are_moved_and_moved_back() {
        with_session(|session| {
            for _ in 0..3 {
                session.add_blank_page(100.0, 50.0).unwrap();
            }
            session.move_pages(&[3, 1], 0).unwrap();
            assert_eq!(session.pages(), &[1, 3, 0, 2]);
            assert_eq!(session.history().entries.last().unwrap().label, "移动 2 页");
            let change = session.move_pages(&[0], 3).unwrap();
            assert!(change.pages_changed && change.pages.is_empty());
            assert_eq!(session.pages(), &[1, 3, 2, 0]);
            assert_eq!(
                session.history().entries.last().unwrap().label,
                "移动第 3 页"
            );
            let version = session.version();
            let nothing = session.move_pages(&[1, 3], 0).unwrap();
            assert!(!nothing.pages_changed);
            assert_eq!(session.version(), version);
            assert!(matches!(
                session.move_pages(&[1], 4),
                Err(EditError::Pages(_))
            ));
            session.undo().unwrap();
            session.undo().unwrap();
            assert_eq!(session.pages(), &[0, 1, 2, 3]);
            assert!(!session.pages_reordered());
        });
    }

    #[test]
    fn hit_transform_fill_delete_round_trip() {
        with_session(|session| {
            assert!(
                session
                    .hit_test(0, 1.0, 1.0, HitMode::Top)
                    .unwrap()
                    .is_empty()
            );
            let hit = session.hit_test(0, 20.0, 15.0, HitMode::Top).unwrap();
            assert_eq!(hit.len(), 1);
            let id = hit[0].id;
            assert_eq!(session.objects(0).unwrap()[0].id, id);

            let before = left_of(session, id);
            let change = session
                .transform(&[id], Matrix::translation(50.0, 0.0))
                .unwrap();
            assert_eq!(change.version, 1);
            assert_eq!(change.pages.len(), 1);
            assert_eq!(change.pages[0].modified, vec![id]);
            assert!((left_of(session, id) - before - 50.0).abs() < 0.6);
            assert!(
                session
                    .hit_test(0, 20.0, 15.0, HitMode::Top)
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                session.hit_test(0, 70.0, 15.0, HitMode::Top).unwrap()[0].id,
                id
            );

            assert_eq!(session.undo().unwrap().pages[0].modified, vec![id]);
            assert!((left_of(session, id) - before).abs() < 0.6);
            session.redo().unwrap();
            assert!((left_of(session, id) - before - 50.0).abs() < 0.6);
            session.undo().unwrap();
            assert_eq!(session.version(), 4);

            session
                .set_fill(
                    &[id],
                    Rgba {
                        r: 1,
                        g: 2,
                        b: 3,
                        a: 255,
                    },
                )
                .unwrap();
            assert_eq!(fill_of(session, 0).r, 1);
            assert_eq!(applied_labels(session), ["改 1 个对象的填充色"]);
            session.undo().unwrap();
            assert_eq!(fill_of(session, 0), DARK);

            let change = session.delete(&[id]).unwrap();
            assert_eq!(change.pages[0].removed, vec![id]);
            assert!(session.objects(0).unwrap().is_empty());
            assert!(
                session
                    .hit_test(0, 20.0, 15.0, HitMode::Top)
                    .unwrap()
                    .is_empty()
            );
            // 撤销删除：对象回来了，编号还是原来那个。
            assert_eq!(session.undo().unwrap().pages[0].added, vec![id]);
            assert_eq!(session.objects(0).unwrap()[0].id, id);
            assert_eq!(session.redo().unwrap().pages[0].removed, vec![id]);
            assert!(session.objects(0).unwrap().is_empty());
            session.undo().unwrap();
            assert!(applied_labels(session).is_empty());
        });
    }

    /// 每一页的变化带着画面可能变了的地方：动过的对象改之前和改之后包围盒的并集，界面只重画那一块。
    #[test]
    fn changes_carry_the_area_to_repaint() {
        with_session(|session| {
            let id = session.objects(0).unwrap()[0].id;
            let area = |change: &super::Change| change.pages[0].area.expect("对象有包围盒");
            let near = |got: Rect, want: [f32; 4]| {
                [got.left, got.bottom, got.right, got.top]
                    .iter()
                    .zip(want)
                    .all(|(a, b)| (a - b).abs() < 0.6)
            };
            let home = [10.0, 10.0, 50.0, 30.0];
            let both = [10.0, 10.0, 100.0, 30.0];

            // 挪 50 pt：原来的地方和新的地方都要重画；撤销也一样
            let moved = session
                .transform(&[id], Matrix::translation(50.0, 0.0))
                .unwrap();
            assert!(near(area(&moved), both), "{:?}", moved.pages[0].area);
            assert!(near(area(&session.undo().unwrap()), both));

            // 改颜色、删除、撤销删除：对象所在的地方
            let red = Rgba {
                r: 200,
                g: 0,
                b: 0,
                a: 255,
            };
            assert!(near(area(&session.set_fill(&[id], red).unwrap()), home));
            assert!(near(area(&session.delete(&[id]).unwrap()), home));
            assert!(near(area(&session.undo().unwrap()), home));
        });
    }

    #[test]
    fn top_hit_skips_transparent_object() {
        with_session(|session| {
            // 在原来的矩形上面再盖一个，填充和描边都设成完全透明。
            add_rect(session, 10.0, 10.0, 40.0, 20.0, DARK);
            let clear = Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            };
            {
                let page = session.doc.page(0).unwrap();
                let top = page.object(1).unwrap();
                top.set_fill_color(clear).unwrap();
                top.set_stroke_color(clear).unwrap();
                page.generate_content().unwrap();
            }
            let objects = session.objects(0).unwrap();
            assert_eq!(objects.len(), 2);
            // 对象列表里带着“点选时算不算数”，界面在本地做命中测试时靠它。
            assert_eq!(
                objects.iter().map(|o| o.pickable).collect::<Vec<_>>(),
                vec![true, false]
            );
            let hit = session.hit_test(0, 20.0, 15.0, HitMode::Top).unwrap();
            assert_eq!(hit[0].id, objects[0].id);
            let all = session.hit_test(0, 20.0, 15.0, HitMode::All).unwrap();
            assert_eq!(
                all.iter().map(|o| o.id).collect::<Vec<_>>(),
                vec![objects[1].id, objects[0].id],
                "All 自上而下"
            );
        });
    }

    /// 铺满整页的白色底块点不中，露出下面的对象；同样大的有色底块、比页面小的白块照常能点中。
    #[test]
    fn top_hit_skips_a_white_block_that_covers_the_page() {
        const WHITE: Rgba = Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        with_session(|session| {
            add_rect(session, 0.0, 0.0, 200.0, 100.0, WHITE);
            add_rect(session, 100.0, 40.0, 60.0, 40.0, WHITE);
            let objects = session.objects(0).unwrap();
            assert_eq!(
                objects.iter().map(|o| o.pickable).collect::<Vec<_>>(),
                vec![true, false, true]
            );
            // 深色矩形上面盖着整页白底：点到的还是深色矩形。
            let hit = session.hit_test(0, 20.0, 15.0, HitMode::Top).unwrap();
            assert_eq!(hit[0].id, objects[0].id);
            // 空白处：什么也点不中。
            assert!(
                session
                    .hit_test(0, 180.0, 10.0, HitMode::Top)
                    .unwrap()
                    .is_empty()
            );
            // 小白块能点中。
            let hit = session.hit_test(0, 120.0, 60.0, HitMode::Top).unwrap();
            assert_eq!(hit[0].id, objects[2].id);

            // 整页底块换成别的颜色，就是一个普通对象了。
            session.set_fill(&[objects[1].id], DARK).unwrap();
            assert!(session.objects(0).unwrap()[1].pickable);
        });
    }

    #[test]
    fn one_command_on_several_objects_is_one_undo_step() {
        with_session(|session| {
            add_rect(session, 60.0, 10.0, 40.0, 20.0, DARK);
            add_rect(session, 110.0, 10.0, 40.0, 20.0, DARK);
            let ids: Vec<ObjectId> = session.objects(0).unwrap().iter().map(|o| o.id).collect();
            let (a, b, c) = (ids[0], ids[1], ids[2]);

            // 删掉最下面和最上面两个，剩下中间那个。
            let change = session.delete(&[a, c, a]).unwrap();
            assert_eq!(change.pages[0].removed, vec![a, c]);
            assert_eq!(applied_labels(session), ["删除 2 个对象"]);
            assert_eq!(
                session
                    .objects(0)
                    .unwrap()
                    .iter()
                    .map(|o| o.id)
                    .collect::<Vec<_>>(),
                vec![b]
            );
            assert!((left_of(session, b) - 60.0).abs() < 0.6);

            // 一次撤销全部回来，层级和编号都和原来一样。
            session.undo().unwrap();
            let restored = session.objects(0).unwrap();
            assert_eq!(restored.iter().map(|o| o.id).collect::<Vec<_>>(), ids);
            let lefts: Vec<f32> = restored.iter().map(|o| o.bounds.unwrap().left).collect();
            assert!(
                (lefts[0] - 10.0).abs() < 0.6
                    && (lefts[1] - 60.0).abs() < 0.6
                    && (lefts[2] - 110.0).abs() < 0.6,
                "{lefts:?}"
            );

            // 只换颜色时，不透明度不动。
            session.set_fill_rgb(&[a, b], 200, 0, 0).unwrap();
            assert_eq!(
                fill_of(session, 1),
                Rgba {
                    r: 200,
                    g: 0,
                    b: 0,
                    a: 255
                }
            );
            assert_eq!(fill_of(session, 2), DARK);
        });
    }

    #[test]
    fn a_command_with_a_missing_object_changes_nothing() {
        with_session(|session| {
            let id = session.objects(0).unwrap()[0].id;
            let ghost = ObjectId(9999);
            assert!(matches!(
                session.transform(&[id, ghost], Matrix::translation(5.0, 0.0)),
                Err(EditError::NoObject(missing)) if missing == ghost
            ));
            assert!(matches!(session.delete(&[]), Err(EditError::NoTarget)));
            assert_eq!(session.version(), 0);
            assert!(!session.can_undo());
            assert!((left_of(session, id) - 10.0).abs() < 0.6);

            // 删掉之后编号不复用，也不能再引用。
            session.delete(&[id]).unwrap();
            assert!(matches!(
                session.set_fill(&[id], DARK),
                Err(EditError::NoObject(_))
            ));
        });
    }

    /// 渐变对象是生成器写不出来的（方案 2.1），带渐变的页重写后对象会少。这样的页必须拒绝修改，
    /// 否则改一个对象就丢掉渐变，编号表也跟着错位。生成器以后修好了，这一页就应该能正常编辑。
    #[test]
    fn a_page_the_generator_cannot_rewrite_is_not_editable() {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/synthetic/shading-axial.pdf");
        let mut session = Session::open(&lib, &sample, None).expect("打开样本");
        let before = session.objects(0).unwrap();
        assert!(!before.is_empty());
        let target = before[0].id;

        let verdict = session.check_fidelity(0).unwrap();
        let outcome = session.transform(&[target], Matrix::translation(3.0, 0.0));
        match verdict {
            Some(reason) => {
                assert!(
                    matches!(
                        outcome,
                        Err(EditError::PageNotEditable { page: 0, reason: got }) if got == reason
                    ),
                    "{outcome:?}"
                );
                assert_eq!(session.version(), 0);
                assert!(!session.can_undo());
            }
            None => {
                outcome.expect("校验通过的页可以修改");
            }
        }
        // 不管哪种情况，对象的个数和编号都没有乱。
        let after = session.objects(0).unwrap();
        assert_eq!(
            after.iter().map(|o| o.id).collect::<Vec<_>>(),
            before.iter().map(|o| o.id).collect::<Vec<_>>()
        );
    }

    /// CMYK 的色块：原版 PDFium 的生成器写不出 `k`、`K`（方案 2.1），重写之后对象一个不少、位置也不动，
    /// 只是变成了黑色。光比对象看不出来，要比画面。这样的页也不能改：一改，整页的内容流重写，
    /// 没碰过的色块跟着变黑。默认链接的修补版把它写对了，这一页就能编辑（现在走这一支），所以两种结论都接受，
    /// 但要和实际重写一遍的结果对得上。
    #[test]
    fn a_page_whose_colors_change_when_rewritten_is_not_editable() {
        use pdfium_sys::{Document, RenderOptions};

        use crate::compare::{Thresholds, compare};

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/synthetic/color-devicecmyk.pdf");

        // 对照：另开一份，把第 1 页重写一遍，直接看对象和画面变没变。
        let (objects_same, picture_same) = {
            let doc = Document::load_file(&lib, &sample, None).expect("打开样本");
            let render = RenderOptions {
                scale: 2.0,
                ..RenderOptions::default()
            };
            let (shape, before) = {
                let page = doc.page(0).unwrap();
                let shape: Vec<_> = page.objects().map(|o| o.kind()).collect();
                let before = page.render(render).unwrap();
                crate::roundtrip::mark_all_and_regenerate(&page).unwrap();
                (shape, before)
            };
            let page = doc.page(0).unwrap();
            let after = page.render(render).unwrap();
            let thresholds = Thresholds::default();
            (
                shape == page.objects().map(|o| o.kind()).collect::<Vec<_>>(),
                compare(&before, &after, &thresholds).passes(&thresholds),
            )
        };
        assert!(objects_same, "这份样本重写之后对象的个数和种类不该变");

        let mut session = Session::open(&lib, &sample, None).expect("打开样本");
        let target = session.objects(0).unwrap()[0].id;
        let verdict = session.check_fidelity(0).unwrap();
        let outcome = session.transform(&[target], Matrix::translation(3.0, 0.0));
        if picture_same {
            assert_eq!(verdict, None);
            outcome.expect("重写之后画面不变的页可以修改");
        } else {
            assert_eq!(verdict, Some("重新生成内容流后页面的画面变了"));
            assert!(
                matches!(outcome, Err(EditError::PageNotEditable { page: 0, .. })),
                "{outcome:?}"
            );
            assert_eq!(session.version(), 0);
        }
    }

    /// 分层渲染按页内序号指对象：编号换成序号，删除、撤销之后跟着变。
    #[test]
    fn object_ids_map_to_their_current_z_index() {
        with_session(|session| {
            add_rect(session, 100.0, 40.0, 60.0, 40.0, DARK);
            add_rect(session, 150.0, 10.0, 20.0, 20.0, DARK);
            let ids: Vec<ObjectId> = session.objects(0).unwrap().iter().map(|o| o.id).collect();
            assert_eq!(session.z_indices(0, &[ids[2], ids[0]]).unwrap(), vec![2, 0]);
            assert!(session.z_indices(0, &[]).unwrap().is_empty());

            // 删掉中间的一个，上面的对象往下挪一位；撤销之后回到原位
            session.delete(&[ids[1]]).unwrap();
            assert_eq!(session.z_indices(0, &[ids[2]]).unwrap(), vec![1]);
            assert!(matches!(
                session.z_indices(0, &[ids[0], ids[1]]),
                Err(EditError::NoObject(id)) if id == ids[1]
            ));
            session.undo().unwrap();
            assert_eq!(session.z_indices(0, &ids).unwrap(), vec![0, 1, 2]);

            // 不认识的编号、别的页、没有列过对象的页
            assert!(session.z_indices(0, &[ObjectId(9999)]).is_err());
            session.add_blank_page(200.0, 100.0).unwrap();
            assert!(session.z_indices(1, &[ids[0]]).is_err());
        });
    }

    /// 校验的结论只得出一次、只报告一次：修改命令顺带做的校验也算。
    #[test]
    fn each_fidelity_verdict_is_reported_once() {
        with_session(|session| {
            session.add_blank_page(200.0, 100.0).unwrap();
            assert_eq!(session.known_fidelity(0), None);
            assert!(session.take_new_verdicts().is_empty());

            // 修改命令先校验它碰到的页。
            let id = session.objects(0).unwrap()[0].id;
            session
                .transform(&[id], Matrix::translation(5.0, 0.0))
                .unwrap();
            assert_eq!(session.known_fidelity(0), Some(None));
            assert_eq!(session.known_fidelity(1), None, "没碰过的页不校验");
            assert_eq!(session.take_new_verdicts(), vec![(0, None)]);

            // 已经有结论的页，再问、再改都不会重新报告。
            assert_eq!(session.check_fidelity(0).unwrap(), None);
            session
                .transform(&[id], Matrix::translation(5.0, 0.0))
                .unwrap();
            assert!(session.take_new_verdicts().is_empty());

            // 提前校验另一页。
            assert_eq!(session.check_fidelity(1).unwrap(), None);
            assert_eq!(session.take_new_verdicts(), vec![(1, None)]);
            assert!(
                session.check_fidelity(7).is_err(),
                "页码不对是错误，不是结论"
            );
            assert_eq!(session.known_fidelity(7), None);
            assert!(session.take_new_verdicts().is_empty());
        });
    }

    #[test]
    fn history_limit_drops_the_oldest_step() {
        with_session(|session| {
            let id = session.objects(0).unwrap()[0].id;
            session.set_history_limit(1);
            session
                .transform(&[id], Matrix::translation(5.0, 0.0))
                .unwrap();
            session
                .transform(&[id], Matrix::translation(5.0, 0.0))
                .unwrap();
            assert_eq!(applied_labels(session), ["移动 1 个对象"]);
            session.undo().unwrap();
            assert!(session.undo().is_err());
        });
    }

    /// 构造最小测试 PDF：对象从 1 号起顺序写出，附带准确的 xref 表。
    fn build_minimal_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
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

    /// 方案 2.3 / V17 9.8：内容流解不开时 PDFium 拿原始字节当内容，看到空页、重写前后画面一样，光靠对象比对和
    /// 像素比对会放行并把原流覆盖掉，所以重写前要拦下来。解出来是乱码的连添加也不行（往上加的东西接在乱码后面，
    /// 存盘重开就没了）；PDFium 照样读到正常内容的（这里是 `/Crypt`），流级检查只挡住改原有对象。
    #[test]
    fn undecodable_content_stream_is_rejected_by_fidelity_check() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let page = |filter: &str, data: &str| {
            build_minimal_pdf(&[
                b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_vec(),
                format!(
                    "<< /Filter /{filter} /Length {} >>\nstream\n{data}\nendstream",
                    data.len()
                )
                .into_bytes(),
            ])
        };
        for (filter, data, verdict) in [
            (
                "BrotliDecode",
                "unrecognized compressed payload",
                crate::prepare::UNDECODED,
            ),
            ("Crypt", "0 0 200 100 re f", "这一页的内容流没能完整解码"),
        ] {
            let pdf = page(filter, data);
            let doc = Document::load_bytes(&lib, pdf, None).expect("PDFium 能打开");
            let mut session = Session::from_document(&lib, doc);
            assert_eq!(
                session.check_fidelity(0).unwrap(),
                Some(verdict),
                "{filter}"
            );
        }
    }

    /// 打不开的页不因为查内容流换一个说法：校验照常报加载失败。
    #[test]
    fn pages_that_cannot_be_loaded_still_report_the_load_error() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let pdf = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>".to_vec(),
            b"17".to_vec(),
        ]);
        let doc = Document::load_bytes(&lib, pdf, None).expect("PDFium 能打开");
        let mut session = Session::from_document(&lib, doc);
        assert!(matches!(
            session.check_fidelity(1),
            Err(EditError::Pdfium(pdfium_sys::Error::LoadPage))
        ));
    }

    /// 重写之后只是写法不同的两种，页面照常能改：压缩过的空内容流（PDFium 整份重写空白页就写成这样），和用 `h`
    /// 收口的剪切路径（PDFium 在 `h` 前面补一条回到起点的线）。
    #[test]
    fn rewrites_that_only_differ_in_spelling_keep_the_page_editable() {
        use pdfium_sys::{Document, SaveFlags};

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let page = |content: &[u8], filter: &str| {
            let mut stream =
                format!("<< {filter} /Length {} >>\nstream\n", content.len()).into_bytes();
            stream.extend_from_slice(content);
            stream.extend_from_slice(b"\nendstream");
            build_minimal_pdf(&[
                b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_vec(),
                stream,
            ])
        };
        let nothing = magpdf_content::pdf::encode_flate(b"");
        let triangle = b"q 10 10 m 90 10 l 50 80 l h W n 1 0 0 rg 0 0 100 100 re f Q \
                         q 110 10 m 190 10 l 150 80 l h W* n 0 0 1 rg 100 0 100 100 re f Q";
        for (bytes, objects) in [
            (page(b"", ""), 0),
            (page(&nothing, "/Filter /FlateDecode"), 0),
            (page(triangle, ""), 2),
        ] {
            let doc = Document::load_bytes(&lib, bytes, None).expect("PDFium 能打开");
            // 整份重写再打开，还是能改
            let again = doc.save_to_vec(SaveFlags::NO_INCREMENTAL).unwrap();
            let again = Document::load_bytes(&lib, again, None).expect("PDFium 能打开");
            for doc in [doc, again] {
                let mut session = Session::from_document(&lib, doc);
                assert_eq!(session.objects(0).unwrap().len(), objects);
                assert_eq!(session.check_fidelity(0).unwrap(), None);
                for id in session
                    .objects(0)
                    .unwrap()
                    .iter()
                    .map(|o| o.id)
                    .collect::<Vec<_>>()
                {
                    session
                        .transform(&[id], Matrix::translation(3.0, 0.0))
                        .unwrap();
                }
            }
        }
    }

    /// 方案 2.1 / V03 11.4：两页共用同一条内容流时，生成器就地改写第 1 页会把第 2 页连带改坏；
    /// 保真校验必须拒绝直接修改原有对象。内容流同时带 `/Subtype /Form` 时同理。
    #[test]
    fn shared_content_stream_and_xobject_stream_are_rejected_by_fidelity_check() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let body = b"0.1 0.2 0.3 rg 10 10 40 20 re f";
        let shared_pages_pdf = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R >>".to_vec(),
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                body.len(),
                std::str::from_utf8(body).unwrap()
            )
            .into_bytes(),
        ]);
        let doc = Document::load_bytes(&lib, shared_pages_pdf, None).expect("打开双页共用流样本");
        let mut session = Session::from_document(&lib, doc);
        let id = session.objects(0).unwrap()[0].id;
        assert_eq!(
            session.check_fidelity(0).unwrap(),
            Some("这一页的内容流与别处共用")
        );
        assert!(matches!(
            session.transform(&[id], Matrix::translation(5.0, 0.0)),
            Err(EditError::PageNotEditable {
                page: 0,
                reason: "这一页的内容流与别处共用"
            })
        ));

        let xobj_pdf = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_vec(),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 200 100] /Length {} >>\nstream\n{}\nendstream",
                body.len(),
                std::str::from_utf8(body).unwrap()
            )
            .into_bytes(),
        ]);
        let doc = Document::load_bytes(&lib, xobj_pdf, None).expect("打开兼作 XObject 的样本");
        let mut session = Session::from_document(&lib, doc);
        assert_eq!(
            session.check_fidelity(0).unwrap(),
            Some("这一页的内容流同时被当作外部对象引用")
        );
    }

    fn ocg_pdf(content: &[u8]) -> Vec<u8> {
        ocg_pdf_with(content, "", &[])
    }

    /// 同 [`ocg_pdf`]：5 号对象是默认隐藏的图层 `/H`。页面资源里再加 `resources`（例如 `/Font << ... >>`），
    /// 文件里再加 `extra` 里的对象（从 6 号起）。
    fn ocg_pdf_with(content: &[u8], resources: &str, extra: &[Vec<u8>]) -> Vec<u8> {
        let mut objects = vec![
            b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << >> >> >>"
                .to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] \
                 /Resources << /Properties << /H 5 0 R >> {resources} >> /Contents 4 0 R >>"
            )
            .into_bytes(),
            {
                let mut body = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
                body.extend_from_slice(content);
                body.extend_from_slice(b"\nendstream");
                body
            },
            b"<< /Type /OCG /Usage << /View << /ViewState /OFF >> >> >>".to_vec(),
        ];
        objects.extend(extra.iter().cloned());
        build_minimal_pdf(&objects)
    }

    fn red_pixels(bmp: &pdfium_sys::Bitmap) -> usize {
        let mut count = 0;
        for y in 0..bmp.height() {
            for x in 0..bmp.width() {
                let px = bmp.pixel(x, y);
                if px[2] > 200 && px[1] < 60 && px[0] < 60 {
                    count += 1;
                }
            }
        }
        count
    }

    /// 方案 2.3：屏幕上默认不画的图层，像素比对前要打开。样本的红框只在打印时出现。
    #[test]
    fn revealing_view_layers_shows_marks_that_screen_rendering_skips() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/synthetic/struct-ocg-layers.pdf");
        let bytes = std::fs::read(&sample).expect("样本");
        let original = Document::load_bytes(&lib, bytes.clone(), None).expect("打开");
        let screen = original
            .page(0)
            .unwrap()
            .render(pdfium_sys::RenderOptions::default())
            .unwrap();
        assert_eq!(red_pixels(&screen), 0, "屏幕渲染不该出现只供打印的红框");

        let revealed = magpdf_content::pdf::ocg::reveal_view_layers(&bytes)
            .unwrap()
            .expect("样本有隐藏图层");
        let opened = Document::load_bytes(&lib, revealed, None).expect("打开图层后的文件");
        let shown = opened
            .page(0)
            .unwrap()
            .render(pdfium_sys::RenderOptions::default())
            .unwrap();
        assert!(
            red_pixels(&shown) > 30,
            "打开 View 图层后应看到红框，红色像素 {}",
            red_pixels(&shown)
        );
    }

    /// 隐藏图层里是生成器写得回来的 RGB 路径时，打开图层之后两边画面一致，页仍然可以改。
    #[test]
    fn hidden_rgb_path_stays_editable_when_layers_are_opened() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let content = b"/OC /H BDC 1 0 0 rg 10 10 30 20 re f EMC\n0 0 0 rg 60 10 30 20 re f";
        let doc = Document::load_bytes(&lib, ocg_pdf(content), None).expect("打开");
        let mut session = Session::from_document(&lib, doc);
        assert_eq!(session.check_fidelity(0).unwrap(), None);
    }

    /// “组关闭才显示”的成员字典：把组打开，这块内容反而从比对的两边都消失了，所以整份文档不能改原有对象。
    #[test]
    fn membership_shown_only_when_the_group_is_off_blocks_editing() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let content = b"/OC /M BDC 1 0 0 rg 10 10 30 20 re f EMC";
        let pdf = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << >> >> >>"
                .to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Properties << /M << /Type /OCMD /OCGs [5 0 R] /P /AnyOff >> >> >> /Contents 4 0 R >>"
                .to_vec(),
            {
                let mut body = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
                body.extend_from_slice(content);
                body.extend_from_slice(b"\nendstream");
                body
            },
            b"<< /Type /OCG /Usage << /View << /ViewState /OFF >> >> >>".to_vec(),
        ]);
        let doc = Document::load_bytes(&lib, pdf, None).expect("打开");
        let screen = doc
            .page(0)
            .unwrap()
            .render(pdfium_sys::RenderOptions::default())
            .unwrap();
        assert!(red_pixels(&screen) > 30, "组关闭时这块红色应当画出来");
        let mut session = Session::from_document(&lib, doc);
        assert_eq!(
            session.check_fidelity(0).unwrap(),
            Some("默认隐藏的可选内容图层打不开，没法比较重写前后的画面")
        );
    }

    fn single_page_pdf(content: &[u8], resources: &str, extra: &[&[u8]]) -> Vec<u8> {
        let mut objects = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources {resources} /Contents 4 0 R >>"
            )
            .into_bytes(),
            {
                let mut body = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
                body.extend_from_slice(content);
                body.extend_from_slice(b"\nendstream");
                body
            },
        ];
        objects.extend(extra.iter().map(|o| o.to_vec()));
        build_minimal_pdf(&objects)
    }

    fn rewritten_fill_space(lib: &Library, pdf: &[u8], z: usize) -> String {
        rewritten_object(lib, pdf, z).fill_space
    }

    /// 生成器把这一页重写之后的第 `z` 个对象（另起一份文档量，不经过保真校验）。
    fn rewritten_object(lib: &Library, pdf: &[u8], z: usize) -> magpdf_content::map::MappedObject {
        let doc = pdfium_sys::Document::load_bytes(lib, pdf.to_vec(), None).unwrap();
        {
            let page = doc.page(0).unwrap();
            for object in page.objects() {
                object.mark_modified().unwrap();
            }
            page.generate_content().unwrap();
        }
        let saved = doc
            .save_to_vec(pdfium_sys::SaveFlags::NO_INCREMENTAL)
            .unwrap();
        let pdf = magpdf_content::PdfDocument::load(saved).unwrap();
        let info = magpdf_content::pdf::pages::walk_pages(&pdf)
            .remove(0)
            .unwrap();
        let mut map = magpdf_content::map::map_page(&pdf, &info);
        map.objects.swap_remove(z)
    }

    /// 叠印对 RGB 色块的画面没有影响：生成器把 `/OP`、`/op` 丢了的话，对象、像素、颜色空间都一样，
    /// 只有图形状态参数的比对拦得住。保住了叠印的构建（V03 修补版）上这一页仍然可以改。
    #[test]
    fn dropped_overprint_is_caught_by_the_graphics_state_check() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let pdf = single_page_pdf(
            b"q /GS0 gs 1 0 0 rg 10 10 40 20 re f Q",
            "<< /ExtGState << /GS0 5 0 R >> >>",
            &[b"<< /Type /ExtGState /OP true /op true /OPM 1 >>"],
        );
        let written = rewritten_object(&lib, &pdf, 0).params;
        let doc = Document::load_bytes(&lib, pdf, None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        let verdict = session.check_fidelity(0).unwrap();
        if written.overprint_fill && written.overprint_stroke && written.overprint_mode == 1 {
            assert_eq!(verdict, None);
        } else {
            assert_eq!(verdict, Some("重新生成内容流后对象的图形状态参数变了"));
        }
    }

    /// 灰度写成画面相同的 RGB：对象、像素都一样，靠颜色空间比对拦下。生成器保住了灰度的构建（V03 修补版）
    /// 上这一页仍然可以改。
    #[test]
    fn gray_rewritten_as_rgb_is_caught_by_the_colorspace_check() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let pdf = single_page_pdf(b"0.5 g 10 10 40 20 re f", "<< >>", &[]);
        let written = rewritten_fill_space(&lib, &pdf, 0);
        let doc = Document::load_bytes(&lib, pdf, None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        let verdict = session.check_fidelity(0).unwrap();
        if written == "DeviceGray" {
            assert_eq!(verdict, None);
        } else {
            assert_eq!(written, "DeviceRGB", "生成器的写法");
            assert_eq!(verdict, Some("重新生成内容流后对象的颜色空间变了"));
        }
    }

    /// 原页上画的颜色全是 DeviceRGB：没有可丢的颜色空间，不另存副本，照样可以改。
    #[test]
    fn rgb_only_page_passes_the_colorspace_check() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let pdf = single_page_pdf(
            b"1 0 0 rg 10 10 40 20 re f 0 0 1 RG 2 w 60 10 40 20 re S",
            "<< >>",
            &[],
        );
        let doc = Document::load_bytes(&lib, pdf, None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        assert_eq!(session.check_fidelity(0).unwrap(), None);
    }

    /// 隐藏图层里放一块 CMYK 色块，可见部分是一块普通的黑块。原版 PDFium 的生成器写不出 `k`、`K`（方案 2.1），
    /// 重写之后这块变成黑色：图层不打开时两边屏幕上都只有黑块，对象的个数和位置也不变，校验会误放行；打开之后
    /// 重写前后的画面不一样，必须拒绝修改原有对象（原版上走这一支，靠的是打开图层再比一遍）。默认链接的修补版把
    /// CMYK 写对了（V03 修复项 b），这一页就能改，改完仍然是 DeviceCMYK、仍然藏在图层里、打开图层之后是红的不是黑的。
    /// 两种结论都接受，但要和实际重写一遍的结果对得上。
    #[test]
    fn hidden_cmyk_mark_is_editable_when_the_generator_keeps_cmyk() {
        use pdfium_sys::{Document, RenderOptions};

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let content = b"/OC /H BDC 0 1 1 0 k 10 10 40 20 re f EMC\n0 0 0 rg 60 10 30 20 re f";
        let pdf = ocg_pdf(content);
        let written = rewritten_fill_space(&lib, &pdf, 0);
        let doc = Document::load_bytes(&lib, pdf, None).expect("打开");
        let screen = doc
            .page(0)
            .unwrap()
            .render(RenderOptions::default())
            .unwrap();
        assert_eq!(red_pixels(&screen), 0, "隐藏的 CMYK 色块不该出现在屏幕上");
        let mut session = Session::from_document(&lib, doc);
        let verdict = session.check_fidelity(0).unwrap();
        if written != "DeviceCMYK" {
            // 原版：`k` 被换算成别的颜色空间，画面变了，要靠打开图层才看得出来。
            assert_eq!(verdict, Some("重新生成内容流后页面的画面变了"));
            return;
        }

        assert_eq!(verdict, None, "生成器把 CMYK 写对了，这一页可以改");
        let hidden = session.objects(0).unwrap()[0].id;
        session
            .transform(&[hidden], Matrix::translation(3.0, 0.0))
            .expect("隐藏图层里的色块可以改");
        let saved = session.save_full().expect("保存").bytes.to_vec();

        // 存出来的页面上这个对象仍然用 DeviceCMYK 画。
        let parsed = magpdf_content::PdfDocument::load(saved.clone()).unwrap();
        let info = magpdf_content::pdf::pages::walk_pages(&parsed)
            .remove(0)
            .unwrap();
        let map = magpdf_content::map::map_page(&parsed, &info);
        assert_eq!(map.objects[0].fill_space, "DeviceCMYK");

        // 仍然藏在图层里（屏幕上没有红色）；打开图层之后是红色，不是黑色。
        let screen = Document::load_bytes(&lib, saved.clone(), None)
            .unwrap()
            .page(0)
            .unwrap()
            .render(RenderOptions::default())
            .unwrap();
        assert_eq!(red_pixels(&screen), 0, "改完之后色块还在隐藏的图层里");
        let revealed = magpdf_content::pdf::ocg::reveal_view_layers(&saved)
            .unwrap()
            .expect("存出来的文件还有隐藏图层");
        let shown = Document::load_bytes(&lib, revealed, None)
            .unwrap()
            .page(0)
            .unwrap()
            .render(RenderOptions::default())
            .unwrap();
        assert!(
            red_pixels(&shown) > 30,
            "打开图层之后色块还是红的，红色像素 {}",
            red_pixels(&shown)
        );
    }

    /// 隐藏图层里放一段 Type3 文字，可见部分是一块普通的黑块。生成器（原版、修补版一样）写不出 Type3 文字，
    /// 重写之后这段文字整个没了。图层不打开时屏幕上只有黑块，看不出缺了什么，但隐藏的对象也是页面上的对象：
    /// 这一页必须拒绝修改原有对象，不能因为缺的东西看不见就放行。打开图层之后能看到这段文字是红色的。
    #[test]
    fn hidden_type3_mark_is_rejected() {
        use pdfium_sys::{Document, RenderOptions};

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let glyph = b"1000 0 0 0 800 800 d1 0 0 800 800 re f";
        let mut glyph_proc = format!("<< /Length {} >>\nstream\n", glyph.len()).into_bytes();
        glyph_proc.extend_from_slice(glyph);
        glyph_proc.extend_from_slice(b"\nendstream");
        let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
            /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /sq 7 0 R >> \
            /Encoding << /Type /Encoding /Differences [97 /sq] >> \
            /FirstChar 97 /LastChar 97 /Widths [1000] >>"
            .to_vec();
        let content =
            b"/OC /H BDC 1 0 0 rg BT /T3 40 Tf 10 20 Td (a) Tj ET EMC\n0 0 0 rg 60 10 30 20 re f";
        let pdf = ocg_pdf_with(content, "/Font << /T3 6 0 R >>", &[font, glyph_proc]);

        let revealed = magpdf_content::pdf::ocg::reveal_view_layers(&pdf)
            .unwrap()
            .expect("样本有隐藏图层");
        let shown = Document::load_bytes(&lib, revealed, None)
            .unwrap()
            .page(0)
            .unwrap()
            .render(RenderOptions::default())
            .unwrap();
        assert!(
            red_pixels(&shown) > 30,
            "打开图层之后应看到红色的 Type3 文字，红色像素 {}",
            red_pixels(&shown)
        );

        let doc = Document::load_bytes(&lib, pdf, None).expect("打开");
        let screen = doc
            .page(0)
            .unwrap()
            .render(RenderOptions::default())
            .unwrap();
        assert_eq!(red_pixels(&screen), 0, "隐藏的 Type3 文字不该出现在屏幕上");
        let mut session = Session::from_document(&lib, doc);
        let verdict = session.check_fidelity(0).unwrap();
        assert_eq!(verdict, Some("重新生成内容流后对象的个数变了"));
        let target = session.objects(0).unwrap()[1].id;
        let outcome = session.transform(&[target], Matrix::translation(3.0, 0.0));
        assert!(
            matches!(outcome, Err(EditError::PageNotEditable { page: 0, .. })),
            "{outcome:?}"
        );
        assert_eq!(session.version(), 0);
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

    /// 从页面上读回来的文本组件：特有参数（对齐、行距）带着默认值；没有框时框的几项不写进文件，读回来没有。
    fn text_component(content: &str, size: f32) -> ComponentSpec {
        let spec = text_spec(content, size);
        ComponentSpec {
            extra: spec.marked_extras(),
            ..spec
        }
    }

    fn barcode_spec(content: &str, height: f32) -> ComponentSpec {
        ComponentSpec {
            kind: ComponentKind::Code128,
            content: content.to_owned(),
            size: height,
            ec_level: None,
            color: None,
            border: None,
            date_format: None,
            checkbox: None,
            extra: Default::default(),
        }
    }

    fn summary_of(session: &mut Session<'_>, id: ObjectId) -> Option<super::ObjectSummary> {
        session.objects(0).unwrap().into_iter().find(|o| o.id == id)
    }

    #[test]
    fn transparent_png_keeps_pixels_and_image_info_across_save() {
        use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
        use pdfium_sys::{Document, RenderOptions};

        use crate::image_component::{ImageAsset, ImageKind};

        with_session(|session| {
            let mut png = Vec::new();
            let pixels = image::RgbaImage::from_fn(100, 60, |x, _| {
                image::Rgba([255, 0, 0, if x < 50 { 255 } else { 0 }])
            });
            PngEncoder::new(&mut png)
                .write_image(&pixels, 100, 60, ExtendedColorType::Rgba8)
                .unwrap();
            let asset = ImageAsset::decode("测试图片.png", png).unwrap();
            let (id, _) = session
                .place_image(0, ImageKind::Image, asset, (5.0, 64.0))
                .unwrap();
            let added = summary_of(session, id).unwrap();
            assert!(added.added);
            let info = added.image.unwrap();
            assert_eq!((info.pixel_width, info.pixel_height), (100, 60));
            assert!((info.dpi - 150.0).abs() < 0.01);
            session.undo().unwrap();
            assert!(summary_of(session, id).is_none());
            session.redo().unwrap();

            let render = |doc: &Document<'_>| {
                doc.page(0)
                    .unwrap()
                    .render(RenderOptions::default())
                    .unwrap()
            };
            let before = render(session.document());
            assert_eq!(before.pixel(18, 80), [0, 0, 255, 255]);
            assert_eq!(before.pixel(40, 80), [DARK.b, DARK.g, DARK.r, 255]);
            let saved = session.save_full().unwrap();
            let doc = Document::load_shared(session.lib, saved.bytes, None).unwrap();
            let mut reopened = Session::from_document(session.lib, doc);
            let reopened_info = reopened
                .objects(0)
                .unwrap()
                .into_iter()
                .find_map(|object| object.image)
                .unwrap();
            assert_eq!(reopened_info, info);
            assert_eq!(render(reopened.document()), before);
        });
    }

    #[test]
    fn jpeg_is_placed_in_display_coordinates_and_embedded_without_reencoding() {
        use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};
        use pdfium_sys::{Document, RenderOptions};

        use crate::image_component::{ImageAsset, ImageKind};

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().unwrap();
        let pdf = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [10 20 210 120] /Rotate 90 >>".to_vec(),
        ]);
        let doc = Document::load_bytes(&lib, pdf, None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode(
                &[200, 30, 10].repeat(120 * 60),
                120,
                60,
                ExtendedColorType::Rgb8,
            )
            .unwrap();
        let asset = ImageAsset::decode("sample.jpg", jpeg.clone()).unwrap();
        session
            .place_image(0, ImageKind::Image, asset, (8.0, 18.0))
            .unwrap();
        let page = session.document().page(0).unwrap();
        let rendered = page.render(RenderOptions::default()).unwrap();
        assert_eq!(rendered.pixel(4, 30), [255; 4]);
        let [blue, _, red, _] = rendered.pixel(25, 35);
        assert!(red > 180 && blue < 35);
        let saved = session.save_full().unwrap();
        assert!(saved.bytes.windows(jpeg.len()).any(|bytes| bytes == jpeg));
    }

    #[test]
    fn seal_image_multiplies_and_keeps_opacity_across_undo_and_save() {
        use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
        use pdfium_sys::{Bitmap, Document, RenderOptions};

        use crate::image_component::{ImageAsset, ImageKind};

        with_session(|session| {
            let png = || {
                let mut png = Vec::new();
                PngEncoder::new(&mut png)
                    .write_image(
                        &[255, 0, 0, 255].repeat(50 * 50),
                        50,
                        50,
                        ExtendedColorType::Rgba8,
                    )
                    .unwrap();
                png
            };
            // 印章默认宽 40 mm，超过页面高度，等比缩到 100 pt 见方，盖住整页的左半边。
            let asset = ImageAsset::decode("公章.png", png()).unwrap();
            let (id, _) = session
                .place_image(0, ImageKind::Seal, asset, (0.0, 0.0))
                .unwrap();
            let info = summary_of(session, id).unwrap().image.unwrap();
            assert_eq!(info.kind, ImageKind::Seal);
            assert_eq!(info.opacity, Some(0.95));
            assert!((info.dpi - 36.0).abs() < 0.01);

            let render = |doc: &Document<'_>| {
                doc.page(0)
                    .unwrap()
                    .render(RenderOptions::default())
                    .unwrap()
            };
            // 白底上是透出一点白色的红；深色矩形上红色被正片叠底压暗，按不透明度和底色混合。
            let looks = |bitmap: &Bitmap, opacity: f32| {
                let near = |pixel: [u8; 4], bgr: [f32; 3]| {
                    (0..3).all(|i| (f32::from(pixel[i]) - bgr[i]).abs() <= 2.0)
                };
                let rest = 1.0 - opacity;
                let dark = [
                    f32::from(DARK.b) * rest,
                    f32::from(DARK.g) * rest,
                    f32::from(DARK.r),
                ];
                near(bitmap.pixel(70, 40), [255.0 * rest, 255.0 * rest, 255.0])
                    && near(bitmap.pixel(30, 80), dark)
                    && bitmap.pixel(150, 40) == [255; 4]
            };
            let placed = render(session.document());
            assert!(looks(&placed, 0.95));

            session.set_image_opacity(&[id], 0.5).unwrap();
            assert!(looks(&render(session.document()), 0.5));
            let info = summary_of(session, id).unwrap().image.unwrap();
            assert_eq!(info.opacity, Some(0.5));
            session.undo().unwrap();
            assert_eq!(render(session.document()), placed);
            let undone = summary_of(session, id).unwrap().image.unwrap();
            assert_eq!(undone.opacity, Some(0.95));
            session.redo().unwrap();
            assert!(matches!(
                session.set_image_opacity(&[id], 0.2),
                Err(EditError::Component(problem)) if problem.key == "opacity"
            ));

            // 存盘再打开：画面一样，不透明度读得回来，还能接着改、能撤销。
            let saved = session.save_full().unwrap();
            let doc = Document::load_shared(session.lib, saved.bytes, None).unwrap();
            let mut reopened = Session::from_document(session.lib, doc);
            let seal = reopened
                .objects(0)
                .unwrap()
                .into_iter()
                .find(|object| object.image.is_some())
                .unwrap();
            assert_eq!(seal.image, Some(info));
            assert!(looks(&render(reopened.document()), 0.5));
            reopened.set_image_opacity(&[seal.id], 0.8).unwrap();
            assert!(looks(&render(reopened.document()), 0.8));
            let saved = reopened.save_full().unwrap();
            let again = Document::load_shared(session.lib, saved.bytes, None).unwrap();
            assert!(looks(&render(&again), 0.8));
            reopened.undo().unwrap();
            assert!(looks(&render(reopened.document()), 0.5));
            let restored = summary_of(&mut reopened, seal.id).unwrap().image.unwrap();
            assert_eq!(restored.opacity, Some(0.5));

            // 普通图片没有不透明度这一项。
            let asset = ImageAsset::decode("photo.png", png()).unwrap();
            let (plain, _) = session
                .place_image(0, ImageKind::Image, asset, (120.0, 10.0))
                .unwrap();
            let plain_info = summary_of(session, plain).unwrap().image.unwrap();
            assert_eq!(
                (plain_info.kind, plain_info.opacity),
                (ImageKind::Image, None)
            );
            assert!(matches!(
                session.set_image_opacity(&[plain], 0.5),
                Err(EditError::Component(problem)) if problem.key == "opacity"
            ));
        });
    }

    #[test]
    fn signature_image_defaults_to_30_mm_wide() {
        use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

        use crate::component::PT_PER_MM;
        use crate::image_component::{ImageAsset, ImageKind};

        with_session(|session| {
            let mut png = Vec::new();
            PngEncoder::new(&mut png)
                .write_image(
                    &[0, 0, 0, 255].repeat(60 * 20),
                    60,
                    20,
                    ExtendedColorType::Rgba8,
                )
                .unwrap();
            let asset = ImageAsset::decode("sign.png", png).unwrap();
            let (id, _) = session
                .place_image(0, ImageKind::Signature, asset, (10.0, 10.0))
                .unwrap();
            let placed = summary_of(session, id).unwrap();
            let bounds = placed.bounds.unwrap();
            assert!((bounds.width() - 30.0 * PT_PER_MM).abs() < 0.01);
            assert!((bounds.height() - 10.0 * PT_PER_MM).abs() < 0.01);
            let info = placed.image.unwrap();
            assert_eq!(
                (info.kind, info.opacity),
                (ImageKind::Signature, Some(0.95))
            );
        });
    }

    #[test]
    fn checkbox_states_and_label_survive_save_and_reopen() {
        use crate::component::{CheckboxOptions, MARK, PT_PER_MM};

        with_session(|session| {
            let initial = ComponentSpec {
                kind: ComponentKind::Checkbox,
                color: Some("#000000".to_owned()),
                checkbox: Some(CheckboxOptions::default()),
                ..text_spec("", ComponentKind::Checkbox.default_size())
            };
            let (id, _) = session.place_component(0, &initial, (20.0, 65.0)).unwrap();
            assert_eq!(session.component(id).unwrap(), initial);
            let count = |session: &Session<'_>| {
                session
                    .doc
                    .keep_page(0)
                    .unwrap()
                    .object(1)
                    .unwrap()
                    .form_object_count()
            };
            assert_eq!(count(session), 1);

            let checked = ComponentSpec {
                checkbox: Some(CheckboxOptions {
                    state: "check".to_owned(),
                    ..CheckboxOptions::default()
                }),
                ..initial.clone()
            };
            session.update_component(id, &checked).unwrap();
            assert_eq!(count(session), 2);
            let turn = Matrix {
                a: 0.96,
                b: 0.28,
                c: -0.28,
                d: 0.96,
                e: 10.0,
                f: -10.0,
            };
            session.transform(&[id], turn).unwrap();

            let crossed = ComponentSpec {
                content: "PREPAID".to_owned(),
                size: 4.75 * PT_PER_MM,
                color: Some("#2244aa".to_owned()),
                checkbox: Some(CheckboxOptions {
                    state: "cross".to_owned(),
                    label_side: "left".to_owned(),
                    line_width: 0.4 * PT_PER_MM,
                    font_size: 20.0,
                }),
                ..initial
            };
            session.update_component(id, &crossed).unwrap();
            session.undo().unwrap();
            assert_eq!(session.component(id).unwrap(), checked);
            session.redo().unwrap();

            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let object = page.object(1).unwrap();
            assert_eq!(object.form_object_count(), 3);
            assert_eq!(ComponentSpec::read(&object), Some(crossed));
            let matrix = object.matrix().unwrap();
            let height: f32 = object
                .mark_string(MARK, "formHeight")
                .unwrap()
                .parse()
                .unwrap();
            let anchor = turn.apply(20.0, 65.0);
            let actual = matrix.apply(0.0, height);
            assert!((actual.0 - anchor.0).abs() < 0.02 && (actual.1 - anchor.1).abs() < 0.02);
            assert!((matrix.b - turn.b).abs() < 0.001 && (matrix.c - turn.c).abs() < 0.001);

            let chars = page.text().unwrap();
            let extracted: String = (0..chars.char_count())
                .filter_map(|index| chars.unicode(index).and_then(char::from_u32))
                .collect();
            assert!(extracted.contains("PREPAID"), "读取到 {extracted:?}");
        });
    }

    /// 箱号、提单号、空运单号：置入、改参数（左上角不动）、存盘再打开参数都在；校验位不对也能生成。
    #[test]
    fn freight_components_place_update_and_survive_save() {
        use crate::component::OwnedValue;
        let text = |value: &str| OwnedValue::Str(value.to_owned());
        // PDFium 取文字时把连续的空格合成一个，这里也合成一个再比
        let page_text = |page: &pdfium_sys::Page<'_>| {
            let chars = page.text().unwrap();
            let all: String = (0..chars.char_count())
                .filter_map(|index| chars.unicode(index).and_then(char::from_u32))
                .collect();
            all.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        with_session(|session| {
            let container = ComponentSpec {
                kind: ComponentKind::Container,
                extra: [("sealNo".to_owned(), text("ml1234567"))].into(),
                ..text_spec("csqu 305438 3", 10.0)
            };
            let (box_id, _) = session
                .place_component(0, &container, (20.0, 80.0))
                .unwrap();
            let placed = session.component(box_id).unwrap();
            assert_eq!(placed.resolved_extras(), container.resolved_extras());
            assert_eq!(placed.extra.get("layout"), Some(&text("labeled")));
            let before = summary_of(session, box_id).unwrap().bounds.unwrap();
            {
                let page = session.doc.keep_page(0).unwrap();
                let found = page_text(&page);
                assert!(
                    found.contains("CNTR NO.: CSQU3054383 SEAL NO.: ML1234567 TYPE: 40HQ"),
                    "读取到 {found:?}"
                );
            }

            let stacked = ComponentSpec {
                extra: [
                    ("sealNo".to_owned(), text("ML1234567")),
                    ("layout".to_owned(), text("stacked")),
                    ("barcode".to_owned(), text("code128")),
                ]
                .into(),
                ..placed.clone()
            };
            session.update_component(box_id, &stacked).unwrap();
            let after = summary_of(session, box_id).unwrap().bounds.unwrap();
            assert!(
                (after.left - before.left).abs() < 0.5,
                "{before:?} → {after:?}"
            );
            assert!(
                (after.top - before.top).abs() < 0.5,
                "{before:?} → {after:?}"
            );
            assert!(after.height() > before.height() * 3.0);
            // 三行文字和一条码
            let count = session
                .doc
                .keep_page(0)
                .unwrap()
                .object(1)
                .unwrap()
                .form_object_count();
            assert_eq!(count, 4);

            // 校验位不对照样生成，界面上提示
            let awb = ComponentSpec {
                kind: ComponentKind::Awb,
                extra: [("barcode".to_owned(), text("code128"))].into(),
                ..text_spec("99912345670", 10.0)
            };
            let (awb_id, _) = session.place_component(0, &awb, (20.0, 40.0)).unwrap();
            let bl = ComponentSpec {
                kind: ComponentKind::BlNo,
                extra: [
                    ("barcode".to_owned(), text("qr")),
                    ("label".to_owned(), text("HB/L NO.")),
                ]
                .into(),
                ..text_spec("MAEU123456789", 10.0)
            };
            let (bl_id, _) = session.place_component(0, &bl, (150.0, 80.0)).unwrap();

            // 这种组件没有的参数、格式不对的编号：拒绝
            let unknown = ComponentSpec {
                extra: [("display".to_owned(), text("dash"))].into(),
                ..container.clone()
            };
            match session.place_component(0, &unknown, (0.0, 0.0)) {
                Err(EditError::Component(problem)) => assert_eq!(problem.key, "extra"),
                other => panic!("{other:?}"),
            }
            let bad = ComponentSpec {
                content: "CSQX3054383".to_owned(),
                ..container.clone()
            };
            match session.place_component(0, &bad, (0.0, 0.0)) {
                Err(EditError::Component(problem)) => assert_eq!(problem.key, "content"),
                other => panic!("{other:?}"),
            }

            let expected = [
                session.component(box_id).unwrap(),
                session.component(awb_id).unwrap(),
                session.component(bl_id).unwrap(),
            ];
            assert_eq!(expected[0].resolved_extras(), stacked.resolved_extras());
            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let read: Vec<ComponentSpec> = (0..page.object_count())
                .filter_map(|z| ComponentSpec::read(&page.object(z).unwrap()))
                .collect();
            assert_eq!(read, expected);
            let found = page_text(&page);
            assert!(found.contains("MAWB NO. 999-1234 5670"), "读取到 {found:?}");
            assert!(found.contains("HB/L NO. MAEU123456789"), "读取到 {found:?}");
        });
    }

    /// 序号组件按预览序号显示；同一页上内容里写了 {n}、{N} 的组件跟着它显示（《组件参数定义》2.3），
    /// 序号组件放上去、改参数时一起换，记成同一步撤销。一页只能放一个序号组件。
    #[test]
    fn serial_components_drive_placeholders_on_their_page() {
        use crate::component::OwnedValue;
        let number = |value: f64| OwnedValue::Number(value);
        let page_text = |session: &Session<'_>| {
            let page = session.doc.keep_page(0).unwrap();
            let chars = page.text().unwrap();
            let all: String = (0..chars.char_count())
                .filter_map(|index| chars.unicode(index).and_then(char::from_u32))
                .collect();
            all.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        with_session(|session| {
            let (text_id, _) = session
                .place_component(0, &text_spec("CTN {n} OF {N} {{x}}", 10.0), (20.0, 90.0))
                .unwrap();
            assert!(
                page_text(session).contains("CTN 1 OF 1 {x}"),
                "{}",
                page_text(session)
            );

            let serial = ComponentSpec {
                kind: ComponentKind::Serial,
                content: "C/NO. {n}/{N}".to_owned(),
                extra: [
                    ("pad".to_owned(), number(3.0)),
                    ("preview".to_owned(), number(7.0)),
                    ("total".to_owned(), number(120.0)),
                ]
                .into(),
                ..text_spec("", 12.0)
            };
            let (serial_id, _) = session.place_component(0, &serial, (20.0, 60.0)).unwrap();
            let shown = page_text(session);
            assert!(shown.contains("C/NO. 007/120"), "{shown}");
            assert!(shown.contains("CTN 007 OF 120 {x}"), "{shown}");
            let text_before = summary_of(session, text_id).unwrap().bounds.unwrap();

            let next = ComponentSpec {
                extra: [
                    ("pad".to_owned(), number(0.0)),
                    ("preview".to_owned(), number(8.0)),
                    ("total".to_owned(), number(120.0)),
                ]
                .into(),
                ..serial.clone()
            };
            session.update_component(serial_id, &next).unwrap();
            let shown = page_text(session);
            assert!(shown.contains("C/NO. 8/120"), "{shown}");
            assert!(shown.contains("CTN 8 OF 120"), "{shown}");
            let text_after = summary_of(session, text_id).unwrap().bounds.unwrap();
            assert!((text_after.left - text_before.left).abs() < 0.5);
            assert!((text_after.top - text_before.top).abs() < 0.5);
            let history = session.history();
            assert_eq!(history.entries[history.applied - 1].label, "改序号参数");

            session.undo().unwrap();
            assert!(
                page_text(session).contains("CTN 007 OF 120"),
                "{}",
                page_text(session)
            );
            session.undo().unwrap();
            assert!(
                page_text(session).contains("CTN 1 OF 1"),
                "{}",
                page_text(session)
            );
            session.redo().unwrap();
            assert!(
                page_text(session).contains("CTN 007 OF 120"),
                "{}",
                page_text(session)
            );

            match session.place_component(0, &serial, (100.0, 60.0)) {
                Err(EditError::Component(problem)) => {
                    assert_eq!(problem.key, "type");
                    assert!(
                        problem.message.contains("一页只能放一个"),
                        "{}",
                        problem.message
                    );
                }
                other => panic!("{other:?}"),
            }

            // 存盘再打开：标记内容里存的是写的样子，画出来的是换过的
            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let specs: Vec<ComponentSpec> = page
                .objects()
                .filter_map(|object| ComponentSpec::read(&object))
                .collect();
            assert_eq!(specs[0].content, "CTN {n} OF {N} {{x}}");
            assert_eq!(specs[1].kind, ComponentKind::Serial);
            assert_eq!(specs[1].resolved_extras(), serial.resolved_extras());
        });
    }

    /// 大写数量与金额：默认是英文数量；改成人民币大写、再改成带行宽的英文金额，左上角不动，长的分几行；
    /// 存盘再打开参数都在。
    #[test]
    fn amount_words_are_written_wrapped_and_survive_save() {
        use crate::component::{OwnedValue, PT_PER_MM};
        let text = |value: &str| OwnedValue::Str(value.to_owned());
        let page_text = |page: &pdfium_sys::Page<'_>| {
            let chars = page.text().unwrap();
            let all: String = (0..chars.char_count())
                .filter_map(|index| chars.unicode(index).and_then(char::from_u32))
                .collect();
            all.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let lines = |session: &Session<'_>| {
            session
                .doc
                .keep_page(0)
                .unwrap()
                .object(1)
                .unwrap()
                .form_object_count()
        };
        with_session(|session| {
            let quantity = ComponentSpec {
                kind: ComponentKind::AmountWords,
                ..text_spec("1,200", 10.0)
            };
            let (id, _) = session.place_component(0, &quantity, (20.0, 80.0)).unwrap();
            {
                let page = session.doc.keep_page(0).unwrap();
                let found = page_text(&page);
                assert!(
                    found.contains("SAY TOTAL ONE THOUSAND TWO HUNDRED (1,200) CARTONS ONLY."),
                    "读取到 {found:?}"
                );
            }
            let before = summary_of(session, id).unwrap().bounds.unwrap();

            let renminbi = ComponentSpec {
                content: "16,409.02".to_owned(),
                extra: [("mode".to_owned(), text("amountCny"))].into(),
                ..quantity.clone()
            };
            session.update_component(id, &renminbi).unwrap();
            {
                let page = session.doc.keep_page(0).unwrap();
                let found = page_text(&page);
                assert!(
                    found.contains("人民币壹万陆仟肆佰零玖元零贰分"),
                    "读取到 {found:?}"
                );
            }

            let english = ComponentSpec {
                content: "1,234,567.89".to_owned(),
                extra: [
                    ("mode".to_owned(), text("amountEn")),
                    (
                        "maxWidth".to_owned(),
                        OwnedValue::Number(f64::from(60.0 * PT_PER_MM)),
                    ),
                ]
                .into(),
                ..quantity.clone()
            };
            session.update_component(id, &english).unwrap();
            let after = summary_of(session, id).unwrap().bounds.unwrap();
            assert!(
                (after.left - before.left).abs() < 0.5,
                "{before:?} → {after:?}"
            );
            assert!(
                (after.top - before.top).abs() < 0.5,
                "{before:?} → {after:?}"
            );
            assert!(after.width() <= 60.0 * PT_PER_MM + 0.5, "{after:?}");
            assert!(lines(session) >= 3, "分成了 {} 行", lines(session));

            // 金额写成数量的格式（有小数）：拒绝
            let bad = ComponentSpec {
                content: "20.5".to_owned(),
                ..quantity.clone()
            };
            match session.update_component(id, &bad) {
                Err(EditError::Component(problem)) => assert_eq!(problem.key, "content"),
                other => panic!("{other:?}"),
            }

            let expected = session.component(id).unwrap();
            assert_eq!(expected.resolved_extras(), english.resolved_extras());
            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let object = page.object(1).unwrap();
            assert_eq!(ComponentSpec::read(&object), Some(expected));
            let found = page_text(&page);
            assert!(
                found.contains("SAY U.S. DOLLARS ONE MILLION TWO HUNDRED THIRTY-FOUR THOUSAND"),
                "读取到 {found:?}"
            );
        });
    }

    /// 交给 Zint 的七种条码都能按默认参数放上去，存盘再打开参数都在。模块宽度按打印机分辨率取整；
    /// 改参数时左上角不动；校验位不对、GS1 数据不对时拒绝，说明是中文。
    #[test]
    fn zint_barcodes_place_update_and_survive_save() {
        use crate::component::{OwnedValue, PT_PER_MM};
        // 可读文字分成几段，中间的空格不算
        let page_text = |page: &pdfium_sys::Page<'_>| {
            let chars = page.text().unwrap();
            (0..chars.char_count())
                .filter_map(|index| chars.unicode(index).and_then(char::from_u32))
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        };
        let kinds = [
            ComponentKind::Gs1128,
            ComponentKind::Code39,
            ComponentKind::Ean13,
            ComponentKind::UpcA,
            ComponentKind::Itf14,
            ComponentKind::DataMatrix,
            ComponentKind::Pdf417,
        ];
        with_session(|session| {
            let mut ids = Vec::new();
            for (index, kind) in kinds.into_iter().enumerate() {
                let spec = ComponentSpec {
                    kind,
                    ..text_spec(&kind.default_content(), kind.default_size())
                };
                let at = (
                    10.0 + (index % 2) as f32 * 300.0,
                    100.0 + (index / 2) as f32 * 160.0,
                );
                let (id, _) = session.place_component(0, &spec, at).unwrap();
                ids.push(id);
            }
            // EAN-13 的 0.33 mm 在 203 dpi 上取整成 3 个点；95 个模块加 18 个模块的静区
            let ean = summary_of(session, ids[2]).unwrap().bounds.unwrap();
            let module = 3.0 * 72.0 / 203.0;
            assert!((ean.width() - 113.0 * module).abs() < 0.5, "{ean:?}");
            {
                let page = session.doc.keep_page(0).unwrap();
                let found = page_text(&page);
                for digits in ["(00)123456789012345675", "MAG-0001", "036000291452"] {
                    assert!(found.contains(digits), "读取到 {found:?}");
                }
            }

            // 不显示可读文字、改成不取整：左上角不动，矮了也窄了
            let plain = ComponentSpec {
                extra: [
                    ("showText".to_owned(), OwnedValue::Bool(false)),
                    ("printerDpi".to_owned(), OwnedValue::Str("none".to_owned())),
                ]
                .into(),
                ..session.component(ids[2]).unwrap()
            };
            session.update_component(ids[2], &plain).unwrap();
            let after = summary_of(session, ids[2]).unwrap().bounds.unwrap();
            assert!((after.left - ean.left).abs() < 0.5, "{ean:?} → {after:?}");
            assert!((after.top - ean.top).abs() < 0.5, "{ean:?} → {after:?}");
            assert!(after.height() < ean.height() && after.width() < ean.width());
            assert!((after.width() - 113.0 * 0.33 * PT_PER_MM).abs() < 0.5);

            // Code 39 可以写占位符，按这一页的序号（没有序号组件时是 1）
            let boxed = ComponentSpec {
                content: "BOX {n}".to_owned(),
                ..session.component(ids[1]).unwrap()
            };
            session.update_component(ids[1], &boxed).unwrap();
            assert!(page_text(&session.doc.keep_page(0).unwrap()).contains("BOX1"));

            let spec = |kind: ComponentKind, content: &str| ComponentSpec {
                kind,
                ..text_spec(content, kind.default_size())
            };
            let rejected = |session: &mut Session<'_>, spec: ComponentSpec| match session
                .place_component(0, &spec, (0.0, 0.0))
            {
                Err(EditError::Component(problem)) => {
                    assert_eq!(problem.key, "content");
                    problem.message
                }
                other => panic!("{other:?}"),
            };
            assert_eq!(
                rejected(session, spec(ComponentKind::Ean13, "6901234567890")),
                "校验位应为 2，正确的内容是 6901234567892"
            );
            assert_eq!(
                rejected(
                    session,
                    spec(ComponentKind::Gs1128, "(00)123456789012345670")
                ),
                "应用标识符 (00) 的校验位应为 5"
            );
            assert_eq!(
                rejected(session, spec(ComponentKind::Code39, "mag")),
                "内容只能写数字、大写字母和 - . 空格 $ / + %"
            );
            // 纠错级别 8 时 PDF417 只装得下四百多个码字
            let strong = ComponentSpec {
                extra: [("pdf417Ec".to_owned(), OwnedValue::Str("8".to_owned()))].into(),
                ..spec(ComponentKind::Pdf417, &"A".repeat(1000))
            };
            assert_eq!(rejected(session, strong), "内容太长，PDF417 装不下");

            let expected: Vec<ComponentSpec> = ids
                .iter()
                .map(|id| session.component(*id).unwrap())
                .collect();
            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let read: Vec<ComponentSpec> = (0..page.object_count())
                .filter_map(|z| ComponentSpec::read(&page.object(z).unwrap()))
                .collect();
            assert_eq!(read, expected);
        });
    }

    #[test]
    fn date_component_preserves_calendar_day_and_pose_when_reformatted() {
        with_session(|session| {
            let initial = ComponentSpec {
                kind: ComponentKind::Date,
                date_format: Some("YYYY-MM-DD".to_owned()),
                ..text_spec("2026-05-06", 12.0)
            };
            let (id, _) = session.place_component(0, &initial, (20.0, 70.0)).unwrap();
            let turn = Matrix {
                a: 0.8,
                b: 0.6,
                c: -0.6,
                d: 0.8,
                e: 20.0,
                f: -5.0,
            };
            session.transform(&[id], turn).unwrap();
            let anchor = turn.apply(20.0, 70.0);
            let updated = ComponentSpec {
                date_format: Some("MMM. DD, YYYY".to_owned()),
                size: 18.0,
                ..initial.clone()
            };
            session.update_component(id, &updated).unwrap();
            session.undo().unwrap();
            assert_eq!(session.component(id).unwrap(), initial);
            session.redo().unwrap();

            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let object = page.object(1).unwrap();
            assert_eq!(ComponentSpec::read(&object), Some(updated));
            let matrix = object.matrix().unwrap();
            let actual_anchor = matrix.apply(0.0, 18.0);
            assert!((actual_anchor.0 - anchor.0).abs() < 0.02);
            assert!((actual_anchor.1 - anchor.1).abs() < 0.02);
            assert!((matrix.b - turn.b).abs() < 0.001 && (matrix.c - turn.c).abs() < 0.001);
            let chars = page.text().unwrap();
            let extracted: String = (0..chars.char_count())
                .filter_map(|index| chars.unicode(index).and_then(char::from_u32))
                .collect();
            assert!(extracted.contains("MAY 06, 2026"), "读取到 {extracted:?}");
        });
    }

    #[test]
    fn text_stamp_keeps_its_anchor_and_rotation_when_edited() {
        with_session(|session| {
            let initial = ComponentSpec {
                kind: ComponentKind::TextStamp,
                content: "COPY".to_owned(),
                size: 16.0,
                ec_level: None,
                color: Some("#c62828".to_owned()),
                border: Some("double".to_owned()),
                date_format: None,
                checkbox: None,
                extra: Default::default(),
            };
            let (id, _) = session.place_component(0, &initial, (34.0, 70.0)).unwrap();
            let pose = |session: &Session<'_>| {
                let page = session.doc.keep_page(0).unwrap();
                let form = page.object(1).unwrap();
                let height: f32 = form
                    .mark_string(crate::component::MARK, "formHeight")
                    .unwrap()
                    .parse()
                    .unwrap();
                let matrix = form.matrix().unwrap();
                (matrix.apply(0.0, height), matrix)
            };
            let ((left, top), _) = pose(session);
            assert!((left - 34.0).abs() < 0.02 && (top - 70.0).abs() < 0.02);
            let rotation = Matrix {
                a: 0.8,
                b: 0.6,
                c: -0.6,
                d: 0.8,
                e: 33.0,
                f: -15.0,
            };
            session.transform(&[id], rotation).unwrap();
            let (anchor, rotated) = pose(session);
            let edited = ComponentSpec {
                content: "ORIGINAL\nNOV. 06, 2026".to_owned(),
                size: 13.0,
                color: Some("#2244aa".to_owned()),
                border: Some("rounded".to_owned()),
                ..initial.clone()
            };
            assert_eq!(
                session.update_component(id, &edited).unwrap().pages[0].modified,
                vec![id]
            );
            session.undo().unwrap();
            assert_eq!(session.component(id).unwrap(), initial);
            session.redo().unwrap();
            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let form = page.object(1).unwrap();
            assert_eq!(form.kind(), pdfium_sys::ObjectKind::Form);
            let height: f32 = form
                .mark_string(crate::component::MARK, "formHeight")
                .unwrap()
                .parse()
                .unwrap();
            let matrix = form.matrix().unwrap();
            let actual = matrix.apply(0.0, height);
            assert!((actual.0 - anchor.0).abs() < 0.02 && (actual.1 - anchor.1).abs() < 0.02);
            assert!((matrix.b - rotated.b).abs() < 0.001);
            assert!((matrix.c - rotated.c).abs() < 0.001);
            assert_eq!(ComponentSpec::read(&form), Some(edited));
        });
    }

    #[test]
    fn qr_component_uses_vector_white_background_and_round_trips() {
        with_session(|session| {
            let initial = ComponentSpec {
                kind: ComponentKind::Qr,
                content: "BL-0042".to_owned(),
                size: ComponentKind::Qr.default_size(),
                ec_level: Some("M".to_owned()),
                color: None,
                border: None,
                date_format: None,
                checkbox: None,
                extra: Default::default(),
            };
            let (id, _) = session.place_component(0, &initial, (15.0, 50.0)).unwrap();
            let placed = summary_of(session, id).unwrap();
            assert!(placed.added);
            assert_eq!(placed.kind, pdfium_sys::ObjectKind::Form);
            let bounds = placed.bounds.unwrap();
            assert!((bounds.width() - 29.0 * initial.size).abs() < 0.01);

            let updated = ComponentSpec {
                content: "提单号：0042\n第二行".to_owned(),
                size: 2.0,
                ec_level: Some("Q".to_owned()),
                ..initial.clone()
            };
            let change = session.update_component(id, &updated).unwrap();
            assert_eq!(change.pages[0].modified, vec![id]);
            let updated_bounds = summary_of(session, id).unwrap().bounds.unwrap();
            assert!((updated_bounds.left - bounds.left).abs() < 0.01);
            assert!((updated_bounds.top - bounds.top).abs() < 0.01);

            session.undo().unwrap();
            assert_eq!(session.component(id).unwrap(), initial);
            session.redo().unwrap();
            let saved = session.save_full().unwrap();
            let opened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = opened.page(0).unwrap();
            let form = page.object(1).unwrap();
            assert_eq!(form.kind(), pdfium_sys::ObjectKind::Form);
            assert_eq!(ComponentSpec::read(&form), Some(updated));
            let bitmap = page.render(pdfium_sys::RenderOptions::default()).unwrap();
            // 原有矩形在这点是深色，QR 的左侧静区把它盖成白色。
            assert_eq!(bitmap.pixel(17, 78), [255, 255, 255, 255]);
        });
    }

    /// 置入、改参数、撤销、重做：编号不变，改参数时左上角留在原处，参数从对象的标记内容读回来。
    #[test]
    fn component_place_update_undo_round_trip() {
        with_session(|session| {
            let (id, change) = session
                .place_component(0, &barcode_spec("ABC-123", 30.0), (100.0, 90.0))
                .unwrap();
            assert_eq!(change.version, 1);
            assert_eq!(change.pages[0].added, vec![id]);
            let placed = summary_of(session, id).expect("置入了");
            assert_eq!(placed.z, 1, "插在最上面");
            assert!(placed.added);
            assert!(
                !session.objects(0).unwrap()[0].added,
                "原有的矩形不是新加的"
            );
            assert_eq!(placed.component, Some(barcode_spec("ABC-123", 30.0)));
            let bounds = placed.bounds.unwrap();
            assert!((bounds.left - 100.0).abs() < 0.01 && (bounds.top - 90.0).abs() < 0.01);
            assert!((bounds.height() - 30.0).abs() < 0.01);
            // 11 个模块 × (起始 + 7 个字符 + 校验) + 终止 13 个模块，终止符以条结尾
            assert!(
                (bounds.width() - (11.0 * 9.0 + 13.0)).abs() < 0.01,
                "{bounds:?}"
            );
            assert_eq!(
                session.hit_test(0, 110.0, 75.0, HitMode::Top).unwrap()[0].id,
                id
            );

            let change = session
                .update_component(id, &barcode_spec("42", 20.0))
                .unwrap();
            assert_eq!(change.pages[0].modified, vec![id]);
            let updated = summary_of(session, id).expect("编号不变");
            assert_eq!(updated.component, Some(barcode_spec("42", 20.0)));
            let now = updated.bounds.unwrap();
            assert!((now.left - 100.0).abs() < 0.01 && (now.top - 90.0).abs() < 0.01);
            assert!(now.width() < bounds.width());

            // 组件也能像别的对象一样移动；改参数沿用移动后的左上角。
            session
                .transform(&[id], Matrix::translation(-50.0, 0.0))
                .unwrap();
            session
                .update_component(id, &text_spec("Hello", 10.0))
                .unwrap();
            let text = summary_of(session, id).unwrap();
            assert_eq!(text.kind, pdfium_sys::ObjectKind::Form);
            assert!((text.bounds.unwrap().left - 50.0).abs() < 1.5);
            assert_eq!(
                applied_labels(session),
                [
                    "置入 Code 128",
                    "改 Code 128 参数",
                    "移动 1 个对象",
                    "改文本参数"
                ]
            );

            for _ in 0..3 {
                session.undo().unwrap();
            }
            assert_eq!(
                summary_of(session, id).unwrap().component,
                Some(barcode_spec("ABC-123", 30.0))
            );
            assert_eq!(session.undo().unwrap().pages[0].removed, vec![id]);
            assert!(summary_of(session, id).is_none());
            assert_eq!(session.redo().unwrap().pages[0].added, vec![id]);
            assert_eq!(summary_of(session, id).unwrap().z, 1);

            // 原有的矩形不是组件
            let rect = session.objects(0).unwrap()[0].id;
            assert!(matches!(
                session.update_component(rect, &text_spec("x", 10.0)),
                Err(EditError::NotComponent(_))
            ));
            assert!(matches!(
                session.place_component(0, &text_spec(" \n ", 10.0), (10.0, 90.0)),
                Err(EditError::Component(_))
            ));
            let history = session.history();
            assert_eq!(
                (history.applied, history.entries.len()),
                (1, 4),
                "失败的命令不进历史，也不清掉重做"
            );
        });
    }

    /// 把一组条码画成 PPM 交给 ZXing 识别（`tests/prototypes/components/check_code128.py`）。
    /// 平时不跑：`MAGPDF_COMPONENT_DUMP=<目录> cargo test -p magpdf-engine -- --ignored dump_code128`。
    #[test]
    #[ignore = "给 ZXing 识别用，要指定输出目录"]
    fn dump_code128_samples_for_zxing() {
        let Some(dir) = std::env::var_os("MAGPDF_COMPONENT_DUMP") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let printable: String = (' '..='~').collect();
        let samples = [
            "ABC-123",
            "0042",
            "1234567890",
            "12345",
            "Hello World!",
            "MAG/BL-2026-0001",
            " lead and trail ",
            &printable[..48],
            &printable[48..],
        ];
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let mut expected = String::new();
        for (index, content) in samples.iter().enumerate() {
            let mut session = Session::create(&lib).unwrap();
            let width = 40.0 + 11.0 * (content.len() as f32 + 3.0) + 13.0;
            session.add_blank_page(width, 60.0).unwrap();
            session
                .place_component(0, &barcode_spec(content, 40.0), (20.0, 50.0))
                .unwrap();
            let bitmap = session
                .page(0)
                .unwrap()
                .render(pdfium_sys::RenderOptions {
                    scale: 2.0,
                    ..Default::default()
                })
                .unwrap();
            let mut ppm = format!("P6\n{} {}\n255\n", bitmap.width(), bitmap.height()).into_bytes();
            for y in 0..bitmap.height() {
                for x in 0..bitmap.width() {
                    let [b, g, r, _] = bitmap.pixel(x, y);
                    ppm.extend_from_slice(&[r, g, b]);
                }
            }
            std::fs::write(dir.join(format!("code128-{index}.ppm")), ppm).unwrap();
            expected.push_str(content);
            expected.push('\n');
        }
        std::fs::write(dir.join("expected.txt"), expected).unwrap();
    }

    /// 把交给 Zint 的几种条码画成 PPM 交给 ZXing 识别（`tests/prototypes/components/check_barcodes.py`）。
    /// 平时不跑：`MAGPDF_COMPONENT_DUMP=<目录> cargo test -p magpdf-engine -- --ignored dump_zint`。
    /// `samples.jsonl` 一行一个样本：文件名、ZXing 的码制名、应该识别出的内容。
    #[test]
    #[ignore = "给 ZXing 识别用，要指定输出目录"]
    fn dump_zint_samples_for_zxing() {
        use crate::component::OwnedValue;
        let Some(dir) = std::env::var_os("MAGPDF_COMPONENT_DUMP") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text = |value: &str| OwnedValue::Str(value.to_owned());
        let on = OwnedValue::Bool(true);
        let gs1 = "(01)09501101530003(17)261231(10)AB-12";
        #[rustfmt::skip]
        // 种类、内容、特有参数、ZXing 的码制名、应该识别出的内容
        type Sample<'a> = (ComponentKind, &'a str, Vec<(&'a str, OwnedValue)>, &'a str, &'a str);
        let samples: Vec<Sample<'_>> = vec![
            (
                ComponentKind::Gs1128,
                "(00)123456789012345675",
                vec![],
                "Code128",
                "(00)123456789012345675",
            ),
            (ComponentKind::Gs1128, gs1, vec![], "Code128", gs1),
            (
                ComponentKind::Code39,
                "MAG-0001",
                vec![],
                "Code39",
                "MAG-0001",
            ),
            // ZXing 总按 Full ASCII 读，$ / + % 当成换码字符，样本里不放
            (
                ComponentKind::Code39,
                "MAG-1. 23",
                vec![],
                "Code39",
                "MAG-1. 23",
            ),
            (
                ComponentKind::Code39,
                "CODE 39",
                vec![],
                "Code39",
                "CODE 39",
            ),
            (
                ComponentKind::Code39,
                "MAG-0001",
                vec![("checkDigit", on.clone())],
                "Code39",
                "MAG-0001%",
            ),
            (
                ComponentKind::Ean13,
                "690123456789",
                vec![],
                "EAN13",
                "6901234567892",
            ),
            (
                ComponentKind::Ean13,
                "5901234123457",
                vec![("showText", OwnedValue::Bool(false))],
                "EAN13",
                "5901234123457",
            ),
            // ZXing 把 UPC-A 读成前面补 0 的 13 位
            (
                ComponentKind::UpcA,
                "03600029145",
                vec![],
                "UPCA",
                "0036000291452",
            ),
            (
                ComponentKind::Itf14,
                "1540014128876",
                vec![],
                "ITF",
                "15400141288763",
            ),
            (
                ComponentKind::Itf14,
                "15400141288763",
                vec![("bearer", text("topBottom"))],
                "ITF",
                "15400141288763",
            ),
            (
                ComponentKind::Itf14,
                "15400141288763",
                vec![("bearer", text("none"))],
                "ITF",
                "15400141288763",
            ),
            (
                ComponentKind::DataMatrix,
                "MAG-DM-0001",
                vec![],
                "DataMatrix",
                "MAG-DM-0001",
            ),
            (
                ComponentKind::DataMatrix,
                "提单 MAEU123456789",
                vec![],
                "DataMatrix",
                "提单 MAEU123456789",
            ),
            (
                ComponentKind::DataMatrix,
                "AB12",
                vec![("shape", text("any"))],
                "DataMatrix",
                "AB12",
            ),
            (
                ComponentKind::DataMatrix,
                gs1,
                vec![("gs1", on.clone())],
                "DataMatrix",
                gs1,
            ),
            (
                ComponentKind::Pdf417,
                "MAG-PDF417-0001",
                vec![],
                "PDF417",
                "MAG-PDF417-0001",
            ),
            (
                ComponentKind::Pdf417,
                "提单号 MAEU123456789\n第二行",
                vec![("pdf417Ec", text("5"))],
                "PDF417",
                "提单号 MAEU123456789\n第二行",
            ),
        ];
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let mut lines = String::new();
        for (index, (kind, content, extra, format, expected)) in samples.into_iter().enumerate() {
            let spec = ComponentSpec {
                kind,
                extra: extra
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value))
                    .collect(),
                ..text_spec(content, kind.default_size())
            };
            // 先在大页上量出条码多大，再放到四周留 20 pt 的页上
            let mut measure = Session::create(&lib).unwrap();
            measure.add_blank_page(2000.0, 2000.0).unwrap();
            let (id, _) = measure.place_component(0, &spec, (0.0, 2000.0)).unwrap();
            let bounds = summary_of(&mut measure, id).unwrap().bounds.unwrap();
            let mut session = Session::create(&lib).unwrap();
            let (width, height) = (bounds.width() + 40.0, bounds.height() + 40.0);
            session.add_blank_page(width, height).unwrap();
            session
                .place_component(0, &spec, (20.0, height - 20.0))
                .unwrap();
            let bitmap = session
                .page(0)
                .unwrap()
                .render(pdfium_sys::RenderOptions {
                    scale: 3.0,
                    ..Default::default()
                })
                .unwrap();
            let mut ppm = format!("P6\n{} {}\n255\n", bitmap.width(), bitmap.height()).into_bytes();
            for y in 0..bitmap.height() {
                for x in 0..bitmap.width() {
                    let [b, g, r, _] = bitmap.pixel(x, y);
                    ppm.extend_from_slice(&[r, g, b]);
                }
            }
            let file = format!("{}-{index}.ppm", kind.name());
            std::fs::write(dir.join(&file), ppm).unwrap();
            lines.push_str(
                &serde_json::json!({ "file": file, "format": format, "text": expected })
                    .to_string(),
            );
            lines.push('\n');
        }
        std::fs::write(dir.join("samples.jsonl"), lines).unwrap();
    }

    /// 文字的包围盒顶边在字形上，不在放置时的锚点上：改参数要按锚点重新生成，改几次都不能往下漂。
    #[test]
    fn updating_text_keeps_its_anchor() {
        with_session(|session| {
            let (id, _) = session
                .place_component(0, &text_spec("Hello", 12.0), (20.0, 90.0))
                .unwrap();
            let start = summary_of_bounds(session, id);
            for content in ["Hello", "Hello", "World", "x", "Hello"] {
                session
                    .update_component(id, &text_spec(content, 12.0))
                    .unwrap();
            }
            let after = summary_of_bounds(session, id);
            assert!(
                (after.top - start.top).abs() < 0.01 && (after.left - start.left).abs() < 0.01,
                "{start:?} -> {after:?}"
            );
            // 换字号再换回来，也回到原处
            session
                .update_component(id, &text_spec("Hello", 30.0))
                .unwrap();
            session
                .update_component(id, &text_spec("Hello", 12.0))
                .unwrap();
            let back = summary_of_bounds(session, id);
            assert!((back.top - start.top).abs() < 0.01, "{start:?} -> {back:?}");
        });
    }

    /// 页面上的字（去掉空白）和各自的框，按内容流的先后。
    fn glyph_boxes(session: &Session<'_>) -> Vec<(char, Rect)> {
        let page = session.doc.keep_page(0).unwrap();
        let chars = page.text().unwrap();
        (0..chars.char_count())
            .filter_map(|i| Some((char::from_u32(chars.unicode(i)?)?, chars.char_box(i)?)))
            .filter(|(c, _)| !c.is_whitespace())
            .collect()
    }

    /// 几段字（按去掉空白后的字数切）各自的左右边。
    fn line_edges(boxes: &[(char, Rect)], lengths: &[usize]) -> Vec<(f32, f32)> {
        let mut start = 0;
        lengths
            .iter()
            .map(|&length| {
                let line = &boxes[start..start + length];
                start += length;
                (
                    line.iter().map(|(_, r)| r.left).fold(f32::MAX, f32::min),
                    line.iter().map(|(_, r)| r.right).fold(f32::MIN, f32::max),
                )
            })
            .collect()
    }

    /// 多行文本（P2 的手动换行）：一个 Form，每行一个文字对象；开头的空格算缩进；靠右、居中按最长的一行；
    /// 行距改了框跟着变高，左上角不动；转过之后改参数照样保留旋转；可以撤销；存盘再打开参数还在。
    #[test]
    fn multiline_text_aligns_lines_and_keeps_its_corner() {
        use crate::component::OwnedValue;

        with_session(|session| {
            let indented = "SHIPPER:\n  MAGPDF CO., LTD.\nSHANGHAI";
            // 去掉空白后三行各有几个字
            let lengths = [8, 14, 8];
            let (id, _) = session
                .place_component(0, &text_spec(indented, 10.0), (20.0, 90.0))
                .unwrap();
            let placed = summary_of(session, id).unwrap();
            assert_eq!(placed.kind, pdfium_sys::ObjectKind::Form);
            assert_eq!(placed.component, Some(text_component(indented, 10.0)));
            let start = placed.bounds.unwrap();
            assert!(
                (start.top - 90.0).abs() < 0.1 && (start.left - 20.0).abs() < 1.0,
                "左上角在放下的地方：{start:?}"
            );
            assert_eq!(
                page_text(&session.doc.keep_page(0).unwrap()),
                "SHIPPER:MAGPDFCO.,LTD.SHANGHAI"
            );
            let boxes = glyph_boxes(session);
            let edges = line_edges(&boxes, &lengths);
            // 两个空格（Helvetica 的空格 0.278 em）的缩进
            let indent = edges[1].0 - edges[0].0;
            assert!((4.5..7.0).contains(&indent), "缩进 {indent}");
            // 第一行和第三行的 S 差两个行距（默认 1.2 倍字号）
            assert!(
                ((boxes[0].1.bottom - boxes[22].1.bottom) - 24.0).abs() < 0.01,
                "{boxes:?}"
            );

            // 靠右、行距 2 倍：每行的右边对齐；框变高 2 × 8 pt，左上角不动
            let right = ComponentSpec {
                extra: [
                    ("align".to_owned(), OwnedValue::Str("right".to_owned())),
                    ("lineHeight".to_owned(), OwnedValue::Number(2.0)),
                ]
                .into(),
                ..text_spec(indented, 10.0)
            };
            session.update_component(id, &right).unwrap();
            let now = summary_of_bounds(session, id);
            assert!((now.top - start.top).abs() < 0.05, "{start:?} → {now:?}");
            assert!(
                ((now.height() - start.height()) - 16.0).abs() < 0.05,
                "{start:?} → {now:?}"
            );
            let boxes = glyph_boxes(session);
            let edges = line_edges(&boxes, &lengths);
            for (left, line_right) in &edges {
                assert!(
                    (line_right - edges[1].1).abs() < 0.5 && *left >= edges[1].0,
                    "{edges:?}"
                );
            }
            assert!(((boxes[0].1.bottom - boxes[22].1.bottom) - 40.0).abs() < 0.01);

            // 居中（不缩进时）：每行的中线对齐
            let centered = ComponentSpec {
                content: "SHIPPER:\nMAGPDF CO., LTD.\nSHANGHAI".to_owned(),
                extra: [("align".to_owned(), OwnedValue::Str("center".to_owned()))].into(),
                ..text_spec("", 10.0)
            };
            session.update_component(id, &centered).unwrap();
            let edges = line_edges(&glyph_boxes(session), &lengths);
            let middle = |(left, right): (f32, f32)| (left + right) / 2.0;
            for line in &edges {
                assert!((middle(*line) - middle(edges[1])).abs() < 0.6, "{edges:?}");
            }

            // 转过之后改内容：旋转和框的左上角都保留
            let pose = |session: &Session<'_>| {
                let page = session.doc.keep_page(0).unwrap();
                let form = page.object(1).unwrap();
                let height: f32 = form
                    .mark_string(crate::component::MARK, "formHeight")
                    .unwrap()
                    .parse()
                    .unwrap();
                let matrix = form.matrix().unwrap();
                (matrix.apply(0.0, height), matrix)
            };
            session
                .transform(
                    &[id],
                    Matrix {
                        a: 0.8,
                        b: 0.6,
                        c: -0.6,
                        d: 0.8,
                        e: 60.0,
                        f: -10.0,
                    },
                )
                .unwrap();
            let (anchor, rotated) = pose(session);
            let shorter = ComponentSpec {
                content: "SHIPPER:\nMAGPDF".to_owned(),
                ..centered.clone()
            };
            session.update_component(id, &shorter).unwrap();
            let (moved, matrix) = pose(session);
            assert!((moved.0 - anchor.0).abs() < 0.02 && (moved.1 - anchor.1).abs() < 0.02);
            assert!((matrix.b - rotated.b).abs() < 0.001 && (matrix.c - rotated.c).abs() < 0.001);
            session.undo().unwrap();
            assert_eq!(session.component(id).unwrap().content, centered.content);
            session.redo().unwrap();

            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let form = page.object(1).unwrap();
            assert_eq!(form.form_object_count(), 2, "一行一个文字对象");
            assert_eq!(
                ComponentSpec::read(&form),
                Some(ComponentSpec {
                    extra: shorter.marked_extras(),
                    ..shorter
                })
            );
        });
    }

    /// P2 以前的文本组件是一个文字对象（标记里没有 formHeight）：改参数时换成 Form，字形留在原来的位置；
    /// 以后再改就按 Form 保留左上角。颜色照 PDFium 存出来的样子写成 RGB（灰度会被保真校验拦下）。
    #[test]
    fn legacy_single_line_text_component_becomes_a_form_in_place() {
        use crate::component::OwnedValue;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let pdf = single_page_pdf(
            b"/MagComponent << /type (text) /content (Hello) /size (12) >> BDC \
              BT 0 0 0 rg /F1 12 Tf 1 0 0 1 20 78 Tm (Hello) Tj ET EMC",
            "<< /Font << /F1 5 0 R >> >>",
            &[b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"],
        );
        let doc = pdfium_sys::Document::load_bytes(&lib, pdf, None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        let legacy = session
            .objects(0)
            .unwrap()
            .into_iter()
            .find(|o| o.component.is_some())
            .expect("旧的文本组件");
        assert_eq!(legacy.kind, pdfium_sys::ObjectKind::Text);
        assert_eq!(legacy.component, Some(text_spec("Hello", 12.0)));
        let before = legacy.bounds.unwrap();

        // 参数和现在一样：什么也不做
        let version = session.version();
        session
            .update_component(legacy.id, &text_spec("Hello", 12.0))
            .unwrap();
        assert_eq!(session.version(), version);
        let kept = summary_of(&mut session, legacy.id).unwrap();
        assert_eq!(kept.kind, pdfium_sys::ObjectKind::Text);

        // 单行时行距不影响字形的位置
        let mut spaced = text_spec("Hello", 12.0);
        spaced
            .extra
            .insert("lineHeight".to_owned(), OwnedValue::Number(1.5));
        session.update_component(legacy.id, &spaced).unwrap();
        let after = summary_of(&mut session, legacy.id).unwrap();
        assert_eq!(after.kind, pdfium_sys::ObjectKind::Form);
        let now = after.bounds.unwrap();
        assert!(
            (now.left - before.left).abs() < 0.01
                && (now.top - before.top).abs() < 0.01
                && (now.bottom - before.bottom).abs() < 0.01,
            "{before:?} → {now:?}"
        );

        session
            .update_component(legacy.id, &text_spec("Hello\nWorld", 12.0))
            .unwrap();
        // 各行的起点对齐，W 的字形比 H 靠左一点：比第一行的 H
        let two = summary_of_bounds(&mut session, legacy.id);
        let h = glyph_boxes(&session)[0].1;
        assert!(
            (h.left - before.left).abs() < 0.01 && (two.top - before.top).abs() < 0.01,
            "{before:?} → {h:?} {two:?}"
        );
        assert!(two.bottom < before.bottom - 12.0);
    }

    /// 多行文本里有中文的行共用一份子集字体，全是英文的行用 Helvetica。没有覆盖中文的字体时跳过。
    #[test]
    fn chinese_multiline_text_shares_one_subset() {
        use magpdf_text::compose::new_text_object;
        use magpdf_text::fontmatch::Family;

        with_session(|session| {
            let probe = {
                let page = session.doc.page(0).unwrap();
                new_text_object(
                    &session.doc,
                    &page,
                    "收货人上海",
                    12.0,
                    Matrix::IDENTITY,
                    Family::Hei,
                )
                .map(|made| page.destroy_object(made.object))
            };
            if probe.is_err() {
                eprintln!("跳过：这台机器上没有覆盖中文的字体");
                return;
            }
            let content = "收货人：\n\nSHANGHAI 上海\nSHANGHAI, CHINA";
            let (id, _) = session
                .place_component(0, &text_spec(content, 12.0), (20.0, 90.0))
                .unwrap();
            assert_eq!(
                page_text(&session.doc.keep_page(0).unwrap()),
                "收货人：SHANGHAI上海SHANGHAI,CHINA"
            );
            let page = session.doc.keep_page(0).unwrap();
            let form = page.object(1).unwrap();
            let fonts: Vec<String> = form
                .form_objects()
                .map(|line| line.font().unwrap().base_name())
                .collect();
            assert_eq!(fonts.len(), 3, "空行不画字");
            assert_eq!(fonts[0], fonts[1], "{fonts:?}");
            assert_eq!(fonts[2], "Helvetica", "{fonts:?}");
            drop(page);
            // 空着的第二行照样占一行：两行字差两个行距
            let boxes = glyph_boxes(session);
            let first = boxes[0].1;
            let last = boxes.iter().find(|(c, _)| *c == 'S').unwrap().1;
            assert!(first.bottom - last.bottom > 2.0 * 14.4 - 3.0, "{boxes:?}");
            assert!(summary_of(session, id).is_some());
        });
    }

    /// 中文的文本组件：嵌一份只含这些字的系统字体子集；参数从标记内容读回来还是原来的字；改几次不漂；
    /// 存盘再打开，参数和提取出来的文字都对。没有覆盖中文的字体时跳过（GitHub 的 Windows 机器上就缺）。
    #[test]
    fn chinese_text_components_embed_a_subset_and_round_trip() {
        use magpdf_text::compose::new_text_object;
        use magpdf_text::fontmatch::Family;
        use pdfium_sys::Document;

        with_session(|session| {
            let probe = {
                let page = session.doc.page(0).unwrap();
                new_text_object(
                    &session.doc,
                    &page,
                    "提单号",
                    10.0,
                    Matrix::IDENTITY,
                    Family::Hei,
                )
                .map(|made| page.destroy_object(made.object))
            };
            if probe.is_err() {
                eprintln!("跳过：这台机器上没有覆盖中文的字体");
                return;
            }
            let (id, _) = session
                .place_component(0, &text_spec("提单号：BL-0042", 12.0), (20.0, 90.0))
                .unwrap();
            let placed = summary_of(session, id).unwrap();
            assert_eq!(
                placed.component,
                Some(text_component("提单号：BL-0042", 12.0))
            );
            let start = placed.bounds.unwrap();
            for content in ["收货人", "提单号：BL-0042"] {
                session
                    .update_component(id, &text_spec(content, 12.0))
                    .unwrap();
            }
            let after = summary_of_bounds(session, id);
            assert!(
                (after.top - start.top).abs() < 0.01 && (after.left - start.left).abs() < 0.01,
                "{start:?} -> {after:?}"
            );

            let saved = session.save_full().unwrap();
            let reopened = Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let text: String = {
                let page = reopened.page(0).unwrap();
                let chars = page.text().unwrap();
                (0..chars.char_count())
                    .filter_map(|i| chars.unicode(i).and_then(char::from_u32))
                    .collect()
            };
            assert!(text.contains("提单号：BL-0042"), "提取出来是 {text:?}");
            let mut again = Session::from_document(session.lib, reopened);
            let components: Vec<_> = again
                .objects(0)
                .unwrap()
                .into_iter()
                .filter_map(|o| o.component)
                .collect();
            assert_eq!(components, vec![text_component("提单号：BL-0042", 12.0)]);
            // 改了两次内容，三份子集只留最后一份
            assert!(saved.dropped >= 2, "去掉了 {} 个对象", saved.dropped);
        });
    }

    /// 改原有文字（方案 5.2）：读出原来的字；改成英文、改成中文（原字体里没有，换字体）；撤销、重做；
    /// 存盘再打开提取得到新字；文本组件不走这条路。
    #[test]
    fn existing_text_can_be_changed_and_undone() {
        use pdfium_sys::Document;

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/synthetic/color-devicergb.pdf");
        let mut session = Session::open(&lib, &sample, None).unwrap();
        let objects = session.objects(0).unwrap();
        let text_id = objects
            .iter()
            .find(|o| o.kind == pdfium_sys::ObjectKind::Text)
            .expect("样本里有文字")
            .id;
        let original = session.text_info(text_id).unwrap();
        assert!(!original.text.is_empty());
        assert_eq!(original.blocked, None, "{original:?}");

        let (change, outcome) = session.set_text(text_id, "MagPDF 123").unwrap();
        assert_eq!(change.pages[0].modified, vec![text_id]);
        assert_eq!(
            (outcome.tier, outcome.font_replaced, outcome.font.as_str()),
            (1, false, "Helvetica"),
            "不嵌入的 Helvetica 写英文用原字体"
        );
        assert_eq!(session.text_info(text_id).unwrap().text, "MagPDF 123");

        session.undo().unwrap();
        assert_eq!(session.text_info(text_id).unwrap().text, original.text);
        session.redo().unwrap();
        assert_eq!(session.text_info(text_id).unwrap().text, "MagPDF 123");

        // 中文：原字体里没有，换一份覆盖的字体（没有中文字体的机器上跳过这一段）
        let chinese = magpdf_text::fontmatch::FontLibrary::shared()
            .candidates
            .iter()
            .any(|c| c.family == magpdf_text::fontmatch::Family::Hei);
        if chinese {
            let (_, outcome) = session.set_text(text_id, "提单号 MagPDF").unwrap();
            assert!(outcome.font_replaced, "{outcome:?}");
            assert!(
                !["Thin", "Light", "Bold"]
                    .iter()
                    .any(|w| outcome.font.contains(w)),
                "常规字重的 Helvetica 换成常规字重的黑体：{outcome:?}"
            );
            // 只有缺的字换字体：原对象（编号不变）成了“提单号”，写在黑体里；“ MagPDF”还是原来的 Helvetica，是紧跟在
            // 它上面的新对象。改的是这一个对象，`ids` 是改完以后它对应的全部对象（原来这里是整个对象换成一款黑体）
            assert_eq!(outcome.substituted, ['提', '单', '号']);
            assert_eq!(outcome.ids.len(), 2, "{outcome:?}");
            assert_eq!(outcome.ids[0], text_id);
            assert_eq!(session.text_info(text_id).unwrap().text, "提单号");
            let tail = session.text_info(outcome.ids[1]).unwrap();
            assert_eq!(
                (tail.text.as_str(), tail.font.as_str()),
                (" MagPDF", "Helvetica")
            );
        }

        // 改完的字（中文那一段改成了两个对象：连起来才是整句）
        let expected = if chinese {
            "提单号 MagPDF".to_owned()
        } else {
            session.text_info(text_id).unwrap().text
        };
        let saved = session.save_full().unwrap();
        let reopened = Document::load_bytes(&lib, saved.bytes.to_vec(), None).unwrap();
        let page = reopened.page(0).unwrap();
        let chars = page.text().unwrap();
        let extracted: String = (0..chars.char_count())
            .filter_map(|i| chars.unicode(i).and_then(char::from_u32))
            .collect();
        assert!(extracted.contains(&expected), "提取出来是 {extracted:?}");

        assert!(matches!(
            session.set_text(text_id, "两\n行"),
            Err(EditError::Text(_))
        ));
        let (component, _) = session
            .place_component(0, &text_spec("Label", 10.0), (10.0, 50.0))
            .unwrap();
        assert!(matches!(
            session.text_info(component),
            Err(EditError::NotText(_))
        ));
    }

    #[test]
    fn z_order_arrangements() {
        let ids: Vec<ObjectId> = (1..=5).map(ObjectId).collect();
        let pick = |picked: &[u64]| picked.iter().copied().map(ObjectId).collect();
        let order = |op: ZOrder, picked: &[u64]| -> Vec<u64> {
            op.arrange(&ids, &pick(picked))
                .into_iter()
                .map(|id| id.0)
                .collect()
        };
        assert_eq!(order(ZOrder::Front, &[1, 3]), [2, 4, 5, 1, 3]);
        assert_eq!(order(ZOrder::Back, &[2, 5]), [2, 5, 1, 3, 4]);
        // 挨着的几个一起上去；已经在最上面的不动
        assert_eq!(order(ZOrder::Forward, &[1, 2]), [3, 1, 2, 4, 5]);
        assert_eq!(order(ZOrder::Forward, &[3, 5]), [1, 2, 4, 3, 5]);
        assert_eq!(order(ZOrder::Backward, &[4, 5]), [1, 2, 4, 5, 3]);
        assert_eq!(order(ZOrder::Backward, &[1, 3]), [1, 3, 2, 4, 5]);
        assert_eq!(order(ZOrder::Index(1), &[4, 5]), [1, 4, 5, 2, 3]);
        assert_eq!(order(ZOrder::Index(99), &[1]), [2, 3, 4, 5, 1]);
    }

    /// 叠在一起的方块调层级：最上面的是点得中的那个；撤销回到原来的顺序；顺序没变时什么也不做；存盘再打开
    /// 顺序还在。深色方块在第一段内容流里，后加的三个在第二段里：跨段挪深色方块一样行。
    #[test]
    fn reordering_changes_what_is_on_top() {
        use pdfium_sys::Document;

        const RED: Rgba = Rgba {
            r: 200,
            g: 0,
            b: 0,
            a: 255,
        };
        const BLUE: Rgba = Rgba {
            r: 0,
            g: 0,
            b: 200,
            a: 255,
        };
        const GREEN: Rgba = Rgba {
            r: 0,
            g: 160,
            b: 0,
            a: 255,
        };
        with_session(|session| {
            {
                // 三个方块一次生成，同在一段新的内容流里
                let page = session.doc.page(0).unwrap();
                for color in [RED, BLUE, GREEN] {
                    let path = PageObject::new_path(10.0, 10.0).unwrap();
                    path.line_to(50.0, 10.0).unwrap();
                    path.line_to(50.0, 30.0).unwrap();
                    path.line_to(10.0, 30.0).unwrap();
                    path.close_path().unwrap();
                    path.set_fill_color(color).unwrap();
                    path.set_path_fill(true, false).unwrap();
                    let index = page.object_count();
                    page.insert_object_at(path, index).unwrap();
                }
                page.generate_content().unwrap();
            }
            let order = |session: &mut Session<'_>| -> Vec<ObjectId> {
                session.objects(0).unwrap().iter().map(|o| o.id).collect()
            };
            let ids = order(session);
            let [dark, red, blue, green] = ids[..] else {
                panic!("四个方块：{ids:?}")
            };
            let top = |session: &mut Session<'_>| {
                session.hit_test(0, 20.0, 15.0, HitMode::Top).unwrap()[0].id
            };
            assert_eq!(top(session), green);

            let change = session.reorder(&[red], ZOrder::Front).unwrap();
            assert_eq!(change.version, 1);
            assert_eq!(change.pages[0].modified, vec![red]);
            assert!(change.pages[0].area.is_some());
            assert_eq!(top(session), red);
            assert_eq!(fill_of(session, 3), RED);
            assert_eq!(applied_labels(session), ["置顶"]);

            session.undo().unwrap();
            assert_eq!(top(session), green);
            assert_eq!(order(session), ids);

            // 已经在最上面：什么也不做
            let still = session.reorder(&[green], ZOrder::Front).unwrap();
            assert_eq!((still.version, still.pages.len()), (2, 0));
            assert_eq!(session.history().entries.len(), 1, "不记撤销");

            // 深色方块在另一段内容流里
            session.reorder(&[dark], ZOrder::Front).unwrap();
            assert_eq!(order(session), [red, blue, green, dark]);
            assert_eq!(top(session), dark);
            session.undo().unwrap();
            assert_eq!(order(session), ids);
            assert_eq!(top(session), green);

            session.reorder(&[red, blue], ZOrder::Forward).unwrap();
            assert_eq!(order(session), [dark, green, red, blue]);
            assert_eq!(top(session), blue);
            assert_eq!(applied_labels(session), ["上移一层（2 个对象）"]);

            let saved = session.save_full().unwrap();
            let reopened = Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let fills: Vec<Rgba> = (0..page.object_count())
                .map(|z| page.object(z).unwrap().fill_color().unwrap())
                .collect();
            assert_eq!(fills, [DARK, GREEN, RED, BLUE]);
        });
    }

    /// 页上有刚置入的组件时调层级：原来的内容之间、同一段里的照样能调，不因为组件的颜色读法不同误报；两个同样大小、
    /// 内容不同的组件分在两段里，换过来以后存下来的也是换过来的。
    #[test]
    fn placed_components_do_not_block_reordering() {
        use pdfium_sys::Document;

        with_session(|session| {
            {
                let page = session.doc.page(0).unwrap();
                for left in [10.0, 20.0] {
                    let path = PageObject::new_path(left, 10.0).unwrap();
                    path.line_to(left + 40.0, 10.0).unwrap();
                    path.line_to(left + 40.0, 30.0).unwrap();
                    path.close_path().unwrap();
                    path.set_path_fill(true, false).unwrap();
                    page.insert_object_at(path, page.object_count()).unwrap();
                }
                page.generate_content().unwrap();
            }
            let ids: Vec<ObjectId> = session.objects(0).unwrap().iter().map(|o| o.id).collect();
            let [_, first, second] = ids[..] else {
                panic!("三个对象：{ids:?}")
            };
            let place = |session: &mut Session<'_>, text: &str| {
                let spec = text_spec(text, 12.0);
                session.place_component(0, &spec, (60.0, 150.0)).unwrap().0
            };
            let left = place(session, "AB");
            let right = place(session, "BA");
            let order = |session: &mut Session<'_>| -> Vec<ObjectId> {
                session.objects(0).unwrap().iter().map(|o| o.id).collect()
            };

            session.reorder(&[first], ZOrder::Forward).unwrap();
            assert_eq!(order(session)[1..], [second, first, left, right]);

            // 两个组件是先后放上去的，各在一段内容流里
            session.reorder(&[left], ZOrder::Front).unwrap();
            assert_eq!(order(session)[1..], [second, first, right, left]);
            // 两个组件左上角在一处，靠内容分出谁在上面
            let looks = |page: &pdfium_sys::Page<'_>| -> Vec<(i32, Option<String>)> {
                (0..page.object_count())
                    .map(|z| {
                        let object = page.object(z).unwrap();
                        let left = object.bounds().unwrap().left.round() as i32;
                        (left, ComponentSpec::read(&object).map(|spec| spec.content))
                    })
                    .collect()
            };
            let shown = looks(&session.doc.keep_page(0).unwrap());
            let saved = session.save_full().unwrap();
            let reopened = Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            assert_eq!(looks(&reopened.page(0).unwrap()), shown);
        });
    }

    /// 属性面板读颜色：填充的路径有填充色、没有描边色；改了填充色读到新的，撤销读回原来的。
    #[test]
    fn style_reports_what_is_painted() {
        with_session(|session| {
            let id = session.objects(0).unwrap()[0].id;
            assert_eq!(
                session.style(id).unwrap(),
                ObjectStyle {
                    fill: Some(DARK),
                    stroke: None,
                    line_width: None,
                    dash: None,
                    opacity: Some(1.0),
                    blend_mode: Some(magpdf_ipc::messages::BlendMode::Normal),
                }
            );
            session.set_fill_rgb(&[id], 200, 10, 20).unwrap();
            let fill = session.style(id).unwrap().fill.unwrap();
            assert_eq!((fill.r, fill.g, fill.b, fill.a), (200, 10, 20, DARK.a));
            session.undo().unwrap();
            assert_eq!(session.style(id).unwrap().fill, Some(DARK));
        });
    }

    /// 撤销栈里现在生效的几步的说法，从早到晚。
    fn applied_labels(session: &Session<'_>) -> Vec<String> {
        let history = session.history();
        history
            .entries
            .into_iter()
            .take(history.applied)
            .map(|e| e.label)
            .collect()
    }

    /// 历史记录面板（《接口协议》6.8）：列出每一步，点哪一步跳到哪一步，几步合成一个变化。
    #[test]
    fn history_lists_steps_and_jumps_back_and_forth() {
        with_session(|session| {
            let id = session.objects(0).unwrap()[0].id;
            let start = left_of(session, id);
            session
                .transform(&[id], Matrix::translation(10.0, 0.0))
                .unwrap();
            let scale = Matrix {
                a: 2.0,
                b: 0.0,
                c: 0.0,
                d: 2.0,
                e: 0.0,
                f: 0.0,
            };
            session.transform(&[id], scale).unwrap();
            session.delete(&[id]).unwrap();
            let history = session.history();
            assert_eq!(
                history
                    .entries
                    .iter()
                    .map(|e| e.label.as_str())
                    .collect::<Vec<_>>(),
                ["移动 1 个对象", "变换 1 个对象", "删除 1 个对象"]
            );
            assert_eq!(history.applied, 3);
            assert!(history.entries.iter().all(|e| e.at_ms > 0));
            assert!(history.entries.windows(2).all(|w| w[0].at_ms <= w[1].at_ms));

            // 跳回第 1 步之后：撤销了删除和缩放，合成一个变化；版本号走两步
            let change = session.jump(1).unwrap();
            assert_eq!(change.version, 5);
            assert_eq!(change.pages.len(), 1);
            assert_eq!(change.pages[0].added, vec![id]);
            assert!((left_of(session, id) - start - 10.0).abs() < 0.6);
            let history = session.history();
            assert_eq!((history.applied, history.entries.len()), (1, 3));

            session.jump(3).unwrap();
            assert!(summary_of(session, id).is_none());
            session.jump(0).unwrap();
            assert!((left_of(session, id) - start).abs() < 0.6);
            assert_eq!(session.version(), 10);

            // 原地不动：不改版本号，没有变化
            let still = session.jump(0).unwrap();
            assert_eq!((still.version, still.pages.len()), (10, 0));
            assert!(matches!(
                session.jump(4),
                Err(EditError::NoHistoryStep {
                    applied: 4,
                    total: 3
                })
            ));

            // 跳回去之后做新的修改：后面那几步作废
            session
                .transform(&[id], Matrix::translation(1.0, 0.0))
                .unwrap();
            let history = session.history();
            assert_eq!((history.applied, history.entries.len()), (1, 1));
        });
    }

    fn summary_of_bounds(session: &mut Session<'_>, id: ObjectId) -> Rect {
        summary_of(session, id).unwrap().bounds.unwrap()
    }

    /// 参数存在标记内容里，存盘再打开还认得出来。内容里的括号、反斜杠要在 PDF 字符串里转义。
    #[test]
    fn components_survive_save_and_reopen() {
        use pdfium_sys::{Document, SaveFlags};

        const TRICKY: &str = r"BL (No.) \0042) (";
        with_session(|session| {
            let (_, _) = session
                .place_component(0, &text_spec(TRICKY, 14.0), (20.0, 95.0))
                .unwrap();
            session
                .place_component(0, &barcode_spec("0042", 25.0), (100.0, 95.0))
                .unwrap();
            let bytes = session
                .document()
                .save_to_vec(SaveFlags::NO_INCREMENTAL)
                .unwrap();
            let doc = Document::load_bytes(session.lib, bytes, None).unwrap();
            let mut reopened = Session::from_document(session.lib, doc);
            let components: Vec<_> = reopened
                .objects(0)
                .unwrap()
                .into_iter()
                .filter_map(|o| o.component)
                .collect();
            assert_eq!(
                components,
                vec![text_component(TRICKY, 14.0), barcode_spec("0042", 25.0)]
            );
        });
    }

    // ---------- 转过方向的页上置入组件 ----------

    /// 每一种组件，按置入时用的先后。
    const EVERY_KIND: [ComponentKind; 18] = [
        ComponentKind::Text,
        ComponentKind::Date,
        ComponentKind::Checkbox,
        ComponentKind::Code128,
        ComponentKind::Qr,
        ComponentKind::TextStamp,
        ComponentKind::Container,
        ComponentKind::BlNo,
        ComponentKind::Awb,
        ComponentKind::AmountWords,
        ComponentKind::Serial,
        ComponentKind::Gs1128,
        ComponentKind::Code39,
        ComponentKind::Ean13,
        ComponentKind::UpcA,
        ComponentKind::Itf14,
        ComponentKind::DataMatrix,
        ComponentKind::Pdf417,
    ];

    /// 点下去的地方：页面显示坐标（左上角为原点，y 向下，pt）。四页显示出来的尺寸不同，这一点都在页面里。
    const CLICK: (f32, f32) = (30.0, 25.0);

    /// 显示坐标里量位置、宽高允许差多少（pt）。
    const SHOWN_TOLERANCE: f32 = 0.1;

    /// 一种组件的默认参数（`comp.place` 不给 `params` 时的样子）。
    fn default_spec(kind: ComponentKind) -> ComponentSpec {
        ComponentSpec {
            kind,
            content: kind.default_content(),
            size: kind.default_size(),
            ..text_spec("", 12.0)
        }
    }

    /// 改参数用的：能换内容的换个更长的内容，尺寸放大四分之一。
    fn edited_spec(spec: &ComponentSpec) -> ComponentSpec {
        let content = match spec.kind {
            ComponentKind::Text => "Hello\nWorld, a longer line".to_owned(),
            ComponentKind::Code128 => "ABC-123-LONGER".to_owned(),
            ComponentKind::Qr => "BL-0042 with a longer text for a bigger symbol".to_owned(),
            _ => spec.content.clone(),
        };
        ComponentSpec {
            content,
            size: spec.size * 1.25,
            ..spec.clone()
        }
    }

    /// 四页，可见区域都是 `[10 20 210 120]`（原点不是 (0, 0)），`/Rotate` 依次是 0、90、180、270，没有内容。
    fn rotated_pages_pdf() -> Vec<u8> {
        build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [10 20 210 120] >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [10 20 210 120] /Rotate 90 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [10 20 210 120] /Rotate 180 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [10 20 210 120] /Rotate 270 >>".to_vec(),
        ])
    }

    fn with_rotated_pages(f: impl FnOnce(&mut Session<'_>)) {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let doc = pdfium_sys::Document::load_bytes(&lib, rotated_pages_pdf(), None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        session.set_history_limit(1000);
        f(&mut session);
    }

    /// 页面的显示矩阵（PDF 用户空间到显示坐标）。
    fn display_of(session: &Session<'_>, page: usize) -> Matrix {
        session
            .doc
            .page_geometry(page)
            .unwrap()
            .display_matrix()
            .expect("有可见区域")
    }

    /// 页面上显示坐标 `shown` 那一点在 PDF 用户空间里是哪一点：界面置入组件时做的换算。
    fn user_point(session: &Session<'_>, page: usize, shown: (f32, f32)) -> (f32, f32) {
        display_of(session, page)
            .inverse()
            .unwrap()
            .apply(shown.0, shown.1)
    }

    /// 对象在显示坐标里的包围盒 `[左, 上, 宽, 高]`；页面的 `/Rotate` 和可见区域的原点都算在里面。
    fn display_box(session: &mut Session<'_>, page: usize, id: ObjectId) -> [f32; 4] {
        let display = display_of(session, page);
        let bounds = session
            .objects(page)
            .unwrap()
            .into_iter()
            .find(|o| o.id == id)
            .expect("对象在页上")
            .bounds
            .unwrap();
        let corners = [
            (bounds.left, bounds.bottom),
            (bounds.right, bounds.bottom),
            (bounds.right, bounds.top),
            (bounds.left, bounds.top),
        ]
        .map(|(x, y)| display.apply(x, y));
        let xs = corners.map(|corner| corner.0);
        let ys = corners.map(|corner| corner.1);
        let left = xs.into_iter().fold(f32::MAX, f32::min);
        let right = xs.into_iter().fold(f32::MIN, f32::max);
        let top = ys.into_iter().fold(f32::MAX, f32::min);
        let bottom = ys.into_iter().fold(f32::MIN, f32::max);
        [left, top, right - left, bottom - top]
    }

    /// 对象自己的矩阵。
    fn object_matrix(session: &mut Session<'_>, page: usize, id: ObjectId) -> Matrix {
        let z = session
            .objects(page)
            .unwrap()
            .into_iter()
            .find(|o| o.id == id)
            .expect("对象在页上")
            .z;
        let page = session.doc.keep_page(page).unwrap();
        page.object(z).unwrap().matrix().unwrap()
    }

    fn bits(matrix: Matrix) -> [u32; 6] {
        [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f].map(f32::to_bits)
    }

    /// 对象是正的：自己的 +x 在显示出来的页上朝右，+y 朝上（显示坐标的 y 向下，所以 y 分量是负的）。
    #[track_caller]
    fn assert_upright(session: &mut Session<'_>, page: usize, id: ObjectId, what: &str) {
        let display = display_of(session, page);
        let matrix = object_matrix(session, page, id);
        let shown =
            |(x, y): (f32, f32)| (display.a * x + display.c * y, display.b * x + display.d * y);
        let (x_axis, y_axis) = (shown((matrix.a, matrix.b)), shown((matrix.c, matrix.d)));
        assert!(
            x_axis.0 > 0.0
                && x_axis.1.abs() < 1e-3 * x_axis.0
                && y_axis.1 < 0.0
                && y_axis.0.abs() < -1e-3 * y_axis.1,
            "{what}：自己的 +x 显示成 {x_axis:?}，+y 显示成 {y_axis:?}"
        );
    }

    /// 两个显示坐标里的包围盒，相对 `click` 的位置和宽高都一样。
    #[track_caller]
    fn assert_same_box(shown: [f32; 4], expected: [f32; 4], click: (f32, f32), what: &str) {
        let relative = |b: [f32; 4]| [b[0] - click.0, b[1] - click.1, b[2], b[3]];
        let (a, b) = (relative(shown), relative(expected));
        assert!(
            a.iter()
                .zip(&b)
                .all(|(x, y)| (x - y).abs() < SHOWN_TOLERANCE),
            "{what}：相对点下去的地方是 [左, 上, 宽, 高] = {a:?}，没转的页上是 {b:?}"
        );
    }

    /// 转过方向的页（`/Rotate` 90、180、270，可见区域不从原点开始）上置入组件：显示出来是正的，左上角在点下去的
    /// 地方（文字类组件按没转的页上同一个组件的锚点到包围盒左上角的偏移比），往右、往下展开，宽高和没转的页上置入同样
    /// 参数的一样。改参数（先原样改一次，再换内容、放大尺寸）之后还是这样。每一种组件都试：Form、文字对象、路径各有
    /// 各的重新生成办法。
    #[test]
    fn components_on_rotated_pages_stand_upright_where_they_were_clicked() {
        with_rotated_pages(|session| {
            let mut placed = Vec::new();
            for kind in EVERY_KIND {
                let spec = default_spec(kind);
                let mut ids = [ObjectId(0); 4];
                for (page, slot) in ids.iter_mut().enumerate() {
                    let at = user_point(session, page, CLICK);
                    let (id, _) =
                        session
                            .place_component(page, &spec, at)
                            .unwrap_or_else(|error| {
                                panic!("{kind:?} 放不上第 {} 页：{error:?}", page + 1)
                            });
                    *slot = id;
                }
                placed.push((kind, ids));
            }

            for &(kind, ids) in &placed {
                let flat = display_box(session, 0, ids[0]);
                for (page, &id) in ids.iter().enumerate() {
                    let what = format!("{kind:?} 置入，/Rotate {}", page * 90);
                    let shown = display_box(session, page, id);
                    assert_same_box(shown, flat, CLICK, &what);
                    assert_upright(session, page, id, &what);
                    // 外框的左上角就是锚点的几种（Form、条码、QR 码）：显示出来就在点下去的地方，不止是和没转的页一样
                    if kind.is_form() || matches!(kind, ComponentKind::Code128 | ComponentKind::Qr)
                    {
                        assert!(
                            (shown[0] - CLICK.0).abs() <= 0.5 && (shown[1] - CLICK.1).abs() <= 0.5,
                            "{what}：左上角显示在 ({}, {})，点的是 {CLICK:?}",
                            shown[0],
                            shown[1]
                        );
                    }
                }
            }

            // 改了内容和尺寸再改回来（参数和现在一样时什么也不做，不重新生成）：哪里都不动
            for &(kind, ids) in &placed {
                for (page, &id) in ids.iter().enumerate() {
                    let what = format!("{kind:?} 改了再改回来，/Rotate {}", page * 90);
                    let before = display_box(session, page, id);
                    session
                        .update_component(id, &edited_spec(&default_spec(kind)))
                        .unwrap();
                    session.update_component(id, &default_spec(kind)).unwrap();
                    assert_same_box(display_box(session, page, id), before, (0.0, 0.0), &what);
                    assert_upright(session, page, id, &what);
                }
            }

            // 换内容、放大尺寸：和没转的页上做同样的改动之后一样
            for &(kind, ids) in &placed {
                let edited = edited_spec(&default_spec(kind));
                for &id in &ids {
                    session.update_component(id, &edited).unwrap();
                }
                let flat = display_box(session, 0, ids[0]);
                for (page, &id) in ids.iter().enumerate().skip(1) {
                    let what = format!("{kind:?} 改参数，/Rotate {}", page * 90);
                    assert_same_box(display_box(session, page, id), flat, CLICK, &what);
                    assert_upright(session, page, id, &what);
                }
            }
        });
    }

    /// `/Rotate 0` 的页上置入的对象不转：矩阵和直接生成的逐位相同，没有多出一步变换。
    #[test]
    fn components_on_unrotated_pages_are_not_turned() {
        with_session(|session| {
            for kind in EVERY_KIND {
                let spec = default_spec(kind);
                let (id, _) = session
                    .place_component(0, &spec, (20.0, 90.0))
                    .unwrap_or_else(|error| panic!("{kind:?} 放不上去：{error:?}"));
                let placed = object_matrix(session, 0, id);
                let built = {
                    let page = session.doc.keep_page(0).unwrap();
                    let object = spec.build(&page, 20.0, 90.0).unwrap();
                    object.as_object().matrix().unwrap()
                };
                assert_eq!(bits(placed), bits(built), "{kind:?}");
            }
        });
    }

    /// 转过方向的页上置入还是一步：撤销回到没有这个对象，重做回来矩阵和显示出来的位置都和原来一样。
    #[test]
    fn placing_on_a_rotated_page_is_one_step_to_undo_and_redo() {
        with_rotated_pages(|session| {
            for page in 1..4 {
                for kind in [
                    ComponentKind::Text,
                    ComponentKind::Date,
                    ComponentKind::Code128,
                    ComponentKind::Qr,
                ] {
                    let what = format!("{kind:?}，/Rotate {}", page * 90);
                    let objects = session.objects(page).unwrap().len();
                    let steps = session.history().entries.len();
                    let at = user_point(session, page, CLICK);
                    let (id, _) = session
                        .place_component(page, &default_spec(kind), at)
                        .unwrap();
                    assert_eq!(
                        session.history().entries.len(),
                        steps + 1,
                        "{what}：置入是一步"
                    );
                    let matrix = object_matrix(session, page, id);
                    let shown = display_box(session, page, id);

                    assert_eq!(session.undo().unwrap().pages[0].removed, vec![id], "{what}");
                    assert_eq!(session.objects(page).unwrap().len(), objects, "{what}");
                    assert_eq!(session.redo().unwrap().pages[0].added, vec![id], "{what}");
                    assert_eq!(
                        bits(object_matrix(session, page, id)),
                        bits(matrix),
                        "{what}"
                    );
                    assert_same_box(display_box(session, page, id), shown, (0.0, 0.0), &what);
                }
            }
        });
    }

    /// 序号组件变了，同一页上引用 `{n}` 的组件重新生成：转过方向的页上它们也留在原处、还是正的。
    #[test]
    fn serial_followers_on_a_rotated_page_keep_their_corner() {
        use crate::component::OwnedValue;

        with_rotated_pages(|session| {
            let followers = [
                (ComponentKind::Code128, "A{n}", (30.0, 25.0)),
                (ComponentKind::Text, "No. {n}", (30.0, 70.0)),
                (ComponentKind::Qr, "Q{n}", (30.0, 110.0)),
            ];
            for page in [1, 2, 3] {
                let mut ids = Vec::new();
                for (kind, content, spot) in followers {
                    let spec = ComponentSpec {
                        content: content.to_owned(),
                        ..default_spec(kind)
                    };
                    let at = user_point(session, page, spot);
                    ids.push(session.place_component(page, &spec, at).unwrap().0);
                }
                // 预览序号从 0 变到 8：数字 0 和 8 的字形一样宽，Code 128 和 QR 码的大小也不随数字变
                let mut serial_spec = default_spec(ComponentKind::Serial);
                serial_spec
                    .extra
                    .insert("preview".to_owned(), OwnedValue::Number(0.0));
                let at = user_point(session, page, (30.0, 160.0));
                let (serial, _) = session.place_component(page, &serial_spec, at).unwrap();
                let before: Vec<[f32; 4]> = ids
                    .iter()
                    .map(|&id| display_box(session, page, id))
                    .collect();

                let mut next = session.component(serial).unwrap();
                next.extra
                    .insert("preview".to_owned(), OwnedValue::Number(8.0));
                let change = session.update_component(serial, &next).unwrap();
                for (index, (&id, (kind, ..))) in ids.iter().zip(followers).enumerate() {
                    let what = format!("{kind:?}，/Rotate {}", page * 90);
                    assert!(
                        change.pages[0].modified.contains(&id),
                        "{what}：序号变了它要跟着重新生成"
                    );
                    assert_same_box(
                        display_box(session, page, id),
                        before[index],
                        (0.0, 0.0),
                        &what,
                    );
                    assert_upright(session, page, id, &what);
                }
            }
        });
    }

    /// 存盘再打开之后改转过方向的页上的组件：矩阵是从文件读回来的，照样认得出被转过（Code 128 和 QR 码要靠它找回
    /// 锚点），左上角不动、还是正的，改完和没转的页上一样。
    #[test]
    fn components_on_rotated_pages_keep_their_pose_when_edited_after_reopening() {
        use pdfium_sys::{Document, SaveFlags};

        let kinds = [
            ComponentKind::Text,
            ComponentKind::Date,
            ComponentKind::Code128,
            ComponentKind::Qr,
            ComponentKind::TextStamp,
        ];
        with_rotated_pages(|session| {
            let mut flat = Vec::new();
            for kind in kinds {
                let mut ids = [ObjectId(0); 4];
                for (page, slot) in ids.iter_mut().enumerate() {
                    let at = user_point(session, page, CLICK);
                    *slot = session
                        .place_component(page, &default_spec(kind), at)
                        .unwrap()
                        .0;
                }
                // 没转的页上改参数之后的样子，当参照
                session
                    .update_component(ids[0], &edited_spec(&default_spec(kind)))
                    .unwrap();
                flat.push(display_box(session, 0, ids[0]));
            }
            let bytes = session
                .document()
                .save_to_vec(SaveFlags::NO_INCREMENTAL)
                .unwrap();
            let doc = Document::load_bytes(session.lib, bytes, None).unwrap();
            let mut reopened = Session::from_document(session.lib, doc);
            for page in 1..4 {
                let components: Vec<_> = reopened
                    .objects(page)
                    .unwrap()
                    .into_iter()
                    .filter_map(|o| Some((o.id, o.component?.kind)))
                    .collect();
                assert_eq!(components.len(), kinds.len());
                for (&(id, kind), expected) in components.iter().zip(&flat) {
                    let what = format!("{kind:?}，重新打开后，/Rotate {}", page * 90);
                    assert_upright(&mut reopened, page, id, &what);
                    reopened
                        .update_component(id, &edited_spec(&default_spec(kind)))
                        .unwrap_or_else(|error| panic!("{what}：{error:?}"));
                    assert_same_box(
                        display_box(&mut reopened, page, id),
                        *expected,
                        CLICK,
                        &what,
                    );
                    assert_upright(&mut reopened, page, id, &what);
                }
            }
        });
    }

    /// 批量生成按原来的位置重新生成随序号变的组件：转过方向的页上放的组件（对象是转过的）也一样，每一张和模板页
    /// 显示得一样。
    #[test]
    fn batch_regenerates_components_placed_on_rotated_pages_where_they_were() {
        use pdfium_sys::Document;

        use crate::batch::{SerialBatch, generate};

        with_rotated_pages(|session| {
            let items = [
                (ComponentKind::Code128, "A{n}", (30.0, 25.0)),
                (ComponentKind::Text, "No. {n}", (30.0, 70.0)),
                (ComponentKind::Qr, "Q{n}", (30.0, 110.0)),
                (ComponentKind::Serial, "C/NO. {n}/{N}", (30.0, 160.0)),
            ];
            for page in 0..4 {
                for (kind, content, spot) in items {
                    let spec = ComponentSpec {
                        content: content.to_owned(),
                        ..default_spec(kind)
                    };
                    let at = user_point(session, page, spot);
                    session.place_component(page, &spec, at).unwrap();
                }
            }
            let source = session.extract_pages(session.pages()).unwrap();
            let bytes = generate(
                session.lib,
                source.clone(),
                SerialBatch {
                    total: 1,
                    start: 1,
                    step: 1,
                },
                |_, _| true,
            )
            .unwrap()
            .bytes;
            let template = Document::load_bytes(session.lib, source, None).unwrap();
            let out = Document::load_bytes(session.lib, bytes, None).unwrap();
            assert_eq!(out.page_count(), 4);

            // 页面上每个组件在显示坐标里的包围盒 [左, 上, 右, 下]，按层级
            let boxes = |doc: &Document<'_>, page: usize| {
                let display = doc
                    .page_geometry(page)
                    .unwrap()
                    .display_matrix()
                    .expect("有可见区域");
                let page = doc.page(page).unwrap();
                page.objects()
                    .filter(|object| ComponentSpec::read(object).is_some())
                    .map(|object| {
                        let b = object.bounds().unwrap();
                        let corners = [
                            display.apply(b.left, b.bottom),
                            display.apply(b.right, b.top),
                        ];
                        [
                            corners[0].0.min(corners[1].0),
                            corners[0].1.min(corners[1].1),
                            corners[0].0.max(corners[1].0),
                            corners[0].1.max(corners[1].1),
                        ]
                    })
                    .collect::<Vec<_>>()
            };
            for page in 0..4 {
                let (before, after) = (boxes(&template, page), boxes(&out, page));
                assert_eq!(before.len(), items.len(), "/Rotate {}", page * 90);
                assert_eq!(after.len(), before.len(), "/Rotate {}", page * 90);
                for ((kind, ..), (a, b)) in items.iter().zip(before.iter().zip(&after)) {
                    assert!(
                        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5),
                        "{kind:?}，/Rotate {}：模板页上 {a:?}，生成的页上 {b:?}",
                        page * 90
                    );
                }
            }
        });
    }

    /// 只能叠加内容的页（这里是两页共用一条内容流）上也能放组件、移动、改参数：新对象写进追加的
    /// 内容流，共用的那条一个字节都不变，另一页的画面不变，这一页组件以外的地方画面也不变。
    /// 原有对象仍然不能改。
    #[test]
    fn components_go_on_overlay_only_pages_without_touching_existing_content() {
        use pdfium_sys::{Document, RenderOptions, SaveFlags};

        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let body = b"0.1 0.2 0.3 rg 10 10 40 20 re f 0 0 1 rg 120 60 50 30 re f";
        let pdf = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R >>".to_vec(),
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                body.len(),
                std::str::from_utf8(body).unwrap()
            )
            .into_bytes(),
        ]);
        let render = |doc: &Document<'_>, page: usize| {
            doc.page(page)
                .unwrap()
                .render(RenderOptions::default())
                .unwrap()
        };
        let original = Document::load_bytes(&lib, pdf.clone(), None).unwrap();
        let (before_0, before_1) = (render(&original, 0), render(&original, 1));

        let doc = Document::load_bytes(&lib, pdf, None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        let original_ids: Vec<ObjectId> =
            session.objects(0).unwrap().iter().map(|o| o.id).collect();
        let (id, _) = session
            .place_component(0, &barcode_spec("MAG0001", 20.0), (60.0, 50.0))
            .unwrap();
        assert!(
            session.check_fidelity(0).unwrap().is_some(),
            "这一页只能叠加"
        );
        session
            .transform(&[id], Matrix::translation(5.0, -5.0))
            .unwrap();
        session
            .update_component(id, &barcode_spec("MAG0002", 20.0))
            .unwrap();
        assert!(matches!(
            session.transform(&original_ids[..1], Matrix::translation(5.0, 0.0)),
            Err(EditError::PageNotEditable { page: 0, .. })
        ));
        assert!(matches!(
            session.transform(&[original_ids[0], id], Matrix::translation(5.0, 0.0)),
            Err(EditError::PageNotEditable { page: 0, .. })
        ));
        let component = summary_of(&mut session, id).unwrap().bounds.unwrap();

        let saved = session
            .document()
            .save_to_vec(SaveFlags::NO_INCREMENTAL)
            .unwrap();
        // PDFium 存盘时把没压缩的流压缩了，比解码后的内容。
        let parsed = magpdf_content::PdfDocument::load(saved.clone()).unwrap();
        let Some(super::PdfObject::Stream(shared)) = parsed.object(5) else {
            panic!("共用的内容流还是 5 号对象");
        };
        assert_eq!(parsed.decode_stream(&shared), body, "共用的内容流原样留着");
        let reopened = Document::load_bytes(&lib, saved, None).unwrap();
        let (after_0, after_1) = (render(&reopened, 0), render(&reopened, 1));
        assert_eq!(
            crate::compare::compare(&before_1, &after_1, &Default::default()).diff_pixels,
            0,
            "另一页不变"
        );
        let mut outside = 0;
        let mut inside = 0;
        for y in 0..before_0.height() {
            for x in 0..before_0.width() {
                let (px, py) = (x as f32 + 0.5, 100.0 - (y as f32 + 0.5));
                let near = px > component.left - 2.0
                    && px < component.right + 2.0
                    && py > component.bottom - 2.0
                    && py < component.top + 2.0;
                let differs = before_0.pixel(x, y) != after_0.pixel(x, y);
                match (near, differs) {
                    (false, true) => outside += 1,
                    (true, true) => inside += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(outside, 0, "组件以外的地方画面不变");
        assert!(inside > 100, "组件画上去了：{inside} 个像素");
    }

    fn ocr_line(text: &str, quad: [(f32, f32); 4]) -> crate::ocr_layer::OcrLayerLine {
        crate::ocr_layer::OcrLayerLine {
            text: text.to_owned(),
            quad,
            chars: Vec::new(),
        }
    }

    fn ocr_layer(
        lang: &str,
        lines: Vec<crate::ocr_layer::OcrLayerLine>,
    ) -> crate::ocr_layer::OcrLayer {
        crate::ocr_layer::OcrLayer {
            engine: "PP-OCRv5_mobile".to_owned(),
            lang: lang.to_owned(),
            lines,
        }
    }

    fn page_text(page: &pdfium_sys::Page<'_>) -> String {
        let chars = page.text().unwrap();
        (0..chars.char_count())
            .filter_map(|i| chars.unicode(i).and_then(char::from_u32))
            .filter(|c| !c.is_whitespace())
            .collect()
    }

    /// OCR 文字层（方案 6.2 第 4 步）：看不见、点不中，画面一点不变；存盘再打开，文字取得出来，
    /// 每个字落在识别框里；带着规范 4.4 的标记。再写一次是换掉而不是再加一层，可以撤销。
    #[test]
    fn ocr_layer_is_invisible_text_that_survives_save_and_is_replaced_not_stacked() {
        use crate::ocr_layer::{MARK, ROLE};
        use magpdf_text::fontmatch::{Family, FontLibrary};

        with_session(|session| {
            let render = |session: &Session<'_>| {
                let page = session.doc.keep_page(0).unwrap();
                page.render(pdfium_sys::RenderOptions::default())
                    .unwrap()
                    .bgra()
                    .to_vec()
            };
            let before = render(session);
            // 机器上有中文字体时连中文一起试（GitHub 的 Windows 机器上没有）。
            let chinese =
                magpdf_text::edit::has_covering_font(FontLibrary::shared(), Family::Sans, "提单号");
            let second = if chinese {
                "提单号 BL-0042"
            } else {
                "SHIPPER"
            };
            let layer = ocr_layer(
                "ch",
                vec![
                    ocr_line(
                        "INVOICE 20261209",
                        [(20.0, 10.0), (180.0, 10.0), (180.0, 30.0), (20.0, 30.0)],
                    ),
                    ocr_line(
                        second,
                        [(20.0, 50.0), (150.0, 50.0), (150.0, 70.0), (20.0, 70.0)],
                    ),
                    ocr_line("   ", [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
                ],
            );
            let (id, change) = session.set_ocr_layer(0, &layer).unwrap();
            assert_eq!(change.pages.len(), 1);
            let objects = session.objects(0).unwrap();
            assert_eq!(objects.len(), 2);
            let summary = &objects[1];
            assert_eq!(summary.id, id);
            assert!(summary.ocr_text && !summary.pickable);
            assert_eq!(summary.kind, pdfium_sys::ObjectKind::Form);
            assert_eq!(render(session), before, "文字层看不见");
            assert!(
                session
                    .hit_test(0, 100.0, 80.0, HitMode::Top)
                    .unwrap()
                    .is_empty(),
                "点在文字层上什么也选不中"
            );

            let saved = session.save_full().unwrap();
            let reopened =
                pdfium_sys::Document::load_bytes(session.lib, saved.bytes.to_vec(), None).unwrap();
            let page = reopened.page(0).unwrap();
            let expected = format!("INVOICE20261209{}", second.replace(' ', ""));
            assert_eq!(page_text(&page), expected);
            // 识别框在用户空间是 x 20–180、y 70–90：基线抬高框高的 0.2，拉伸到和框一样宽，字形都在框里。
            let chars = page.text().unwrap();
            let (x, y) = chars.char_origin(0).unwrap();
            assert!(
                (x - 20.0).abs() < 0.1 && (y - 74.0).abs() < 0.1,
                "起点 ({x}, {y})"
            );
            // 第 7 个是空格：16 个字符，最后一个是 15 号。
            let last = chars.loose_char_box(15).unwrap();
            assert!(
                (last.right - 180.0).abs() < 0.5,
                "拉伸到识别框的右边：{last:?}"
            );
            for i in (0..16).filter(|&i| i != 7) {
                let glyph = chars.char_box(i).unwrap();
                assert!(
                    glyph.left >= 19.9
                        && glyph.right <= 180.1
                        && glyph.bottom >= 69.9
                        && glyph.top <= 90.1,
                    "第 {i} 个字在识别框里：{glyph:?}"
                );
            }
            let object = page.object(1).unwrap();
            assert_eq!(object.mark_string(MARK, "Role").as_deref(), Some(ROLE));
            assert_eq!(object.mark_string(MARK, "Lang").as_deref(), Some("ch"));
            assert_eq!(
                object.mark_string(MARK, "Engine").as_deref(),
                Some("PP-OCRv5_mobile")
            );

            let again = ocr_layer(
                "en",
                vec![ocr_line(
                    "PACKING LIST",
                    [(20.0, 10.0), (120.0, 10.0), (120.0, 30.0), (20.0, 30.0)],
                )],
            );
            let (same, _) = session.set_ocr_layer(0, &again).unwrap();
            assert_eq!(same, id, "换掉原来的文字层");
            assert_eq!(session.objects(0).unwrap().len(), 2);
            let labels: Vec<String> = session
                .history()
                .entries
                .iter()
                .map(|entry| entry.label.clone())
                .collect();
            assert_eq!(labels, ["加入识别文字层", "更新识别文字层"]);
            assert_eq!(page_text(&session.doc.keep_page(0).unwrap()), "PACKINGLIST");
            session.undo().unwrap();
            assert_eq!(page_text(&session.doc.keep_page(0).unwrap()), expected);
            session.undo().unwrap();
            assert_eq!(page_text(&session.doc.keep_page(0).unwrap()), "");
            assert_eq!(session.objects(0).unwrap().len(), 1);

            assert!(matches!(
                session.set_ocr_layer(
                    0,
                    &ocr_layer("ch", vec![ocr_line(" ", layer.lines[0].quad)])
                ),
                Err(EditError::OcrLayer(_))
            ));
        });
    }

    /// 转了 90° 的页：识别框是显示坐标，文字层要按页面的旋转换回用户空间，字沿着显示出来的方向排。
    /// 几页的文字层一起写：一步修改，一次撤销都去掉；已经有文字层的页换掉；有一页写不了就都不写。
    #[test]
    fn ocr_layers_of_several_pages_are_one_step() {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let pdf = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 5 0 R 6 0 R] /Count 3 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_vec(),
            b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_vec(),
        ]);
        let doc = pdfium_sys::Document::load_bytes(&lib, pdf, None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        let box_at = |y: f32| [(10.0, y), (150.0, y), (150.0, y + 20.0), (10.0, y + 20.0)];
        let layer = |text: &str| ocr_layer("en", vec![ocr_line(text, box_at(10.0))]);
        let text_of =
            |session: &Session<'_>, page: usize| page_text(&session.doc.keep_page(page).unwrap());
        session.set_ocr_layer(0, &layer("FIRST")).unwrap();

        let (zero, two) = (layer("ZERO"), layer("TWO"));
        let change = session.set_ocr_layers(&[(0, &zero), (2, &two)]).unwrap();
        assert_eq!(change.pages.len(), 2);
        assert_eq!(text_of(&session, 0), "ZERO", "换掉原来的文字层");
        assert_eq!(text_of(&session, 1), "");
        assert_eq!(text_of(&session, 2), "TWO");
        assert_eq!(session.objects(0).unwrap().len(), 1, "不叠第二层");
        let labels: Vec<String> = session
            .history()
            .entries
            .iter()
            .map(|entry| entry.label.clone())
            .collect();
        assert_eq!(labels, ["加入识别文字层", "写入 2 页识别文字层"]);
        session.undo().unwrap();
        assert_eq!(text_of(&session, 0), "FIRST");
        assert_eq!(text_of(&session, 2), "");
        assert!(session.objects(2).unwrap().is_empty());
        session.redo().unwrap();
        assert_eq!(text_of(&session, 2), "TWO");
        session.undo().unwrap();

        // 有一页没有字：都不写，版本号不动
        let version = session.version;
        let blank = ocr_layer("en", vec![ocr_line(" ", box_at(40.0))]);
        assert!(matches!(
            session.set_ocr_layers(&[(1, &layer("ONE")), (2, &blank)]),
            Err(EditError::OcrLayer(_))
        ));
        assert!(matches!(
            session.set_ocr_layers(&[(1, &zero), (1, &two)]),
            Err(EditError::OcrLayer(_))
        ));
        assert_eq!(session.version, version);
        assert_eq!(text_of(&session, 1), "");
        let one = layer("ONE");
        session.set_ocr_layers(&[(1, &one)]).unwrap();
        assert_eq!(
            session.history().entries.last().unwrap().label,
            "写入第 2 页识别文字层"
        );
    }

    #[test]
    fn ocr_layer_follows_page_rotation() {
        let _guard = crate::pdfium_lock::lock();
        let lib = Library::init().expect("PDFium");
        let pdf = build_minimal_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Rotate 90 /Contents 4 0 R >>"
                .to_vec(),
            b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
        ]);
        let doc = pdfium_sys::Document::load_bytes(&lib, pdf, None).unwrap();
        let mut session = Session::from_document(&lib, doc);
        // 显示出来是 100 × 200：显示坐标 (x, y) 对应用户空间 (y, x)。
        let layer = ocr_layer(
            "en",
            vec![ocr_line(
                "ROTATED",
                [(10.0, 20.0), (90.0, 20.0), (90.0, 40.0), (10.0, 40.0)],
            )],
        );
        session.set_ocr_layer(0, &layer).unwrap();
        let page = session.doc.keep_page(0).unwrap();
        assert_eq!(page_text(&page), "ROTATED");
        let chars = page.text().unwrap();
        // 基线在识别框底边（用户空间 x = 40）往上 0.2 个框高，从显示坐标的左边（y = 10）排到右边（y = 90）。
        let (x, y) = chars.char_origin(0).unwrap();
        assert!(
            (x - 36.0).abs() < 0.1 && (y - 10.0).abs() < 0.1,
            "起点 ({x}, {y})"
        );
        let last = chars.loose_char_box(6).unwrap();
        assert!(
            (last.top - 90.0).abs() < 0.5,
            "拉伸到识别框的右边：{last:?}"
        );
        for i in 0..7 {
            let glyph = chars.char_box(i).unwrap();
            assert!(
                glyph.left >= 19.9
                    && glyph.right <= 40.1
                    && glyph.bottom >= 9.9
                    && glyph.top <= 90.1,
                "第 {i} 个字在识别框里：{glyph:?}"
            );
        }
        drop(chars);
        drop(page);

        // 带每个字位置的行，写在同一页上：字沿着显示出来的方向落在各自的位置，页面再转一下位置不变
        let text = "PLACED 90";
        let n = text.len() as f32;
        let mut placed = ocr_line(
            text,
            [(10.0, 120.0), (90.0, 120.0), (90.0, 140.0), (10.0, 140.0)],
        );
        placed.chars = (0..text.len())
            .map(|i| [i as f32 / n, (i + 1) as f32 / n])
            .collect();
        session
            .set_ocr_layer(0, &ocr_layer("en", vec![placed.clone()]))
            .unwrap();
        session.rotate_pages(&[0], 1).unwrap();
        let page = session.doc.keep_page(0).unwrap();
        assert_eq!(page_text(&page), "PLACED90");
        let chars = page.text().unwrap();
        for (i, &[from, to]) in placed.chars.iter().enumerate() {
            if text.as_bytes()[i] == b' ' {
                continue;
            }
            // 显示坐标的 x 是用户空间的 y
            let b = chars.loose_char_box(i).unwrap();
            let (center, want) = ((b.bottom + b.top) * 0.5, 10.0 + (from + to) * 0.5 * 80.0);
            assert!(
                (center - want).abs() <= 0.15 * 20.0,
                "第 {i} 个字：{center} 应在 {want}"
            );
        }
    }
}
