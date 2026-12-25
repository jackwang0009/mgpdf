//! 按行的语言选识别模型（方案 6.5“按页面语言选用识别模型”的做法；V09 报告 8.7、9.1）。
//!
//! 多语言识别模型（`PP-OCRv5_mobile_rec`）在英文行里丢空格、把半角标点认成全角；英文专用模型
//! （`en_PP-OCRv5_mobile_rec`）好在这两样，但页面上只要有中文它就读成乱码，单个数字、低分辨率的小字
//! 也会认错。所以不整页换模型，逐行复核：
//!
//! 1. 多语言模型读完之后，挑出“看起来是纯英文”的行（[`wants_recheck`]）；
//! 2. 同一张裁好的行图，成批让英文专用模型再读一遍；
//! 3. 两个读法去掉空白、全角折成半角之后**一字不差**才采用英文模型的文字，否则保留多语言的结果
//!    （[`judge`]）。只借它的空格和标点，绝不让它改字母和数字。置信度、四点框都用多语言那一遍的。
//!
//! 英文模型用到才加载（整页没有可挑的行就不加载）；文件缺了、加载失败，沿用多语言的结果并记一条
//! 日志，不报错（[`EnglishState`]）。挑行、归一、采用都是不依赖模型的纯函数，下面的单元测试直接测它们。
//!
//! 隐私：日志只记数量与耗时，不记录识别文字（工程规范 §5）。

use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::image::RgbImage;
use super::rec::{RecParams, RecResult, Recognizer};
use super::{Millis, OcrError};

/// 按行复核的版本号：挑行、归一、采用的规则改了就加一。识别缓存的身份要带上它，旧缓存不能冒充新结果。
pub const LINE_RECHECK_VERSION: u32 = 1;

/// 挑行时一行里至少要有几个 ASCII 字母或数字（默认值）。
///
/// 英文模型能借给多语言结果的只有空格和半角标点：一两个字符的行没有空格可补，却是英文模型最容易
/// 读错的（V09 报告 4.2：单个数字），所以下限定在 3。
pub const DEFAULT_MIN_ALNUM: usize = 3;

/// 挑行时一行里至少要有几个 ASCII 字母（默认值）：1，也就是只有数字和标点的行（金额、数量、日期）不挑。
///
/// 这样的行多语言模型读得没问题，英文模型却习惯在逗号、句点后面补空格（`1,354.50` 读成 `1, 354. 50`），
/// 去掉空白再比对仍然“相同”，会被采用，结果反而比多语言的差。合成样本上这是采用后变坏的行里最大的一类
/// （两套样本上分别是 351 条里的 346 条、458 条里的 451 条），见 docs/p0/V09-OCR集成与实测.md 8.7 的补记。
pub const DEFAULT_MIN_LETTERS: usize = 1;

/// 不管配置怎么写，单个字符的行都不挑。
const MIN_ALNUM_FLOOR: usize = 2;

/// 挑行的规则：多语言读出的文字里，ASCII 字母数字至少几个、其中字母至少几个。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickRule {
    /// 字母和数字合起来至少几个（低于 2 按 2 算）。
    pub min_alnum: usize,
    /// 其中字母至少几个；0 就是纯数字的行也挑。
    pub min_letters: usize,
}

impl Default for PickRule {
    fn default() -> Self {
        Self {
            min_alnum: DEFAULT_MIN_ALNUM,
            min_letters: DEFAULT_MIN_LETTERS,
        }
    }
}

/// 按行复核用的英文识别模型和参数（[`super::OcrConfig::line_recheck`]；`None` 就是不复核）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineRecheckConfig {
    pub rec_model: PathBuf,
    /// 识别字典；`None` 时从 ONNX 元数据 `character` 读取。
    pub rec_dict: Option<PathBuf>,
    pub rec: RecParams,
    /// 挑哪些行（见 [`PickRule`]）。
    pub pick: PickRule,
}

/// 一行被英文模型复核的记录。只有挑中、并且英文模型也读出了结果的行才有。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRecheck {
    /// 多语言模型读出的文字。
    pub multilingual: String,
    /// 英文专用模型读出的文字（去掉了两头的空白）。
    pub english: String,
    /// 采用了英文模型的文字。
    pub adopted: bool,
}

/// 一页里按行复核的汇总。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecheckSummary {
    /// 挑去复核的行数（英文模型用不了的时候也算，只是没有读）。
    pub picked: usize,
    /// 英文模型读出了结果的行数。
    pub read: usize,
    /// 两个读法一字不差，没有什么可采用的。
    pub same: usize,
    /// 采用了英文模型的文字（只是空格或全角半角不同）。
    pub adopted: usize,
    /// 字母、数字或标点本身读得不一样，保留了多语言的结果。
    pub disagreed: usize,
}

impl RecheckSummary {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// 把另一页的汇总加进来。
    pub fn add(&mut self, other: &Self) {
        self.picked += other.picked;
        self.read += other.read;
        self.same += other.same;
        self.adopted += other.adopted;
        self.disagreed += other.disagreed;
    }
}

/// 一行的两个读法比出来的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// 两个读法一字不差。
    Same,
    /// 去掉空白、全角折成半角之后相同，只是空格或标点的写法不同：采用英文模型的文字。
    Adopt,
    /// 字母、数字或标点本身读得不一样：保留多语言的结果。
    Disagree,
}

/// 汉字、假名、谚文（以及注音符号、部首笔画）。全角标点、全角字母数字不算。
pub fn is_cjk_script(c: char) -> bool {
    matches!(
        u32::from(c),
        // 汉字：部首补充、康熙部首、扩展 A、基本区、兼容汉字、扩展 B 及以后各区
        0x2E80..=0x2FDF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x2_0000..=0x3_134F
            // 汉字用的符号：々 〆 〇
            | 0x3005..=0x3007
            // 平假名、片假名、注音符号、汉文标记、笔画、片假名拼音扩展
            | 0x3040..=0x30FF
            | 0x3100..=0x312F
            | 0x3190..=0x319F
            | 0x31A0..=0x31BF
            | 0x31C0..=0x31EF
            | 0x31F0..=0x31FF
            // 谚文：字母、兼容字母、音节、字母扩展
            | 0x1100..=0x11FF
            | 0x3130..=0x318F
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xD7B0..=0xD7FF
            // 半角片假名、半角谚文
            | 0xFF66..=0xFF9F
            | 0xFFA0..=0xFFDC
    )
}

/// 这一行要不要让英文模型复核。
///
/// 多语言的结果里没有汉字、假名、谚文（全角标点不算），ASCII 字母数字够 `rule.min_alnum` 个、
/// 其中字母够 `rule.min_letters` 个，并且不是竖排（识别时转过 90° 的行）。单个字符的行一律不挑：
/// `min_alnum` 低于 2 按 2 算。
pub fn wants_recheck(text: &str, vertical: bool, rule: PickRule) -> bool {
    if vertical {
        return false;
    }
    let (mut alnum, mut letters) = (0usize, 0usize);
    for c in text.chars() {
        if is_cjk_script(c) {
            return false;
        }
        if c.is_ascii_alphanumeric() {
            alnum += 1;
            if c.is_ascii_alphabetic() {
                letters += 1;
            }
        }
    }
    alnum >= rule.min_alnum.max(MIN_ALNUM_FLOOR) && letters >= rule.min_letters
}

/// 一个字符折成半角：全角的字母、数字、标点（U+FF01–FF5E）和全角的货币符号（￠￡￢￣￤￥￦）。
fn fold_char(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
        '\u{FFE0}' => '\u{00A2}',
        '\u{FFE1}' => '\u{00A3}',
        '\u{FFE2}' => '\u{00AC}',
        '\u{FFE3}' => '\u{00AF}',
        '\u{FFE4}' => '\u{00A6}',
        '\u{FFE5}' => '\u{00A5}',
        '\u{FFE6}' => '\u{20A9}',
        other => other,
    }
}

/// 比较两个读法之前的归一：去掉全部空白，全角的字母、数字、标点折成半角，其余照原样（大小写不折）。
///
/// 只折全角半角，不做 Unicode 兼容归一（NFKC）：NFKC 会把 `①`、`㎏`、`ﬁ` 这类字折成别的字母数字，
/// 那样英文模型就能借“相同”之名改掉字母了。
pub fn fold_for_compare(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .map(fold_char)
        .collect()
}

/// 比两个读法。完全一样是 [`Verdict::Same`]；归一之后一样才是 [`Verdict::Adopt`]；
/// 其余（包括 `0` 和 `O`、大小写这类只差一个字的）一律是 [`Verdict::Disagree`]，不放宽。
pub fn judge(multilingual: &str, english: &str) -> Verdict {
    if multilingual == english {
        return Verdict::Same;
    }
    let folded = fold_for_compare(multilingual);
    if !folded.is_empty() && folded == fold_for_compare(english) {
        Verdict::Adopt
    } else {
        Verdict::Disagree
    }
}

/// 英文模型的读法去掉两头的空白（连带每个字的概率和位置）。
fn trim_reading(reading: &RecResult) -> (String, Vec<f32>, Vec<f32>) {
    let chars: Vec<char> = reading.text.chars().collect();
    let start = chars
        .iter()
        .position(|c| !c.is_whitespace())
        .unwrap_or(chars.len());
    let end = chars
        .iter()
        .rposition(|c| !c.is_whitespace())
        .map_or(start, |i| i + 1);
    let text: String = chars.get(start..end).unwrap_or_default().iter().collect();
    // 每个字的概率数对不上字数（不该发生）时，每个字都按整行的概率算。
    let confs = reading
        .char_confidences
        .get(start..end)
        .filter(|_| reading.char_confidences.len() == chars.len())
        .map_or_else(|| vec![reading.confidence; end - start], <[f32]>::to_vec);
    // 位置对不上时不给
    let centers = reading
        .char_centers
        .get(start..end)
        .filter(|_| reading.char_centers.len() == chars.len())
        .map_or_else(Vec::new, <[f32]>::to_vec);
    (text, confs, centers)
}

/// 采用英文模型的文字之后，每个字的概率怎么给：字母数字标点沿用多语言模型对应那个字的概率
/// （两个读法归一之后逐字相同，按顺序一一对得上），空格用英文模型自己给的概率。
fn merge_char_confidences(
    multilingual_text: &str,
    multilingual_confs: &[f32],
    english_text: &str,
    english_confs: &[f32],
) -> Vec<f32> {
    let english_len = english_text.chars().count();
    if multilingual_confs.len() != multilingual_text.chars().count()
        || english_confs.len() != english_len
    {
        // 数对不上（不该发生）：不拼一个长度不对的出来，按英文自己的给。
        let fallback = english_confs.first().copied().unwrap_or(0.0);
        return (0..english_len)
            .map(|i| english_confs.get(i).copied().unwrap_or(fallback))
            .collect();
    }
    let mut own = multilingual_text
        .chars()
        .zip(multilingual_confs)
        .filter(|(c, _)| !c.is_whitespace())
        .map(|(_, &p)| p);
    english_text
        .chars()
        .zip(english_confs)
        .map(|(c, &p)| {
            if c.is_whitespace() {
                p
            } else {
                own.next().unwrap_or(p)
            }
        })
        .collect()
}

/// 一行比完之后的结果。
#[derive(Debug)]
pub(crate) struct Settled {
    /// 这一行最终的读法：采用英文模型时文字是它的，置信度还是多语言那一遍的。
    pub result: RecResult,
    pub recheck: LineRecheck,
    pub verdict: Verdict,
}

/// 把多语言和英文两个读法合成这一行最终的读法。
pub(crate) fn settle(multilingual: RecResult, english: &RecResult) -> Settled {
    let (english_text, english_confs, english_centers) = trim_reading(english);
    let verdict = judge(&multilingual.text, &english_text);
    let recheck = LineRecheck {
        multilingual: multilingual.text.clone(),
        english: english_text.clone(),
        adopted: verdict == Verdict::Adopt,
    };
    let result = if verdict == Verdict::Adopt {
        RecResult {
            char_confidences: merge_char_confidences(
                &multilingual.text,
                &multilingual.char_confidences,
                &english_text,
                &english_confs,
            ),
            text: english_text,
            confidence: multilingual.confidence,
            // 文字换成了英文模型的，位置跟着它那一遍走
            char_centers: english_centers,
        }
    } else {
        multilingual
    };
    Settled {
        result,
        recheck,
        verdict,
    }
}

/// 能把一批行图读成文字的东西。真实的是 [`Recognizer`]，单元测试里换成假的。
pub(crate) trait LineReader {
    fn read(&mut self, crops: &[RgbImage]) -> Result<(Vec<RecResult>, Millis), OcrError>;
}

impl LineReader for Recognizer {
    fn read(&mut self, crops: &[RgbImage]) -> Result<(Vec<RecResult>, Millis), OcrError> {
        self.recognize(crops)
    }
}

/// 英文模型的状态：用到才加载；加载失败记下来，之后不再试。
#[derive(Debug)]
pub(crate) enum EnglishState<R> {
    NotLoaded,
    Loaded(R),
    Failed,
}

impl<R> EnglishState<R> {
    /// 取英文模型；还没加载就用 `load` 加载。加载失败记一条日志、记成失败，返回 `None`。
    pub(crate) fn reader(&mut self, load: impl FnOnce() -> Result<R, OcrError>) -> Option<&mut R> {
        if matches!(self, Self::NotLoaded) {
            *self = match load() {
                Ok(reader) => Self::Loaded(reader),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "英文识别模型没能加载，按行复核停用，沿用多语言模型的结果"
                    );
                    Self::Failed
                }
            };
        }
        match self {
            Self::Loaded(reader) => Some(reader),
            Self::NotLoaded | Self::Failed => None,
        }
    }

    /// 英文模型是不是已经加载好了（单元测试用）。
    #[cfg(test)]
    pub(crate) fn is_loaded(&self) -> bool {
        matches!(self, Self::Loaded(_))
    }
}

/// 一页复核的结果。
#[derive(Debug, Default)]
pub(crate) struct Rechecked {
    /// 每一行的复核记录，和输入的行一一对应；没挑中、没读成的行是 `None`。
    pub lines: Vec<Option<LineRecheck>>,
    pub summary: RecheckSummary,
    /// 英文模型这一页读的时间。
    pub read: Millis,
    /// 这一页里加载英文模型花的时间（只有第一次用到它的那一页不是 0）。
    pub load: Millis,
}

/// 复核一页。
///
/// `results` 是多语言模型读出的每一行，被采用的行就地换成英文模型的文字；`crops` 是每一行裁好、
/// 方向摆正了的行图（挑中的行图会被取走）；`kept[i]` 是这一行会留在结果里（没有因为置信度低被丢）；
/// `vertical[i]` 是这一行按竖排处理过。整页没有可挑的行就不碰英文模型；英文模型用不了、读的时候出错，
/// 都原样留着多语言的结果。
pub(crate) fn recheck_page<R: LineReader>(
    state: &mut EnglishState<R>,
    load: impl FnOnce() -> Result<R, OcrError>,
    rule: PickRule,
    results: &mut [RecResult],
    crops: &mut [RgbImage],
    kept: &[bool],
    vertical: &[bool],
) -> Rechecked {
    let mut out = Rechecked {
        lines: vec![None; results.len()],
        ..Rechecked::default()
    };
    let picked: Vec<usize> = (0..results.len().min(crops.len()))
        .filter(|&i| {
            kept.get(i).copied().unwrap_or(false)
                && wants_recheck(
                    &results[i].text,
                    vertical.get(i).copied().unwrap_or(false),
                    rule,
                )
        })
        .collect();
    out.summary.picked = picked.len();
    if picked.is_empty() {
        return out;
    }

    let started = Instant::now();
    let Some(reader) = state.reader(load) else {
        out.load = Millis::since(started);
        return out;
    };
    out.load = Millis::since(started);
    let picked_crops: Vec<RgbImage> = picked
        .iter()
        .map(|&i| std::mem::take(&mut crops[i]))
        .collect();
    let readings = match reader.read(&picked_crops) {
        Ok((readings, ms)) if readings.len() == picked.len() => {
            out.read = ms;
            readings
        }
        Ok((readings, _)) => {
            tracing::warn!(
                asked = picked.len(),
                got = readings.len(),
                "英文识别模型返回的行数对不上，按行复核停用，沿用多语言模型的结果"
            );
            *state = EnglishState::Failed;
            return out;
        }
        Err(error) => {
            tracing::warn!(%error, "英文识别模型推理失败，按行复核停用，沿用多语言模型的结果");
            *state = EnglishState::Failed;
            return out;
        }
    };
    for (&i, reading) in picked.iter().zip(&readings) {
        let settled = settle(std::mem::take(&mut results[i]), reading);
        out.summary.read += 1;
        match settled.verdict {
            Verdict::Same => out.summary.same += 1,
            Verdict::Adopt => out.summary.adopted += 1,
            Verdict::Disagree => out.summary.disagreed += 1,
        }
        results[i] = settled.result;
        out.lines[i] = Some(settled.recheck);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只设字母数字下限、不要求字母的挑行规则。
    fn alnum(min_alnum: usize) -> PickRule {
        PickRule {
            min_alnum,
            min_letters: 0,
        }
    }

    fn reading(text: &str, confidence: f32) -> RecResult {
        RecResult {
            text: text.to_owned(),
            confidence,
            char_confidences: vec![confidence; text.chars().count()],
            char_centers: (0..text.chars().count()).map(|i| i as f32 / 10.0).collect(),
        }
    }

    #[test]
    fn picks_plain_english_lines() {
        assert!(wants_recheck("B/L No.COSU638101704", false, alnum(3)));
        assert!(
            wants_recheck("CO.， LTD.", false, alnum(3)),
            "全角标点不算汉字"
        );
        assert!(wants_recheck("USD 1,200.00", false, alnum(3)));
        assert!(
            wants_recheck("12345", false, alnum(3)),
            "只设字母数字下限时纯数字的行也挑"
        );
    }

    #[test]
    fn default_rule_skips_lines_without_letters() {
        let rule = PickRule::default();
        assert_eq!(rule.min_alnum, 3);
        assert_eq!(rule.min_letters, 1);
        // 金额、数量、日期：多语言读得没问题，英文模型会在逗号句点后面补空格
        for number in [
            "1,354.50",
            "168,910.18",
            "20260315",
            "2021-04-05",
            "+86 21 5555 1234",
            "(12) 3.4",
        ] {
            assert!(
                !wants_recheck(number, false, rule),
                "{number} 没有字母，不挑"
            );
        }
        // 带字母的行照挑，字母少也行
        for text in [
            "No. 20260315",
            "USD 1,354.50",
            "B/L No.COSU638101704",
            "A1B",
            "5 CBM",
        ] {
            assert!(wants_recheck(text, false, rule), "{text} 有字母，要挑");
        }
        // 字母数字的总下限还是要够
        assert!(!wants_recheck("A1", false, rule));
        assert!(!wants_recheck("A:", false, rule));
    }

    #[test]
    fn letters_floor_is_configurable() {
        let rule = PickRule {
            min_alnum: 3,
            min_letters: 3,
        };
        assert!(!wants_recheck("No. 20260315", false, rule), "只有 2 个字母");
        assert!(wants_recheck("INV-20260315", false, rule));
        let off = PickRule {
            min_alnum: 3,
            min_letters: 0,
        };
        assert!(
            wants_recheck("1,354.50", false, off),
            "字母下限设成 0 就是纯数字也挑"
        );
    }

    #[test]
    fn skips_lines_with_chinese_japanese_or_korean() {
        assert!(!wants_recheck(
            "提单号 B/L No.: MAEU690906897",
            false,
            alnum(3)
        ));
        assert!(!wants_recheck("ABC 合计 123", false, alnum(3)));
        assert!(!wants_recheck("ABC ひらがな", false, alnum(3)));
        assert!(!wants_recheck("ABC カタカナ", false, alnum(3)));
        assert!(!wants_recheck("ABC ｶﾀｶﾅ", false, alnum(3)), "半角片假名");
        assert!(!wants_recheck("ABC 한글", false, alnum(3)));
        assert!(!wants_recheck("ABC ㄅㄆㄇ", false, alnum(3)), "注音符号");
        assert!(!wants_recheck("ABC 〇", false, alnum(3)), "〇 是汉字");
        assert!(
            !wants_recheck("ABC \u{20000}", false, alnum(3)),
            "扩展 B 区的汉字"
        );
        assert!(!wants_recheck("ABC 豈", false, alnum(3)), "兼容汉字");
    }

    #[test]
    fn fullwidth_forms_and_cjk_punctuation_are_not_cjk() {
        for c in [
            '，', '：', '（', '）', '。', '、', '「', '」', 'Ａ', '１', '￥', '～',
        ] {
            assert!(!is_cjk_script(c), "{c} 不是汉字");
        }
        for c in ['汉', '字', 'あ', 'ア', '한', 'ㄅ', '々', '〇', '㐀'] {
            assert!(is_cjk_script(c), "{c} 是汉字、假名或谚文");
        }
    }

    #[test]
    fn never_picks_single_character_or_vertical_lines() {
        assert!(!wants_recheck("A", false, alnum(0)), "单个字符的行一律不挑");
        assert!(!wants_recheck("8", false, alnum(1)));
        assert!(!wants_recheck("A:", false, alnum(0)), "标点不算字母数字");
        assert!(wants_recheck("A1", false, alnum(0)), "下限低于 2 按 2 算");
        assert!(!wants_recheck("A1", false, alnum(3)));
        assert!(!wants_recheck("ABCDEF GHI", true, alnum(3)), "竖排的不挑");
        assert!(!wants_recheck("", false, alnum(3)));
        assert!(!wants_recheck("   ", false, alnum(3)));
        assert!(!wants_recheck("！！！", false, alnum(3)), "没有字母数字");
    }

    #[test]
    fn fold_drops_whitespace_and_fullwidth_but_keeps_case() {
        assert_eq!(fold_for_compare("B/L No. MAEU 1"), "B/LNo.MAEU1");
        assert_eq!(fold_for_compare("a\u{00A0}b\u{3000}c\td\n"), "abcd");
        assert_eq!(fold_for_compare("ＡＢＣ１２３"), "ABC123");
        assert_eq!(fold_for_compare("CO.，LTD.：（x）"), "CO.,LTD.:(x)");
        assert_eq!(fold_for_compare("￥5～6"), "\u{A5}5~6");
        assert_eq!(fold_for_compare("Co."), "Co.", "大小写不折");
        assert_ne!(fold_for_compare("Co."), fold_for_compare("CO."));
        // 不做 NFKC：① 不会变成 1。
        assert_eq!(fold_for_compare("①"), "①");
    }

    #[test]
    fn judge_adopts_only_when_the_readings_match_after_folding() {
        assert_eq!(judge("ABC 123", "ABC 123"), Verdict::Same);
        // 只差空格
        assert_eq!(judge("B/L No.COSU638", "B/L No. COSU638"), Verdict::Adopt);
        assert_eq!(judge("PORT OF LOADING", "PORTOF LOADING"), Verdict::Adopt);
        // 只差全角半角
        assert_eq!(judge("CO.， LTD.", "CO., LTD."), Verdict::Adopt);
        assert_eq!(judge("20，626，907.79", "20,626,907.79"), Verdict::Adopt);
        assert_eq!(judge("Ref：A12", "Ref: A12"), Verdict::Adopt);
        // 字母数字不同：不放宽
        assert_eq!(judge("ZERO (0)", "ZERO (O)"), Verdict::Disagree);
        assert_eq!(judge("INV-92258", "INv-92258"), Verdict::Disagree);
        assert_eq!(judge("BUSAN", "BusAN"), Verdict::Disagree);
        assert_eq!(judge("ABC 12", "ABC 12 3"), Verdict::Disagree);
        assert_eq!(judge("ABC", ""), Verdict::Disagree);
        assert_eq!(judge("", " "), Verdict::Disagree, "归一后是空串不采用");
    }

    #[test]
    fn settle_keeps_multilingual_confidence_and_aligns_char_confidences() {
        // 多语言：丢了两个空格，冒号是全角的；英文：空格、冒号都对。
        let multilingual = RecResult {
            text: "B/LNo：A1".to_owned(),
            confidence: 0.9,
            char_confidences: vec![0.91, 0.92, 0.93, 0.94, 0.95, 0.96, 0.97, 0.98],
            char_centers: vec![0.05, 0.15, 0.25, 0.35, 0.45, 0.55, 0.65, 0.75],
        };
        let english = RecResult {
            text: "B/L No: A1".to_owned(),
            confidence: 0.6,
            char_confidences: vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.85, 0.15],
            char_centers: vec![0.04, 0.14, 0.24, 0.34, 0.44, 0.54, 0.64, 0.74, 0.84, 0.94],
        };
        let settled = settle(multilingual, &english);
        assert_eq!(settled.verdict, Verdict::Adopt);
        assert_eq!(settled.result.text, "B/L No: A1");
        assert_eq!(settled.result.confidence, 0.9, "行置信度用多语言的");
        // 字母数字标点按顺序取多语言对应那个字的概率；两个空格用英文模型给的 0.4 和 0.8
        assert_eq!(
            settled.result.char_confidences,
            vec![0.91, 0.92, 0.93, 0.4, 0.94, 0.95, 0.96, 0.8, 0.97, 0.98]
        );
        assert!(settled.recheck.adopted);
        assert_eq!(settled.recheck.multilingual, "B/LNo：A1");
        assert_eq!(settled.recheck.english, "B/L No: A1");
        // 文字换成了英文模型的，每个字的位置也跟着它那一遍
        assert_eq!(settled.result.char_centers[..3], [0.04, 0.14, 0.24]);
        assert_eq!(settled.result.char_centers.len(), 10);
    }

    #[test]
    fn settle_leaves_the_multilingual_reading_when_readings_disagree() {
        let multilingual = reading("ZERO (0)", 0.97);
        let settled = settle(multilingual.clone(), &reading("ZERO (O)", 0.99));
        assert_eq!(settled.verdict, Verdict::Disagree);
        assert_eq!(settled.result, multilingual);
        assert!(!settled.recheck.adopted);
        assert_eq!(settled.recheck.english, "ZERO (O)");
    }

    #[test]
    fn settle_trims_the_english_reading() {
        let settled = settle(reading("ABC 12", 0.9), &reading("  ABC 12 ", 0.5));
        assert_eq!(settled.verdict, Verdict::Same, "两头的空白不算差别");
        assert_eq!(settled.recheck.english, "ABC 12");
        let settled = settle(reading("ABC12", 0.9), &reading(" ABC 12 ", 0.5));
        assert_eq!(settled.verdict, Verdict::Adopt);
        assert_eq!(settled.result.text, "ABC 12");
        assert_eq!(settled.result.char_confidences.len(), 6);
    }

    #[test]
    fn merging_confidences_survives_mismatched_lengths() {
        let merged = merge_char_confidences("AB", &[0.9], "A B", &[0.5, 0.6, 0.7]);
        assert_eq!(
            merged,
            vec![0.5, 0.6, 0.7],
            "多语言的数对不上，用英文自己的"
        );
        let merged = merge_char_confidences("AB", &[0.9, 0.8], "A B", &[0.5]);
        assert_eq!(merged.len(), 3, "英文的数对不上，也不会拼出长度不对的");
    }

    /// 单元测试里的英文模型：按行图的宽度（当作“行号”）查表。
    struct FakeReader {
        script: Vec<(&'static str, f32)>,
        calls: usize,
        fail: bool,
    }

    impl LineReader for FakeReader {
        fn read(&mut self, crops: &[RgbImage]) -> Result<(Vec<RecResult>, Millis), OcrError> {
            self.calls += 1;
            if self.fail {
                return Err(OcrError::InvalidImage("推理出错".to_owned()));
            }
            let out = crops
                .iter()
                .map(|crop| {
                    let (text, p) = self.script[crop.width];
                    reading(text, p)
                })
                .collect();
            Ok((out, Millis(1.5)))
        }
    }

    fn page(texts: &[&str]) -> (Vec<RecResult>, Vec<RgbImage>) {
        let results = texts.iter().map(|t| reading(t, 0.95)).collect();
        // 行图的宽度是它在脚本里的下标
        let crops = (0..texts.len()).map(|i| RgbImage::new(i, 2)).collect();
        (results, crops)
    }

    #[test]
    fn recheck_adopts_agreeing_lines_and_keeps_the_rest() {
        let (mut results, mut crops) = page(&[
            "B/L No.COSU1",  // 0：挑中，英文只多一个空格 -> 采用
            "海运提单 BILL", // 1：有汉字，不挑
            "INV-92258",     // 2：挑中，英文读成 INv，不一致 -> 保留
            "CO.， LTD.",    // 3：挑中，全角逗号 -> 采用
            "ABC 123",       // 4：挑中，两边一样 -> 无需采用
            "XYZ 999",       // 5：竖排，不挑
            "LOW CONF LINE", // 6：会被丢（kept=false），不挑
        ]);
        let mut state = EnglishState::NotLoaded;
        let mut reader = Some(FakeReader {
            script: vec![
                ("B/L No. COSU1", 0.8),
                ("", 0.0),
                ("INv-92258", 0.99),
                ("CO., LTD.", 0.9),
                ("ABC 123", 0.9),
                ("", 0.0),
                ("", 0.0),
            ],
            calls: 0,
            fail: false,
        });
        let kept = [true, true, true, true, true, true, false];
        let vertical = [false, false, false, false, false, true, false];
        let done = recheck_page(
            &mut state,
            || Ok(reader.take().unwrap()),
            PickRule::default(),
            &mut results,
            &mut crops,
            &kept,
            &vertical,
        );
        assert_eq!(done.summary.picked, 4);
        assert_eq!(done.summary.read, 4);
        assert_eq!(done.summary.adopted, 2);
        assert_eq!(done.summary.same, 1);
        assert_eq!(done.summary.disagreed, 1);
        assert_eq!(results[0].text, "B/L No. COSU1");
        assert_eq!(results[0].confidence, 0.95, "置信度还是多语言的");
        assert_eq!(results[1].text, "海运提单 BILL");
        assert_eq!(results[2].text, "INV-92258", "不一致的保留多语言");
        assert_eq!(results[3].text, "CO., LTD.");
        assert_eq!(results[4].text, "ABC 123");
        assert_eq!(results[5].text, "XYZ 999");
        assert_eq!(results[6].text, "LOW CONF LINE");
        assert!(done.lines[0].as_ref().unwrap().adopted);
        assert!(!done.lines[2].as_ref().unwrap().adopted);
        assert_eq!(done.lines[2].as_ref().unwrap().english, "INv-92258");
        assert!(done.lines[1].is_none() && done.lines[5].is_none() && done.lines[6].is_none());
        assert_eq!(done.read, Millis(1.5));
        assert!(state.is_loaded());
    }

    #[test]
    fn english_model_is_not_loaded_when_nothing_is_picked() {
        let (mut results, mut crops) = page(&["海运提单", "合计 100", "A"]);
        let mut state: EnglishState<FakeReader> = EnglishState::NotLoaded;
        let done = recheck_page(
            &mut state,
            || panic!("没有可挑的行，不该加载英文模型"),
            PickRule::default(),
            &mut results,
            &mut crops,
            &[true, true, true],
            &[false, false, false],
        );
        assert_eq!(done.summary, RecheckSummary::default());
        assert!(!state.is_loaded());
        assert_eq!(done.load, Millis(0.0));
    }

    #[test]
    fn english_model_is_loaded_once_and_reused() {
        let mut loads = 0;
        let mut state = EnglishState::NotLoaded;
        for _ in 0..3 {
            let (mut results, mut crops) = page(&["HELLO WORLD"]);
            let done = recheck_page(
                &mut state,
                || {
                    loads += 1;
                    Ok(FakeReader {
                        script: vec![("HELLO WORLD", 0.9)],
                        calls: 0,
                        fail: false,
                    })
                },
                PickRule::default(),
                &mut results,
                &mut crops,
                &[true],
                &[false],
            );
            assert_eq!(done.summary.read, 1);
        }
        assert_eq!(loads, 1, "只加载一次");
    }

    #[test]
    fn missing_english_model_falls_back_without_error_and_is_not_retried() {
        let mut attempts = 0;
        let mut state: EnglishState<FakeReader> = EnglishState::NotLoaded;
        for _ in 0..3 {
            let (mut results, mut crops) = page(&["B/L No.COSU1", "海运提单"]);
            let done = recheck_page(
                &mut state,
                || {
                    attempts += 1;
                    Err(OcrError::ModelFile {
                        path: PathBuf::from("models/ocr/en_PP-OCRv5_mobile_rec.onnx"),
                        source: std::io::Error::new(std::io::ErrorKind::NotFound, "不存在"),
                    })
                },
                PickRule::default(),
                &mut results,
                &mut crops,
                &[true, true],
                &[false, false],
            );
            assert_eq!(done.summary.picked, 1, "挑了，但没有读");
            assert_eq!(done.summary.read, 0);
            assert_eq!(results[0].text, "B/L No.COSU1", "照旧用多语言的结果");
            assert!(done.lines.iter().all(Option::is_none));
        }
        assert_eq!(attempts, 1, "加载失败之后不再试");
        assert!(!state.is_loaded());
    }

    #[test]
    fn inference_failure_keeps_multilingual_results_and_stops_using_the_model() {
        let mut state = EnglishState::NotLoaded;
        let (mut results, mut crops) = page(&["B/L No.COSU1"]);
        let done = recheck_page(
            &mut state,
            || {
                Ok(FakeReader {
                    script: vec![("B/L No. COSU1", 0.9)],
                    calls: 0,
                    fail: true,
                })
            },
            PickRule::default(),
            &mut results,
            &mut crops,
            &[true],
            &[false],
        );
        assert_eq!(done.summary.picked, 1);
        assert_eq!(done.summary.read, 0);
        assert_eq!(results[0].text, "B/L No.COSU1");
        assert!(!state.is_loaded(), "出错之后不再用英文模型");
    }

    #[test]
    fn summary_adds_up() {
        let mut total = RecheckSummary::default();
        assert!(total.is_empty());
        total.add(&RecheckSummary {
            picked: 5,
            read: 5,
            same: 2,
            adopted: 2,
            disagreed: 1,
        });
        total.add(&RecheckSummary {
            picked: 1,
            read: 1,
            same: 0,
            adopted: 1,
            disagreed: 0,
        });
        assert_eq!(total.picked, 6);
        assert_eq!(total.adopted, 3);
        assert!(!total.is_empty());
    }
}
