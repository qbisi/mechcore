import { useId, useRef, useState } from 'react';
import { useI18n } from '../i18n';
import type { HostCapabilities, LibraryEntry, SessionSummary } from '../types/engine';

interface ReplayDrawerProps {
  open: boolean;
  capabilities: HostCapabilities | null;
  sessions: SessionSummary[];
  activeSessionId: string | null;
  library: LibraryEntry[];
  search: string;
  loadingLibrary: boolean;
  onClose: () => void;
  onSearchChange: (value: string) => void;
  onSelectSession: (sessionId: string) => void;
  onCloseSession: (sessionId: string) => void;
  onOpenLibraryEntry: (entryId: string) => void;
  onUploadFiles: (files: FileList) => void;
  onOpenNativeFiles?: () => void;
  onChooseLibraryDir?: () => void;
}

export function ReplayDrawer({
  open,
  capabilities,
  sessions,
  activeSessionId,
  library,
  search,
  loadingLibrary,
  onClose,
  onSearchChange,
  onSelectSession,
  onCloseSession,
  onOpenLibraryEntry,
  onUploadFiles,
  onOpenNativeFiles,
  onChooseLibraryDir,
}: ReplayDrawerProps) {
  const { t } = useI18n();
  const searchId = useId();
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [dragging, setDragging] = useState(false);

  return (
    <aside
      id="replay-drawer"
      className={`replay-drawer${open ? ' replay-drawer-open' : ''}${dragging ? ' replay-drawer-dragging' : ''}`}
      aria-label={t.drawer.ariaLabel}
      aria-hidden={!open}
      inert={!open}
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
          setDragging(false);
        }
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDragging(false);
        if (e.dataTransfer.files.length > 0) {
          onUploadFiles(e.dataTransfer.files);
        }
      }}
    >
      <div className="drawer-header">
        <h2 className="drawer-title">{t.drawer.title}</h2>
        <button
          type="button"
          className="btn-icon"
          aria-label={t.drawer.collapse}
          title={t.drawer.collapse}
          onClick={onClose}
        >
          ✕
        </button>
      </div>

      <div className="drawer-body">
        <input
          ref={fileInputRef}
          id="open-replay-file"
          type="file"
          className="visually-hidden"
          accept=".yaml,.yml,.grbr"
          multiple
          onChange={(e) => {
            if (e.target.files && e.target.files.length > 0) {
              onUploadFiles(e.target.files);
              e.target.value = '';
            }
          }}
        />
        <button
          type="button"
          className="btn btn-primary drawer-open-btn"
          onClick={() => {
            if (onOpenNativeFiles) {
              onOpenNativeFiles();
            } else {
              fileInputRef.current?.click();
            }
          }}
        >
          <svg className="drawer-open-icon" viewBox="0 0 24 24" aria-hidden="true">
            <path
              d="M3 7a2 2 0 0 1 2-2h4.6l2 2H19a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinejoin="round"
            />
          </svg>
          <span>{t.nav.openFile}</span>
          <span className="drawer-open-exts">.yaml · .grbr</span>
        </button>

        <section className="sidebar-section sidebar-section-grow">
          <h3 className="section-heading">
            <span>{t.drawer.openSessions}</span>
            <span>{sessions.length}</span>
          </h3>
          {sessions.length === 0 ? (
            <div className="muted-note">{t.drawer.noSessions}</div>
          ) : (
            <div className="scroller">
              <ul className="item-list">
                {sessions.map((session) => {
                  const ready = session.rounds.filter((r) => r.status === 'ready').length;
                  const isActive = session.id === activeSessionId;
                  return (
                    <li
                      key={session.id}
                      className={`session-row${isActive ? ' session-row-active' : ''}`}
                    >
                      <button
                        type="button"
                        className="session-select"
                        aria-current={isActive ? 'true' : undefined}
                        onClick={() => onSelectSession(session.id)}
                      >
                        <span className="session-title">{session.title}</span>
                        <span className="session-meta">
                          {session.kind} · {t.drawer.roundsLabel(ready, session.rounds.length)}
                        </span>
                      </button>
                      <button
                        type="button"
                        className="btn-icon"
                        aria-label={t.drawer.closeSession(session.title)}
                        onClick={() => onCloseSession(session.id)}
                      >
                        ×
                      </button>
                    </li>
                  );
                })}
              </ul>
            </div>
          )}
        </section>
      </div>

      {/* Bottom-right replay library search dock: stays quiet until the user searches */}
      <div className="drawer-search-dock">
        {capabilities?.local_library ? (
          <>
            {search.trim().length > 0 && (
              <div
                className="drawer-search-popover"
                role="region"
                aria-label={
                  capabilities.mode === 'wasm' ? t.drawer.remoteSearchLabel : t.drawer.searchLabel
                }
              >
                <div className="drawer-search-popover-head">
                  <span>
                    {loadingLibrary
                      ? t.drawer.searching
                      : t.drawer.searchResults(library.length)}
                  </span>
                  <button
                    type="button"
                    className="btn-icon"
                    aria-label={t.drawer.clearSearch}
                    title={t.drawer.clearSearch}
                    onClick={() => onSearchChange('')}
                  >
                    ✕
                  </button>
                </div>
                <div className="drawer-search-popover-body scroller">
                  {loadingLibrary && library.length === 0 ? (
                    <div className="muted-note drawer-search-empty">{t.drawer.searching}</div>
                  ) : library.length === 0 ? (
                    <div className="muted-note drawer-search-empty">{t.drawer.noMatches}</div>
                  ) : (
                    <>
                      <ul className="item-list">
                        {library.map((entry) => (
                          <li key={entry.id}>
                            <button
                              type="button"
                              className="library-btn"
                              title={entry.relative_path}
                              onClick={() => {
                                onOpenLibraryEntry(entry.id);
                                onSearchChange('');
                              }}
                            >
                              <span className="library-path">{entry.relative_path}</span>
                              <span className="ext-badge">{entry.extension}</span>
                            </button>
                          </li>
                        ))}
                      </ul>
                      {library.length >= 200 && (
                        <div className="muted-note drawer-search-capped">
                          {t.drawer.resultsCapped(200)}
                        </div>
                      )}
                    </>
                  )}
                </div>
              </div>
            )}

            <div className="drawer-search-row">
              <div className="drawer-search-box">
                <svg className="drawer-search-icon" viewBox="0 0 20 20" aria-hidden="true">
                  <circle cx="8.8" cy="8.8" r="5.6" fill="none" stroke="currentColor" strokeWidth="1.6" />
                  <path d="m13 13 4 4" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" />
                </svg>
                <label htmlFor={searchId} className="visually-hidden">
                  {capabilities.mode === 'wasm'
                    ? t.drawer.remoteSearchLabel
                    : t.drawer.searchLabel}
                </label>
                <input
                  id={searchId}
                  type="search"
                  className="search-input drawer-search-input"
                  placeholder={
                    capabilities.mode === 'wasm'
                      ? t.drawer.remoteSearchPlaceholder
                      : t.drawer.searchPlaceholder
                  }
                  value={search}
                  onChange={(e) => onSearchChange(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Escape' && search) {
                      e.stopPropagation();
                      onSearchChange('');
                    }
                  }}
                />
              </div>
              {onChooseLibraryDir && (
                <button
                  type="button"
                  className="btn drawer-folder-btn"
                  aria-label={t.drawer.changeLibraryDir}
                  title={t.drawer.changeLibraryDir}
                  onClick={onChooseLibraryDir}
                >
                  <svg className="drawer-open-icon" viewBox="0 0 24 24" aria-hidden="true">
                    <path
                      d="M3 7a2 2 0 0 1 2-2h4.6l2 2H19a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="1.8"
                      strokeLinejoin="round"
                    />
                  </svg>
                </button>
              )}
            </div>
          </>
        ) : onChooseLibraryDir ? (
          <button
            type="button"
            className="btn drawer-mount-btn"
            onClick={onChooseLibraryDir}
          >
            <svg className="drawer-open-icon" viewBox="0 0 24 24" aria-hidden="true">
              <path
                d="M3 7a2 2 0 0 1 2-2h4.6l2 2H19a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinejoin="round"
              />
            </svg>
            <span>{t.drawer.mountLibraryDir}</span>
          </button>
        ) : (
          <div className="muted-note">{t.drawer.noLibraryHint}</div>
        )}
      </div>
    </aside>
  );
}
