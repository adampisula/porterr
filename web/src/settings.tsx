import { For, Show, createResource, createSignal } from 'solid-js';
import { type Theme, act, admin, ago, api, loadMe, me, setTheme, theme, toast } from './api';
import { Dialog, Seg } from './ui';

type Token = { id: number; name: string; created_at: number; used_at: number | null };
type User = { id: number; name: string; admin: boolean; created_at: number };

export function SettingsPage() {
  const [tokens, tokensAgain] = createResource(() => api<Token[]>('GET', '/api/tokens'));
  const [users, usersAgain] = createResource(admin, () => api<User[]>('GET', '/api/users'));
  const [open, setOpen] = createSignal<'token' | 'user' | 'password' | { reset: User } | { drop: User } | { revoke: Token } | null>(null);
  const [f, setF] = createSignal({ name: '', password: '', old: '', admin: false });
  const [secret, setSecret] = createSignal('');
  const [error, setError] = createSignal('');
  const show = (what: NonNullable<ReturnType<typeof open>>) => { setF({ name: '', password: '', old: '', admin: false }); setSecret(''); setError(''); setOpen(() => what); };
  const close = () => setOpen(null);
  const is = <K extends string>(k: K) => { const o = open(); return o && typeof o === 'object' && k in o ? (o as unknown as Record<K, User & Token>)[k] : null; };
  const run = async (fn: () => Promise<unknown>, done?: string) => {
    setError('');
    try { await fn(); close(); if (done) toast(done); void tokensAgain.refetch(); if (admin()) void usersAgain.refetch(); } catch (e) { setError((e as Error).message); }
  };
  const copy = async () => { try { await navigator.clipboard.writeText(secret()); toast('Copied'); } catch { toast('Copying needs HTTPS. Select the token and copy it yourself.', true); } };
  const Name = (p: { label: string; hint?: string }) => <label class="field"><span>{p.label}</span><input class="input" autofocus required autocomplete="off" placeholder={p.hint} value={f().name} onInput={(e) => setF({ ...f(), name: e.currentTarget.value })} /></label>;
  const Password = (p: { label: string }) => <label class="field"><span>{p.label}</span><input class="input" type="password" required minlength="8" autocomplete="new-password" value={f().password} onInput={(e) => setF({ ...f(), password: e.currentTarget.value })} /><small>At least 8 characters</small></label>;
  const Problem = () => <Show when={error()}><p class="bad" role="alert">{error()}</p></Show>;
  return (
    <>
      <h1>Settings</h1>
      <section>
        <h2>Appearance</h2>
        <Seg<Theme> label="Theme" value={theme()} options={[{ value: 'system', label: 'System' }, { value: 'light', label: 'Light' }, { value: 'dark', label: 'Dark' }]} onChange={setTheme} />
      </section>
      <section>
        <h2>Your account</h2>
        <div class="panel pad line wrap-line"><div><b>{me()?.user?.name}</b><p class="sub">{admin() ? 'Admin' : 'Member'}</p></div><div class="row end"><button class="btn" onClick={() => show('password')}>Change password</button><button class="btn" onClick={async () => { await act(() => api('POST', '/api/logout')); await loadMe(); }}>Sign out</button></div></div>
      </section>
      <section>
        <div class="line"><h2>Tokens for tools</h2><button class="link end" onClick={() => show('token')}>Create a token</button></div>
        <p class="muted lead">A script or app sends a token instead of a password. It can add torrents and answer questions as you, but can’t change connections or users.</p>
        <ul class="panel list"><For each={tokens.latest} fallback={<li class="muted">No tokens yet.</li>}>{(t) => <li class="line"><div><b>{t.name}</b><p class="sub">Created {ago(t.created_at)}, {t.used_at ? `used ${ago(t.used_at)}` : 'never used'}</p></div><button class="btn btn-quiet bad end" onClick={() => show({ revoke: t })}>Revoke<span class="sr"> {t.name}</span></button></li>}</For></ul>
      </section>
      <Show when={admin()}>
        <section>
          <div class="line"><h2>Users</h2><button class="link end" onClick={() => show('user')}>Add a user</button></div>
          <p class="muted lead">Members add torrents, answer questions and copy between libraries. Admins also move things, and change connections and users.</p>
          <ul class="panel list"><For each={users.latest}>{(u) => (
            <li class="line wrap-line"><div><b>{u.name}</b><p class="sub">{u.admin ? 'Admin' : 'Member'}</p></div>
              <Show when={u.id !== me()?.user?.id} fallback={<span class="end sub">You</span>}>
                <div class="row end">
                  <button class="btn btn-quiet" onClick={() => run(() => api('PUT', `/api/users/${u.id}`, { admin: !u.admin }), `${u.name} is now ${u.admin ? 'a member' : 'an admin'}`)}>{u.admin ? 'Make member' : 'Make admin'}</button>
                  <button class="btn btn-quiet" onClick={() => show({ reset: u })}>New password</button>
                  <button class="btn btn-quiet bad" onClick={() => show({ drop: u })}>Remove</button>
                </div>
              </Show></li>
          )}</For></ul>
        </section>
      </Show>
      <p class="sub foot">Porterr {me()?.version}</p>

      <Dialog open={open() === 'token'} onClose={close} title={secret() ? 'Your new token' : 'Create a token'} lead={secret() ? 'Copy it now. It isn’t shown again.' : 'Name it after the tool that will use it.'}
        onSubmit={async () => { if (secret()) return close(); setError(''); try { setSecret((await api<{ token: string }>('POST', '/api/tokens', { name: f().name })).token); void tokensAgain.refetch(); } catch (e) { setError((e as Error).message); } }}
        actions={<Show when={secret()} fallback={<><button type="button" class="btn" onClick={close}>Cancel</button><button class="btn btn-main">Create</button></>}><button type="button" class="btn" onClick={copy}>Copy</button><button class="btn btn-main">Done</button></Show>}>
        <Show when={secret()} fallback={<Name label="Name" hint="browser script" />}><code class="secret wrap">{secret()}</code></Show><Problem />
      </Dialog>
      <Dialog open={open() === 'user'} onClose={close} title="Add a user" onSubmit={() => run(() => api('POST', '/api/users', f()), `${f().name} can sign in now`)}
        actions={<><button type="button" class="btn" onClick={close}>Cancel</button><button class="btn btn-main">Add user</button></>}>
        <Name label="Name" /><Password label="Password" /><label class="check"><input type="checkbox" checked={f().admin} onChange={(e) => setF({ ...f(), admin: e.currentTarget.checked })} />Admin</label><Problem />
      </Dialog>
      <Dialog open={open() === 'password'} onClose={close} title="Change password" lead="Your other devices are signed out." onSubmit={() => run(() => api('POST', '/api/password', { old: f().old, new: f().password }), 'Password changed')}
        actions={<><button type="button" class="btn" onClick={close}>Cancel</button><button class="btn btn-main">Change password</button></>}>
        <label class="field"><span>Current password</span><input class="input" type="password" required autofocus autocomplete="current-password" value={f().old} onInput={(e) => setF({ ...f(), old: e.currentTarget.value })} /></label><Password label="New password" /><Problem />
      </Dialog>
      <Dialog open={!!is('reset')} onClose={close} title={`New password for ${is('reset')?.name}`} lead="They are signed out everywhere." onSubmit={() => { const u = is('reset')!; void run(() => api('PUT', `/api/users/${u.id}`, { password: f().password }), 'Password changed'); }}
        actions={<><button type="button" class="btn" onClick={close}>Cancel</button><button class="btn btn-main">Set password</button></>}><Password label="New password" /><Problem /></Dialog>
      <Dialog open={!!is('drop')} onClose={close} title={`Remove ${is('drop')?.name}?`} lead="They are signed out and their tokens stop working. What they added stays." onSubmit={() => { const u = is('drop')!; void run(() => api('DELETE', `/api/users/${u.id}`)); }}
        actions={<><button type="button" class="btn" onClick={close}>Cancel</button><button class="btn btn-main">Remove user</button></>}><Problem /></Dialog>
      <Dialog open={!!is('revoke')} onClose={close} title={`Revoke ${is('revoke')?.name}?`} lead="Whatever uses this token stops working at once." onSubmit={() => { const t = is('revoke')!; void run(() => api('DELETE', `/api/tokens/${t.id}`)); }}
        actions={<><button type="button" class="btn" onClick={close}>Cancel</button><button class="btn btn-main">Revoke token</button></>}><Problem /></Dialog>
    </>
  );
}
