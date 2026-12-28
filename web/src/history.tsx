import { For, Show, createEffect, createSignal, on } from 'solid-js';
import { type Item, api, beat, toast } from './api';
import { Skeleton, Tag } from './ui';

export function HistoryPage() {
  const [q, setQ] = createSignal('');
  const [list, setList] = createSignal<Item[] | null>(null);
  const [more, setMore] = createSignal(false);
  let turn = 0;
  const load = async (skip: number) => {
    const mine = ++turn;
    try {
      const r = await api<{ items: Item[]; more: boolean }>('GET', `/api/history?skip=${skip}&q=${encodeURIComponent(q())}`);
      if (mine !== turn) return;
      setList(skip ? [...(list() ?? []), ...r.items] : r.items);
      setMore(r.more);
    } catch (e) { toast((e as Error).message, true); }
  };
  let timer: number | undefined;
  createEffect(on(q, () => { clearTimeout(timer); timer = window.setTimeout(() => void load(0), list() ? 200 : 0); }));
  // Only refresh the first page, or a long list would jump back to its start.
  createEffect(on(beat, () => { if ((list()?.length ?? 0) <= 40) void load(0); }, { defer: true }));
  return (
    <>
      <h1>History</h1>
      <input class="input" type="search" aria-label="Search the history" placeholder="Search by title, author or torrent" value={q()} onInput={(e) => setQ(e.currentTarget.value)} />
      <Show when={list()} fallback={<Skeleton />}>
        <ul class="tags gap"><For each={list()} fallback={<li class="muted">{q() ? 'Nothing matches that.' : 'Everything you add shows up here.'}</li>}>{(i) => <Tag item={i} />}</For></ul>
        <Show when={more()}><button class="btn" onClick={() => load(list()!.length)}>Show more</button></Show>
      </Show>
    </>
  );
}
