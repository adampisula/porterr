import { For, Show, createMemo, createResource, createSignal } from 'solid-js';
import { A } from '@solidjs/router';
import { type Media, type Meta, act, admin, ago, api, mediaName, plural, state } from './api';
import { Cover, Note, Skeleton } from './ui';

type Kind = 'correct' | 'remove' | 'arrange' | 'move' | 'copy' | 'advise';
type Titled = { id: number; media: Media; title: string; author: string; series: string; number: string; cover: string; year: string; unseen: boolean; library: string; label: string; files: number; size: number; path: string | null };
type How = { label: string; library: string; text: string; by_hand?: boolean; final?: boolean };
type Suggestion = {
  id: number; kind: Kind; why: string; state: 'open' | 'doing' | 'done' | 'failed'; result: string | null; undo: boolean; titles: Titled[];
  meta: Meta | null; checked: string | null; guess: boolean; name: string; to: { label: string; library: string } | null; keep: Titled | null; how: How[]; paths: string[]; /** Old and new place of each file. */ files: [string, string][];
};
type Run = { done: number; looked: number; of: number; model: boolean; asking: boolean; working: boolean; error: string | null; at: number };
type View = { assistant: { name: string; type: string; url: string | null; model: string | null } | null; run: Run | null; suggestions: Suggestion[] };

const groups: { kind: Kind; title: string; one: string; again: string; all?: string }[] = [
  { kind: 'correct', title: 'Wrong or missing details', one: 'Correct it', again: 'Correct it', all: 'Correct all' },
  { kind: 'remove', title: 'There twice', one: 'Remove', again: 'Remove' },
  { kind: 'arrange', title: 'Messy folders and file names', one: 'Tidy up', again: 'Tidy up', all: 'Tidy up all' },
  { kind: 'move', title: 'In the wrong library', one: 'Move it', again: 'Move it' },
  { kind: 'copy', title: 'Of use in another library', one: 'Copy it', again: 'Copy it', all: 'Copy all' },
  { kind: 'advise', title: 'Worth knowing', one: '', again: '' },
];
const host = (url: string | null) => { try { return new URL(url!).host; } catch { return 'your model server'; } };

const doneName = (s: Suggestion) => s.name || (s.meta?.title ?? s.titles[0]?.title ?? s.keep?.title ?? 'Removed');

/** What the assistant suggests. Every change waits for a click. */
export function CleanupPage() {
  const [view, { mutate, refetch }] = createResource(() => state() && admin() && `${state()!.assist} ${state()!.shelf.version}`, () => api<View>('GET', '/api/assist'));
  const [wish, setWish] = createSignal('');
  const [busy, setBusy] = createSignal(false);
  const run = () => view.latest?.run;
  const open = (k: Kind) => view.latest?.suggestions.filter((s) => s.kind === k && s.state !== 'done') ?? [];
  const done = createMemo(() => view.latest?.suggestions.filter((s) => s.state === 'done') ?? []);
  const any = () => groups.some((g) => open(g.kind).length);
  // Gone at once. It comes back if that didn't work.
  const dismiss = async (s: Suggestion) => {
    mutate((v) => v && { ...v, suggestions: v.suggestions.filter((x) => x.id !== s.id) });
    if (!(await act(() => api('DELETE', `/api/assist/${s.id}`)))) void refetch();
  };
  // Looking a title up is one half, and what the model says about it the other.
  const share = () => { const r = run()!; return ((r.model ? (r.looked + r.done) / 2 : r.done) / Math.max(1, r.of)) * 100; };
  const start = async () => { setBusy(true); await act(() => api('POST', '/api/assist', { wish: wish() })); setBusy(false); };
  const ready = (k: Kind) => open(k).filter((s) => s.state === 'open');
  const all = (k: Kind) => act(async () => { for (const s of ready(k)) await api('POST', `/api/assist/${s.id}`, {}); });
  return (
    <Show when={state()} fallback={<Skeleton />}>
      <p><A class="more" href="/library">Back to the library</A></p>
      <h1>Clean up</h1>
      <Show when={admin()} fallback={<p class="muted">Only an admin can change what the libraries hold.</p>}>
        <Show when={view.latest} fallback={<Show when={view.error} fallback={<Skeleton />}><Note bad>{(view.error as Error).message}</Note></Show>}>
              <section>
                <p class="muted lead">Porterr compares names and details with your lookups, and looks for copies, gaps, messy folders and recordings that another library is missing. Nothing changes until you say so.</p>
                <Show when={view.latest!.assistant} fallback={<p class="muted lead">A language model can find more, such as misspelled titles, and look for what you ask. <A class="more" href="/connections?add=assistant">Add an assistant</A></p>}>
                  {(who) => <p class="muted lead">Then {who().name} looks at the rest. Titles, authors and file names are sent to {who().type === 'claude' ? 'Anthropic' : host(who().url)}, the files themselves are not.</p>}
                </Show>
                <form class="wish" onSubmit={(e) => { e.preventDefault(); if (!run()?.working && !busy()) void start(); }}>
                  <Show when={view.latest!.assistant}><label class="field"><span>What should it look for?<i> optional</i></span><input class="input" maxlength="1000" disabled={!!run()?.working} value={wish()} placeholder="Leave empty for everything, or: put all Dune books in one folder" onInput={(e) => setWish(e.currentTarget.value)} /></label></Show>
                  <Show when={run()?.working} fallback={<button class="btn btn-main" disabled={busy()}>{run() || any() ? 'Look again' : 'Look through everything'}</button>}><button type="button" class="btn" onClick={() => act(() => api('DELETE', '/api/assist'))}>Stop</button></Show>
                </form>
                <Show when={run()?.error}><div class="gap"><Note bad>{run()!.error}</Note></div></Show>
                <Show when={run() && !run()!.working && !run()!.error && !any()}><p class="gap">{run()!.done < run()!.of ? `Stopped after ${plural(run()!.done, 'title')}.` : `Looked through ${plural(run()!.of, 'title')} ${ago(run()!.at)}.`} There is nothing to change.</p></Show>
              </section>
          <For each={groups}>{(g) => (
            <Show when={open(g.kind).length}>
              <section>
                <div class="line"><h2>{g.title}</h2><Show when={g.all && ready(g.kind).length > 1}><button class="link end" onClick={() => all(g.kind)}>{g.all} {ready(g.kind).length}</button></Show></div>
                <ul class="panel list"><For each={open(g.kind)}>{(s) => <Suggested s={s} label={s.state === 'failed' ? 'Try again' : g.one} dismiss={() => void dismiss(s)} />}</For></ul>
              </section>
            </Show>
          )}</For>
          <Show when={run()?.working}>
            <div class="run">
              <p role="status">{run()!.asking ? `${view.latest!.assistant?.name ?? 'The assistant'} is thinking.` : `Looked at ${run()!.looked} of ${plural(run()!.of, 'title')}.`}<span class="sub"> You can leave this page.</span></p>
              <div class="bar" classList={{ busy: run()!.asking }} role="progressbar" aria-label="Looking through the libraries" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(share())}><div style={{ width: `${share()}%` }} /></div>
            </div>
          </Show>
          <Show when={done().length}>
            <section>
              <div class="line"><h2>Done</h2></div>
              <ul class="panel list"><For each={done()}>{(s) => (
                <li class="line"><div><b class="wrap">{doneName(s)}</b><p class="sub wrap">{s.result}</p></div><Show when={s.undo}><button class="btn end" onClick={() => act(() => api('POST', `/api/assist/${s.id}/undo`, {}))}>Undo<span class="sr"> {doneName(s)}</span></button></Show></li>
              )}</For></ul>
            </section>
          </Show>
        </Show>
      </Show>
    </Show>
  );
}

const labels: [keyof Meta, string][] = [['title', 'Title'], ['authors', 'Author'], ['series', 'Series'], ['number', 'Number in the series'], ['year', 'Year']];
/** Only the details that would change, old and new. */
function changes(s: Suggestion) {
  const t = s.titles[0];
  if (!s.meta || !t) return [];
  const old: Record<string, string> = { title: t.title, authors: t.author, series: t.series, number: t.number, year: t.year };
  const now: Record<string, string> = { title: s.meta.title, authors: s.meta.authors.join(', '), series: s.meta.series, number: s.meta.number, year: s.meta.year };
  return labels.filter(([k]) => old[k] !== now[k]).map(([k, label]) => ({ label, from: old[k], to: now[k] }));
}

function Suggested(p: { s: Suggestion; label: string; dismiss: () => void }) {
  const t = () => p.s.titles[0];
  const app = () => state()?.connections.find((c) => c.name === t()?.library)?.type ?? '';
  const [sure, setSure] = createSignal(false);
  const how = () => p.s.how.filter((h, n) => p.s.how.findIndex((x) => x.library === h.library && x.text === h.text) === n);
  const final = () => p.s.kind === 'remove' && p.s.how.some((h) => h.final);
  const start = () => { if (final() && !sure()) return void setSure(true); setSure(false); void act(() => api('POST', `/api/assist/${p.s.id}`, {})); };
  const where = (x: Titled) => `${x.library}, ${plural(x.files, 'file')}`;
  return (
    <li class="sugg">
      <Cover src={p.s.meta?.cover || t()?.cover || ''} media={t()?.media ?? 'book'} />
      <div class="sugg-what">
        <div><b class="wrap">{p.s.titles.length > 1 && p.s.kind === 'advise' ? p.s.titles.map((x) => x.title).join(', ') : (t()?.title ?? p.s.name)}</b><p class="sub wrap">{[t() && mediaName[t().media], t()?.author, [...new Set(p.s.titles.map((x) => x.library))].join(', ')].filter(Boolean).join(' · ')}</p></div>
        <Show when={p.s.kind === 'correct' && t()?.path}><p class="sub wrap">{t().path}</p></Show>
        <Show when={p.s.why}><p class="wrap">{p.s.why}</p></Show>
        <Show when={p.s.kind === 'correct'}>
          <dl class="diff"><For each={changes(p.s)}>{(c) => <><dt>{c.label}</dt><dd class="wrap"><Show when={c.from}><del><span class="sr">Was </span>{c.from}</del> </Show><ins><span class="sr">Becomes </span>{c.to || 'Empty'}</ins></dd></>}</For></dl>
          <p class="sub">{p.s.guess ? 'No lookup knows this series, so check it yourself.' : p.s.checked ? `${p.s.checked} says so.` : 'No lookup confirms this, so check it yourself.'}</p>
          <Show when={t()?.unseen}><p class="sub">{t().library} hasn’t scanned these files yet. Porterr has it do that first.</p></Show>
        </Show>
        <Show when={p.s.kind === 'remove'}>
          <dl class="diff">
            <For each={p.s.titles}>{(x) => <><dt>Goes</dt><dd class="wrap">{x.path ?? x.title}<span class="sub"> {where(x)}</span></dd></>}</For>
            <Show when={p.s.keep}>{(k) => <><dt>Stays</dt><dd class="wrap">{k().path ?? k().title}<span class="sub"> {where(k())}</span></dd></>}</Show>
          </dl>
        </Show>
        <Show when={p.s.kind === 'arrange'}>
          <dl class="diff"><For each={p.s.files.slice(0, 1)}>{([from, to]) => <><dt>Now</dt><dd class="wrap"><del>{from}</del></dd><dt>Then</dt><dd class="wrap"><ins>{to}</ins></dd></>}</For></dl>
          <Show when={p.s.files.length > 1}><details><summary>{plural(p.s.files.length - 1, 'more file')}</summary><ul class="files"><For each={p.s.files.slice(1)}>{([from, to]) => <li class="wrap">{from.split('/').pop()} <span class="muted">to</span> {to}</li>}</For></ul></details></Show>
          <p class="sub">Can be undone for 30 days.<Show when={['stump', 'kavita'].includes(app())}> {t()?.library} may take moved files for new ones and forget how far you read.</Show></p>
        </Show>
        <Show when={p.s.to}><p class="sub wrap">To {p.s.to!.library}{p.s.paths[0] ? `: ${p.s.paths[0]}` : ''}{p.s.paths.length > 1 ? ` and ${p.s.paths.length - 1} more` : ''}</p></Show>
        <For each={how()}>{(h) => <p class="sub wrap"><Show when={h.by_hand} fallback={<>{how().length > 1 && !h.text.includes(h.library) ? `${h.library}: ` : ''}{h.text}.</>}><b>For you to do:</b> {h.text}</Show></p>}</For>
        <Show when={p.s.state === 'failed' && p.s.result}><p class="bad wrap" role="alert">{p.s.result}</p></Show>
        <div class="row">
          <Show when={p.label}><button class="btn" disabled={p.s.state === 'doing'} classList={{ bad: sure() }} onClick={start}>{p.s.state === 'doing' ? 'Working on it' : sure() ? 'Really delete for good?' : p.label}<span class="sr">: {t()?.title}</span></button></Show>
          <Show when={p.s.state !== 'doing'}><button class="btn" classList={{ 'btn-quiet': !!p.label }} onClick={p.dismiss}>{p.s.kind === 'advise' ? 'Got it' : 'Dismiss'}<span class="sr">: {t()?.title}</span></button></Show>
        </div>
      </div>
    </li>
  );
}
