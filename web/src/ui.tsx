import { For, type JSX, Match, Show, Switch, createEffect, createSignal, onCleanup } from 'solid-js';
import { A } from '@solidjs/router';
import Alert from 'lucide-solid/icons/circle-exclamation-point';
import Book from 'lucide-solid/icons/book';
import Headphones from 'lucide-solid/icons/headphones';
import Cross from 'lucide-solid/icons/x';
import Panels from 'lucide-solid/icons/panels-top-left';
import { type Delivery, type Item, type Media, mediaName, percent, status } from './api';

export const MediaIcon = (p: { media: Media; label?: boolean }) => (
  <Switch>
    <Match when={p.media === 'audiobook'}><Headphones class="i" aria-hidden="true" /></Match>
    <Match when={p.media === 'book'}><Book class="i" aria-hidden="true" /></Match>
    <Match when={p.media === 'comic'}><Panels class="i" aria-hidden="true" /></Match>
  </Switch>
);

const words: Record<Delivery['state'], string> = { waiting: 'waiting', asking: 'asks you', copying: 'copying', done: 'there', failed: 'failed' };
export function Stubs(p: { deliveries: Delivery[] }) {
  return (
    <ul class="stubs" aria-label="Libraries">
      <For each={p.deliveries}>{(d) => (
        <li class="stub" data-s={d.state} style={{ '--p': `${d.progress * 100}%` }} title={`${d.name}: ${words[d.state]}`}>
          <span aria-hidden="true">{d.label}</span><span class="sr">{d.name}: </span><small>{d.state === 'copying' ? percent(d.progress) : words[d.state]}</small>
        </li>
      )}</For>
    </ul>
  );
}

export function Tag(p: { item: Item }) {
  const bad = () => p.item.state === 'failed' || p.item.state === 'gone' || (!!p.item.error && p.item.state !== 'done');
  return (
    <li class="tag">
      <div class="tag-kind"><MediaIcon media={p.item.media} /><span class="sr">{mediaName[p.item.media]}</span></div>
      <div class="tag-what">
        <A class="tag-title clip" href={`/items/${p.item.id}`}>{p.item.title}</A>
        <p classList={{ sub: true, clip: true, bad: bad() }}>{!bad() && p.item.author ? `${p.item.author} · ` : ''}{!bad() && p.item.from_name ? `${p.item.moves && p.item.state === 'done' ? 'Moved from' : 'From'} ${p.item.from_name} · ` : ''}{status(p.item)}</p>
        <Show when={p.item.state === 'downloading'}><div class="bar"><div style={{ width: `${p.item.progress * 100}%` }} /></div></Show>
      </div>
      <Stubs deliveries={p.item.deliveries} />
    </li>
  );
}

/** A cover, or the icon of its type when there is none. */
export function Cover(p: { src: string; media: Media }) {
  const [broken, setBroken] = createSignal('');
  return (
    <span class="cover" data-m={p.media}>
      <Show when={p.src && broken() !== p.src} fallback={<MediaIcon media={p.media} />}>
        <img src={p.src} alt="" loading="lazy" onError={() => setBroken(p.src)} />
      </Show>
    </span>
  );
}

export function Note(p: { bad?: boolean; children: JSX.Element }) {
  return <div classList={{ note: true, 'note-bad': p.bad }} role={p.bad ? 'alert' : undefined}><Alert class="i" aria-hidden="true" /><div>{p.children}</div></div>;
}

export function Dialog(p: { open: boolean; onClose: () => void; title: string; lead?: JSX.Element; children?: JSX.Element; actions: JSX.Element; onSubmit?: () => void }) {
  let el!: HTMLDialogElement;
  createEffect(() => {
    if (p.open && !el.open) {
      el.showModal(); el.querySelector<HTMLElement>('[autofocus]')?.focus();
      // While there is nothing to fill in yet, Enter must not press “Delete”.
      if (document.activeElement?.closest('.sheet-foot')) el.querySelector('h2')?.focus();
    } else if (!p.open && el.open) el.close();
  });
  onCleanup(() => el.open && el.close());
  // A press that starts inside and ends outside, as when selecting text, must not close it.
  let outside = false;
  return (
    <dialog ref={el} class="sheet" aria-label={p.title} onClose={() => p.open && p.onClose()} onPointerDown={(e) => { outside = e.target === el; }} onClick={(e) => e.target === el && outside && p.onClose()}>
      <Show when={p.open}>
        <form onSubmit={(e) => { e.preventDefault(); p.onSubmit?.(); }}>
          <div class="sheet-head"><h2 tabindex="-1">{p.title}</h2><Show when={p.lead}><p class="muted">{p.lead}</p></Show></div>
          <Show when={p.children}><div class="sheet-body">{p.children}</div></Show>
          <div class="sheet-foot">{p.actions}</div>
          {/* Last, so that a dialog opens with its first field in focus. */}
          <button type="button" class="sheet-x" aria-label="Close" title="Close" onClick={p.onClose}><Cross class="i" aria-hidden="true" /></button>
        </form>
      </Show>
    </dialog>
  );
}

/** A choice of a few, as buttons in a row. */
export function Seg<T extends string>(p: { label: string; value: T | null; options: { value: T; label: string }[]; onChange: (v: T) => void }) {
  return (
    <div class="seg" role="group" aria-label={p.label}>
      <For each={p.options}>{(o) => <button type="button" aria-pressed={p.value === o.value} onClick={() => p.onChange(o.value)}>{o.label}</button>}</For>
    </div>
  );
}

export const Skeleton = () => (
  <div aria-busy="true" aria-label="Loading"><For each={[0, 1, 2]}>{() => <div class="tag skel" />}</For></div>
);
export const Logo = () => <A class="logo" href="/"><svg viewBox="0 0 24 14" aria-hidden="true"><path d="M.6 7 4.600 1.500A1.500 1.500 0 0 1 5.800.9H16.500v12.200H5.800a1.500 1.500 0 0 1-1.200-.6z" fill="currentColor" /><path d="M18 .9h4.300a1.200 1.200 0 0 1 1.200 1.200v9.800a1.200 1.200 0 0 1-1.200 1.200H18z" fill="var(--accent)" /><circle cx="6" cy="7" r="1.500" fill="var(--bg)" /></svg>porterr</A>;
