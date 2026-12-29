import { For, Show, createEffect, createMemo, createResource, createSignal, on } from 'solid-js';
import { A, useNavigate } from '@solidjs/router';
import Broom from 'lucide-solid/icons/wand-sparkles';
import Rotate from 'lucide-solid/icons/refresh-cw';
import { type Media, type Meta, type Shelved, type ShelvedFull, act, admin, api, bytes, loadState, mediaName, mediaPlural, medias, plural, state, toast } from './api';
import { Chooser } from './queue';
import { Cover, Dialog, Note, Seg, Skeleton } from './ui';

/** One title, with every copy of it. */
type Title = { key: string; media: Media; title: string; author: string; series: string; cover: string; unclear: boolean; rows: Shelved[] };
const PAGE = 100;
const plain = (s: string) => s.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase();
const shown = (t: Title) => plain(t.title).replace(/^(the|an?) /, '');
const files = (rows: Shelved[]) => rows.reduce((n, r) => n + r.size, 0);

export function LibraryPage() {
  const [list] = createResource(() => state()?.shelf.version, () => api<Shelved[]>('GET', '/api/shelf'));
  const libraries = createMemo(() => state()?.connections.filter((c) => c.kind === 'library' && c.enabled) ?? []);
  const name = (id: number) => state()?.connections.find((c) => c.id === id)?.name ?? '';
  const [q, setQ] = createSignal('');
  const [media, setMedia] = createSignal<Media | 'all'>('all');
  const [where, setWhere] = createSignal(0);
  const [unclear, setUnclear] = createSignal(false);
  const [limit, setLimit] = createSignal(PAGE);
  const [picked, setPicked] = createSignal<ReadonlySet<string>>(new Set());
  const [open, setOpen] = createSignal<Title | null>(null);
  const [sending, setSending] = createSignal<Title[] | null>(null);
  const [going, setGoing] = createSignal<Title[] | null>(null);

  const titles = createMemo(() => {
    const all = new Map<string, Title>();
    for (const r of list.latest ?? []) {
      const t = all.get(r.group);
      if (t) { t.rows.push(r); t.cover ||= r.cover; t.unclear ||= r.state === 'unsure'; }
      else all.set(r.group, { key: r.group, media: r.media, title: r.title, author: r.author, series: [r.series, r.number].filter(Boolean).join(' '), cover: r.cover, unclear: r.state === 'unsure', rows: [r] });
    }
    return [...all.values()].sort((a, b) => shown(a).localeCompare(shown(b)));
  });
  const used = createMemo(() => medias.filter((m) => titles().some((t) => t.media === m)));
  const found = createMemo(() => {
    const words = plain(q()).split(/\s+/).filter(Boolean);
    return titles().filter((t) => (media() === 'all' || t.media === media()) && (!where() || t.rows.some((r) => r.library_id === where())) && (!unclear() || t.unclear) && words.every((w) => plain(`${t.title} ${t.author} ${t.series}`).includes(w)));
  });
  createEffect(on([q, media, where, unclear], () => setLimit(PAGE), { defer: true }));
  const chosen = createMemo(() => titles().filter((t) => picked().has(t.key)));
  const flip = (keys: string[], on: boolean) => setPicked((old) => { const s = new Set(old); keys.forEach((k) => on ? s.add(k) : s.delete(k)); return s; });
  const all = () => found().length > 0 && found().every((t) => picked().has(t.key));
  const doing = () => {
    const s = state()!.shelf;
    if (s.reading.length) return `Reading ${name(s.reading[0]) || 'your libraries'}`;
    return s.left ? `Looking up ${plural(s.left, 'title')}` : '';
  };
  const count = () => titles().filter((t) => t.unclear).length;
  return (
    <Show when={state() && list.latest} fallback={<Skeleton />}>
      <div class="line head"><h1>Library</h1><Show when={admin() && titles().length}><A class="link end" href="/library/cleanup"><Broom class="i" aria-hidden="true" />Clean up</A></Show><button class="link" classList={{ end: !admin() || !titles().length }} disabled={!!doing()} onClick={() => act(() => api('POST', '/api/shelf/read', {}))}><Rotate class="i" aria-hidden="true" />Read again</button></div>
      <Show when={libraries().length} fallback={
        <section class="empty"><h2>No libraries yet</h2><p class="muted">Add Audiobookshelf, Kavita, Stump, Tandem or any folder. Porterr then shows what is in it.</p><Show when={admin()}><A class="btn btn-main" href="/connections?add=library">Add library</A></Show></section>}>
        <p class="muted lead" role="status">{plural(titles().length, 'title')} in {plural(libraries().length, 'library', 'libraries')}.{doing() && ` ${doing()}…`}</p>
        <For each={Object.entries(state()!.shelf.errors)}>{([id, e]) => <Note bad><b>{name(Number(id))} could not be read.</b> {e}</Note>}</For>
        <Unseen rows={list.latest!} />
        <Show when={titles().length} fallback={<Show when={!doing()}><section class="empty"><h2>Nothing in there yet</h2><p class="muted">Files that are already in a library’s folder show up here. To sort an old folder, add it as a plain folder and turn off new downloads for it.</p><Show when={admin()}><A class="btn" href="/connections?add=library">Add library</A></Show></section></Show>}>
          <div class="filters">
            <input class="input" type="search" aria-label="Search your libraries" placeholder="Search by title, author or series" value={q()} onInput={(e) => setQ(e.currentTarget.value)} />
            <Show when={used().length > 1}><Seg label="Type" value={media()} options={[{ value: 'all' as const, label: 'All' }, ...used().map((m) => ({ value: m, label: mediaPlural[m] }))]} onChange={setMedia} /></Show>
            <select class="input" aria-label="Library" onChange={(e) => setWhere(Number(e.currentTarget.value))}><option value="0">Every library</option><For each={libraries()}>{(l) => <option value={l.id} selected={where() === l.id}>{l.name}</option>}</For></select>
          </div>
          <div class="line picks">
            <label class="check"><input type="checkbox" checked={all()} disabled={!found().length} onChange={(e) => flip(found().map((t) => t.key), e.currentTarget.checked)} />Select all {found().length}</label>
            <Show when={count() || unclear()}><label class="check end"><input type="checkbox" checked={unclear()} onChange={(e) => setUnclear(e.currentTarget.checked)} />Only unclear ({count()})</label></Show>
          </div>
          <ul class="shelf">
            <For each={found().slice(0, limit())} fallback={<li class="muted">Nothing matches that.</li>}>{(t) => (
              <li class="tag" data-on={picked().has(t.key)}>
                <label class="tag-pick"><input type="checkbox" checked={picked().has(t.key)} onChange={(e) => flip([t.key], e.currentTarget.checked)} aria-label={`Select ${t.title}`} /><Cover src={t.cover} media={t.media} /></label>
                <div class="tag-what">
                  <button class="tag-title clip" onClick={() => setOpen(t)}>{t.title}</button>
                  <p class="sub clip">{[t.unclear ? 'Unclear' : t.author, t.series, plural(t.rows.reduce((n, r) => n + r.files, 0), 'file'), files(t.rows) ? bytes(files(t.rows)) : ''].filter(Boolean).join(' · ')}</p>
                </div>
                <ul class="stubs" aria-label="Libraries">
                  <For each={libraries().filter((l) => t.rows.some((r) => r.library_id === l.id))}>{(l) => <li class="stub" title={l.name}><span aria-hidden="true">{l.label}</span><span class="sr">{l.name}</span></li>}</For>
                </ul>
              </li>
            )}</For>
          </ul>
          <Show when={found().length > limit()}><button class="btn" onClick={() => setLimit(limit() + PAGE)}>Show {Math.min(PAGE, found().length - limit())} more</button></Show>
        </Show>
      </Show>
      <Show when={chosen().length}>
        <div class="bar-pick" role="region" aria-label="Selection">
          <p><b>{chosen().length} selected</b></p>
          <button class="btn btn-quiet end" onClick={() => setPicked(new Set<string>())}>Clear</button>
          <Show when={admin()}><button class="btn" onClick={() => setGoing(chosen())}>Delete</button></Show>
          <button class="btn btn-main" onClick={() => setSending(chosen())}>Copy or move</button>
        </div>
      </Show>
      <Details title={open()} close={() => setOpen(null)} send={(t) => { setOpen(null); setSending([t]); }} remove={(t) => { setOpen(null); setGoing([t]); }} />
      <Remove titles={going()} from={where()} close={() => setGoing(null)} gone={() => { setGoing(null); setPicked(new Set<string>()); }} />
      <Send titles={sending()} from={where()} close={() => setSending(null)} sent={() => { setSending(null); setPicked(new Set<string>()); }} />
    </Show>
  );
}

/** Files that lie in an app's folder, but that the app doesn't show, since it hasn't looked there since. */
function Unseen(p: { rows: Shelved[] }) {
  const [asked, setAsked] = createSignal<number[]>([]);
  const libraries = () => state()?.connections.filter((c) => p.rows.some((r) => r.unseen && r.library_id === c.id)) ?? [];
  const scan = async (id: number, name: string) => { if (await act(() => api('POST', `/api/shelf/scan/${id}`, {}))) { setAsked([...asked(), id]); toast(`${name} is scanning its folder.`); } };
  return (
    <For each={libraries()}>{(l) => {
      const names = () => p.rows.filter((r) => r.unseen && r.library_id === l.id).map((r) => r.title);
      return (
        <Note><b>{l.name} doesn’t show {plural(names().length, 'audiobook')} yet:</b> {names().slice(0, 4).join(', ')}{names().length > 4 && ` and ${names().length - 4} more`}. The files are in its folder, but it hasn’t scanned that since they arrived.
          <Show when={admin()}> <button class="link" disabled={asked().includes(l.id)} onClick={() => scan(l.id, l.name)}>{asked().includes(l.id) ? 'Scanning' : 'Scan now'}</button></Show>
        </Note>
      );
    }}</For>
  );
}

/** What a title is and where its files are. */
function Details(p: { title: Title | null; close: () => void; send: (t: Title) => void; remove: (t: Title) => void }) {
  const [rows] = createResource(() => p.title, (t) => Promise.all(t.rows.map((r) => api<ShelvedFull>('GET', `/api/shelf/${r.id}`))));
  const [meta, setMeta] = createSignal<Meta | null>(null);
  const name = (id: number) => state()?.connections.find((c) => c.id === id)?.name;
  const [apps, setApps] = createSignal(false);
  createEffect(on(() => p.title, () => setApps(false)));
  const save = async () => {
    const r = await act(() => api<{ said?: string }>('PUT', '/api/shelf/meta', { ids: p.title!.rows.map((r) => r.id), meta: meta(), apps: apps() }));
    if (r?.said) toast(r.said);
    if (r) p.close();
  };
  return (
    <Dialog open={!!p.title} onClose={p.close} title={p.title?.title ?? ''} lead={p.title?.unclear ? `Porterr isn’t sure which ${mediaName[p.title.media].toLowerCase()} this is.` : p.title?.author} onSubmit={save}
      actions={<><Show when={admin()}><button type="button" class="btn btn-quiet" onClick={() => p.remove(p.title!)}>Delete</button></Show><button type="button" class="btn" onClick={() => p.send(p.title!)}>Copy or move</button><button class="btn btn-main" disabled={!meta()?.title.trim()}>Save details</button></>}>
      <Show when={!rows.loading && !rows.error && rows()} fallback={<p class="muted">{rows.error ? (rows.error as Error).message : 'Loading'}</p>}>{(all) => {
        const best = all().find((r) => r.candidates.length) ?? all()[0];
        return (
          <>
            <Chooser work={{ id: best.id, name: best.meta.title, candidates: best.candidates }} media={best.media} start={best.state === 'unsure' && best.candidates.length ? null : best.meta} onChange={setMeta} />
            <Show when={admin()}><div class="field"><label class="check"><input type="checkbox" checked={apps()} onChange={(e) => setApps(e.currentTarget.checked)} />Change it in the apps too</label><small>In Audiobookshelf and Tandem by their settings, elsewhere inside the EPUB file. For other files Porterr says what to do.</small></div></Show>
            <p class="sub">{admin() ? 'Otherwise this only changes' : 'Saving changes'} what Porterr calls it. To rename the files, move it into the library it is in.</p>
            <For each={all()}>{(r) => (
              <div><b>{name(r.library_id)}</b><Show when={p.title?.rows.find((x) => x.id === r.id)?.unseen}><span class="sub"> hasn’t scanned these files yet</span></Show>
                <details><summary>{plural(r.files.length, 'file')}{r.size ? `, ${bytes(r.size)}` : ''}</summary><ul class="files"><For each={r.files}>{(f) => <li class="wrap">{r.folder ? `${r.folder}/${f.path}` : f.path.split('/').pop()}</li>}</For></ul></details>
              </div>
            )}</For>
          </>
        );
      }}</Show>
    </Dialog>
  );
}

/** Asks which copies should go, and says what can't be taken back. */
function Remove(p: { titles: Title[] | null; from: number; close: () => void; gone: () => void }) {
  const [from, setFrom] = createSignal<number[]>([]);
  const [sure, setSure] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [left, setLeft] = createSignal<{ title: string; why: string }[]>([]);
  const all = () => p.titles?.flatMap((t) => t.rows) ?? [];
  const homes = createMemo(() => state()?.connections.filter((c) => all().some((r) => r.library_id === c.id)) ?? []);
  // With copies in several libraries, a person says which ones.
  createEffect(on(() => p.titles, (t) => { if (t) { setFrom(homes().length === 1 ? [homes()[0].id] : homes().some((h) => h.id === p.from) ? [p.from] : []); setSure(false); setLeft([]); } }));
  const rows = createMemo(() => all().filter((r) => from().includes(r.library_id)));
  const tandem = (r: Shelved) => homes().find((h) => h.id === r.library_id)?.type === 'tandem';
  const final = () => rows().some(tandem);
  const flip = (id: number, on: boolean) => { setSure(false); setFrom(on ? [...from(), id] : from().filter((x) => x !== id)); };
  const submit = async () => {
    if (busy() || !rows().length) return;
    if (final() && !sure()) return void setSure(true);
    setBusy(true); setLeft([]);
    const r = await act(() => api<{ deleted: number; back: number; left: { title: string; why: string }[] }>('POST', '/api/shelf/delete', { ids: rows().map((r) => r.id) }));
    setBusy(false); setSure(false);
    if (!r) return;
    const back = r.back === r.deleted ? 'You can bring that back under Clean up for 30 days.' : `${r.back} of them can be brought back under Clean up for 30 days.`;
    if (r.deleted) toast(`Deleted ${what(r.deleted)}.${r.back ? ` ${back}` : ''}`);
    void loadState();
    if (r.left.length) setLeft(r.left); else p.gone();
  };
  const what = (n: number) => plural(n, homes().length > 1 ? 'copy' : 'title', homes().length > 1 ? 'copies' : 'titles');
  return (
    <Dialog open={!!p.titles} onClose={p.close} title={p.titles?.length === 1 ? `Delete ${p.titles[0].title}?` : `Delete these ${p.titles?.length ?? ''}?`} onSubmit={submit}
      actions={<><button type="button" class="btn" onClick={p.close}>Cancel</button><button class="btn bad" disabled={busy() || !rows().length}>{busy() ? 'Deleting' : sure() ? 'Really delete for good?' : rows().length ? `Delete ${what(rows().length)}` : 'Delete'}</button></>}>
      <Show when={homes().length > 1} fallback={<p class="muted">From {homes()[0]?.name}</p>}>
        <div class="field"><span>From</span><div class="checks column"><For each={homes()}>{(l) => (
          <label class="check"><input type="checkbox" checked={from().includes(l.id)} onChange={(e) => flip(l.id, e.currentTarget.checked)} /><span>{l.name}<span class="sub"> {plural(all().filter((r) => r.library_id === l.id).length, 'title')}</span></span></label>
        )}</For></div></div>
      </Show>
      <Show when={rows().some((r) => !tandem(r))}><p>The files are put aside. For 30 days you can bring them back under Clean up, then they are deleted.<Show when={rows().some((r) => homes().find((h) => h.id === r.library_id)?.type === 'audiobookshelf')}> Audiobookshelf forgets how far you listened, and that doesn’t come back.</Show></p></Show>
      <Show when={final()}><Note bad>
        <b>Tandem deletes for good.</b>
        <Show when={rows().some((r) => tandem(r) && r.media === 'book')}> With an e-book go its audio and reading positions.</Show>
        <Show when={rows().some((r) => tandem(r) && r.media === 'audiobook')}> Of a recording only the audio goes, the e-book stays.</Show>
      </Note></Show>
      <Show when={left().length}><div role="alert"><p class="bad">{plural(left().length, 'title')} couldn’t be deleted.</p><ul class="plan"><For each={left()}>{(l) => <li><b class="wrap">{l.title}</b><p class="muted wrap">{l.why}</p></li>}</For></ul></div></Show>
    </Dialog>
  );
}

type Planned = { id: number; title: string; asks: boolean; to: { library_id: number; name: string; label: string; paths: string[] }[]; there: string[]; stays: string[]; not: string | null };
const LINES = 60;

/** Where titles should go, with the exact paths before anything happens. */
function Send(p: { titles: Title[] | null; from: number; close: () => void; sent: () => void }) {
  const go = useNavigate();
  const [moves, setMoves] = createSignal(false);
  const [to, setTo] = createSignal<number[]>([]);
  const [from, setFrom] = createSignal(0);
  const [trust, setTrust] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const libraries = () => state()?.connections.filter((c) => c.kind === 'library' && c.enabled) ?? [];
  const types = () => [...new Set(rows().map((r) => mediaPlural[r.media].toLowerCase()))].join(' or ');
  const fromTandem = (r: Shelved) => lib(r.library_id)?.type === 'tandem';
  const lib = (id: number) => libraries().find((l) => l.id === id);
  const homes = createMemo(() => libraries().filter((l) => p.titles?.some((t) => t.rows.some((r) => r.library_id === l.id))));
  createEffect(on(() => p.titles, (t) => {
    if (!t) return;
    setMoves(false); setTo([]); setTrust(false);
    setFrom(p.from || (homes().map((l) => ({ id: l.id, n: t.filter((x) => x.rows.some((r) => r.library_id === l.id)).length })).sort((a, b) => b.n - a.n)[0]?.id ?? 0));
  }));
  // Each title comes from one library: the chosen one, or the first that has it.
  const rows = createMemo(() => (p.titles ?? []).flatMap((t) => { const home = t.rows.some((r) => r.library_id === from()) ? from() : t.rows[0].library_id; return t.rows.filter((r) => r.library_id === home); }));
  const sources = createMemo(() => [...new Set(rows().map((r) => r.library_id))]);
  const fits = createMemo(() => libraries().filter((l) => rows().some((r) => l.media.includes(r.media)) && (moves() || sources().some((s) => s !== l.id))));
  // Apps that could take it, if their connection said so.
  const could = createMemo(() => libraries().filter((l) => !fits().includes(l) && !sources().includes(l.id) && rows().some((r) => l.could.includes(r.media) && !l.media.includes(r.media))));
  const targets = createMemo(() => to().filter((id) => fits().some((l) => l.id === id)));
  /** Tandem gets the only copy, so Porterr can't compare it. */
  const intoTandem = (r: Shelved) => r.media === 'audiobook' && targets().length > 0 && targets().every((t) => lib(t)?.type === 'tandem');
  const order = createMemo(() => (p.titles && targets().length ? { ids: rows().map((r) => r.id), to: targets(), moves: moves(), trust: trust() } : null));
  const [plan] = createResource(order, (o) => api<Planned[]>('POST', '/api/shelf/plan', o));
  const lines = () => (order() && !plan.error ? plan.latest ?? [] : []);
  const going = () => lines().filter((l) => !l.not);
  const asks = () => going().filter((l) => l.asks).length;
  // Those that need attention first, then what goes.
  const sorted = createMemo(() => [...lines()].sort((a, b) => Number(!!b.not) - Number(!!a.not) || Number(b.asks) - Number(a.asks)));
  const verb = () => (moves() ? 'Move' : 'Copy');
  const submit = async () => {
    if (!order() || busy() || !going().length) return;
    setBusy(true);
    const r = await act(() => api<{ started: number; left: unknown[] }>('POST', '/api/shelf/send', order()));
    setBusy(false);
    if (!r) return;
    toast(`${moves() ? 'Moving' : 'Copying'} ${plural(r.started, 'title')}.${r.left.length ? ` ${plural(r.left.length, 'title')} stayed out.` : ''}`);
    p.sent(); void loadState(); go('/');
  };
  return (
    <Dialog open={!!p.titles} onClose={p.close} title={p.titles?.length === 1 ? `Where should ${p.titles[0].title} go?` : `Where should these ${p.titles?.length ?? ''} go?`} onSubmit={submit}
      actions={<><button type="button" class="btn" onClick={p.close}>Cancel</button><button class="btn btn-main" disabled={busy() || plan.loading || !going().length}>{busy() ? 'Starting' : going().length ? `${verb()} ${plural(going().length, 'title')}` : verb()}</button></>}>
      <Show when={admin()}><Seg label="What to do" value={moves() ? 'move' : 'copy'} options={[{ value: 'copy', label: 'Copy' }, { value: 'move', label: 'Move' }]} onChange={(v) => setMoves(v === 'move')} /></Show>
      <Show when={homes().length > 1} fallback={<p class="muted">From {homes()[0]?.name}</p>}>
        <label class="field"><span>From</span><select class="input" onChange={(e) => setFrom(Number(e.currentTarget.value))}><For each={homes()}>{(l) => <option value={l.id} selected={from() === l.id}>{l.name}</option>}</For></select><Show when={sources().length > 1}><small>What it doesn’t have comes from the library that does</small></Show></label>
      </Show>
      <div class="field"><span>To</span>
        <Show when={fits().length} fallback={<p class="muted">No other library takes {types()}.<Show when={!could().length}> Add one under Connections.</Show></p>}>
          <div class="checks column"><For each={fits()}>{(l) => (
            <label class="check"><input type="checkbox" checked={to().includes(l.id)} onChange={(e) => setTo(e.currentTarget.checked ? [...to(), l.id] : to().filter((x) => x !== l.id))} /><span>{l.name}<Show when={sources().includes(l.id) && moves()}><span class="sub"> renames the files to its layout</span></Show></span></label>
          )}</For></div>
        </Show>
        <Show when={could().length}><small>{could().map((l) => l.name).join(' and ')} can take {types()} too. {admin() ? <>Tick that type in <A class="more" href="/connections">its connection</A>.</> : 'An admin can turn that on.'}</small></Show>
      </div>
      <Show when={moves()}>
        <Note>
          <Show when={rows().some((r) => !intoTandem(r))}>The originals are deleted once every copy is there and has been compared with them. Files that aren’t copied stay where they are. </Show>
          <Show when={rows().some(intoTandem)}>Tandem first matches a recording with its e-book, which can take hours. If it turns it down, the originals stay. If not, they are put aside, and you can bring them back for 30 days. </Show>
          <Show when={rows().some((r) => fromTandem(r) && r.media === 'book')}>With an e-book, Tandem also loses its audio and reading positions. </Show>
          <Show when={rows().some((r) => fromTandem(r) && r.media === 'audiobook')}>Tandem hands out a recording as a new M4B file and then deletes its own. The e-book stays there. </Show>
          <Show when={sources().some((s) => lib(s)?.type === 'audiobookshelf')}>Audiobookshelf forgets how far you listened.</Show>
        </Note>
      </Show>
      <Show when={plan.error}><p class="bad" role="alert">{(plan.error as Error).message}</p></Show>
      <Show when={lines().length}>
        <Show when={asks() || trust()}><label class="check"><input type="checkbox" checked={trust()} onChange={(e) => setTrust(e.currentTarget.checked)} />Don’t ask about unclear ones, use the names shown</label></Show>
        <ul class="plan" aria-label="What will happen" aria-busy={plan.loading}>
          <For each={sorted().slice(0, LINES)}>{(l) => (
            <li>
              <b class="wrap">{l.title}</b>
              <Show when={!l.not} fallback={<p class="muted">Stays out. {l.not}</p>}>
                <Show when={!l.asks} fallback={<p class="muted">Porterr asks you what it is first.</p>}>
                  <dl class="where"><For each={l.to}>{(t) => <><dt title={t.name}>{t.label}</dt><dd>{t.paths[0]}<Show when={t.paths.length > 1}><span class="muted"> and {t.paths.length - 1} more</span></Show></dd></>}</For></dl>
                </Show>
                <Show when={l.there.length}><p class="sub">{l.there.join(' and ')} has it already.</p></Show>
                <Show when={l.stays.length}><p class="sub wrap">{moves() ? 'Stays behind' : 'Not copied'}: {l.stays.slice(0, 3).map((f) => f.split('/').pop()).join(', ')}{l.stays.length > 3 && ` and ${l.stays.length - 3} more`}</p></Show>
              </Show>
            </li>
          )}</For>
        </ul>
        <Show when={lines().length > LINES}><p class="muted">And {lines().length - LINES} more.</p></Show>
      </Show>
    </Dialog>
  );
}
