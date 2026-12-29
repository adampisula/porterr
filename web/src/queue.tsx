import { For, Show, createEffect, createMemo, createResource, createSignal, on } from 'solid-js';
import { A } from '@solidjs/router';
import Check from 'lucide-solid/icons/check';
import { type Candidate, type Item, type Media, type Meta, type Work, act, admin, api, asking, emptyMeta, medias, mediaPlural, needsAnswer, state } from './api';
import { openAdd } from './add';
import { HomeQuestion } from './home';
import { Cover, MediaIcon, Skeleton, Tag } from './ui';

export function QueuePage() {
  const items = () => state()?.items ?? [];
  const asks = createMemo(() => items().filter(needsAnswer).reverse());
  const trouble = createMemo(() => items().filter((i) => i.state === 'failed' || i.state === 'gone'));
  const moving = createMemo(() => items().filter((i) => ['downloading', 'checking', 'delivering'].includes(i.state) || (i.state === 'review' && i.running)));
  const done = createMemo(() => items().filter((i) => i.state === 'done'));
  return (
    <Show when={state()} fallback={<Skeleton />}>
      <h1 class="sr">Queue</h1>
      <Start />
      <Show when={asks().length || trouble().length}>
        <section>
          <h2>Needs you</h2>
          <For each={asks()}>{(i) => <Ask item={i} />}</For>
          <Show when={trouble().length}><ul class="tags"><For each={trouble()}>{(i) => <Tag item={i} />}</For></ul></Show>
        </section>
      </Show>
      <Show when={moving().length}><section><h2>On the way</h2><ul class="tags"><For each={moving()}>{(i) => <Tag item={i} />}</For></ul></section></Show>
      <Show when={done().length}>
        <section><h2>Delivered</h2><ul class="tags"><For each={done()}>{(i) => <Tag item={i} />}</For></ul><A class="more" href="/history">Everything Porterr has delivered</A></section>
      </Show>
    </Show>
  );
}

/** Shown until something can be downloaded and delivered, and while the queue is empty. */
function Start() {
  const has = (k: string) => state()!.connections.some((c) => c.kind === k);
  const ready = () => has('client') && has('library');
  const free = [['openlibrary', ['audiobook', 'book', 'comic']], ['audible', ['audiobook']], ['anilist', ['comic']]] as const;
  const addFree = () => act(async () => { for (const [type, media] of free) await api('POST', '/api/connections', { type, media }); });
  return (
    <>
      <Show when={!ready() || !has('lookup')}>
        <section class="panel start">
          <h2>{ready() ? 'One thing left' : 'Three things before the first delivery'}</h2>
          <Show when={admin()} fallback={<p class="muted">Porterr isn’t set up yet. Ask an admin to add its connections.</p>}>
            <ol>
              <li data-done={has('client')}><span class="step">{has('client') ? <Check class="i" aria-label="Done" /> : 1}</span><div><b>A download client</b><p class="muted">Where torrents go, such as qBittorrent.</p></div><Show when={!has('client')}><A class="btn" href="/connections?add=client">Add client</A></Show></li>
              <li data-done={has('library')}><span class="step">{has('library') ? <Check class="i" aria-label="Done" /> : 2}</span><div><b>Your libraries</b><p class="muted">The apps that should get the files, each with its own layout.</p></div><Show when={!has('library')}><A class="btn" href="/connections?add=library">Add library</A></Show></li>
              <li data-done={has('lookup')}><span class="step">{has('lookup') ? <Check class="i" aria-label="Done" /> : 3}</span><div><b>Lookups</b><p class="muted">Open Library, Audible and AniList tell books apart. They are free and need no account.</p></div><Show when={!has('lookup')}><button class="btn" onClick={addFree}>Add all three</button></Show></li>
            </ol>
          </Show>
        </section>
      </Show>
      <Show when={ready() && !state()!.items.length}>
        <section class="empty">
          <div class="empty-tag" aria-hidden="true"><span /></div>
          <h2>Nothing to carry</h2>
          <p class="muted">Drop a .torrent file anywhere on this page, or paste a magnet link.</p>
          <button class="btn btn-main" onClick={() => openAdd()}>Add a torrent</button>
        </section>
      </Show>
    </>
  );
}

/** One question at a time: first what something is, then where it belongs. */
export function Ask(p: { item: Item }) {
  const works = () => p.item.works.filter((w) => w.state === 'asking');
  // Which e-book it belongs to only makes sense once it is clear what it is.
  const home = () => { const a = asking(p.item)[0]; return a && `${a.delivery.id} ${a.work.id}`; };
  return (
    <Show when={works()[0]?.id} keyed fallback={<Show when={home()} keyed>{(_) => { const a = asking(p.item)[0]; return <HomeQuestion item={p.item} delivery={a.delivery} work={a.work} left={asking(p.item).length} />; }}</Show>}>
      {(id) => <Question item={p.item} work={p.item.works.find((w) => w.id === id)!} left={works().length} />}
    </Show>
  );
}

/** How many candidates are worth showing before the rest is asked for. */
function close(list: Candidate[]) {
  const n = list.filter((c) => c.why !== 'Weak match').length;
  return Math.min(n || list.length, 5);
}

const noun: Record<Media, string> = { audiobook: 'audiobook', book: 'book', comic: 'comic' };
function lead(item: Item, work: Work) {
  const n = close(work.candidates);
  if (!n) return 'No lookup knows it. Fill in the details, or search under another name.';
  if (n === 1) return 'Porterr found one possible match, but isn’t sure about it.';
  return item.media === 'comic' ? `${n} series could fit.` : `${n} titles could fit, and nothing settles it.`;
}

function Question(p: { item: Item; work: Work; left: number }) {
  const [busy, setBusy] = createSignal(false);
  const [meta, setMeta] = createSignal<Meta | null>(p.work.candidates[0]?.meta ?? null);
  const answer = async (m: Meta | null) => { setBusy(true); await act(() => api('PUT', `/api/works/${p.work.id}`, { meta: m })); setBusy(false); };
  return (
    <section class="ask" aria-label={`Which ${noun[p.item.media]} is ${p.work.name}?`}>
      <h3>Which {noun[p.item.media]} is “{p.work.name}”?</h3>
      <p class="muted">{lead(p.item, p.work)}{p.left > 1 ? ` ${p.left} questions left for ${p.item.name}.` : ''}</p>
      <Chooser work={p.work} media={p.item.media} onChange={setMeta} />
      <Where work={p.work} meta={meta()} />
      <div class="row">
        <button class="btn btn-need" disabled={busy() || !meta()?.title.trim()} onClick={() => answer(meta())}>{meta()?.title.trim() ? <span class="clip">Deliver {meta()!.title}</span> : 'Deliver'}</button>
        <button class="btn btn-quiet" disabled={busy()} onClick={() => answer(null)}>Leave it out</button>
        <A class="btn btn-quiet end" href={`/items/${p.item.id}`}>Files</A>
      </div>
    </section>
  );
}

/** Candidates to pick from, with a form for everything else. Reports the choice, or null. */
export function Chooser(p: { work: Pick<Work, 'id' | 'name' | 'candidates'>; media: Media; start?: Meta | null; onChange: (m: Meta | null) => void }) {
  const [list, setList] = createSignal<Candidate[]>(p.work.candidates);
  const [pick, setPick] = createSignal(p.start || !p.work.candidates.length ? -1 : 0);
  const [own, setOwn] = createSignal<Meta>(p.start ?? p.work.candidates[0]?.meta ?? emptyMeta(p.work.name));
  const [busy, setBusy] = createSignal(false);
  createEffect(on([pick, own, list], () => p.onChange(pick() < 0 ? own() : list()[pick()]?.meta ?? null)));
  const change = (patch: Partial<Meta>) => setOwn({ ...own(), ...patch });
  const search = async () => {
    setBusy(true);
    const found = await act(() => api<Candidate[]>('POST', '/api/search', { title: own().title, author: own().authors[0] ?? '', media: p.media }));
    setBusy(false);
    if (found?.length) { setList(found); setAll(false); setPick(0); } else if (found) setNothing(true);
  };
  const [nothing, setNothing] = createSignal(false);
  const [all, setAll] = createSignal(false);
  const shown = () => (all() ? list() : list().slice(0, close(list())));
  const name = `pick-${p.work.id}`;
  return (
    <fieldset class="opts">
      <legend class="sr">Possible matches</legend>
      <For each={shown()}>{(c, n) => (
        <label class="opt">
          <input type="radio" name={name} checked={pick() === n()} onChange={() => { setPick(n()); setOwn(c.meta); }} />
          <Cover src={c.meta.cover} media={p.media} />
          <span class="opt-what"><b>{c.meta.title}</b><span class="sub">{[c.meta.authors.join(', '), c.meta.year].filter(Boolean).join(', ')}{c.meta.series ? <><br />{c.meta.series}{c.meta.number && ` ${c.meta.number}`}</> : ''}</span></span>
          <span class="opt-why sub">{c.why}<br />{c.source}</span>
        </label>
      )}</For>
      <Show when={list().length > shown().length}><button type="button" class="more" onClick={() => setAll(true)}>Show {list().length - shown().length} less likely</button></Show>
      <label class="opt">
        <input type="radio" name={name} checked={pick() < 0} onChange={() => setPick(-1)} />
        <span class="opt-what"><b>Something else</b><span class="sub">Change the details or search again</span></span>
      </label>
      <Show when={pick() < 0}>
        <div class="own" onKeyDown={(e) => { if (e.key === 'Enter' && e.target instanceof HTMLInputElement) { e.preventDefault(); void search(); } }}>
          <label class="field wide"><span>{p.media === 'comic' ? 'Series' : 'Title'}</span><input class="input" value={own().title} onInput={(e) => change({ title: e.currentTarget.value })} /></label>
          <label class="field wide"><span>Author</span><input class="input" value={own().authors.join(', ')} onChange={(e) => change({ authors: e.currentTarget.value.split(',').map((a) => a.trim()).filter(Boolean) })} /></label>
          <Show when={p.media !== 'comic'}>
            <label class="field"><span>Series</span><input class="input" value={own().series} onInput={(e) => change({ series: e.currentTarget.value })} /></label>
            <label class="field short"><span>Number</span><input class="input" inputmode="decimal" value={own().number} onInput={(e) => change({ number: e.currentTarget.value })} /></label>
          </Show>
          <button type="button" class="btn" disabled={busy() || !own().title.trim()} onClick={() => { setNothing(false); void search(); }}>{busy() ? 'Searching' : 'Search'}</button>
          <Show when={nothing()}><p class="muted" role="status">No lookup knows this title. You can still deliver it with these details.</p></Show>
        </div>
      </Show>
    </fieldset>
  );
}

type Place = { library_id: number; name: string; label: string; paths: string[]; error: string | null };
/** The exact paths a choice leads to. */
export function Where(p: { work: Pick<Work, 'id'>; meta: Meta | null }) {
  const [wanted, setWanted] = createSignal<Meta | null>(null);
  let timer: number | undefined;
  createEffect(() => { const m = p.meta; clearTimeout(timer); timer = window.setTimeout(() => setWanted(m?.title.trim() ? m : null), 150); });
  const [places] = createResource(wanted, (meta) => api<Place[]>('POST', `/api/works/${p.work.id}/preview`, { meta }).catch(() => []));
  return (
    <Show when={places.latest?.length}>
      <dl class="where">
        <For each={places.latest}>{(d) => (
          <><dt title={d.name}>{d.label}</dt><dd classList={{ bad: !!d.error }}>{d.error ?? d.paths[0]}<Show when={d.paths.length > 1}><span class="muted"> and {d.paths.length - 1} more</span></Show></dd></>
        )}</For>
      </dl>
    </Show>
  );
}

export const MediaChips = (p: { value: Media[]; allowed: Media[]; onChange: (m: Media[]) => void }) => (
  <div class="checks">
    <For each={medias.filter((m) => p.allowed.includes(m))}>{(m) => (
      <label class="check"><input type="checkbox" checked={p.value.includes(m)} onChange={(e) => p.onChange(e.currentTarget.checked ? [...p.value, m] : p.value.filter((x) => x !== m))} /><MediaIcon media={m} />{mediaPlural[m]}</label>
    )}</For>
  </div>
);
