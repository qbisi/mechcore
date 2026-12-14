import type { LibraryEntry } from '../types/engine';
import { EngineClientError } from './client';

export const REPLAY_REPO = 'qbisi/mechcore-replay';
const REPLAY_BRANCH = 'master';
const ROOT_LABEL = 'mechcore-replay';
const TREE_API_URL = `https://api.github.com/repos/${REPLAY_REPO}/git/trees/${REPLAY_BRANCH}?recursive=1`;
const RAW_BASE_URL = `https://raw.githubusercontent.com/${REPLAY_REPO}/${REPLAY_BRANCH}/`;
const CACHE_KEY = 'mechbench:replay-repo-index:v1';
const CACHE_TTL_MS = 15 * 60 * 1000;

interface GitTreeItem {
  path?: string;
  type?: string;
  size?: number;
}

interface GitTreeResponse {
  tree?: GitTreeItem[];
}

interface FallbackIndexPayload {
  repo?: string;
  branch?: string;
  entries?: Array<[string, number]>;
}

interface CachedIndex {
  fetchedAt: number;
  entries: LibraryEntry[];
}

let memoryEntries: LibraryEntry[] | null = null;
let inflightLoad: Promise<LibraryEntry[]> | null = null;

function buildEntry(relativePath: string, sizeBytes: number): LibraryEntry | null {
  if (!relativePath.startsWith('tournaments/') && !relativePath.startsWith('matches/')) {
    return null;
  }
  const dot = relativePath.lastIndexOf('.');
  if (dot < 0) return null;
  const extension = relativePath.slice(dot + 1).toLowerCase();
  if (extension !== 'yaml' && extension !== 'yml' && extension !== 'grbr') {
    return null;
  }
  const slash = relativePath.lastIndexOf('/');
  const displayName = slash >= 0 ? relativePath.slice(slash + 1) : relativePath;
  return {
    id: `${ROOT_LABEL}/${relativePath}`,
    root: ROOT_LABEL,
    relative_path: relativePath,
    display_name: displayName,
    extension,
    size_bytes: sizeBytes,
  };
}

function compareEntries(a: LibraryEntry, b: LibraryEntry): number {
  const aSlash = a.relative_path.lastIndexOf('/');
  const bSlash = b.relative_path.lastIndexOf('/');
  const aDir = aSlash >= 0 ? a.relative_path.slice(0, aSlash) : '';
  const bDir = bSlash >= 0 ? b.relative_path.slice(0, bSlash) : '';
  if (aDir !== bDir) {
    // Newest tournament date folders first (YYYY-MM-DD-region descending).
    return bDir.localeCompare(aDir);
  }
  return a.display_name.localeCompare(b.display_name);
}

function readSessionCache(): LibraryEntry[] | null {
  try {
    const raw = window.sessionStorage.getItem(CACHE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as CachedIndex;
    if (
      typeof parsed.fetchedAt === 'number' &&
      Date.now() - parsed.fetchedAt < CACHE_TTL_MS &&
      Array.isArray(parsed.entries) &&
      parsed.entries.length > 0
    ) {
      return parsed.entries;
    }
  } catch {
    // Ignore storage quota / privacy mode errors
  }
  return null;
}

function writeSessionCache(entries: LibraryEntry[]): void {
  try {
    const payload: CachedIndex = { fetchedAt: Date.now(), entries };
    window.sessionStorage.setItem(CACHE_KEY, JSON.stringify(payload));
  } catch {
    // Ignore storage quota / privacy mode errors
  }
}

async function fetchFromGitHubTree(): Promise<LibraryEntry[]> {
  const response = await fetch(TREE_API_URL, {
    headers: { Accept: 'application/vnd.github+json' },
  });
  if (!response.ok) {
    throw new Error(`GitHub tree API returned HTTP ${response.status}`);
  }
  const data = (await response.json()) as GitTreeResponse;
  const entries: LibraryEntry[] = [];
  for (const item of data.tree ?? []) {
    if (item.type !== 'blob' || typeof item.path !== 'string') continue;
    const entry = buildEntry(item.path, typeof item.size === 'number' ? item.size : 0);
    if (entry) entries.push(entry);
  }
  entries.sort(compareEntries);
  return entries;
}

async function fetchFallbackIndex(): Promise<LibraryEntry[]> {
  const url = new URL('./replay-index.json', window.location.href).href;
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`fallback replay index returned HTTP ${response.status}`);
  }
  const data = (await response.json()) as FallbackIndexPayload;
  const entries: LibraryEntry[] = [];
  for (const row of data.entries ?? []) {
    if (!Array.isArray(row) || typeof row[0] !== 'string') continue;
    const entry = buildEntry(row[0], typeof row[1] === 'number' ? row[1] : 0);
    if (entry) entries.push(entry);
  }
  entries.sort(compareEntries);
  return entries;
}

async function loadReplayIndex(): Promise<LibraryEntry[]> {
  if (memoryEntries) return memoryEntries;
  const cached = readSessionCache();
  if (cached) {
    memoryEntries = cached;
    return cached;
  }
  if (!inflightLoad) {
    inflightLoad = (async () => {
      try {
        const live = await fetchFromGitHubTree();
        if (live.length > 0) {
          memoryEntries = live;
          writeSessionCache(live);
          return live;
        }
      } catch {
        // Fall back to the build-time snapshot when GitHub API is rate-limited
      }
      try {
        const fallback = await fetchFallbackIndex();
        memoryEntries = fallback;
        writeSessionCache(fallback);
        return fallback;
      } catch (err) {
        throw new EngineClientError(
          'failed',
          `Cannot load ${REPLAY_REPO} replay index: ${err instanceof Error ? err.message : String(err)}`,
        );
      } finally {
        inflightLoad = null;
      }
    })();
  }
  return inflightLoad;
}

export async function searchReplayRepo(query = '', limit = 200): Promise<LibraryEntry[]> {
  const tokens = query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter((token) => token.length > 0);
  const all = await loadReplayIndex();
  if (tokens.length === 0) {
    return all.slice(0, limit);
  }
  const matches: LibraryEntry[] = [];
  for (const entry of all) {
    const haystack = entry.relative_path.toLowerCase();
    if (tokens.every((token) => haystack.includes(token))) {
      matches.push(entry);
      if (matches.length >= limit) break;
    }
  }
  return matches;
}

export async function fetchReplayRepoBytes(
  entryId: string,
): Promise<{ name: string; bytes: Uint8Array }> {
  const prefix = `${ROOT_LABEL}/`;
  const relativePath = entryId.startsWith(prefix) ? entryId.slice(prefix.length) : entryId;
  const segments = relativePath.split('/');
  if (
    relativePath.startsWith('/') ||
    segments.some((seg) => seg.length === 0 || seg === '.' || seg === '..')
  ) {
    throw new EngineClientError('refused', `Invalid replay path: ${entryId}`);
  }
  const encodedPath = segments.map(encodeURIComponent).join('/');
  const response = await fetch(`${RAW_BASE_URL}${encodedPath}`);
  if (!response.ok) {
    throw new EngineClientError(
      response.status === 404 ? 'refused' : 'failed',
      `Failed to fetch ${relativePath} from ${REPLAY_REPO} (HTTP ${response.status})`,
      response.status,
    );
  }
  const buffer = await response.arrayBuffer();
  return { name: relativePath, bytes: new Uint8Array(buffer) };
}
