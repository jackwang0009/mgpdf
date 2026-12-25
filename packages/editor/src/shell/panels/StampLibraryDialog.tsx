import { useEffect, useRef, useState } from 'react';
import { IMAGE_FILE_ACCEPT, imageFileData } from '../../document/imageFile';
import { describeError } from '../../engine/transport';
import { format, t } from '../../i18n';
import { editorStore, useEditorStore } from '../../store/editorStore';
import { addBlockedEverywhereByPage, permitted } from '../../store/pageAccess';
import { useEditorHost } from '../editorHost';
import type {
  StampEntry,
  StampKind,
  StampLibrary,
  StampPasswordChange,
  StampSource,
} from '../editorHost';
import { StampExtractDialog } from './StampExtractDialog';
import type { StampExtractPreset } from './StampExtractDialog';
import { StampPasswordDialog } from './StampPasswordDialog';
import { StampThumbnail, stampLabel } from './StampThumbnail';

/** 开着的密码框：置入前解锁（记着开框时的活动文档），或者给这一枚设置、更改密码。 */
type Prompt =
  | { readonly mode: 'unlock'; readonly entry: StampEntry; readonly documentId: string }
  | { readonly mode: 'set' | 'change'; readonly entry: StampEntry };

export function StampLibraryDialog({
  library,
  extract,
  onClose,
}: {
  readonly library: StampLibrary;
  /** 从识别面板进来：列表读好以后直接打开「提取印章」，框放在认出来的印章上 */
  readonly extract?: (StampExtractPreset & { readonly documentId: string }) | undefined;
  readonly onClose: () => void;
}) {
  const host = useEditorHost();
  const documentId = useEditorStore((s) => s.activeDocumentId);
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const extractButton = useRef<HTMLButtonElement>(null);
  const [kind, setKind] = useState<StampKind>('seal');
  const [entries, setEntries] = useState<readonly StampEntry[] | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [confirmRemoval, setConfirmRemoval] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  /** 「提取印章」对话框开着（盖在这个对话框上面）；`preset` 是打开时一开始的样子 */
  const [extracting, setExtracting] = useState<{ readonly preset?: StampExtractPreset } | null>(
    null,
  );
  /** 打开时要直接进提取的那一次；做过就没了 */
  const requested = useRef(extract);
  /** 密码框（盖在这个对话框上面） */
  const [prompt, setPrompt] = useState<Prompt | null>(null);
  /** 打开密码框的按钮：密码框关了之后焦点回到它 */
  const promptOpener = useRef<HTMLElement | null>(null);
  const visible = entries?.filter((entry) => entry.kind === kind) ?? [];
  const selected = visible.find((entry) => entry.id === selectedId);
  const pending = entries === null || busy;
  const canPlace = Boolean(documentId && host?.documentEditor(documentId)?.placeImage);

  useEffect(() => {
    const node = dialog.current;
    node?.showModal();
    return () => node?.close();
  }, []);

  useEffect(() => {
    let current = true;
    void library.list().then(
      (items) => {
        if (current) setEntries(items);
      },
      (error: unknown) => {
        if (current) {
          setProblem(describeError(error));
          setEntries([]);
        }
      },
    );
    return () => {
      current = false;
    };
  }, [library]);

  // 和点「提取印章…」一样要等列表读好（那时这个对话框早已打开，提取对话框盖在它上面）
  useEffect(() => {
    const request = requested.current;
    if (!request || entries === null) return;
    requested.current = undefined;
    if (request.documentId === documentId) setExtracting({ preset: request });
  }, [entries, documentId]);

  // 提取印章的对话框关了之后，焦点回到打开它的按钮
  const wasExtracting = useRef(false);
  useEffect(() => {
    if (extracting) {
      wasExtracting.current = true;
    } else if (wasExtracting.current) {
      wasExtracting.current = false;
      extractButton.current?.focus();
    }
  }, [extracting]);

  useEffect(() => {
    if (prompt) return;
    promptOpener.current?.focus();
    promptOpener.current = null;
  }, [prompt]);

  function openPrompt(next: Prompt, opener: HTMLElement) {
    promptOpener.current = opener;
    setProblem(null);
    setPrompt(next);
  }

  async function perform(task: () => Promise<void>) {
    setBusy(true);
    setProblem(null);
    try {
      await task();
    } catch (error) {
      setProblem(describeError(error));
    } finally {
      setBusy(false);
    }
  }

  /** 新进库的一枚：按名字排进列表（库里已经有同一条的不重复），并选中。 */
  function addEntry(entry: StampEntry) {
    setEntries((items) => {
      const previous = items ?? [];
      if (previous.some((item) => item.kind === entry.kind && item.id === entry.id))
        return previous;
      return [...previous, entry].sort((a, b) => a.name.localeCompare(b.name, 'zh-CN'));
    });
    setSelectedId(entry.id);
  }

  function importFile(file: File) {
    void perform(async () => {
      addEntry(await library.import(kind, file.name, await imageFileData(file)));
    });
  }

  function place(entry: StampEntry, opener: HTMLElement) {
    if (!documentId || !canPlace || pending) return;
    // 哪一页都盖不上的，不用先输密码、读图。对话框挡着页面，框里也写一遍
    const state = editorStore.getState();
    const blocked = addBlockedEverywhereByPage(state.documents[documentId]);
    if (blocked !== null) {
      state.setStatusMessage(blocked, 'warning');
      setProblem(blocked);
      return;
    }
    // 不许修改的先要权限密码，输对了接着置入
    if (!permitted(editorStore, documentId, 'modify', () => place(entry, opener))) return;
    // 设了密码的先输密码，输对了接着置入
    if (entry.protected) {
      openPrompt({ mode: 'unlock', entry, documentId }, opener);
      return;
    }
    void perform(async () => {
      startPlacing(documentId, entry.kind, await library.read(entry.kind, entry.id));
    });
  }

  /** 读出来的图交给画布去放，印章库关掉；这时活动文档已经换了的话什么也不做。 */
  function startPlacing(target: string, imageKind: StampKind, source: StampSource) {
    const state = editorStore.getState();
    if (state.activeDocumentId !== target) return;
    const pixels = Uint8Array.from(atob(source.data), (char) => char.charCodeAt(0));
    const file = new File([pixels], source.name, { type: source.mime });
    state.setPlacing({ documentId: target, file, kind: imageKind });
    onClose();
  }

  /** 密码框点了确定（或去掉密码）。抛出的错由密码框自己写在框里。 */
  async function submitPassword(opened: Prompt, change: StampPasswordChange) {
    const { entry } = opened;
    if (opened.mode === 'unlock') {
      const source = await library.read(entry.kind, entry.id, change.current);
      startPlacing(opened.documentId, entry.kind, source);
      return;
    }
    const updated = await library.setPassword(entry.kind, entry.id, change);
    setEntries((items) =>
      (items ?? []).map((item) =>
        item.kind === updated.kind && item.id === updated.id ? updated : item,
      ),
    );
    const done =
      opened.mode === 'set'
        ? t.stampPassword.setDone
        : change.next === undefined
          ? t.stampPassword.removeDone
          : t.stampPassword.changeDone;
    editorStore.getState().setStatusMessage(format(done, { name: updated.name }));
  }

  function remove(entry: StampEntry) {
    void perform(async () => {
      await library.remove(entry.kind, entry.id);
      setEntries((items) =>
        (items ?? []).filter((item) => item.kind !== entry.kind || item.id !== entry.id),
      );
      setSelectedId(null);
      setConfirmRemoval(false);
    });
  }

  return (
    <dialog
      ref={dialog}
      className="mg-dialog mg-stamp-library"
      aria-label={t.stampLibrary.title}
      onKeyDown={(event) => event.stopPropagation()}
      onCancel={(event) => {
        event.preventDefault();
        if (busy) return;
        if (confirmRemoval) setConfirmRemoval(false);
        else onClose();
      }}
    >
      <header className="mg-dialog-title">
        {t.stampLibrary.title}
        <button
          type="button"
          className="mg-dialog-close"
          aria-label={t.stampLibrary.close}
          onClick={onClose}
          disabled={busy}
        >
          ×
        </button>
      </header>
      <div className="mg-stamp-library-tabs">
        {(['seal', 'signature'] as const).map((key) => (
          <button
            type="button"
            key={key}
            aria-pressed={key === kind}
            disabled={busy || confirmRemoval}
            onClick={() => {
              setKind(key);
              setSelectedId(null);
              setProblem(null);
            }}
          >
            {t.components.items[key]}
          </button>
        ))}
      </div>
      <div className="mg-stamp-library-body" aria-busy={pending}>
        {entries === null ? <p>{t.stampLibrary.loading}</p> : null}
        {entries !== null && visible.length === 0 ? (
          <p>{format(t.stampLibrary.empty, { kind: t.components.items[kind] })}</p>
        ) : null}
        <ul className="mg-stamp-library-grid">
          {visible.map((item) => (
            <li key={item.id}>
              <button
                type="button"
                className="mg-stamp-library-item"
                aria-pressed={selectedId === item.id}
                title={stampLabel(item)}
                aria-label={item.protected ? stampLabel(item) : undefined}
                disabled={pending || confirmRemoval}
                onClick={() => {
                  setSelectedId(item.id);
                  setProblem(null);
                }}
                onDoubleClick={(event) => place(item, event.currentTarget)}
              >
                <StampThumbnail entry={item} className="mg-stamp-library-preview" />
                <span className="mg-stamp-library-name">{item.name}</span>
              </button>
            </li>
          ))}
        </ul>
      </div>
      {problem ? (
        <p className="mg-stamp-library-error" role="alert">
          {problem}
        </p>
      ) : null}
      {confirmRemoval && selected ? (
        <>
          <p className="mg-dialog-meta">
            {format(t.stampLibrary.removeQuestion, { name: selected.name })}
          </p>
          <footer className="mg-dialog-actions">
            <button type="button" disabled={busy} onClick={() => setConfirmRemoval(false)}>
              {t.stampLibrary.cancel}
            </button>
            <button type="button" disabled={busy} onClick={() => remove(selected)}>
              {t.stampLibrary.confirmRemove}
            </button>
          </footer>
        </>
      ) : (
        <footer className="mg-dialog-actions mg-stamp-library-actions">
          {/* 两组：放得下时一左一右，窄得放不下时右边一组整个换到下一行 */}
          <span className="mg-stamp-library-group">
            <button type="button" disabled={pending} onClick={() => input.current?.click()}>
              {t.stampLibrary.import}
            </button>
            <button
              ref={extractButton}
              type="button"
              className="mg-stamp-library-extract"
              disabled={pending}
              onClick={() => setExtracting({})}
            >
              {t.stampLibrary.extract}
            </button>
          </span>
          <span className="mg-stamp-library-group">
            <button
              type="button"
              className="mg-stamp-library-password"
              disabled={pending || !selected}
              onClick={(event) => {
                if (!selected) return;
                const mode = selected.protected ? 'change' : 'set';
                openPrompt({ mode, entry: selected }, event.currentTarget);
              }}
            >
              {t.stampLibrary.password}
            </button>
            <button
              type="button"
              disabled={pending || !selected}
              onClick={() => setConfirmRemoval(true)}
            >
              {t.stampLibrary.remove}
            </button>
            <button
              type="button"
              className="mg-stamp-library-place"
              title={canPlace ? undefined : t.stampLibrary.selectPdf}
              disabled={pending || !selected || !canPlace}
              onClick={(event) => selected && place(selected, event.currentTarget)}
            >
              {t.stampLibrary.place}
            </button>
          </span>
        </footer>
      )}
      <input
        ref={input}
        hidden
        type="file"
        accept={IMAGE_FILE_ACCEPT}
        aria-label={t.stampLibrary.import}
        onChange={(event) => {
          const file = event.currentTarget.files?.[0];
          event.currentTarget.value = '';
          if (file) importFile(file);
        }}
      />
      {extracting ? (
        <StampExtractDialog
          kind={kind}
          library={library}
          documentId={documentId}
          preset={extracting.preset}
          onSaved={addEntry}
          onClose={() => setExtracting(null)}
        />
      ) : null}
      {prompt ? (
        <StampPasswordDialog
          mode={prompt.mode}
          name={prompt.entry.name}
          onSubmit={(change) => submitPassword(prompt, change)}
          onClose={() => setPrompt(null)}
        />
      ) : null}
    </dialog>
  );
}
