import { For, Show, createEffect, createMemo, createResource, createSignal, on } from 'solid-js';
import { createStore, unwrap } from 'solid-js/store';
import { useSearchParams } from '@solidjs/router';
import Up from 'lucide-solid/icons/corner-left-up';
import Dir from 'lucide-solid/icons/folder';
import Plus from 'lucide-solid/icons/plus';
import { type Conn, type ConnType, type Field, type Kind, type Media, act, api, beat, loadState, mediaPlural } from './api';
import { MediaChips } from './queue';
import { Dialog, Skeleton } from './ui';

const groups: { kind: Kind; title: string; add: string; one: string; about: string }[] = [
  { kind: 'client', title: 'Download clients', add: 'Add client', one: 'a download client', about: 'Where torrents go.' },
  { kind: 'library', title: 'Libraries', add: 'Add library', one: 'a library', about: 'Every library that takes a type gets its own copy, in its own layout.' },
  { kind: 'lookup', title: 'Lookups', add: 'Add lookup', one: 'a lookup', about: 'Asked what a book is. More of them means fewer questions for you.' },
  { kind: 'notifier', title: 'Notifications', add: 'Add notification', one: 'a notification', about: 'Told when something needs you.' },
  { kind: 'assistant', title: 'Assistant', add: 'Add assistant', one: 'an assistant', about: 'Optional. A language model that looks through your libraries and suggests how to tidy them.' },
];
type Draft = { id: number; type: string; name: string; label: string; enabled: boolean; receives: boolean; media: Media[]; settings: Record<string, string | boolean>; secrets: string[] };

export function ConnectionsPage() {
  const [types] = createResource(() => api<ConnType[]>('GET', '/api/types'));
  const [conns, { refetch }] = createResource(() => api<Conn[]>('GET', '/api/connections'));
  createEffect(on(beat, () => void refetch(), { defer: true }));
  const [adding, setAdding] = createSignal<Kind | null>(null);
  const [draft, setDraft] = createStore<{ d: Draft | null }>({ d: null });
  const [query, setQuery] = useSearchParams<{ add?: Kind }>();
  const type = (id?: string) => types.latest?.find((t) => t.id === id);

  const fresh = (t: ConnType) => setDraft('d', { id: 0, type: t.id, name: t.name, label: '', enabled: true, receives: true, media: [...t.media], settings: Object.fromEntries(t.fields.map((f) => [f.key, f.input === 'toggle' ? f.default === 'true' : f.default])), secrets: [] });
  const add = (kind: Kind) => { setAdding(kind); const first = types.latest?.find((t) => t.kind === kind); if (first) fresh(first); };
  const edit = (c: Conn) => { setAdding(null); setDraft('d', { ...structuredClone(unwrap(c)), settings: { ...c.settings } }); };
  createEffect(() => { if (query.add && types()) { add(query.add); setQuery({ add: undefined }, { replace: true }); } });
  const close = () => { setDraft('d', null); setAdding(null); };
  return (
    <>
      <h1>Connections</h1>
      <Show when={types.latest && conns.latest} fallback={<Skeleton />}>
        <For each={groups}>{(g) => {
          const list = createMemo(() => conns.latest!.filter((c) => c.kind === g.kind));
          return (
            <section>
              <div class="line"><h2>{g.title}</h2><button class="link end" onClick={() => add(g.kind)}><Plus class="i" aria-hidden="true" />{g.add}</button></div>
              <ul class="panel list">
                <For each={list()} fallback={<li class="muted">{g.about}</li>}>{(c) => (
                  <li class="conn" data-off={!c.enabled}>
                    <Show when={g.kind === 'library'}><span class="code" aria-hidden="true">{c.label}</span></Show>
                    <div>
                      <button class="cover-btn" onClick={() => edit(c)}><b>{c.name}</b></button>
                      <p class="sub">{[c.name !== type(c.type)?.name && type(c.type)?.name, c.media.map((m) => mediaPlural[m]).join(', '), g.kind === 'library' && !c.receives && 'No new downloads'].filter(Boolean).join(' · ') || type(c.type)?.about}</p>
                      <Show when={c.enabled && c.error}><p class="bad wrap">{c.error}</p></Show>
                    </div>
                    <span class="end sub" classList={{ good: c.enabled && !c.error && !!c.checked_at, bad: c.enabled && !!c.error }}>{!c.enabled ? 'Off' : c.error ? 'Not working' : c.checked_at ? 'Connected' : 'Not used yet'}</span>
                  </li>
                )}</For>
              </ul>
            </section>
          );
        }}</For>
      </Show>
      <Dialog open={!!draft.d} onClose={close} title={adding() ? `Add ${groups.find((g) => g.kind === adding())!.one}` : draft.d?.name ?? ''} lead={type(draft.d?.type)?.about} onSubmit={() => document.getElementById('save-connection')?.click()} actions={<></>}>
        <Show when={draft.d}>
          <Show when={adding()}>
            <div class="types" role="radiogroup" aria-label="Type">
              <For each={types.latest!.filter((t) => t.kind === adding())}>{(t) => <label><input type="radio" name="type" checked={draft.d!.type === t.id} onChange={() => fresh(t)} />{t.name}</label>}</For>
            </div>
          </Show>
          <Show when={type(draft.d!.type)} keyed>{(t) => <Form type={t} d={draft.d!} set={(patch) => setDraft('d', (d) => ({ ...d!, ...patch }))} put={(k, v) => setDraft('d', 'settings', k, v)} close={close} />}</Show>
        </Show>
      </Dialog>
    </>
  );
}

const samples: Record<string, string> = { title: 'Dune Messiah', author: 'Frank Herbert', authors: 'Frank Herbert', series: 'Dune', number: '2', volume: '41', chapter: '12', year: '1969', narrator: 'Scott Brick', language: 'en', isbn: '9780593098233', asin: 'B002V1OF70', file: '01 - Chapter One' };
/** Mirrors the server's layout rules closely enough for an example under the field. */
function example(layout: string, media: Media) {
  const v: Record<string, string> = media === 'comic' ? { ...samples, title: 'Berserk', series: 'Berserk', author: 'Kentaro Miura', authors: 'Kentaro Miura', number: '', chapter: '' } : { ...samples, volume: '', chapter: '' };
  v.ext = { audiobook: 'mp3', book: 'epub', comic: 'cbz' }[media];
  const fill = (s: string) => {
    let known = true;
    const text = s.replace(/\{([^}]*)\}/g, (_, t: string) => {
      const [names, pad] = t.split(':');
      const x = names.split('|').map((n) => v[n]).find(Boolean);
      if (!x) { known = false; return ''; }
      return pad && /^\d/.test(x) ? x.padStart(Number(pad) || 0, '0') : x;
    });
    return { text, known };
  };
  return fill(layout.replace(/\[([^\]]*)\]/g, (_, s: string) => { const r = fill(s); return r.known ? r.text : ''; })).text;
}

function Form(p: { type: ConnType; d: Draft; set: (d: Partial<Draft>) => void; put: (k: string, v: string | boolean) => void; close: () => void }) {
  const [said, setSaid] = createSignal<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = createSignal('');
  const body = () => { const { secrets: _, ...d } = unwrap(p.d); return d; };
  const run = async (what: string, f: () => Promise<string | void>) => {
    setBusy(what); setSaid(null);
    try { const text = await f(); if (text) setSaid({ ok: true, text }); } catch (e) { setSaid({ ok: false, text: (e as Error).message }); }
    setBusy('');
  };
  const test = () => run('test', async () => (await api<{ ok: string }>('POST', '/api/connections/test', body())).ok);
  const save = () => run('save', async () => { await api(p.d.id ? 'PUT' : 'POST', `/api/connections${p.d.id ? `/${p.d.id}` : ''}`, body()); void loadState(); p.close(); });
  const [sure, setSure] = createSignal(false);
  const shown = () => p.type.fields.filter((f) => !f.media || p.d.media.includes(f.media));
  const usual = () => shown().filter((f) => f.input !== 'layout' && f.input !== 'toggle');
  return (
    <>
      <div class="two">
        <label class="field"><span>Name</span><input class="input" autofocus value={p.d.name} onInput={(e) => p.set({ name: e.currentTarget.value })} /></label>
        <Show when={p.type.kind === 'library'}><label class="field"><span>Short name</span><input class="input caps" maxlength="4" placeholder={p.type.label} value={p.d.label} onInput={(e) => p.set({ label: e.currentTarget.value })} /></label></Show>
      </div>
      <Show when={p.type.media.length > 1}><div class="field"><span>Takes</span><MediaChips value={p.d.media} allowed={p.type.media} onChange={(media) => p.set({ media })} /><Show when={p.type.kind === 'library'}><small>What Porterr sends there. What is in it already shows in the library either way.</small></Show></div></Show>
      <For each={usual()}>{(f) => f.input === 'folder' ? <Folder f={f} d={p.d} put={p.put} /> : f.input === 'choice' ? <Choice f={f} d={p.d} put={p.put} /> : <Text f={f} d={p.d} put={p.put} />}</For>
      <Show when={shown().some((f) => f.input === 'layout')}>
        <For each={shown().filter((f) => f.input === 'layout')}>{(f) => (
          <label class="field"><span>{f.label}</span><input class="input" spellcheck={false} autocapitalize="off" value={String(p.d.settings[f.key] ?? '')} placeholder={f.default} onInput={(e) => p.put(f.key, e.currentTarget.value)} />
            <small class="wrap">Example: {example(String(p.d.settings[f.key] || f.default), f.media!)}</small></label>
        )}</For>
        <details><summary>How layouts work</summary>
          <p class="muted">Words in braces are filled in: {'{title}'}, {'{author}'}, {'{authors}'}, {'{series}'}, {'{number}'}, {'{volume}'}, {'{chapter}'}, {'{year}'}, {'{narrator}'}, {'{language}'}, {'{isbn}'}, {'{asin}'}, {'{file}'} for the original name, and {'{ext}'}. A part in [square brackets] is left out when something in it is unknown. {'{series|title}'} takes the first that is known, and {'{number:2}'} writes 2 as 02.</p>
        </details>
      </Show>
      <div class="checks column"><For each={shown().filter((f) => f.input === 'toggle')}>{(f) => <label class="check"><input type="checkbox" checked={!!p.d.settings[f.key]} onChange={(e) => p.put(f.key, e.currentTarget.checked)} />{f.label}</label>}</For></div>
      <Show when={p.type.kind === 'library'}><div class="field"><label class="check"><input type="checkbox" checked={p.d.receives} onChange={(e) => p.set({ receives: e.currentTarget.checked })} />Send new downloads here</label><small>Turn this off for a folder you only want to sort, or take things from</small></div></Show>
      <Show when={p.d.id}><label class="check"><input type="checkbox" checked={p.d.enabled} onChange={(e) => p.set({ enabled: e.currentTarget.checked })} />Use this connection</label></Show>
      <div class="acts">
      <Show when={said()}>{(s) => <p class={s().ok ? 'good' : 'bad'} role="status">{s().text}</p>}</Show>
      <Show when={sure()}><p class="muted">Deliveries that still wait for it are dropped. Files it already has stay.</p></Show>
      <div class="row">
        <button type="button" id="save-connection" class="btn btn-main" disabled={!!busy()} onClick={save}>{busy() === 'save' ? 'Saving' : 'Save'}</button>
        <button type="button" class="btn" disabled={!!busy()} onClick={test}>{busy() === 'test' ? 'Testing' : p.type.kind === 'notifier' ? 'Send a test' : 'Test'}</button>
        <button type="button" class="btn btn-quiet" onClick={p.close}>Cancel</button>
        <Show when={p.d.id}><button type="button" class="btn btn-quiet bad end" onClick={async () => { if (!sure()) return setSure(true); if (await act(() => api('DELETE', `/api/connections/${p.d.id}`))) p.close(); }}>{sure() ? 'Really remove?' : 'Remove'}</button></Show>
      </div>
      </div>
    </>
  );
}

type Listing = { path: string; found: boolean; parent: string | null; folders: string[] };
/** A folder as Porterr sees it, typed or chosen. */
function Folder(p: { f: Field; d: Draft; put: (k: string, v: string) => void }) {
  const value = () => String(p.d.settings[p.f.key] ?? '');
  const [open, setOpen] = createSignal(false);
  const [list] = createResource(() => open() && (value().startsWith('/') ? value() : '/'), (path) => api<Listing>('GET', `/api/folders?path=${encodeURIComponent(path)}`));
  const at = () => (list.error ? null : list.latest);
  const enter = (name: string) => p.put(p.f.key, `${at()!.path.replace(/\/$/, '')}/${name}`);
  return (
    <div class="field"><span id={`f-${p.f.key}`}>{p.f.label}<Show when={!p.f.required}><i> optional</i></Show></span>
      <div class="pair"><input class="input" aria-labelledby={`f-${p.f.key}`} autocomplete="off" autocapitalize="off" spellcheck={false} value={value()} placeholder={p.f.default} onInput={(e) => p.put(p.f.key, e.currentTarget.value)} /><button type="button" class="btn" aria-expanded={open()} onClick={() => setOpen(!open())}>{open() ? 'Close' : 'Browse'}</button></div>
      <Show when={open()}>
        <div class="browse" aria-busy={list.loading}>
          <Show when={at()} fallback={<p class={list.error ? 'bad' : 'muted'}>{list.error ? (list.error as Error).message : 'Loading'}</p>}>{(l) => (
            <>
              <p class="sub wrap">{l().found ? l().path : <>There is no {value()}. This is {l().path}</>}</p>
              <ul>
                <Show when={l().parent}><li><button type="button" onClick={() => p.put(p.f.key, l().parent!)}><Up class="i" aria-hidden="true" />Up</button></li></Show>
                <For each={l().folders} fallback={<li class="muted">No folders in here</li>}>{(n) => <li><button type="button" onClick={() => enter(n)}><Dir class="i" aria-hidden="true" />{n}</button></li>}</For>
              </ul>
            </>
          )}</Show>
          <p class="sub">A folder is missing? Add it under “volumes” in Porterr’s compose file.</p>
        </div>
      </Show>
      <Show when={p.f.hint}><small>{p.f.hint}</small></Show>
    </div>
  );
}

const Choice = (p: { f: Field; d: Draft; put: (k: string, v: string) => void }) => (
  <label class="field"><span>{p.f.label}</span>
    <select class="input" onChange={(e) => p.put(p.f.key, e.currentTarget.value)}><For each={p.f.options}>{([value, name]) => <option value={value} selected={String(p.d.settings[p.f.key] ?? p.f.default) === value}>{name}</option>}</For></select>
    <Show when={p.f.hint}><small>{p.f.hint}</small></Show>
  </label>
);

const Text = (p: { f: Field; d: Draft; put: (k: string, v: string) => void }) => {
  const saved = () => p.d.secrets.includes(p.f.key);
  return (
    <label class="field"><span>{p.f.label}<Show when={!p.f.required && p.f.input !== 'secret' && !p.f.default}><i> optional</i></Show></span>
      <input class="input" type={p.f.input === 'secret' ? 'password' : 'text'} inputmode={p.f.input === 'url' ? 'url' : undefined} autocomplete={p.f.input === 'secret' ? 'new-password' : 'off'} autocapitalize="off" spellcheck={false}
        value={String(p.d.settings[p.f.key] ?? '')} placeholder={saved() ? 'Saved. Type to change it' : ''} onInput={(e) => p.put(p.f.key, e.currentTarget.value)} />
      <Show when={p.f.hint}><small>{p.f.hint}</small></Show>
    </label>
  );
};
