//! MagPDF 桌面主进程。
//!
//! - `magpdf-desktop [文档.pdf ...]`：打开窗口（Tauri 2 + WebView2），启动并监督引擎进程，
//!   把界面的请求转给引擎（[`app`]）。命令行给了 PDF 就直接打开。
//! - `magpdf-desktop --bench`：不开窗口，拉起引擎测 V06 的三条通过线与 I1、I2（[`host`]）。

// 发布版是窗口程序，不带控制台；调试版留着控制台，方便看日志。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod batch_job;
mod builtin_fonts;
mod console;
mod diagnostics;
mod doc_pin;
mod dropped_files;
mod export;
mod host;
mod leftover;
mod manual;
mod optimize;
mod original_image;
mod password;
mod print_output;
mod printing;
mod recent;
mod reveal;
mod save_location;
mod settings;
mod shared_templates;
mod shared_tiles;
mod shortcuts_file;
mod stamp_library;
mod template_cache;
mod template_commands;
mod template_docs;
mod template_library;
mod webview_env;
mod webview_keys;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use host::{Host, HostConfig};

const USAGE: &str = "\
用法：
  magpdf-desktop [文档.pdf ...]   打开窗口；给了文档就直接打开
  magpdf-desktop --bench          V06 基准，不开窗口
环境变量：
  MAGPDF_ENGINE_BIN     引擎可执行文件（默认和本程序在同一个目录）
  MAGPDF_DATA_DIR       数据目录（默认 %LOCALAPPDATA%\\MagPDF 和 %APPDATA%\\MagPDF）
  MAGPDF_LOG            控制台上的日志级别（默认 info）；日志文件固定记 info 及以上，不受它管
  MAGPDF_DIAG_EXPORT    导出诊断包时不弹“另存为”，直接写到这个文件，界面端到端测试用
  MAGPDF_WEBVIEW_DEBUG_PORT   打开 WebView2 的远程调试端口，界面端到端测试用
  MAGPDF_PRINT_OUTPUT   打印到文件的打印机（Microsoft Print to PDF）不弹“另存为”，直接把输出写到这个文件，
                        界面端到端测试用
  MAGPDF_EXPORT_OUTPUT  导出为图片、导出原图不弹对话框：一张图直接写到这个文件，几张图写进这个文件夹，
                        界面端到端测试用
  MAGPDF_OPTIMIZE_OUTPUT  优化保存不弹“另存为”，直接写到这个文件，界面端到端测试用
  MAGPDF_OVERLAY_BASE  新建套打模板时不弹“选择底图”，直接用这个文件，界面端到端测试用
  MAGPDF_TEMPLATE_EXPORT  导出模板不弹对话框，直接写到这个文件，界面端到端测试用
  MAGPDF_TEMPLATE_IMPORT  导入模板不弹对话框，直接导入这些文件（`|` 隔开），界面端到端测试用
  MAGPDF_TEMPLATE_FOLDER  添加共享文件夹不弹对话框，直接用这个文件夹，界面端到端测试用
  MAGPDF_SAVE_AS  另存为不弹对话框，直接存到这个文件，界面端到端测试用
  MAGPDF_SHORTCUTS_FILE  导出、导入快捷键不弹对话框，直接用这个文件，界面端到端测试用
  PDFIUM_PREBUILT_DIR、MAGPDF_BENCH_PDF   只有 --bench 用";

/// 命令行的意思。
#[derive(Debug, PartialEq, Eq)]
enum Invocation {
    /// 打开窗口，并打开这些文档。
    Window(Vec<PathBuf>),
    Bench,
    Help,
    /// 不认识的开关。
    Unknown(String),
}

fn parse_args(args: impl Iterator<Item = String>) -> Invocation {
    let mut documents = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--bench" => return Invocation::Bench,
            "--help" | "-h" => return Invocation::Help,
            flag if flag.starts_with("--") => return Invocation::Unknown(arg),
            _ => documents.push(PathBuf::from(arg)),
        }
    }
    Invocation::Window(documents)
}

/// 初始化日志。控制台那一层和以前完全一样（`MAGPDF_LOG` 管级别，默认 info，不带来源名）；给了 `log_dir`
/// 再加一层写日志文件，文件里固定记 info 及以上，和 `MAGPDF_LOG` 无关（方案 13.4）。
fn init_tracing(log_dir: Option<&Path>) {
    use magpdf_diag::layer::FileLayer;
    use magpdf_diag::logfile::{self, Source};
    use tracing::level_filters::LevelFilter;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::{EnvFilter, Layer};

    let console = tracing_subscriber::fmt::layer()
        .with_target(false)
        .with_filter(
            EnvFilter::try_from_env("MAGPDF_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        );
    let mut file_error = None;
    let file = log_dir.and_then(|dir| match logfile::init(dir) {
        Ok(_) => Some(FileLayer::new(Source::Main).with_filter(LevelFilter::INFO)),
        Err(error) => {
            file_error = Some(error);
            None
        }
    });
    tracing_subscriber::registry()
        .with(console)
        .with(file)
        .init();
    if let Some(error) = file_error {
        tracing::warn!("日志文件建不了，这次运行不留日志：{error}");
    }
}

/// 窗口模式下装上 panic 钩子（日志里只留位置和调用栈）和崩溃转储（方案 13.4），转储和日志放在同一个目录。
fn install_crash_handling(log_dir: &Path) {
    magpdf_diag::panic::install(magpdf_diag::panic::PanicOutput::MainProcess);
    #[cfg(windows)]
    {
        if let Err(error) = magpdf_diag::crash::install(log_dir, "magpdf-desktop") {
            tracing::warn!("没能装上崩溃转储：{error}");
        }
        magpdf_diag::crash::prune_dumps(log_dir);
    }
    #[cfg(not(windows))]
    let _ = log_dir;
}

fn main() -> ExitCode {
    console::attach_to_parent();
    let invocation = parse_args(std::env::args().skip(1));
    // 只有开窗口的运行写日志文件（方案 13.4）；--bench、--help 不写
    let log_dir = matches!(invocation, Invocation::Window(_))
        .then(|| diagnostics::log_dir_in(&app::DataDirs::locate()));
    init_tracing(log_dir.as_deref());
    if let Some(dir) = &log_dir {
        install_crash_handling(dir);
        diagnostics::log_start();
    }

    let outcome = match invocation {
        Invocation::Window(documents) => app::run(documents),
        Invocation::Bench => run_bench(),
        Invocation::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Invocation::Unknown(flag) => {
            eprintln!("不认识的参数 {flag}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_bench() -> Result<()> {
    let cfg = HostConfig::from_env_or_defaults()?;
    if let Some(parent) = cfg.out_json.parent() {
        fs::create_dir_all(parent).ok();
    }
    let out = cfg.out_json.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("创建 tokio 运行时失败")?;
    let report = runtime.block_on(async {
        let mut host = Host::new(cfg);
        host.run_bench().await
    })?;
    let json = serde_json::to_string_pretty(&report)?;
    fs::write(&out, &json).with_context(|| format!("写 {}", out.display()))?;
    println!("{json}");
    let p = &report.pass;
    println!(
        "通过线：tile_fetch_p95<5ms={} ping_p95<2ms={} restart<5s={}",
        p.tile_fetch_under_5ms, p.ping_p95_under_2ms, p.restart_under_5s
    );
    println!(
        "render.tiles 到 render.tileReady：中位数 {:.3} ms，P95 {:.3} ms；重启后恢复的文档 {}",
        report.tile_event_median_ms,
        report.tile_event_p95_ms,
        report.restored_docs.unwrap_or(0)
    );
    println!(
        "I1 json占比={:.3} msgpack/json字节={:.3}  | I2 total_memory_mb={}",
        report.json_share_of_roundtrip, report.msgpack_vs_json_bytes, report.shm_total_mb
    );
    if !(p.tile_fetch_under_5ms && p.ping_p95_under_2ms && p.restart_under_5s) {
        std::process::exit(2);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Invocation {
        parse_args(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn command_line_is_understood() {
        assert_eq!(parse(&[]), Invocation::Window(Vec::new()));
        assert_eq!(
            parse(&["a.pdf", r"C:\dir\b.pdf"]),
            Invocation::Window(vec![PathBuf::from("a.pdf"), PathBuf::from(r"C:\dir\b.pdf")])
        );
        assert_eq!(parse(&["--bench"]), Invocation::Bench);
        assert_eq!(parse(&["-h"]), Invocation::Help);
        assert_eq!(
            parse(&["--frobnicate"]),
            Invocation::Unknown("--frobnicate".to_owned())
        );
    }
}
