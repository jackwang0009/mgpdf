//! 识别结果缓存（方案 6.2 第 5 步，《文件私有数据格式规范》9.5）：识别过的页下次（下次打开、另存为之后、
//! 从别的文件插进来）不用重新识别。
//!
//! 按页面图像索引：键是识别时渲染出的那张位图（200 dpi）的 SHA-256，连同模型的身份（清单里检测、识别、方向
//! 分类模型的 id 和 SHA-256）和识别语言。页面改过、转过、裁过，图像变了，自然不命中；换了模型也不命中。
//! 每个键一个文件 `<键>.json`，行框存的是识别时的页面尺寸下的坐标，取出时按现在的页面尺寸换算。
//!
//! 缓存里有文档的文字：只放在本机（`%LOCALAPPDATA%\MagPDF\ocr-cache\`）；超过 1 GB 时按最近用过的先后
//! 淘汰，90 天没用过的删掉（引擎启动时清理一次，之后每写一个文件清理一次）；可以一键清空（`ocr.clearCache`）。

use std::fs::{self, File};
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use magpdf_ipc::messages::{OcrBlock, OcrLanguage, OcrResultLine, OcrStamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 缓存最多占多少字节。
pub const LIMIT: u64 = 1 << 30;
/// 多久没用过的删掉。
pub const MAX_AGE: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// 文件格式的版本。2：行框改成按读的方向排（左上、右上、右下、左下指这行字的角），加上整页的方向、倾斜。3：加上
/// 每个字的位置、把握不大的字、版面和印章。旧版本的文件当没有。
///
/// 接行、断行、版面分析的规则改了、同一页的结果会不一样时，也要加一：键只认模型，认不出规则换过。
const FMT: u32 = 3;

/// 一个缓存文件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub fmt: u32,
    /// 模型的身份（见 [`crate::ocr::Recognizer::identity`]）
    pub models: String,
    pub language: OcrLanguage,
    /// 识别时的页面显示尺寸（pt）
    pub width: f32,
    pub height: f32,
    pub lines: Vec<OcrResultLine>,
    /// 版面和印章（`ocr.page` 的 `blocks`、`stamps`）。
    pub blocks: Vec<OcrBlock>,
    pub stamps: Vec<OcrStamp>,
    /// 整页的方向和倾斜（`ocr.page` 的 `turn`、`skew`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skew: Option<f32>,
}

impl Entry {
    pub fn new(
        models: &str,
        language: OcrLanguage,
        width: f32,
        height: f32,
        lines: Vec<OcrResultLine>,
    ) -> Self {
        Self {
            fmt: FMT,
            models: models.to_owned(),
            language,
            width,
            height,
            lines,
            blocks: Vec::new(),
            stamps: Vec::new(),
            turn: None,
            skew: None,
        }
    }

    /// 带上版面和印章。
    pub fn laid_out(self, blocks: Vec<OcrBlock>, stamps: Vec<OcrStamp>) -> Self {
        Self {
            blocks,
            stamps,
            ..self
        }
    }

    /// 带上整页的方向、倾斜。
    pub fn oriented(self, turn: Option<u16>, skew: Option<f32>) -> Self {
        Self { turn, skew, ..self }
    }

    /// 各个框换算到现在的页面尺寸（图像一样时尺寸几乎一样，差在取整）。
    pub fn fitted(mut self, width: f32, height: f32) -> Self {
        let sx = if self.width > 0.0 {
            width / self.width
        } else {
            1.0
        };
        let sy = if self.height > 0.0 {
            height / self.height
        } else {
            1.0
        };
        let fit = |quad: &mut [[f32; 2]; 4]| *quad = quad.map(|[x, y]| [x * sx, y * sy]);
        for line in &mut self.lines {
            fit(&mut line.quad);
        }
        for block in &mut self.blocks {
            if let OcrBlock::Table(table) = block {
                fit(&mut table.quad);
                for cell in &mut table.cells {
                    fit(&mut cell.quad);
                }
            }
        }
        for stamp in &mut self.stamps {
            fit(&mut stamp.quad);
        }
        self.width = width;
        self.height = height;
        self
    }
}

/// 一页图像的键：模型身份、语言、位图的宽高和像素（每行只算有像素的部分，不算行尾的填充）。
pub fn key(
    models: &str,
    language: OcrLanguage,
    width: u32,
    height: u32,
    stride: usize,
    bgra: &[u8],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(models.as_bytes());
    hasher.update([0]);
    hasher.update(match language {
        OcrLanguage::Mixed => b"mixed".as_slice(),
        OcrLanguage::English => b"english".as_slice(),
    });
    hasher.update(width.to_le_bytes());
    hasher.update(height.to_le_bytes());
    let row = width as usize * 4;
    for y in 0..height as usize {
        if let Some(pixels) = bgra.get(y * stride..y * stride + row) {
            hasher.update(pixels);
        }
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 缓存目录。
#[derive(Debug, Clone)]
pub struct OcrCache {
    dir: PathBuf,
}

impl OcrCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    /// 取一页的结果：文件在、读得出、格式和模型对得上才算。取到了把文件的修改时间改成现在（最近用过）。
    pub fn get(&self, key: &str, models: &str, language: OcrLanguage) -> Option<Entry> {
        let path = self.path(key);
        let entry: Entry = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
        if entry.fmt != FMT || entry.models != models || entry.language != language {
            return None;
        }
        if let Ok(file) = File::options().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(entry)
    }

    /// 存一页的结果：先写临时文件再改名，写到一半不会留下坏文件。之后清理一次。
    pub fn put(&self, key: &str, entry: &Entry) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let bytes = serde_json::to_vec(entry).map_err(std::io::Error::other)?;
        let temp = self.dir.join(format!("{key}.{}.tmp", std::process::id()));
        {
            let mut file = File::create(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        fs::rename(&temp, self.path(key))?;
        self.trim(LIMIT, MAX_AGE, SystemTime::now())?;
        Ok(())
    }

    /// 清理：`max_age` 没用过的删掉，剩下的超过 `limit` 字节时从最久没用的删起。返回删掉的文件数。
    /// 留下的临时文件（引擎写到一半退出了）一天之后也删掉。
    pub fn trim(&self, limit: u64, max_age: Duration, now: SystemTime) -> std::io::Result<usize> {
        let Ok(listing) = fs::read_dir(&self.dir) else {
            return Ok(0);
        };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        let mut removed = 0;
        for item in listing.flatten() {
            let path = item.path();
            let Ok(meta) = item.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let used = meta.modified().unwrap_or(now);
            let age = now.duration_since(used).unwrap_or_default();
            let extension = path.extension().and_then(|e| e.to_str());
            let stale = match extension {
                Some("json") => age > max_age,
                Some("tmp") => age > Duration::from_secs(24 * 60 * 60),
                _ => false,
            };
            if stale {
                if fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            } else if extension == Some("json") {
                files.push((used, meta.len(), path));
            }
        }
        let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
        files.sort_by_key(|(used, _, _)| *used);
        for (_, size, path) in files {
            if total <= limit {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// 清空：删掉全部缓存文件。返回删掉的文件数和字节数。
    pub fn clear(&self) -> std::io::Result<(u32, u64)> {
        let Ok(listing) = fs::read_dir(&self.dir) else {
            return Ok((0, 0));
        };
        let (mut files, mut bytes) = (0u32, 0u64);
        for item in listing.flatten() {
            let path = item.path();
            let is_cache = matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("json" | "tmp")
            );
            let Ok(meta) = item.metadata() else {
                continue;
            };
            if is_cache && meta.is_file() && fs::remove_file(&path).is_ok() {
                files += 1;
                bytes += meta.len();
            }
        }
        Ok((files, bytes))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use magpdf_ipc::messages::{OcrStampInk, OcrStampShape, OcrTable, OcrTableCell};

    use super::*;

    fn line(text: &str, x: f32) -> OcrResultLine {
        OcrResultLine {
            text: text.to_owned(),
            quad: [[x, 10.0], [x + 50.0, 10.0], [x + 50.0, 20.0], [x, 20.0]],
            confidence: 0.9,
            low_confidence: false,
            chars: Vec::new(),
            low_chars: Vec::new(),
        }
    }

    fn scratch(name: &str) -> OcrCache {
        let dir =
            std::env::temp_dir().join(format!("magpdf-ocr-cache-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        OcrCache::new(dir)
    }

    #[test]
    fn keys_follow_the_pixels_the_models_and_the_language() {
        let pixels = vec![7u8; 2 * 3 * 4];
        let a = key("m1", OcrLanguage::Mixed, 2, 3, 8, &pixels);
        assert_eq!(a.len(), 64);
        assert_eq!(a, key("m1", OcrLanguage::Mixed, 2, 3, 8, &pixels));
        assert_ne!(a, key("m2", OcrLanguage::Mixed, 2, 3, 8, &pixels));
        assert_ne!(a, key("m1", OcrLanguage::English, 2, 3, 8, &pixels));
        let mut changed = pixels.clone();
        changed[5] = 8;
        assert_ne!(a, key("m1", OcrLanguage::Mixed, 2, 3, 8, &changed));
        // 行尾的填充不算
        let mut padded = Vec::new();
        for row in pixels.chunks(8) {
            padded.extend_from_slice(row);
            padded.extend_from_slice(&[0xee; 4]);
        }
        assert_eq!(a, key("m1", OcrLanguage::Mixed, 2, 3, 12, &padded));
    }

    #[test]
    fn results_from_before_the_line_recheck_do_not_pass_for_new_ones() {
        // 「混合」加了按行复核：身份末尾多一段英文模型和版本号；英文模型文件缺的时候那段是 missing
        let before = "det@a;rec@b;cls@c";
        let with_english = format!("{before};line-recheck-v1:rec_en@d");
        let without_english = format!("{before};line-recheck-v1:rec_en@missing");
        let pixels = vec![7u8; 2 * 3 * 4];
        let keys: Vec<String> = [before, &with_english, &without_english]
            .iter()
            .map(|models| key(models, OcrLanguage::Mixed, 2, 3, 8, &pixels))
            .collect();
        assert!(keys[0] != keys[1] && keys[1] != keys[2] && keys[0] != keys[2]);

        let cache = scratch("recheck-identity");
        let old = Entry::new(
            before,
            OcrLanguage::Mixed,
            200.0,
            100.0,
            vec![line("OLD", 10.0)],
        );
        cache.put(&keys[0], &old).unwrap();
        assert_eq!(cache.get(&keys[0], before, OcrLanguage::Mixed), Some(old));
        // 键不一样本来就找不到；就算文件在（比如文件名撞上了），文件里记的身份不一样也不给
        assert_eq!(cache.get(&keys[1], &with_english, OcrLanguage::Mixed), None);
        assert_eq!(cache.get(&keys[0], &with_english, OcrLanguage::Mixed), None);
        assert_eq!(
            cache.get(&keys[0], &without_english, OcrLanguage::Mixed),
            None
        );
        let _ = fs::remove_dir_all(&cache.dir);
    }

    #[test]
    fn entries_come_back_only_for_the_same_models_and_language() {
        let cache = scratch("roundtrip");
        let entry = Entry::new(
            "m1",
            OcrLanguage::Mixed,
            200.0,
            100.0,
            vec![line("SHIPPER", 10.0)],
        );
        cache.put("abc", &entry).unwrap();
        assert_eq!(
            cache.get("abc", "m1", OcrLanguage::Mixed),
            Some(entry.clone())
        );
        assert_eq!(cache.get("abc", "m2", OcrLanguage::Mixed), None, "换了模型");
        assert_eq!(cache.get("abc", "m1", OcrLanguage::English), None);
        assert_eq!(cache.get("nope", "m1", OcrLanguage::Mixed), None);
        // 页面尺寸差一点（取整）时行框按比例换算
        let scaled = entry.clone().fitted(400.0, 100.0);
        assert_eq!(scaled.lines[0].quad[1], [120.0, 10.0]);
        fs::write(cache.dir.join("bad.json"), b"{").unwrap();
        assert_eq!(
            cache.get("bad", "m1", OcrLanguage::Mixed),
            None,
            "坏文件当没有"
        );
        assert_eq!(cache.clear().unwrap().0, 2);
        assert_eq!(cache.get("abc", "m1", OcrLanguage::Mixed), None);
        let _ = fs::remove_dir_all(&cache.dir);
    }

    #[test]
    fn the_page_orientation_is_kept_and_old_formats_are_ignored() {
        let cache = scratch("orientation");
        let entry = Entry::new(
            "m1",
            OcrLanguage::Mixed,
            200.0,
            100.0,
            vec![line("SHIPPER", 10.0)],
        )
        .oriented(Some(270), Some(-1.25));
        cache.put("abc", &entry).unwrap();
        let back = cache.get("abc", "m1", OcrLanguage::Mixed).unwrap();
        assert_eq!((back.turn, back.skew), (Some(270), Some(-1.25)));
        // 上一版的文件：行框的顺序不一样，不能用
        let mut old = serde_json::to_value(&entry).unwrap();
        old["fmt"] = serde_json::json!(1);
        fs::write(cache.path("abc"), serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(cache.get("abc", "m1", OcrLanguage::Mixed), None);
        let _ = fs::remove_dir_all(&cache.dir);
    }

    #[test]
    fn old_entries_go_first_and_stale_ones_go_away() {
        let cache = scratch("trim");
        let now = SystemTime::now();
        // 先都写好再改修改时间：写的时候会清理，改早了会被提前删掉
        for i in 0..4 {
            let entry = Entry::new("m", OcrLanguage::Mixed, 1.0, 1.0, vec![line("X", 0.0)]);
            cache.put(&format!("k{i}"), &entry).unwrap();
        }
        for (i, days) in [100u64, 3, 2, 1].iter().enumerate() {
            let file = File::options()
                .write(true)
                .open(cache.path(&format!("k{i}")))
                .unwrap();
            file.set_modified(now - Duration::from_secs(days * 24 * 60 * 60))
                .unwrap();
        }
        let size = fs::metadata(cache.path("k1")).unwrap().len();
        // 100 天没用的删掉；剩三个，只放得下两个：最久没用的 k1 也删掉
        assert_eq!(cache.trim(size * 2, MAX_AGE, now).unwrap(), 2);
        let left: Vec<bool> = (0..4)
            .map(|i| cache.path(&format!("k{i}")).exists())
            .collect();
        assert_eq!(left, [false, false, true, true]);
        let _ = fs::remove_dir_all(&cache.dir);
    }

    #[test]
    fn entries_from_before_character_positions_are_ignored() {
        let cache = scratch("fmt2");
        let entry = Entry::new(
            "m1",
            OcrLanguage::Mixed,
            200.0,
            100.0,
            vec![line("SHIPPER", 10.0)],
        );
        cache.put("abc", &entry).unwrap();
        // 上一版写的文件：没有版面、印章，行里没有字的位置
        let mut old = serde_json::to_value(&entry).unwrap();
        old["fmt"] = serde_json::json!(2);
        old.as_object_mut().unwrap().remove("blocks");
        old.as_object_mut().unwrap().remove("stamps");
        for line in old["lines"].as_array_mut().unwrap() {
            line.as_object_mut().unwrap().remove("chars");
            line.as_object_mut().unwrap().remove("lowChars");
        }
        fs::write(cache.path("abc"), serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(cache.get("abc", "m1", OcrLanguage::Mixed), None);
        // 字段都在、版本号是旧的，也不用
        let mut renumbered = serde_json::to_value(&entry).unwrap();
        renumbered["fmt"] = serde_json::json!(2);
        fs::write(cache.path("abc"), serde_json::to_vec(&renumbered).unwrap()).unwrap();
        assert_eq!(cache.get("abc", "m1", OcrLanguage::Mixed), None);
        let _ = fs::remove_dir_all(&cache.dir);
    }

    #[test]
    fn a_page_of_another_size_gets_every_box_rescaled() {
        let quad = [[10.0, 20.0], [30.0, 20.0], [30.0, 40.0], [10.0, 40.0]];
        let scaled = [[20.0, 60.0], [60.0, 60.0], [60.0, 120.0], [20.0, 120.0]];
        let cell = |quad| OcrTableCell {
            row: 0,
            column: 0,
            row_span: 1,
            column_span: 1,
            quad,
            lines: vec![0],
            text: "格".to_owned(),
        };
        let table = |quad| {
            OcrBlock::Table(OcrTable {
                quad,
                rows: 1,
                columns: 1,
                cells: vec![cell(quad)],
            })
        };
        let paragraph = OcrBlock::Paragraph {
            lines: vec![1],
            text: "段".to_owned(),
        };
        let stamp = |quad| OcrStamp {
            quad,
            shape: OcrStampShape::Round,
            ink: OcrStampInk::Red,
            lines: Vec::new(),
        };
        let mut first = line("SHIPPER", 10.0);
        first.chars = vec![[0.0, 0.1]];
        let entry = Entry::new("m", OcrLanguage::Mixed, 200.0, 100.0, vec![first.clone()])
            .laid_out(vec![paragraph.clone(), table(quad)], vec![stamp(quad)]);
        // 宽变两倍、高变三倍
        let fitted = entry.fitted(400.0, 300.0);
        assert_eq!((fitted.width, fitted.height), (400.0, 300.0));
        assert_eq!(fitted.lines[0].quad[0], [20.0, 30.0]);
        assert_eq!(fitted.lines[0].chars, first.chars, "按行宽的比例，不用换算");
        assert_eq!(fitted.blocks, [paragraph, table(scaled)]);
        assert_eq!(fitted.stamps, [stamp(scaled)]);
    }
}
