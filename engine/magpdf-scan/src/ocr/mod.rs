//! OCR 流水线（方案 6.2、6.5；P0 验证项 V09）。
//!
//! 输入一页位图（RGB、BGRA 或灰度）→ 文字检测（PP-OCRv5 det，DB 后处理）→ 按四点框透视裁切 →
//! 文字行方向分类（0°/180°）→ 文字识别（PP-OCRv5 rec，CTC 解码）→ 输出每行的四点框、文字、置信度，
//! 以及各阶段耗时。模型通过 ONNX Runtime 推理，CPU 执行；ONNX Runtime 自带线程池，调用方按页串行调用即可。
//!
//! 隐私：本模块的日志只记录数量与耗时，不记录任何识别文字（工程规范 §5）。

pub mod cls;
pub mod det;
pub mod eval;
pub mod format;
pub mod geometry;
pub mod image;
pub mod line_lang;
pub mod models;
mod orientation;
pub(crate) mod positions;
pub mod rec;
pub mod runtime;
mod segments;

use std::ops::{Add, AddAssign};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Instant;

use serde::{Deserialize, Serialize};

pub use self::cls::{ClsKind, ClsParams};
pub use self::det::{DetParams, DetTimings, LimitType};
pub use self::geometry::{Point, Quad};
pub use self::image::{ImageView, PixelFormat};
pub use self::line_lang::{
    LINE_RECHECK_VERSION, LineRecheck, LineRecheckConfig, PickRule, RecheckSummary,
};
pub use self::models::{Manifest, ModelSelection};
pub use self::rec::RecParams;

use self::cls::{Classifier, Verify, needs_verify, prefer_reversed};
use self::det::Detector;
use self::geometry::quad_sides;
use self::image::RgbImage;
use self::line_lang::EnglishState;
use self::orientation::{GlyphRows, LineSample, Orientation};
use self::positions::LineInk;
use self::rec::Recognizer;
use crate::layout::{self, PageLayout};

/// OCR 模块的错误。
#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("ONNX Runtime 初始化失败：{0}")]
    OrtInit(String),
    #[error("ONNX Runtime 错误：{0}")]
    Ort(#[from] ort::Error),
    #[error("无法读取模型文件 {path}：{source}")]
    ModelFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("识别字典与模型不匹配：字典 {dict_len} 类，模型输出 {classes} 类")]
    DictMismatch { dict_len: usize, classes: usize },
    #[error("缺少识别字典：模型元数据里没有 character，也未提供字典文件")]
    DictMissing,
    #[error("模型 {model} 的输入输出不符合预期：{detail}")]
    ModelShape { model: &'static str, detail: String },
    #[error("图像参数无效：{0}")]
    InvalidImage(String),
    #[error("模型清单错误：{0}")]
    Manifest(String),
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 错误：{0}")]
    Json(#[from] serde_json::Error),
}

/// 毫秒计时值（f64），便于序列化到 JSON 与相加。
#[derive(Debug, Clone, Copy, Default, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Millis(pub f64);

impl Millis {
    pub fn since(start: Instant) -> Self {
        Self(start.elapsed().as_secs_f64() * 1000.0)
    }

    /// 结果文件里没用到的阶段（0）不写出来。
    pub fn is_zero(&self) -> bool {
        self.0 == 0.0
    }
}

impl Add for Millis {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl AddAssign for Millis {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl std::fmt::Display for Millis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.1} ms", self.0)
    }
}

/// 识别语言偏好，决定选用哪个识别模型（见 `models::Manifest::engine_config`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    /// 中英混合（PP-OCRv5 中文模型本身覆盖中英文、日文与拼音），整页只用多语言模型。
    Zh,
    /// 纯英文（`en_PP-OCRv5_mobile_rec`，字典小、速度快），整页只用英文专用模型。
    En,
    /// 自动：先用多语言模型读，再按行复核——结果里没有汉字、假名、谚文的行，用同一张行图让英文专用
    /// 模型再读一遍，两个读法去掉空白、全角折成半角之后一字不差才采用英文模型的文字（只借它的空格和
    /// 标点，不让它改字母数字）。做法和理由见 [`line_lang`]、V09 报告 8.7、9.1。
    #[default]
    Auto,
}

impl FromStr for Lang {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "zh" | "ch" | "cn" => Ok(Self::Zh),
            "en" => Ok(Self::En),
            "auto" => Ok(Self::Auto),
            other => Err(format!("不支持的语言 {other:?}，可选 zh、en、auto")),
        }
    }
}

/// 模型身份信息，写入结果与 OCR 缓存（文件格式规范 9.5：记录模型名与版本）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelIdentity {
    pub det: String,
    pub rec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cls: Option<String>,
    /// 模型集版本（清单里的 `version`）。
    pub version: String,
    /// 推理运行时（如 `onnxruntime 1.31.1`）。
    #[serde(default)]
    pub runtime: String,
    /// 按行复核用的英文识别模型（`Lang::Auto`）；没有按行复核时是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rec_en: Option<String>,
    /// 按行复核的版本号（[`LINE_RECHECK_VERSION`]）；没有按行复核时是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_recheck: Option<u32>,
}

/// 引擎配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrConfig {
    /// `onnxruntime.dll` 路径；`None` 时依次尝试环境变量 `ORT_DYLIB_PATH`、可执行文件旁。
    pub ort_dylib: Option<PathBuf>,
    pub det_model: PathBuf,
    pub rec_model: PathBuf,
    /// 识别字典；`None` 时从 ONNX 元数据 `character` 读取。
    pub rec_dict: Option<PathBuf>,
    /// 方向分类模型；`None` 跳过方向分类。
    pub cls_model: Option<PathBuf>,
    /// 按行复核用的英文识别模型（`Lang::Auto`）；`None` 就是不复核，只用多语言模型。这是关掉它的开关。
    pub line_recheck: Option<LineRecheckConfig>,
    /// 每个会话的算子内线程数；0 交给 ONNX Runtime 默认。
    pub intra_threads: usize,
    pub det: DetParams,
    pub cls: ClsParams,
    pub rec: RecParams,
    /// 行置信度低于此值时标记 `low_confidence`（方案 6.2：低置信度字段提示人工复核）。
    pub low_confidence: f32,
    /// 行置信度低于此值直接丢弃（PaddleOCR `drop_score`）。
    pub drop_score: f32,
    pub identity: ModelIdentity,
}

impl OcrConfig {
    /// 用默认参数构造，三个模型路径显式给出。
    pub fn new(det_model: PathBuf, rec_model: PathBuf, cls_model: Option<PathBuf>) -> Self {
        Self {
            ort_dylib: None,
            det_model,
            rec_model,
            rec_dict: None,
            cls_model,
            line_recheck: None,
            intra_threads: 0,
            det: DetParams::default(),
            cls: ClsParams::default(),
            rec: RecParams::default(),
            low_confidence: 0.8,
            drop_score: 0.5,
            identity: ModelIdentity::default(),
        }
    }
}

/// 一行识别结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    /// 原图坐标的四点框，按文字读的方向排：这行字的左上、右上、右下、左下（竖排的行第一点在图上右上角）。
    pub quad: Quad,
    pub text: String,
    /// 行置信度（字符概率平均）。
    pub confidence: f32,
    /// 低于 `OcrConfig::low_confidence`。
    pub low_confidence: bool,
    /// 每个字符的概率，与 `text.chars()` 对应。
    pub char_confidences: Vec<f32>,
    /// 每个字符沿着这一行从哪到哪，与 `text.chars()` 对应：0 是行首那条边（`quad` 第一点到第四点），1 是行尾那条边，
    /// 从小到大、不重叠。定不出来时是空的。
    #[serde(default)]
    pub chars: Vec<[f32; 2]>,
    /// 检测打分（DB 框内平均概率）。
    pub det_score: f32,
    /// 方向分类判定为 180° 并已翻转后识别。
    pub rotated_180: bool,
    /// 裁切后高宽比 ≥ 1.5、按竖排处理（逆时针旋转 90° 后识别）。
    pub vertical: bool,
    /// 按行复核的记录：两个模型各读出了什么、采用了哪个。没挑去复核的行是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recheck: Option<LineRecheck>,
}

/// 一行行图上的墨迹和穿过它的表格线（[`segments::crossings`]）。
type RowInk = (LineInk, Vec<(f32, f32)>);

/// 各阶段耗时。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct StageTimings {
    /// 输入位图转内部 RGB。
    pub convert: Millis,
    pub det: DetTimings,
    /// 找表格线和章、接行（[`segments`]）。
    #[serde(default, skip_serializing_if = "Millis::is_zero")]
    pub segment: Millis,
    /// 版面分析（段落、表格、印章；[`crate::layout`]）。
    #[serde(default, skip_serializing_if = "Millis::is_zero")]
    pub layout: Millis,
    /// 透视裁切。
    pub crop: Millis,
    pub cls: Millis,
    /// 多语言识别（含方向复核多读的那一遍）。
    pub rec: Millis,
    /// 按行复核：英文模型读挑出来的行。
    #[serde(default, skip_serializing_if = "Millis::is_zero")]
    pub rec_en: Millis,
    /// 按行复核：这一页里加载英文模型花的时间（只有第一次用到它的那一页不是 0）。已含在 `total` 里，不含在 `rec_en` 里。
    #[serde(default, skip_serializing_if = "Millis::is_zero")]
    pub rec_en_load: Millis,
    /// 多数行不是正着读时看字形定方向（切字、转四种方向各认一遍）。
    #[serde(default, skip_serializing_if = "Millis::is_zero")]
    pub orient: Millis,
    pub total: Millis,
}

/// 模型加载耗时。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LoadTimings {
    pub runtime: Millis,
    pub det: Millis,
    pub cls: Millis,
    pub rec: Millis,
    pub total: Millis,
}

/// 一页的识别结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrResult {
    pub width: u32,
    pub height: u32,
    pub lines: Vec<OcrLine>,
    /// 版面：段落、表格、印章（见 [`crate::layout`]）。
    #[serde(default)]
    pub layout: PageLayout,
    /// 检测到但识别置信度低于 `drop_score` 而丢弃的行数。
    pub dropped: usize,
    /// 方向复核了几行（正着、倒着各识别一次；见 `cls::needs_verify`）。
    #[serde(default)]
    pub orientation_checked: usize,
    /// 复核之后没有采用方向分类的判断的行数。
    #[serde(default)]
    pub orientation_overruled: usize,
    /// 按行复核的汇总（没有按行复核时全是 0）。
    #[serde(default, skip_serializing_if = "RecheckSummary::is_empty")]
    pub recheck: RecheckSummary,
    /// 照图现在的样子，整页再顺时针转这么多度（90、180、270）就正了。正着的、定不下来的是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u16>,
    /// 转正以后还歪多少度，顺时针为正（-15 到 15，两位小数）。不到 0.3°、定不下来的是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skew: Option<f32>,
    pub timings: StageTimings,
    pub models: ModelIdentity,
}

/// OCR 引擎：一次加载模型，可反复识别。`Send`，可移动到工作线程；内部持有 ONNX Runtime 会话。
pub struct OcrEngine {
    config: OcrConfig,
    detector: Detector,
    classifier: Option<Classifier>,
    recognizer: Recognizer,
    /// 按行复核用的英文识别模型：用到才加载（`config.line_recheck` 是 `None` 时一直不会加载）。
    english: EnglishState<Recognizer>,
    load_timings: LoadTimings,
}

impl std::fmt::Debug for OcrEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OcrEngine")
            .field("config", &self.config)
            .field("detector", &self.detector)
            .field("classifier", &self.classifier)
            .field("recognizer", &self.recognizer)
            .field("english", &self.english)
            .field("load_timings", &self.load_timings)
            .finish()
    }
}

impl OcrEngine {
    /// 加载 ONNX Runtime 与全部模型。
    pub fn new(config: OcrConfig) -> Result<Self, OcrError> {
        let total = Instant::now();
        let t = Instant::now();
        let env = runtime::environment(config.ort_dylib.as_deref())?;
        let runtime_ms = Millis::since(t);

        let t = Instant::now();
        let detector = Detector::load(&env, &config.det_model, config.det, config.intra_threads)?;
        let det_ms = Millis::since(t);

        let t = Instant::now();
        let classifier = match &config.cls_model {
            Some(p) => Some(Classifier::load(&env, p, config.cls, config.intra_threads)?),
            None => None,
        };
        let cls_ms = Millis::since(t);

        let t = Instant::now();
        let recognizer = Recognizer::load(
            &env,
            &config.rec_model,
            config.rec_dict.as_deref(),
            config.rec,
            config.intra_threads,
        )?;
        let rec_ms = Millis::since(t);

        let load_timings = LoadTimings {
            runtime: runtime_ms,
            det: det_ms,
            cls: cls_ms,
            rec: rec_ms,
            total: Millis::since(total),
        };
        tracing::info!(
            runtime_ms = load_timings.runtime.0,
            det_ms = load_timings.det.0,
            cls_ms = load_timings.cls.0,
            rec_ms = load_timings.rec.0,
            classes = recognizer.classes(),
            "OCR 模型加载完成"
        );
        Ok(Self {
            config,
            detector,
            classifier,
            recognizer,
            english: EnglishState::NotLoaded,
            load_timings,
        })
    }

    pub fn config(&self) -> &OcrConfig {
        &self.config
    }

    pub fn load_timings(&self) -> LoadTimings {
        self.load_timings
    }

    /// 识别字典来源（文件路径或 `onnx-metadata`）。
    pub fn dict_source(&self) -> &str {
        &self.recognizer.dict_source
    }

    /// ONNX Runtime 构建信息（版本、提交号）。
    pub fn runtime_build_info(&self) -> String {
        runtime::runtime_build_info()
    }

    /// 识别一页。调用方保证 `view` 的像素属于同一页；返回的坐标为 `view` 的像素坐标。
    pub fn recognize(&mut self, view: &ImageView<'_>) -> Result<OcrResult, OcrError> {
        let total = Instant::now();
        let mut timings = StageTimings::default();

        let t = Instant::now();
        let img = RgbImage::from_view(view);
        timings.convert = Millis::since(t);

        let (boxes, det_timings) = self.detector.detect(&img)?;
        timings.det = det_timings;

        // 画出来的横线、竖线和章：接行、断行和版面分析都要
        let t = Instant::now();
        let text_height = layout::text_height(&boxes, img.width.max(img.height));
        let quads: Vec<Quad> = boxes.iter().map(|b| b.quad).collect();
        // 页面上字行走的方向；放倒的页上字行是竖着走的
        let axis = segments::page_axis(&boxes);
        let sideways = axis.1.abs() > axis.0.abs();
        let scan = layout::guarded("找表格线和章", || {
            layout::scan(&img, &quads, text_height, sideways)
        })
        .unwrap_or_default();
        // 接行：同一条基线上被检测切开的几段接成一个框，一起识别（见 [`segments`]）
        let merged = layout::guarded("接行", || {
            // 章上的字不和别的字接在一起；量空白时压在上面的章当它不在
            let stamped: Vec<bool> = boxes
                .iter()
                .map(|b| layout::stamp::stamped_by(&img, &scan.seals, &b.quad).is_some())
                .collect();
            let clean = (!scan.seals.is_empty()).then(|| layout::stamp::whiten(&img, &scan.seals));
            let image = clean.as_ref().unwrap_or(&img);
            segments::merge(image, boxes.clone(), &stamped, &scan.rules)
        });
        let boxes = merged.unwrap_or(boxes);
        timings.segment = Millis::since(t);

        let t = Instant::now();
        let mut crops = Vec::with_capacity(boxes.len());
        let mut vertical = Vec::with_capacity(boxes.len());
        for b in &boxes {
            let (crop, is_vertical) = crop_line(&img, &b.quad);
            crops.push(crop);
            vertical.push(is_vertical);
        }
        timings.crop = Millis::since(t);

        let mut rotated = vec![false; crops.len()];
        let mut verify = vec![Verify::No; crops.len()];
        if let Some(cls) = &mut self.classifier {
            let (results, ms) = cls.classify(&crops)?;
            timings.cls = ms;
            for (i, r) in results.iter().enumerate() {
                if r.flipped {
                    crops[i] = crops[i].rotate_180();
                    rotated[i] = true;
                }
            }
            if self.config.cls.verify {
                verify = needs_verify(&rotated, &vertical);
            }
        }

        let (mut rec_results, rec_ms) = self.recognizer.recognize(&crops)?;
        timings.rec = rec_ms;

        // 复核方向：和同页多数行方向不一样的行，反过来再识别一次，按规则取其中一种读法。
        let to_check: Vec<usize> = (0..crops.len())
            .filter(|&i| verify[i] != Verify::No)
            .collect();
        let mut overruled = 0usize;
        if !to_check.is_empty() {
            let mut reversed: Vec<RgbImage> =
                to_check.iter().map(|&i| crops[i].rotate_180()).collect();
            let (reversed_results, ms) = self.recognizer.recognize(&reversed)?;
            timings.rec += ms;
            for (k, (&i, alt)) in to_check.iter().zip(reversed_results).enumerate() {
                if prefer_reversed(
                    verify[i],
                    rec_results[i].confidence,
                    alt.confidence,
                    self.config.cls.verify_margin,
                ) {
                    rec_results[i] = alt;
                    rotated[i] = !rotated[i];
                    // 按行复核要用读出这个结果的那张行图。
                    std::mem::swap(&mut crops[i], &mut reversed[k]);
                    overruled += 1;
                }
            }
        }

        // 按行复核语言（`Lang::Auto`）：没有汉字假名谚文的行，让英文专用模型再读一遍，只借它的空格和标点。
        let kept: Vec<bool> = rec_results
            .iter()
            .map(|r| !r.text.is_empty() && r.confidence >= self.config.drop_score)
            .collect();
        // 定每个字的位置要看行图上的墨迹；按行复核会把挑中的行图拿走，先算
        let inks: Vec<Option<RowInk>> = (0..crops.len())
            .map(|i| {
                kept[i].then(|| {
                    let quad = orientation::reading_quad(boxes[i].quad, vertical[i], rotated[i]);
                    let crossings = segments::crossings(&quad, &scan.rules);
                    (LineInk::new(&crops[i], &crossings), crossings)
                })
            })
            .collect();
        let mut rechecks: Vec<Option<LineRecheck>> = vec![None; rec_results.len()];
        let mut recheck_summary = RecheckSummary::default();
        if let Some(recheck) = &self.config.line_recheck {
            let (config, english) = (&self.config, &mut self.english);
            let done = line_lang::recheck_page(
                english,
                || {
                    let env = runtime::environment(config.ort_dylib.as_deref())?;
                    Recognizer::load(
                        &env,
                        &recheck.rec_model,
                        recheck.rec_dict.as_deref(),
                        recheck.rec,
                        config.intra_threads,
                    )
                },
                recheck.pick,
                &mut rec_results,
                &mut crops,
                &kept,
                &vertical,
            );
            timings.rec_en = done.read;
            timings.rec_en_load = done.load;
            rechecks = done.lines;
            recheck_summary = done.summary;
        }

        let mut lines = Vec::with_capacity(boxes.len());
        let mut dropped = 0usize;
        let mut split = false;
        for (i, (b, r)) in boxes.into_iter().zip(rec_results).enumerate() {
            if r.text.is_empty() || r.confidence < self.config.drop_score {
                dropped += 1;
                continue;
            }
            let chars = inks[i].as_ref().map_or_else(Vec::new, |(ink, _)| {
                positions::intervals(&r.text, &r.char_centers, ink)
            });
            let line = OcrLine {
                quad: orientation::reading_quad(b.quad, vertical[i], rotated[i]),
                low_confidence: r.confidence < self.config.low_confidence,
                text: r.text,
                confidence: r.confidence,
                char_confidences: r.char_confidences,
                chars,
                det_score: b.score,
                rotated_180: rotated[i],
                vertical: vertical[i],
                recheck: rechecks[i].take(),
            };
            // 断行：隔着大空当、表格线的两栏分开
            match &inks[i] {
                Some((ink, crossings)) if segments::along_page(&b.quad, axis) => {
                    let parts =
                        segments::split_line(line, ink, crossings, self.config.low_confidence);
                    split |= parts.len() > 1;
                    for part in parts {
                        if part.confidence < self.config.drop_score {
                            dropped += 1;
                        } else {
                            lines.push(part);
                        }
                    }
                }
                _ => lines.push(line),
            }
        }
        if split {
            det::sort_by_top_left(&mut lines, |line| geometry::order_quad(line.quad)[0]);
        }

        // 整页的方向和倾斜（见 [`orientation`]）
        let samples: Vec<LineSample> = lines
            .iter()
            .map(|line| LineSample {
                quad: line.quad,
                chars: line.text.chars().filter(|c| !c.is_whitespace()).count(),
                confidence: line.confidence,
            })
            .collect();
        let Orientation { direction, skew } = orientation::judge(&samples);
        let mut turn = None;
        if let Some(direction) = direction.filter(|&d| d != 0) {
            let t = Instant::now();
            let glyphs = self.glyph_turn(&img, &samples, direction)?;
            timings.orient = Millis::since(t);
            turn = orientation::settle(direction, glyphs);
        }
        // 一两个字的行认不准自己的方向（单个字常常横竖都读得出来），跟着整页的行摆
        if let Some(page) = direction.filter(|&d| d == 0 || turn == Some(d)) {
            for (line, sample) in lines.iter_mut().zip(&samples) {
                if sample.chars < orientation::MIN_CHARS {
                    let quad = orientation::oriented(line.quad, page);
                    let quarters = (0..4).find(|&k| line.quad[k] == quad[0]).unwrap_or(0);
                    line.chars = positions::turned(&line.chars, quarters);
                    line.quad = quad;
                }
            }
        }
        // 放倒的页：行的先后照扶正以后的样子排（检测框是照图上从上到下排的）
        if let Some(turn) = turn {
            det::sort_by_top_left(&mut lines, |line| {
                orientation::turned_point(line.quad[0], turn)
            });
        }
        // 版面：段落、表格、印章
        let t = Instant::now();
        // 圆章的框照扶正以后的样子摆
        let turned_seals = (turn.is_some() || skew.is_some())
            .then(|| {
                let angle = f32::from(turn.unwrap_or(0)) + skew.unwrap_or(0.0);
                layout::guarded("找章", || layout::stamp::find(&img, angle))
            })
            .flatten();
        let marks = layout::PageMarks {
            image: &img,
            rules: &scan.rules,
            seals: turned_seals.as_deref().unwrap_or(&scan.seals),
            turn: turn.unwrap_or(0),
        };
        let layout = layout::guarded("版面分析", || layout::analyze(&marks, &lines))
            .flatten()
            .filter(|found| {
                let whole = found.covers(lines.len());
                if !whole {
                    tracing::warn!("版面分析漏了行或者重了行");
                }
                whole
            })
            .unwrap_or_else(|| PageLayout::plain(&lines));
        timings.layout = Millis::since(t);
        timings.total = Millis::since(total);
        tracing::debug!(
            lines = lines.len(),
            dropped,
            orientation_checked = to_check.len(),
            orientation_overruled = overruled,
            recheck_picked = recheck_summary.picked,
            recheck_adopted = recheck_summary.adopted,
            recheck_disagreed = recheck_summary.disagreed,
            det_ms = timings.det.infer.0,
            cls_ms = timings.cls.0,
            rec_ms = timings.rec.0,
            rec_en_ms = timings.rec_en.0,
            rec_en_load_ms = timings.rec_en_load.0,
            total_ms = timings.total.0,
            "OCR 一页完成"
        );
        Ok(OcrResult {
            width: view.width(),
            height: view.height(),
            lines,
            layout,
            dropped,
            orientation_checked: to_check.len(),
            orientation_overruled: overruled,
            recheck: recheck_summary,
            turn,
            skew,
            timings,
            models: self.config.identity.clone(),
        })
    }

    /// 看字形定整页要转多少度（[`orientation::glyph_turn`]）：挑几条读的方向是 `direction` 的行，切成字、转四种
    /// 方向各认一遍。没有切得开的行、或者分不清是 `None`。
    fn glyph_turn(
        &mut self,
        image: &RgbImage,
        samples: &[LineSample],
        direction: u16,
    ) -> Result<Option<u16>, OcrError> {
        let mut cells = Vec::new();
        let mut images = Vec::new();
        for i in orientation::candidates(samples, direction) {
            if let Some(GlyphRows { cells: n, rows }) =
                orientation::glyph_rows(image, samples[i].quad)
            {
                cells.push(n);
                images.extend(rows);
            }
        }
        if images.is_empty() {
            return Ok(None);
        }
        let (results, _) = self.recognizer.recognize(&images)?;
        let mut scores = [0.0f32; 4];
        for (&n, reads) in cells.iter().zip(results.as_chunks::<4>().0) {
            for (score, read) in scores.iter_mut().zip(reads) {
                *score += orientation::row_score(n, &read.char_confidences) / cells.len() as f32;
            }
        }
        let turn = orientation::glyph_turn(scores);
        tracing::debug!(direction, ?scores, ?turn, "看字形定方向");
        Ok(turn)
    }
}

/// 按 PaddleOCR `get_rotate_crop_image` 裁切：宽取上下边较长者，高取左右边较长者，透视变换；
/// 高宽比 ≥ 1.5 视为竖排，逆时针旋转 90°。
fn crop_line(img: &RgbImage, quad: &Quad) -> (RgbImage, bool) {
    let (w, h) = quad_sides(quad);
    let w = (w.round() as usize).max(1);
    let h = (h.round() as usize).max(1);
    let crop = img.warp_quad(quad, w, h);
    if h as f32 / w as f32 >= 1.5 {
        (crop.rotate_90_ccw(), true)
    } else {
        (crop, false)
    }
}

/// 让调用方可以把引擎交给工作线程：编译期断言 `OcrEngine: Send`。
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<OcrEngine>();
};

/// 模型目录里 ONNX Runtime 动态库的约定位置（与 `models/fetch-models.ps1` 一致）。
pub fn default_dylib_in(models_dir: &Path) -> PathBuf {
    models_dir.join("onnxruntime").join(format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_parsing() {
        assert_eq!("zh".parse::<Lang>(), Ok(Lang::Zh));
        assert_eq!("EN".parse::<Lang>(), Ok(Lang::En));
        assert_eq!("auto".parse::<Lang>(), Ok(Lang::Auto));
        assert!("fr".parse::<Lang>().is_err());
    }

    #[test]
    fn crop_line_handles_vertical_text() {
        let img = RgbImage::new(100, 100);
        let quad: Quad = [
            Point::new(10.0, 10.0),
            Point::new(20.0, 10.0),
            Point::new(20.0, 60.0),
            Point::new(10.0, 60.0),
        ];
        let (crop, vertical) = crop_line(&img, &quad);
        assert!(vertical);
        assert_eq!((crop.width, crop.height), (50, 10));

        let quad: Quad = [
            Point::new(10.0, 10.0),
            Point::new(90.0, 10.0),
            Point::new(90.0, 30.0),
            Point::new(10.0, 30.0),
        ];
        let (crop, vertical) = crop_line(&img, &quad);
        assert!(!vertical);
        assert_eq!((crop.width, crop.height), (80, 20));
    }

    #[test]
    fn millis_formatting_and_sum() {
        let mut a = Millis(1.25);
        a += Millis(2.0);
        assert_eq!((a + Millis(0.75)).0, 4.0);
        assert_eq!(Millis(12.34).to_string(), "12.3 ms");
    }

    #[test]
    fn engine_fails_cleanly_without_models() {
        // 没有动态库/模型文件时必须返回错误而不是 panic。
        let cfg = OcrConfig {
            ort_dylib: Some(PathBuf::from("Z:/definitely/missing/onnxruntime.dll")),
            ..OcrConfig::new(
                PathBuf::from("Z:/missing/det.onnx"),
                PathBuf::from("Z:/missing/rec.onnx"),
                None,
            )
        };
        let err = OcrEngine::new(cfg).map(|_| ()).expect_err("应当失败");
        // 同一进程里若别的测试已成功创建环境，则在模型文件这一步失败。
        assert!(
            matches!(err, OcrError::OrtInit(_) | OcrError::ModelFile { .. }),
            "{err}"
        );
    }
}
