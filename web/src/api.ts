import { createSignal } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';

export type Media = 'audiobook' | 'book' | 'comic';
export type Meta = {
  title: string; authors: string[]; series: string; number: string; year: string;
  narrator: string; language: string; isbn: string; asin: string; cover: string;
};
export type Candidate = { meta: Meta; source: string; score: number; why: string };
export type Work = { id: number; name: string; files: { path: string; size: number }[]; candidates: Candidate[]; meta: Meta | null; state: 'asking' | 'set' | 'skipped' };
export type Delivery = {
  id: number; library_id: number; name: string; label: string; state: 'waiting' | 'asking' | 'copying' | 'done' | 'failed';
  progress: number; paths: Record<string, string[]>; picks: Record<string, { title: string } | null>; error: string | null; conflict: boolean; done_at: number | null;
};
export type Item = {
  id: number; media: Media; name: string; title: string; author: string; cover: string; running: boolean;
  state: 'downloading' | 'gone' | 'checking' | 'review' | 'delivering' | 'done' | 'failed';
  progress: number; size: number; eta: number | null; error: string | null; preset: Meta | null;
  added_by: string; created_at: number; done_at: number | null; works: Work[]; deliveries: Delivery[];
  from_library: number | null; from_name: string | null; moves: boolean;
};
/** A title in a library, short for the list and in full. */
export type Shelved = { id: number; library_id: number; media: Media; group: number; title: string; author: string; series: string; number: string; cover: string; /** Whether the cover is the library’s own. */ own: boolean; size: number; files: number; state: 'new' | 'sure' | 'unsure' | 'set'; unseen: boolean; /** Audio that an app keeps to itself: the name of the recording or voice. */ voice: string | null; /** Whether the app read it aloud itself. */ made: boolean };
export type ShelvedFull = { id: number; library_id: number; media: Media; name: string; files: { path: string; size: number }[]; size: number; meta: Meta; candidates: Candidate[]; state: Shelved['state']; folder: string | null; sound: { name: string; made: boolean; files: string[] } | null };
export type Kind = 'client' | 'library' | 'lookup' | 'notifier' | 'assistant';
export type ConnInfo = { id: number; kind: Kind; type: string; name: string; label: string; media: Media[]; could: Media[]; enabled: boolean; receives: boolean; error: string | null };
export type Conn = ConnInfo & { settings: Record<string, string | boolean>; secrets: string[]; checked_at: number | null };
export type Field = { key: string; label: string; input: 'text' | 'url' | 'secret' | 'toggle' | 'layout' | 'folder' | 'choice'; hint: string; default: string; required: boolean; media: Media | null; /** Value and name, for a choice. */ options: [string, string][] };
export type ConnType = { id: string; kind: Kind; name: string; label: string; about: string; media: Media[]; fields: Field[] };
export type State = { items: Item[]; connections: ConnInfo[]; shelf: { version: number; reading: number[]; left: number; errors: Record<string, string> }; assist: number };
export type Me = { setup: boolean; user: { id: number; name: string; admin: boolean } | null; version: string };
export type Inspected = { name: string; size?: number; files?: number; media?: Media | null; known?: number | null; error?: string };

export class ApiError extends Error {
  constructor(public status: number, message: string) { super(message); }
}

export async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const form = body instanceof FormData;
  let r: Response;
  try {
    r = await fetch(path, {
      method,
      headers: body === undefined || form ? {} : { 'content-type': 'application/json' },
      body: body === undefined ? undefined : form ? body : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, 'Porterr can’t be reached. Check that you are on the home network.');
  }
  const data = await r.json().catch(() => null);
  if (r.status === 401 && me()?.user) void loadMe();
  if (!r.ok) throw new ApiError(r.status, data?.error ?? `Porterr answered with an error (${r.status}).`);
  return data as T;
}

// ---- live state ----

const [me, setMe] = createSignal<Me | null>(null);
export { me };
export const admin = () => !!me()?.user?.admin;
const [store, setStore] = createStore<{ state: State | null }>({ state: null });
export const state = () => store.state;
export const [offline, setOffline] = createSignal<string | null>(null);
/** Counts updates from the server, so open pages know when to fetch again. */
export const [beat, setBeat] = createSignal(0);
/** A clock for "3 min ago" labels. */
export const [now, setNow] = createSignal(Date.now());
setInterval(() => setNow(Date.now()), 15_000);

export async function loadMe() {
  try {
    const next = await api<Me>('GET', '/api/me');
    setMe(next);
    setOffline(null);
    if (next.user) connect(); else { events?.close(); events = undefined; setStore('state', null); }
  } catch (e) { setOffline((e as Error).message); }
}

export async function loadState() {
  try {
    const next = await api<State>('GET', '/api/state');
    setNow(Date.now());
    if (store.state) setStore('state', reconcile(next, { key: 'id', merge: true })); else setStore('state', next);
    setOffline(null);
    setBeat((n) => n + 1);
  } catch (e) { if ((e as ApiError).status !== 401) setOffline((e as Error).message); }
}

let events: EventSource | undefined;
let timer: number | undefined;
/** Fetches soon, once, however many events arrive together. */
const refresh = () => { timer ??= window.setTimeout(() => { timer = undefined; void loadState(); }, 120); };
function connect() {
  if (events) return;
  void loadState();
  events = new EventSource('/api/events');
  events.onopen = refresh; // Anything may have changed while disconnected.
  events.onmessage = refresh;
  events.onerror = refresh;
}
// Phones suspend the page; catch up when it is looked at again.
document.addEventListener('visibilitychange', () => { if (!document.hidden && events) refresh(); });

export type Toast = { id: number; text: string; bad?: boolean };
const [toasts, setToasts] = createSignal<Toast[]>([]);
export { toasts };
let toastId = 0;
export function toast(text: string, bad = false) {
  const id = ++toastId;
  setToasts((t) => [...t.slice(-2), { id, text, bad }]);
  setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), bad ? 9000 : 5000);
}
/** Runs an action. A failure becomes a message, and the answer is then undefined. */
export async function act<T>(f: () => Promise<T>): Promise<T | undefined> {
  try { const r = await f(); void loadState(); return r; } catch (e) { toast((e as Error).message, true); }
}

// ---- wording ----

export const mediaName: Record<Media, string> = { audiobook: 'Audiobook', book: 'Book', comic: 'Comic' };
export const mediaPlural: Record<Media, string> = { audiobook: 'Audiobooks', book: 'Books', comic: 'Comics' };
export const medias: Media[] = ['audiobook', 'book', 'comic'];

export function ago(ms: number | null | undefined): string {
  if (!ms) return 'never';
  const s = Math.max(0, (now() - ms) / 1000);
  if (s < 45) return 'just now';
  if (s < 3600) return `${Math.max(1, Math.round(s / 60))} min ago`;
  if (s < 86_400) return `${Math.round(s / 3600)} h ago`;
  if (s < 14 * 86_400) { const d = Math.round(s / 86_400); return d === 1 ? 'yesterday' : `${d} days ago`; }
  return new Date(ms).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: s > 300 * 86_400 ? 'numeric' : undefined });
}
export function bytes(n: number) {
  if (n < 1e6) return `${Math.max(1, Math.round(n / 1e3))} KB`;
  return n < 1e9 ? `${(n / 1e6).toFixed(n < 1e7 ? 1 : 0)} MB` : `${(n / 1e9).toFixed(1)} GB`;
}
/** A length of time, for recordings. */
export function hours(s: number) {
  const m = Math.round(s / 60);
  return m < 1 ? `${Math.round(s)} s` : m < 60 ? `${m} min` : `${Math.floor(m / 60)} h${m % 60 ? ` ${m % 60} min` : ''}`;
}
export const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
export const percent = (p: number) => `${Math.floor(p * 100)}%`;
function left(s: number) {
  if (s < 90) return `${s} s left`;
  if (s < 5400) return `${Math.round(s / 60)} min left`;
  return s < 172_800 ? `${Math.round(s / 3600)} h left` : `${Math.round(s / 86_400)} days left`;
}

/** Deliveries that need to know something, each with the works it asks about. */
export const asking = (i: Item) => i.running ? [] : i.deliveries.filter((d) => d.state === 'asking').flatMap((d) => i.works.filter((w) => w.state === 'set' && !(w.id in d.picks)).map((work) => ({ delivery: d, work })));
export const needsAnswer = (i: Item) => !i.running && (i.state === 'review' || asking(i).length > 0);

/** What is going on with an item, in a few words. */
export function status(i: Item): string {
  switch (i.state) {
    case 'downloading': return i.error ?? (i.eta ? `${percent(i.progress)}, ${left(i.eta)}` : i.progress > 0 ? `${percent(i.progress)}, waiting for peers` : 'Waiting to start');
    case 'checking': return i.works.some((w) => w.state === 'set') ? 'Waiting for its turn' : 'Working out what it is';
    case 'review': return i.running ? 'Working on it' : 'Needs an answer';
    case 'delivering': { const d = i.deliveries.find((d) => d.state === 'copying'); const slow = i.moves && i.media === 'audiobook' && i.deliveries.find((d) => d.state === 'done' && state()?.connections.some((c) => c.id === d.library_id && c.type === 'tandem')); return d ? `Copying to ${d.name}` : slow ? `Waiting for ${slow.name} to finish with it` : i.moves ? 'Comparing the copies' : 'Copying'; }
    case 'done': return i.works.length && i.works.every((w) => w.state === 'skipped') ? 'Left out' : i.done_at ? ago(i.done_at) : 'Delivered';
    case 'gone': return i.error ?? 'No longer in the download client';
    case 'failed': return i.error ?? i.deliveries.find((d) => d.state === 'failed')?.error ?? 'Failed';
  }
}
/** “Dune #2”, so that the number doesn't look like a part of the name. */
export const seriesOf = (m: { series: string; number: string }) => m.series && m.number ? `${m.series} #${m.number}` : m.series;
export const emptyMeta = (title = ''): Meta => ({ title, authors: [], series: '', number: '', year: '', narrator: '', language: '', isbn: '', asin: '', cover: '' });

// ---- theme ----

export type Theme = 'system' | 'light' | 'dark';
const read = () => { try { return localStorage.getItem('theme'); } catch { return null; } };
const saved = read();
const [theme, setThemeSignal] = createSignal<Theme>(saved === 'light' || saved === 'dark' ? saved : 'system');
export { theme };
const systemDark = matchMedia('(prefers-color-scheme: dark)');
const apply = () => { document.documentElement.dataset.theme = theme() === 'system' ? (systemDark.matches ? 'dark' : 'light') : theme(); };
systemDark.addEventListener('change', apply);
export function setTheme(t: Theme) {
  setThemeSignal(t);
  try { if (t === 'system') localStorage.removeItem('theme'); else localStorage.setItem('theme', t); } catch { /* private mode */ }
  apply();
}

/** “book”, “book and audiobook” */
export const kindsOf = (all: Media[]) => (['book', 'audiobook', 'comic'] as const).filter((m) => all.includes(m));
