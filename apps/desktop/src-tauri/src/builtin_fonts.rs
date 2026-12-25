//! 内置字体的文件给界面（《方案》5.4、12.1）：字体列表、编辑框要用真的字体显示字样，系统里没装这几款，浏览器按
//! 名字找不到，界面拿文件名来要。只认字体清单 `manifest.json` 里列的文件名（界面给不了目录），大小和清单一样才给，
//! 返回原始字节（不走 base64）。

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use magpdf_ipc::messages::{ErrorCode, RpcError};
use serde::Deserialize;
use tauri::ipc::Response;

use crate::diagnostics;

/// 字体清单的文件名。
const MANIFEST_FILE: &str = "manifest.json";

/// 字体清单里这里要用的部分。
#[derive(Deserialize)]
struct Manifest {
    fonts: Vec<ManifestFont>,
}

#[derive(Deserialize)]
struct ManifestFont {
    file: String,
    size: u64,
}

/// 取一个内置字体文件的内容。`file` 是文件名（引擎的字体列表给的），不带目录。
#[tauri::command]
pub(crate) async fn builtin_font(file: String) -> Result<Response, RpcError> {
    // 字体文件几 MB 到十几 MB，放到阻塞线程里读
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        read_font(diagnostics::exe_dir().as_deref(), &file)
    })
    .await
    .map_err(|_| ErrorCode::Internal.error_with("读内置字体时出错"))??;
    Ok(Response::new(bytes))
}

/// 内置字体的目录：程序旁边的 `fonts`（装好以后的样子），开发时 `target` 旁边的 `assets\fonts`；里面要有
/// `manifest.json`。和引擎里找内置字体目录的办法一样（`magpdf-text` 的 `fontmatch.rs`；主进程不链接那个库，这里照写
/// 一份，改一边要改另一边）。
fn fonts_dir(exe_dir: &Path) -> Option<PathBuf> {
    let has_manifest = |dir: PathBuf| dir.join(MANIFEST_FILE).is_file().then_some(dir);
    has_manifest(exe_dir.join("fonts")).or_else(|| {
        exe_dir
            .ancestors()
            .filter(|dir| {
                dir.file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("target"))
            })
            .find_map(|target| has_manifest(target.parent()?.join("assets").join("fonts")))
    })
}

/// 读内置字体 `file`；`exe_dir` 是本程序所在的目录。
fn read_font(exe_dir: Option<&Path>, file: &str) -> Result<Vec<u8>, RpcError> {
    let not_found = || RpcError::new(ErrorCode::FileNotFound, "没有找到内置字体");
    let dir = exe_dir.and_then(fonts_dir).ok_or_else(not_found)?;
    let manifest: Manifest = fs::read(dir.join(MANIFEST_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| RpcError::new(ErrorCode::Internal, "内置字体清单读不了"))?;
    // 名字要和清单里写的一字不差，而且只是一个文件名（清单写错了也出不了字体目录）
    let listed = manifest
        .fonts
        .iter()
        .find(|font| font.file == file && Path::new(file).file_name() == Some(OsStr::new(file)))
        .ok_or_else(|| RpcError::new(ErrorCode::InvalidArgument, "没有这个内置字体"))?;
    let path = dir.join(&listed.file);
    let size = fs::metadata(&path).map_err(|_| not_found())?.len();
    if size != listed.size {
        return Err(RpcError::new(
            ErrorCode::FileNotFound,
            "内置字体文件和清单对不上",
        ));
    }
    fs::read(&path).map_err(|_| not_found())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个空的临时目录，用完删掉。
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "magpdf-builtin-fonts-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// 在 `dir` 里放一份清单：`A.ttf` 和清单一样大，`B.otf` 比清单写的短。
    fn put_fonts(dir: &Path, a: &[u8]) {
        fs::create_dir_all(dir).unwrap();
        let manifest = format!(
            r#"{{"fmt":1,"fonts":[{{"file":"A.ttf","size":{},"sha256":"x"}},{{"file":"B.otf","size":4}}]}}"#,
            a.len()
        );
        fs::write(dir.join(MANIFEST_FILE), manifest).unwrap();
        fs::write(dir.join("A.ttf"), a).unwrap();
        fs::write(dir.join("B.otf"), b"ab").unwrap();
    }

    fn code(exe_dir: Option<&Path>, file: &str) -> i32 {
        read_font(exe_dir, file).unwrap_err().code
    }

    #[test]
    fn a_listed_font_beside_the_program_is_returned() {
        let temp = Temp::new("beside");
        put_fonts(&temp.0.join("fonts"), b"font bytes");
        assert_eq!(read_font(Some(&temp.0), "A.ttf").unwrap(), b"font bytes");
    }

    #[test]
    fn only_names_from_the_list_are_served() {
        let temp = Temp::new("names");
        put_fonts(&temp.0.join("fonts"), b"abc");
        for name in [
            "",
            "manifest.json",
            "C.ttf",
            "a.ttf",
            "fonts/A.ttf",
            r"..\fonts\A.ttf",
            "../fonts/A.ttf",
        ] {
            assert_eq!(
                code(Some(&temp.0), name),
                ErrorCode::InvalidArgument.code(),
                "{name}"
            );
        }
        // 清单里写了带目录的名字也不给
        fs::write(temp.0.join("secret"), b"abc").unwrap();
        fs::write(
            temp.0.join("fonts").join(MANIFEST_FILE),
            r#"{"fonts":[{"file":"../secret","size":3}]}"#,
        )
        .unwrap();
        assert_eq!(
            code(Some(&temp.0), "../secret"),
            ErrorCode::InvalidArgument.code()
        );
    }

    #[test]
    fn missing_or_damaged_files_are_not_served() {
        let temp = Temp::new("damaged");
        let fonts = temp.0.join("fonts");
        put_fonts(&fonts, b"abc");
        assert_eq!(code(Some(&temp.0), "B.otf"), ErrorCode::FileNotFound.code());
        fs::remove_file(fonts.join("A.ttf")).unwrap();
        assert_eq!(code(Some(&temp.0), "A.ttf"), ErrorCode::FileNotFound.code());
        fs::write(fonts.join(MANIFEST_FILE), "{").unwrap();
        assert_eq!(code(Some(&temp.0), "A.ttf"), ErrorCode::Internal.code());
    }

    #[test]
    fn without_the_fonts_nothing_is_served() {
        let temp = Temp::new("none");
        assert_eq!(code(None, "A.ttf"), ErrorCode::FileNotFound.code());
        assert_eq!(code(Some(&temp.0), "A.ttf"), ErrorCode::FileNotFound.code());
        // 有目录没有清单也不算
        fs::create_dir_all(temp.0.join("fonts")).unwrap();
        fs::write(temp.0.join("fonts").join("A.ttf"), b"abc").unwrap();
        assert_eq!(code(Some(&temp.0), "A.ttf"), ErrorCode::FileNotFound.code());
    }

    #[test]
    fn development_layouts_use_the_fonts_beside_target() {
        let temp = Temp::new("dev");
        let assets = temp.0.join("assets").join("fonts");
        put_fonts(&assets, b"dev");
        for exe_dir in ["target/release", "Target/debug/deps", "target/rel2/release"] {
            let exe_dir = temp.0.join(exe_dir);
            assert_eq!(
                fonts_dir(&exe_dir),
                Some(assets.clone()),
                "{}",
                exe_dir.display()
            );
        }
        // 程序旁边的优先
        let installed = temp.0.join("target").join("release").join("fonts");
        put_fonts(&installed, b"installed");
        assert_eq!(
            read_font(Some(&temp.0.join("target").join("release")), "A.ttf").unwrap(),
            b"installed"
        );
        // 不在 target 里的程序不去别处找
        assert_eq!(fonts_dir(&temp.0.join("bin")), None);
    }
}
