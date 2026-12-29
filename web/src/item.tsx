import { For, Show, createEffect, createResource, createSignal, on } from 'solid-js';
import { useNavigate, useParams } from '@solidjs/router';
import { type Item, type Meta, type Work, act, ago, api, beat, bytes, mediaName, needsAnswer, percent, plural, state, status, toast } from './api';
import { Ask, Chooser, Where } from './queue';
import { Cover, Dialog, Note, Skeleton } from './ui';

export function ItemPage() {
  const at = useParams<{ id: string }>();
  const go = useNavigate();
  const [item, { refetch }] = createResource(() => at.id, (id) => api<Item>('GET', `/api/items/${id}`));
  createEffect(on(beat, () => void refetch(), { defer: true }));
  const [removing, setRemoving] = createSignal(false);
  const [editing, setEditing] = createSignal<Work | 'preset' | null>(null);
  const [choice, setChoice] = createSignal<Meta | null>(null);

  const others = (i: Item) => i.moves ? [] : state()?.connections.filter((c) => c.kind === 'library' && c.enabled && c.id !== i.from_library && c.media.includes(i.media) && !i.deliveries.some((d) => d.library_id === c.id)) ?? [];
  const retry = (i: Item, replace?: number) => act(() => api('POST', `/api/items/${i.id}/retry`, { replace }));
  const save = async () => {
    const e = editing()!, i = item.latest!;
    if (e === 'preset') await act(() => api('PUT', `/api/items/${i.id}/preset`, { meta: choice() }));
    else {
      const r = await act(() => api<{ left: string[] }>('PUT', `/api/works/${e.id}`, { meta: choice() }));
      if (r?.left.length) toast('Delivering again under the new name. The earlier copies stay where they are, so remove them yourself.');
    }
    setEditing(null);
  };
  return (
    <Show when={item.latest} fallback={<Show when={item.error} fallback={<Skeleton />}><section class="empty"><h1>Not here</h1><p class="muted">{(item.error as Error).message}</p><a class="btn" href="/">Back to the queue</a></section></Show>}>
      {(i) => (
        <>
          <div class="item-head">
            <Cover src={i().cover} media={i().media} />
            <div>
              <h1 class="wrap">{i().title}</h1>
              <p class="muted">{i().author || mediaName[i().media]}</p>
              <p classList={{ bad: i().state === 'failed' || i().state === 'gone' }}>{i().state === 'done' ? `Delivered ${status(i())}` : status(i())}</p>
              <Show when={i().from_name}><p class="muted">{i().moves ? 'Moved' : 'Copied'} from {i().from_name}</p></Show>
            </div>
          </div>
          <Show when={i().state === 'done' && i().error}><Note>{i().error}</Note></Show>
          <Show when={needsAnswer(i())}><Ask item={i()} /></Show>
          <Show when={(i().state === 'failed' || i().state === 'gone') && !i().running}>
            <p class="row"><button class="btn btn-need" onClick={() => retry(i())}>Try again</button></p>
          </Show>

          <section>
            <h2>Libraries</h2>
            <ul class="panel list">
              <For each={i().deliveries}>{(d) => (
                <li>
                  <div class="line"><b>{d.name}</b><span classList={{ end: true, sub: true, bad: d.state === 'failed', good: d.state === 'done' }}>{d.state === 'done' ? `There, ${ago(d.done_at)}` : d.state === 'copying' ? `Copying, ${percent(d.progress)}` : d.state === 'failed' ? 'Failed' : d.state === 'asking' ? 'Needs an answer' : 'Waiting'}</span></div>
                  <Show when={d.error}><p class={d.state === 'failed' ? 'bad wrap' : 'muted wrap'}>{d.error}</p></Show>
                  <Show when={d.conflict && !i().running}><button class="btn" onClick={() => retry(i(), d.id)}>Replace that file</button></Show>
                  <Paths paths={Object.values(d.paths).flat()} />
                </li>
              )}</For>
            </ul>
            <Show when={others(i()).length && ['done', 'failed', 'downloading'].includes(i().state)}>
              <p class="row"><For each={others(i())}>{(c) => <button class="btn" onClick={() => act(() => api('POST', `/api/items/${i().id}/deliveries`, { library_id: c.id }))}>Deliver to {c.name} too</button>}</For></p>
            </Show>
          </section>

          <Show when={i().works.length} fallback={
            <Show when={i().state === 'downloading'}>
              <section><h2>What it is</h2><div class="panel pad line"><p class="muted">{i().preset ? <>You said it is <b>{i().preset!.title}</b>.</> : 'Porterr works this out once the download is complete.'}</p><button class="btn end" onClick={() => { setChoice(i().preset); setEditing('preset'); }}>{i().preset ? 'Change' : 'Say what it is'}</button></div></section>
            </Show>}>
            <section>
              <h2>{i().works.length > 1 ? `${i().works.length} ${i().media === 'comic' ? 'series' : `${i().media}s`}` : 'What it is'}</h2>
              <ul class="panel list">
                <For each={i().works}>{(w) => (
                  <li>
                    <div class="line">
                      <div><b class="wrap">{w.meta?.title ?? w.name}</b><p class="sub">{w.state === 'asking' ? 'Needs an answer' : w.state === 'skipped' ? 'Left out' : [w.meta!.authors.join(', '), w.meta!.series && `${w.meta!.series} ${w.meta!.number}`.trim(), w.meta!.year].filter(Boolean).join(' · ')}</p></div>
                      <Show when={w.state !== 'asking' && !(i().moves && i().state === 'done') && ['done', 'failed', 'review'].includes(i().state) && !i().running}><button class="btn end" onClick={() => { setChoice(w.meta); setEditing(w); }}>Correct<span class="sr"> {w.meta?.title ?? w.name}</span></button></Show>
                    </div>
                    <details><summary>{plural(w.files.length, 'file')}, {bytes(w.files.reduce((n, f) => n + f.size, 0))}</summary><ul class="files"><For each={w.files}>{(f) => <li class="wrap">{f.path}</li>}</For></ul></details>
                  </li>
                )}</For>
              </ul>
            </section>
          </Show>

          <section class="foot">
            <p class="sub wrap">{mediaName[i().media]} “{i().name}”, {i().size ? bytes(i().size) : 'size unknown'}. Added {ago(i().created_at)} by {i().added_by}.</p>
            <button class="btn btn-quiet bad" disabled={i().running} onClick={() => setRemoving(true)}>Remove from Porterr</button>
          </section>

          <Dialog open={removing()} onClose={() => setRemoving(false)} title="Remove from Porterr?" lead={i().from_name ? 'Only Porterr forgets it. No files are changed.' : 'Only Porterr forgets it. The torrent keeps seeding, and files that were delivered stay in your libraries.'}
            onSubmit={async () => { setRemoving(false); if (await act(() => api('DELETE', `/api/items/${i().id}`))) go('/'); }}
            actions={<><button type="button" class="btn" onClick={() => setRemoving(false)}>Cancel</button><button class="btn btn-main">Remove</button></>} />
          <Dialog open={!!editing()} onClose={() => setEditing(null)} title={editing() === 'preset' ? `Which ${i().media} is this?` : 'Correct the details'} onSubmit={save}
            actions={<><button type="button" class="btn" onClick={() => setEditing(null)}>Cancel</button><button class="btn btn-main" disabled={!choice()?.title.trim()}>{editing() === 'preset' ? 'Save' : 'Deliver again'}</button></>}>
            <Show when={editing()} keyed>{(e) => e === 'preset'
              ? <Chooser work={{ id: 0, name: i().name, candidates: [] }} media={i().media} start={i().preset} onChange={setChoice} />
              : <>
                  <Show when={i().deliveries.some((d) => d.paths[e.id])}><Note>Porterr delivers it again under the new name. The copies that are there now stay, so remove them yourself.</Note></Show>
                  <Chooser work={e} media={i().media} start={e.meta} onChange={setChoice} /><Where work={e} meta={choice()} />
                </>}
            </Show>
          </Dialog>
        </>
      )}
    </Show>
  );
}

const Paths = (p: { paths: string[] }) => (
  <Show when={p.paths.length}>
    <Show when={p.paths.length > 3} fallback={<ul class="files"><For each={p.paths}>{(x) => <li class="wrap">{x}</li>}</For></ul>}>
      <details><summary>{plural(p.paths.length, 'file')}</summary><ul class="files"><For each={p.paths}>{(x) => <li class="wrap">{x}</li>}</For></ul></details>
    </Show>
  </Show>
);
