import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { EngineSession, editorStore } from '@magpdf/editor';
import type {
  AppSettings,
  PasswordRequest,
  PrinterRecord,
  RecentDocument,
  RecoverableDocument,
  ShortcutSettings,
} from '@magpdf/editor';
import type {
  AboutInfo,
  DiagnosticsExportResult,
  DiagnosticsPreview,
  DocInfo,
  DocSaveResult,
  EditResult,
  ExportImagesStarted,
  OptimizeStarted,
  OriginalExported,
  OverlayBase,
  OverlayBasePage,
  PageExtractResult,
  PrintCheck,
  PrintPreview,
  PrinterCapabilities,
  PrinterInfo,
} from '@magpdf/protocol';
import {
  DROPPED_EVENT,
  TEMPLATES_DROPPED_EVENT,
  createDroppedFilesOpener,
  createDroppedTemplatesImporter,
  pageWebview,
} from './droppedFiles';
import type { FilesDropped, TemplatesDropped } from './droppedFiles';
import { TauriTransport } from './tauriTransport';

/**
 * 在桌面外壳里运行时，建立到引擎的会话并把已经开着的文档接进来；
 * 在普通浏览器里（`pnpm dev` 直接看界面）返回 null，界面用模拟文档。
 *
 * 整个页面只调一次（`main.tsx`）：会话订阅了主进程的事件和编辑器的 store，建两个会重复处理。
 */
export function createEngineHost(): EngineSession | null {
  if (!isTauri()) return null;
  const transport = new TauriTransport();
  // 端到端测试和性能测量用（`e2e/`）：在页面里直接比两条取瓦片的路。
  (window as unknown as { __magpdfTransport?: TauriTransport }).__magpdfTransport = transport;
  const session = new EngineSession({
    transport,
    store: editorStore,
    // 内置模板（builtin 为真，编号以 builtin: 开头）在前，用户自己存的在后；老版本没有 builtin 这一项，会话里补成 false
    listTemplates: () => invoke('template_list'),
    // 从模板新建只给 templateId（内置模板的编号也原样放在这里，主进程自己认），空白文档只给 blank
    // （宽、高是 pt，已经按方向换好）；两个都给主进程会拒绝
    // 有打开密码的模板返回 null，主进程另发要密码的事件
    createDocument: (source) =>
      invoke<DocInfo | null>(
        'create_document',
        source.kind === 'template'
          ? { templateId: source.id, blank: null }
          : {
              templateId: null,
              blank: { width: source.width, height: source.height, pages: source.pages },
            },
      ),
    // folder 是共享文件夹编号，null 是“我的模板”；replace 是换掉那里同名同分类的那一份
    storeTemplate: (docId, name, category, folder, replace) =>
      invoke('store_template', { docId, name, category, folder, replace }),
    // 模板库的管理。路径都在主进程里（选文件夹、导出、导入的对话框是它弹的），界面只给编号。拖到模板对话框上的
    // PDF 和拖进窗口打开的一样发给主进程，结果走 templates-dropped 事件
    templateLibrary: {
      folders: () => invoke('template_folders'),
      addFolder: () => invoke('template_folder_add'),
      removeFolder: (id) => invoke('template_folder_remove', { id }),
      sharedList: (folder) => invoke('template_shared_list', { folder }),
      preview: (id) => invoke('template_preview', { id }),
      update: (id, name, category) => invoke('template_update', { id, name, category }),
      remove: (id) => invoke('template_remove', { id }),
      // 有打开密码的返回 null，主进程另发要密码的事件
      edit: (id) => invoke<DocInfo | null>('template_edit', { id }),
      exportTemplate: (id) => invoke('template_export', { id }),
      importTemplates: () => invoke('template_import'),
      importDropped: createDroppedTemplatesImporter({
        listen: (handler) =>
          listen<TemplatesDropped>(TEMPLATES_DROPPED_EVENT, (event) => handler(event.payload)),
        webview: pageWebview,
      }),
    },
    // 最近使用：记在主进程的 recent.json 里（src-tauri/src/recent.rs）。文档只给编号、文件名和所在文件夹，
    // 打开、从列表里去掉都按编号；模板只给编号，还在不在由界面和模板列表对
    recentTemplates: () => invoke<string[]>('recent_templates'),
    recent: {
      documents: () => invoke<RecentDocument[]>('recent_documents'),
      open: (id) => invoke<DocInfo | null>('open_recent', { id }),
      // 不给编号是清空整个列表
      remove: (id) =>
        invoke<RecentDocument[]>('recent_document_remove', id === undefined ? {} : { id }),
    },
    // 套打模板：底图文件是主进程弹对话框选的，记着路径，界面只说要看第几页、怎么裁、缩放多少
    pickOverlayBase: () => invoke<OverlayBase | null>('overlay_pick_base'),
    overlayBasePage: (page) => invoke<OverlayBasePage>('overlay_base_page', { page }),
    createOverlay: (cut) => invoke<DocInfo>('overlay_create', { cut }),
    // 偏好设置在主进程的 settings.json 里；改了撤销步数、恢复文件间隔时主进程告诉引擎
    settings: {
      get: () => invoke<AppSettings>('settings_get'),
      set: (patch) => invoke<AppSettings>('settings_set', { patch }),
      // 快捷键导出、导入：存到哪里、读哪个文件主进程弹对话框问，用户取消返回 null；导入只读出来，不改设置
      exportShortcuts: (shortcuts) => invoke<string | null>('shortcuts_export', { shortcuts }),
      importShortcuts: () => invoke<{ shortcuts: ShortcutSettings } | null>('shortcuts_import'),
    },
    stampLibrary: {
      list: () => invoke('stamp_library_list'),
      import: (kind, name, data) => invoke('stamp_library_import', { kind, name, data }),
      // 设了密码的要带上密码；没给的话这一项不会发出去
      read: (kind, id, password) => invoke('stamp_library_read', { kind, id, password }),
      // next 不给就是去掉密码
      setPassword: (kind, id, change) =>
        invoke('stamp_library_set_password', { kind, id, ...change }),
      remove: (kind, id) => invoke('stamp_library_remove', { kind, id }),
    },
    // 路径由主进程经手：对话框是它弹的，文件是它交给引擎打开的
    pickDocument: () => invoke<DocInfo | null>('open_document_dialog'),
    listDocuments: () => invoke<DocInfo[]>('open_documents'),
    // 拖进窗口的 PDF：页面里的文件没有路径，连同一条消息发给主进程，由它取出路径、让引擎打开，
    // 结果走 files-dropped 事件（src-tauri/src/dropped_files.rs）
    openDroppedFiles: createDroppedFilesOpener({
      listen: (handler) => listen<FilesDropped>(DROPPED_EVENT, (event) => handler(event.payload)),
      webview: pageWebview,
    }),
    // 有打开密码的文档：主进程发事件说有一份在等，界面问到密码拿号回话（src-tauri/src/password.rs）。密码只
    // 经过这里，不存
    passwords: {
      listen: (handler) =>
        listen<PasswordRequest>('password-required', (event) => handler(event.payload)),
      pending: () => invoke<PasswordRequest[]>('pending_passwords'),
      open: (token, password) => invoke<DocInfo>('open_with_password', { token, password }),
      cancel: (token) => invoke('cancel_password', { token }),
    },
    // 解开权限限制（方案 9.4）：权限密码只经过这里，主进程记在内存里
    unlockDocument: (docId, password) => invoke<DocInfo>('unlock_document', { docId, password }),
    recoverableDocuments: () => invoke<RecoverableDocument[]>('recoverable_documents'),
    recoverDocuments: (ids) => invoke<DocInfo[]>('recover_documents', { ids }),
    // 主进程弹对话框、记下选的地方；界面写完保存时要写的文字层，再让主进程存到那里
    saveDocumentAs: async (docId, prepare) => {
      if (!(await invoke<boolean>('choose_save_path', { docId }))) return null;
      await prepare();
      return invoke<DocSaveResult>('save_to_chosen_path', { docId });
    },
    insertPagesFromFile: (docId, baseVersion, at) =>
      invoke<EditResult | null>('insert_pages_dialog', { docId, baseVersion, at }),
    extractPages: (docId, pageIds) =>
      invoke<PageExtractResult | null>('extract_pages_dialog', { docId, pageIds }),
    // 批量生成、按网格拆分、打印在任务进程里跑，进度和结果走 job.* 事件（主进程转发）
    startBatch: (docId, total, start, step) =>
      invoke<number>('batch_serial', { docId, total, start, step }),
    startSplit: (params) => invoke<number>('split_grid', { params }),
    // 打印：打印机列表、能力、驱动的“属性”对话框、预览都由主进程问引擎；开始打印是任务进程里的任务，
    // 返回 null 是打印到文件时用户取消了选存到哪里。取消用上面的 cancel_job
    listPrinters: () => invoke<PrinterInfo[]>('printers_list'),
    printerCapabilities: (params) =>
      invoke<PrinterCapabilities>('printer_capabilities', { params }),
    printerProperties: (params) => invoke<string | null>('printer_properties', { params }),
    printPreview: (params) => invoke<PrintPreview>('print_preview', { params }),
    // 打印前条码检查：一页一页地问，打印对话框里用，按网格拆分之后也自动查新文档
    printCheck: (params) => invoke<PrintCheck>('print_check', { params }),
    startPrint: (params) => invoke<number | null>('print_start', { params }),
    // 打印校准页也是任务进程里的任务；量过之后只记打印偏移（记着的纸张不动）
    calibratePrint: (params) => invoke<number | null>('print_calibrate', { params }),
    rememberPrinterOffset: (params) => invoke('printer_remember_offset', { params }),
    // 偏好设置“打印”页：记着偏移、纸张的打印机列一遍、删掉一台（改偏移用上面那条）
    printerMemories: () => invoke<PrinterRecord[]>('printer_memories'),
    forgetPrinter: (printer) => invoke<PrinterRecord[]>('printer_forget', { printer }),
    // 导出为图片也是任务进程里的任务；存到哪里由主进程弹对话框问，返回 null 是用户取消了。“打开文件夹”同样只给
    // 任务编号，路径一直在主进程里
    exportImages: (params) => invoke<ExportImagesStarted | null>('export_images', { params }),
    revealExport: (jobId) => invoke('export_reveal', { jobId }),
    // 导出原图：主进程先问引擎这张图是什么格式、弹“另存为”（取消返回 null），再让引擎写出去。路径只在主进程里，
    // “打开文件夹”给它发的号
    exportOriginal: (params) => invoke<OriginalExported | null>('export_original', { params }),
    revealOriginal: (exportId) => invoke('export_original_reveal', { exportId }),
    // 优化保存和另存为一样分两步：主进程看过文档能不能做、弹对话框记下选的地方（取消是 false）；界面写完要写的
    // 文字层，再让它起任务进程存到那里
    optimizeSave: async (docId, prepare) => {
      if (!(await invoke<boolean>('choose_optimize_path', { docId }))) return null;
      await prepare();
      return invoke<OptimizeStarted>('optimize_save', { docId });
    },
    cancelJob: (jobId) => invoke('cancel_job', { jobId }),
    // 关于和诊断包：都在主进程里做（不经引擎）。保存的位置是主进程弹的对话框里选的，要附的文档按引擎编号找，
    // 界面不传路径
    aboutInfo: () => invoke<AboutInfo>('about_info'),
    thirdPartyLicenses: () => invoke<string | null>('third_party_licenses'),
    diagnosticsPreview: (docId) => invoke<DiagnosticsPreview>('diagnostics_preview', { docId }),
    diagnosticsExport: (attachDocId) =>
      invoke<DiagnosticsExportResult>('diagnostics_export', { attachDocId }),
    revealDiagnostics: () => invoke('reveal_diagnostics'),
    // 用户手册装在程序旁边，主进程自己找，界面不传路径
    openManual: () => invoke('open_manual'),
    // 随程序带的字体文件（编辑框、字体列表显示字样用）：文件名是引擎的字体列表给的，主进程只认字体清单里的，
    // 返回原始字节
    builtinFont: (file) => invoke<ArrayBuffer>('builtin_font', { file }),
    // 用户点了窗口的关闭按钮：主进程先不关，等外壳问过要不要保存。先回一声“收到了”，不然主进程过几秒就直接关
    exitRequests: (listener) => {
      const unlisten = listen('close-requested', () => {
        void invoke('acknowledge_close_request');
        listener();
      });
      return () => void unlisten.then((stop) => stop());
    },
    exitApp: () => void invoke('confirm_exit'),
  });
  session.attach().catch((error: unknown) => console.error('接上已打开的文档失败', error));
  return session;
}
