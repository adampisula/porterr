import { For, Show, createSignal, onCleanup, onMount } from 'solid-js';
import { createStore } from 'solid-js/store';
import FilePlus from 'lucide-solid/icons/file-plus';
import { type Inspected, type Media, api, bytes, loadState, mediaName, mediaPlural, medias, plural, state, toast } from './api';
import { Dialog, Seg } from './ui';

/** Where a torrent comes from: a file, a link, or the n-th thing that was shared. */
type From = { file?: File; magnet?: string; share?: string; pick?: number };
type Row = Inspected & { from: From; media: Media | null; skip: number[] };

/** What the person says all of them are. Nothing means that Porterr tells from the files. */
const [kind, setKind] = createSignal<Media | null>(null);
const [open, setOpen] = createSignal(false);
const [rows, setRows] = createStore<Row[]>([]);
const [error, setError] = createSignal('');
const [busy, setBusy] = createSignal(false);

function form(from: From) {
  const f = new FormData();
  if (from.file) f.append('file', from.file);
  if (from.magnet) f.append('magnet', from.magnet);
  if (from.share) { f.append('share', from.share); f.append('pick', String(from.pick)); }
  return f;
}
const libraries = (m: Media | null) => state()?.connections.filter((c) => c.kind === 'library' && c.enabled && m && c.media.includes(m)) ?? [];

async function take(from: From[]) {
  setError('');
  for (const f of from) {
    try {
      const [info] = await api<Inspected[]>('POST', '/api/inspect', form(f));
      if (rows.some((r) => r.name === info.name && r.size === info.size)) continue;
      // With a single type in use there is nothing to ask.
      const used = medias.filter((m) => libraries(m).length);
      setRows(rows.length, { ...info, from: f, media: kind() ?? info.media ?? (used.length === 1 ? used[0] : null), skip: state()?.connections.filter((c) => !c.receives).map((c) => c.id) ?? [] });
    } catch (e) { setError((e as Error).message); }
  }
}

export function openAdd(from: From[] = []) {
  if (!open()) { setRows([]); setError(''); setKind(null); }
  setOpen(true);
  if (from.length) void take(from);
}
const links = (text: string) => (text.match(/magnet:\?\S+/g) ?? []).map((magnet) => ({ magnet }));

/** Handles files dropped anywhere, pasted links, and what a phone shared. */
export function AddTorrents() {
  const [over, setOver] = createSignal(false);
  let input!: HTMLInputElement;
  const files = (l: FileList | null | undefined) => [...(l ?? [])].map((file) => ({ file }));

  onMount(() => {
    const share = new URLSearchParams(location.search).get('share');
    if (share) {
      history.replaceState(null, '', '/');
      api<Inspected[]>('GET', `/api/shares/${encodeURIComponent(share)}`).then((l) => openAdd(l.map((_, pick) => ({ share, pick }))), (e) => toast(e.message, true));
    }
    const stop = new AbortController();
    const on = <K extends keyof DocumentEventMap>(k: K, f: (e: DocumentEventMap[K]) => void) => document.addEventListener(k, f, { signal: stop.signal });
    const holdsFiles = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files');
    on('dragover', (e) => { if (holdsFiles(e)) { e.preventDefault(); setOver(true); } });
    on('dragleave', (e) => { if (!e.relatedTarget) setOver(false); });
    on('drop', (e) => { if (holdsFiles(e)) { e.preventDefault(); setOver(false); openAdd(files(e.dataTransfer?.files)); } });
    on('paste', (e) => {
      const found = links(e.clipboardData?.getData('text') ?? '');
      if (found.length && !(e.target instanceof HTMLInputElement && e.target.name !== 'magnet')) { e.preventDefault(); openAdd(found); }
    });
    onCleanup(() => stop.abort());
  });

  const good = () => rows.filter((r) => !r.error && !r.known);
  const ready = () => good().length > 0 && good().every((r) => r.media && libraries(r.media).some((l) => !r.skip.includes(l.id)));
  const same = () => (rows.every((r) => r.media === rows[0]?.media) ? rows[0]?.media ?? null : null);
  const say = (m: Media | 'any') => { const media = m === 'any' ? null : m; setKind(media); if (media) setRows({}, 'media', media); };
  const submit = async () => {
    if (!ready() || busy()) return;
    setBusy(true);
    let done = 0;
    for (const r of [...good()]) {
      const f = form(r.from);
      f.append('media', r.media!);
      f.append('libraries', libraries(r.media).filter((l) => !r.skip.includes(l.id)).map((l) => l.id).join(','));
      try {
        await api('POST', '/api/items', f);
        done++;
        setRows((l) => l.filter((x) => x.name !== r.name));
      } catch (e) { setRows((x) => x.name === r.name, 'error', (e as Error).message); }
    }
    setBusy(false);
    void loadState();
    if (done) toast(`${plural(done, 'torrent')} sent to the download client`);
    if (!rows.some((r) => r.error)) setOpen(false);
  };
  return (
    <>
      <Show when={over()}><div class="drop" aria-hidden="true"><p>Drop to add</p></div></Show>
      <Dialog open={open()} onClose={() => setOpen(false)} title={rows.length ? `Add ${plural(rows.length, 'torrent')}` : 'Add a torrent'} onSubmit={submit}
        actions={<><button type="button" class="btn" onClick={() => setOpen(false)}>Cancel</button><button class="btn btn-main" disabled={!ready() || busy()}>{busy() ? 'Adding' : good().length > 1 ? `Add ${good().length}` : 'Add'}</button></>}>
        <Show when={rows.length !== 1}>
          <div class="field"><span>{rows.length ? 'All of them are' : 'What is it?'}</span>
            <Seg label="What it is" value={rows.length ? same() : kind() ?? 'any'} options={[...(rows.length ? [] : [{ value: 'any' as const, label: 'Not sure' }]), ...medias.map((m) => ({ value: m, label: rows.length ? mediaPlural[m] : mediaName[m] }))]} onChange={say} />
            <Show when={!rows.length && !kind()}><small>Porterr then tells from the files, and you can still change it</small></Show>
          </div>
        </Show>
        <ul class="adding">
          <For each={rows}>{(r, n) => (
            <li>
              <div class="adding-head"><b class="wrap">{r.name}</b><button type="button" class="link" onClick={() => setRows((l) => l.filter((_, i) => i !== n()))}>Remove<span class="sr"> {r.name}</span></button></div>
              <Show when={!r.error && !r.known} fallback={<p class="bad">{r.error ?? 'This is already in Porterr.'}</p>}>
                <p class="sub">{r.files ? `${plural(r.files, 'file')}, ${bytes(r.size!)}` : 'Magnet link. Its files are known once it starts.'}</p>
                <Seg label="What it is" value={r.media} options={medias.map((m) => ({ value: m, label: mediaName[m] }))} onChange={(m) => setRows(n(), 'media', m)} />
                <Show when={r.media}>
                  <Show when={libraries(r.media).length} fallback={<p class="bad">No library takes {mediaName[r.media!].toLowerCase()}s yet. Add one under Connections.</p>}>
                    <div class="checks" role="group" aria-label="Deliver to">
                      <For each={libraries(r.media)}>{(l) => <label class="check"><input type="checkbox" checked={!r.skip.includes(l.id)} onChange={(e) => setRows(n(), 'skip', (s) => e.currentTarget.checked ? s.filter((x) => x !== l.id) : [...s, l.id])} />{l.name}</label>}</For>
                    </div>
                  </Show>
                </Show>
              </Show>
            </li>
          )}</For>
        </ul>
        <div class="intake">
          <button type="button" class="btn" onClick={() => input.click()}><FilePlus class="i" aria-hidden="true" />Choose files</button>
          <input ref={input} type="file" hidden multiple accept=".torrent,application/x-bittorrent" onChange={(e) => { void take(files(e.currentTarget.files)); e.currentTarget.value = ''; }} />
          <input class="input" name="magnet" aria-label="Magnet link" placeholder="or paste a magnet link" autocomplete="off" onInput={(e) => {
            const found = links(e.currentTarget.value);
            if (found.length) { e.currentTarget.value = ''; void take(found); }
          }} onKeyDown={(e) => { if (e.key === 'Enter' && e.currentTarget.value) { e.preventDefault(); setError('This isn’t a magnet link. It should start with “magnet:?”.'); } }} />
        </div>
        <Show when={error()}><p class="bad" role="alert">{error()}</p></Show>
      </Dialog>
    </>
  );
}
