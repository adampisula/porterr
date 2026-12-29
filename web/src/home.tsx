import { For, Show, createEffect, createMemo, createResource, createSignal, on } from 'solid-js';
import { A } from '@solidjs/router';
import { type Delivery, type Item, type Work, act, api, bytes, hours, plural } from './api';
import { Note } from './ui';

type Home = { id: string; title: string; author: string; language: string; seconds: number | null; taken: boolean; score: number; why: string };
type Part = { path: string; size: number; seconds: number | null; on: boolean; note: string };
type Recording = { parts: Part[]; doubts: string[]; rest: number };
type Answer = { homes: Home[]; recording: Recording | null };

const plain = (s: string) => s.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase();
const likely = (h: Home) => h.why !== 'Weak match';
const language = (code: string) => { try { return new Intl.DisplayNames(undefined, { type: 'language' }).of(code) ?? code; } catch { return code; } };

/** Asks which e-book a recording belongs to, and which files make up that recording. Nothing is sent before that. */
export function HomeQuestion(p: { item: Item; delivery: Delivery; work: Work; left: number }) {
  const app = () => p.delivery.name;
  const title = () => p.work.meta?.title ?? p.work.name;
  const [data, { refetch }] = createResource(() => api<Answer>('GET', `/api/deliveries/${p.delivery.id}/homes/${p.work.id}`));
  const [pick, setPick] = createSignal<string | null>(null);
  const [off, setOff] = createSignal<ReadonlySet<string>>(new Set());
  const [q, setQ] = createSignal('');
  const [busy, setBusy] = createSignal(false);
  const [listed, setListed] = createSignal(false);
  createEffect(on(data, (d) => {
    if (!d || listed()) return;
    setListed(true);
    setOff(new Set(d.recording?.parts.filter((x) => !x.on).map((x) => x.path)));
    const best = d.homes[0];
    // Only what is likely right is chosen for you.
    if (best && best.score >= 0.75 && !(d.homes[1]?.score > best.score - 0.05)) setPick(best.id);
  }));
  const homes = () => (data.error ? [] : data.latest?.homes ?? []);
  const chosen = () => homes().find((h) => h.id === pick());
  const shown = createMemo(() => {
    const words = plain(q()).split(/\s+/).filter(Boolean);
    const found = words.length ? homes().filter((h) => words.every((w) => plain(`${h.title} ${h.author}`).includes(w))).slice(0, 12) : homes().filter(likely).slice(0, 4);
    const mine = chosen();
    return mine && !found.includes(mine) ? [mine, ...found] : found;
  });
  const parts = () => data.latest?.recording?.parts ?? [];
  const going = createMemo(() => parts().filter((x) => !off().has(x.path)));
  const seconds = () => going().reduce((n, x) => n + (x.seconds ?? 0), 0);
  /** Reading aloud takes about as long as the text is, so a big difference means something is wrong. */
  const odd = () => {
    const h = chosen();
    if (!h?.seconds || !seconds() || going().some((x) => !x.seconds)) return '';
    const r = seconds() / h.seconds;
    if (r > 0.55 && r < 1.8) return '';
    return `This recording is ${hours(seconds())} long, but reading “${h.title}” aloud takes about ${hours(h.seconds)}. ${r < 1 ? 'It may be abridged, or parts are missing.' : 'It may hold more than this one book.'}`;
  };
  const doubts = () => [...(data.latest?.recording?.doubts ?? []), odd()].filter(Boolean);
  const answer = async (home: string | null) => {
    setBusy(true);
    await act(() => api('PUT', `/api/deliveries/${p.delivery.id}/homes/${p.work.id}`, { home, files: home ? going().map((x) => x.path) : [] }));
    setBusy(false);
  };
  const flip = (path: string, send: boolean) => setOff((old) => { const s = new Set(old); if (send) s.delete(path); else s.add(path); return s; });
  const folder = createMemo(() => { const all = parts().map((x) => x.path.split('/').slice(0, -1)); let n = 0; while (all.length && all.every((a) => a.length > n && a[n] === all[0][n])) n++; return n; });
  return (
    <section class="ask" aria-label={`Which e-book does ${title()} belong to?`}>
      <h3>Which e-book does “{title()}” belong to?</h3>
      <p class="muted">{app()} adds a recording to the e-book it was read from.{p.left > 1 ? ` ${p.left} questions left for ${p.item.name}.` : ''}</p>
      <Show when={!data.error} fallback={<><p class="bad gap" role="alert">{(data.error as Error)?.message}</p><div class="row gap"><button class="btn btn-need" onClick={() => refetch()}>Try again</button><button class="btn btn-quiet" disabled={busy()} onClick={() => answer(null)}>Leave it out</button></div></>}>
        <Show when={data.latest} fallback={<p class="muted gap" aria-busy="true">Looking at the e-books in {app()}</p>}>
          <fieldset class="opts">
            <legend class="sr">E-books in {app()}</legend>
            <For each={shown()}>{(h) => (
              <label class="opt">
                <input type="radio" name={`home-${p.delivery.id}-${p.work.id}`} checked={pick() === h.id} onChange={() => setPick(h.id)} />
                <span class="opt-what"><b>{h.title}</b><span class="sub">{[h.author, h.language && language(h.language)].filter(Boolean).join(', ')}</span></span>
                <span class="opt-why sub">{h.why}<Show when={h.taken}><br />Has a recording already</Show></span>
              </label>
            )}</For>
            <Show when={!shown().length}><p class="muted none">{q().trim() ? 'No e-book matches that.' : homes().length ? `No e-book in ${app()} looks like this one. Search for it, or add it to ${app()} first.` : `${app()} has no e-books yet. Add this one there first, then check again.`}</p></Show>
          </fieldset>
          <div class="row finder">
            <Show when={homes().length > 4 || (homes().length && !homes().every(likely))}><input class="input" type="search" aria-label={`Search all e-books in ${app()}`} placeholder={`Search all ${homes().length} e-books`} value={q()} onInput={(e) => setQ(e.currentTarget.value)} /></Show>
            <button class="btn" disabled={data.loading} onClick={() => refetch()}>{data.loading ? 'Checking' : 'Check again'}</button>
          </div>
          <Show when={doubts().length}><div class="gap"><Note><b>Check the files before you send them.</b><ul class="doubts"><For each={doubts()}>{(d) => <li class="wrap">{d}</li>}</For></ul></Note></div></Show>
          <details class="parts" open={!!data.latest?.recording?.doubts.length}>
            <summary>{plural(going().length, 'audio file')}{seconds() ? `, ${hours(seconds())}` : ''}, in the order they play</summary>
            <ol>
              <For each={parts()}>{(x) => (
                <li><label class="check"><input type="checkbox" checked={!off().has(x.path)} onChange={(e) => flip(x.path, e.currentTarget.checked)} />
                  <span class="wrap">{x.path.split('/').slice(folder()).join(' / ')}<Show when={x.note}><span class="sub"> {x.note}</span></Show></span>
                  <span class="sub end">{x.seconds ? hours(x.seconds) : bytes(x.size)}</span></label></li>
              )}</For>
            </ol>
            <Show when={data.latest?.recording?.rest}><p class="sub">{plural(data.latest!.recording!.rest, 'other file')}, such as covers and notes, {data.latest!.recording!.rest === 1 ? 'stays' : 'stay'} behind.</p></Show>
          </details>
          <div class="row gap">
            <button class="btn btn-need" disabled={busy() || !chosen() || !going().length} onClick={() => answer(pick())}><span class="clip">{chosen() ? `Add ${plural(going().length, 'file')} to ${chosen()!.title}` : 'Choose an e-book'}</span></button>
            <button class="btn btn-quiet" disabled={busy()} onClick={() => answer(null)}>Leave it out</button>
            <A class="btn btn-quiet end" href={`/items/${p.item.id}`}>Details</A>
          </div>
        </Show>
      </Show>
    </section>
  );
}
