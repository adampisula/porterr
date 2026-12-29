import '@fontsource/barlow/400.css';
import '@fontsource/barlow/500.css';
import '@fontsource/barlow/600.css';
import '@fontsource/barlow-condensed/600.css';
import '@fontsource/barlow-condensed/700.css';
import './app.css';
import { For, Match, type ParentProps, Show, Switch, createEffect, createSignal } from 'solid-js';
import { render } from 'solid-js/web';
import { A, Route, Router, useLocation } from '@solidjs/router';
import Clock from 'lucide-solid/icons/clock-3';
import Books from 'lucide-solid/icons/library';
import Inbox from 'lucide-solid/icons/inbox';
import Plug from 'lucide-solid/icons/plug';
import Plus from 'lucide-solid/icons/plus';
import Sliders from 'lucide-solid/icons/sliders-horizontal';
import { AddTorrents, openAdd } from './add';
import { admin, api, loadMe, me, needsAnswer, offline, state, toasts } from './api';
import { CleanupPage } from './cleanup';
import { ConnectionsPage } from './connections';
import { HistoryPage } from './history';
import { ItemPage } from './item';
import { LibraryPage } from './library';
import { QueuePage } from './queue';
import { SettingsPage } from './settings';
import { Logo, Note } from './ui';

const tabs = [
  { href: '/', label: 'Queue', icon: Inbox, match: /^\/($|items)/, admin: false },
  { href: '/library', label: 'Library', icon: Books, match: /^\/library/, admin: false },
  { href: '/history', label: 'History', icon: Clock, match: /^\/history/, admin: false },
  { href: '/connections', label: 'Connections', icon: Plug, match: /^\/connections/, admin: true },
  { href: '/settings', label: 'Settings', icon: Sliders, match: /^\/settings/, admin: false },
];

function Shell(p: ParentProps) {
  return (
    <Switch fallback={<main class="gate"><Show when={offline()}><Note bad>{offline()}</Note></Show></main>}>
      <Match when={me()?.user}><Inside>{p.children}</Inside></Match>
      <Match when={me()}><Gate /></Match>
    </Switch>
  );
}

function Inside(p: ParentProps) {
  const at = useLocation();
  const need = () => state()?.items.filter((i) => needsAnswer(i) || i.state === 'failed' || i.state === 'gone').length ?? 0;
  createEffect(() => { document.title = need() ? `(${need()}) Porterr` : 'Porterr'; });
  const Links = () => (
    <For each={tabs.filter((t) => !t.admin || admin())}>{(t) => (
      <A href={t.href} aria-current={t.match.test(at.pathname) ? 'page' : undefined}><t.icon class="i" aria-hidden="true" /><span>{t.label}</span><Show when={t.href === '/' && need()}><span class="count">{need()}<span class="sr"> waiting for you</span></span></Show></A>
    )}</For>
  );
  return (
    <>
      <header class="top"><div><Logo /><nav aria-label="Main" class="nav-top"><Links /></nav><button class="btn btn-main end" onClick={() => openAdd()}><Plus class="i" aria-hidden="true" />Add</button></div></header>
      <main class="page"><Show when={offline()}><Note bad>{offline()}</Note></Show>{p.children}</main>
      <nav aria-label="Main" class="nav-bottom"><Links /></nav>
      <AddTorrents />
      <div class="toasts" role="status"><For each={toasts()}>{(t) => <div class="toast" data-bad={t.bad}>{t.text}</div>}</For></div>
    </>
  );
}

function Gate() {
  const first = () => !!me()?.setup;
  const [name, setName] = createSignal('');
  const [password, setPassword] = createSignal('');
  const [error, setError] = createSignal('');
  const [busy, setBusy] = createSignal(false);
  const submit = async (e: Event) => {
    e.preventDefault(); setBusy(true); setError('');
    try { await api('POST', first() ? '/api/setup' : '/api/login', { name: name(), password: password() }); await loadMe(); } catch (e) { setError((e as Error).message); }
    setBusy(false);
  };
  return (
    <main class="gate">
      <form class="gate-tag" onSubmit={submit}>
        <div class="gate-main">
          <Logo />
          <h1>{first() ? 'Create your account' : 'Sign in'}</h1>
          <Show when={first()}><p class="muted">It is the first one, so it can change everything. You can add more people later.</p></Show>
          <label class="field"><span>Name</span><input class="input" name="username" autocomplete="username" autocapitalize="off" required autofocus value={name()} onInput={(e) => setName(e.currentTarget.value)} /></label>
          <label class="field"><span>Password</span><input class="input" type="password" name="password" autocomplete={first() ? 'new-password' : 'current-password'} minlength={first() ? 8 : undefined} required value={password()} onInput={(e) => setPassword(e.currentTarget.value)} /><Show when={first()}><small>At least 8 characters</small></Show></label>
          <Show when={error()}><p class="bad" role="alert">{error()}</p></Show>
        </div>
        <button class="gate-stub" disabled={busy()}>{first() ? 'Create account' : 'Sign in'}</button>
      </form>
    </main>
  );
}

void loadMe();
render(() => (
  <Router root={Shell}>
    <Route path="/" component={QueuePage} />
    <Route path="/items/:id" component={ItemPage} />
    <Route path="/library" component={LibraryPage} />
    <Route path="/library/cleanup" component={CleanupPage} />
    <Route path="/history" component={HistoryPage} />
    <Route path="/connections" component={ConnectionsPage} />
    <Route path="/settings" component={SettingsPage} />
    <Route path="*" component={() => <section class="empty"><h1>Nothing here</h1><A class="btn" href="/">Go to the queue</A></section>} />
  </Router>
), document.getElementById('root')!);
