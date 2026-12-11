import { useEffect, useState } from 'react';
import { Download, LockKeyhole, Send, UserRound } from 'lucide-react';
import { ApiError } from '../api/client';
import { Badge, Button, PageHeading, RowButton } from '../components/Ui';
import { Field, Form, Failure, Resource } from '../components/Forms';
import { useApp, useAction, useBack, useResource } from '../runtime/context';
import type { Profile, Subscription, SubscriptionImportResult } from '../api/contracts';
import { appText as t } from '../i18n/app';
import { remember, stored } from '../runtime/storage';
import { text } from '../i18n/runtime';

export function Account() {
  const back = useBack();
  const { navigate, logout } = useApp();
  const state = useResource<Profile>('/me');
  const action = useAction();
  return <><PageHeading title={t.account} back={back} /><div className="account-page">
    <Resource state={state}>{profile => <section className="panel account-panel">
      <div className="account-summary"><span className="icon-box"><UserRound size={24} aria-hidden="true" /></span>
        <h2>{(!profile.telegram_id && profile.account_name) || profile.first_name || profile.username || `${t.account} ${profile.account_id}`}</h2>
      </div>
      <dl className="account-details">
        <div><dt>{text('app.loginName')}</dt><dd><bdi>{profile.credentials.login ?? '—'}</bdi></dd></div>
        <div><dt>{t.telegram}</dt><dd><Badge tone={profile.telegram_id ? 'success' : 'neutral'}>{profile.telegram_id ? t.telegramConnected : t.telegramUnlinked}</Badge>
          {profile.telegram_id && profile.username && <bdi dir="ltr" className="muted">@{profile.username}</bdi>}
        </dd></div>
      </dl>
      <div className="account-actions">
        <RowButton icon={<LockKeyhole size={22} aria-hidden="true" />} title={t.credentials} onClick={() => navigate('credentials')} />
        <RowButton icon={<LockKeyhole size={22} aria-hidden="true" />} title={text('app.recoverySettings')} onClick={() => navigate('recovery')} />
        {!profile.telegram_id && <RowButton icon={<Send size={22} aria-hidden="true" />} title={t.telegramLink} onClick={() => navigate('telegram-link')} />}
        <RowButton icon={<Download size={22} aria-hidden="true" />} title={t.import} onClick={() => navigate('import')} />
      </div>
    </section>}</Resource>
    <Failure error={action.error} /><div className="button-row"><Button tone="quiet" disabled={action.busy} onClick={() => action.run(logout)}>{t.logout}</Button></div>
  </div></>;
}

export function TelegramLink() {
  const back = useBack();
  const { api, environment, refresh, navigate, session } = useApp();
  const action = useAction();
  type Link = { token: string; telegram_url: string; expires_at: number };
  const savedKey = `${session?.account_id}.telegram-link`;
  const [link, setLink] = useState<Link | undefined>(() => {
    const value = stored<Link | null>(savedKey, null);
    return value && value.expires_at * 1000 > Date.now() ? value : undefined;
  });
  const [status, setStatus] = useState<{ state: string; telegram_id: number | null; first_name?: string;
    merge: boolean; target_account_id: number }>();
  const runLink = (operation: () => Promise<void>) => action.run(async () => {
    try { await operation(); }
    catch (error) {
      if (error instanceof ApiError && error.code === 'link_invalid') {
        remember(savedKey, null); setLink(undefined); setStatus(undefined);
      }
      throw error;
    }
  });
  return <><PageHeading title={t.telegramLink} back={back} /><section className="panel form-panel">
    <p>{t.linkCaption}</p>{!link ? <Button disabled={action.busy} onClick={() => action.run(async () => { const value = await api.request<Link>('/account/telegram/link', 'POST'); remember(savedKey, value); setLink(value); })}>{t.continue}</Button> : <div className="action-list">
      <Button onClick={() => environment.openLink(link.telegram_url)}>{t.openTelegram}</Button>
      <Button tone="secondary" disabled={action.busy} onClick={() => runLink(async () => setStatus(await api.request('/account/telegram/link/status', 'POST', { token: link.token })))}>{t.linkCheck}</Button>
      {status?.telegram_id && status.state === 'confirmed' ? <><p>{status.first_name || String(status.telegram_id)}</p>
      {status.merge && <p className="notice">{t.mergeWarning} {t.account} №{status.target_account_id}.</p>}
      <Button disabled={action.busy} onClick={() => runLink(async () => {
        await api.request('/account/telegram/link/finish', 'POST', { token: link.token, telegram_id: status.telegram_id }); remember(savedKey, null); refresh(); navigate('account');
      })}>{t.linkFinish}</Button></> : status && <p role="status">{t.linkWaiting}</p>}
    </div>}<Failure error={action.error} />
  </section></>;
}

export function SubscriptionImport() {
  const back = useBack();
  const { api, refresh, navigate } = useApp();
  const [url, setUrl] = useState('');
  const [result, setResult] = useState<SubscriptionImportResult | null>(null);
  const [groupId, setGroupId] = useState('');
  const [pollError, setPollError] = useState<unknown>();
  const action = useAction();
  useEffect(() => {
    if (result?.state !== 'pending') return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function check() {
      try {
        const keys = await Promise.all(result!.key_ids.map(id => api.request<Subscription>('/subscriptions/' + id)));
        if (!active) return;
        setPollError(undefined);
        if (keys.length && keys.every(key => key.access_status === 'ready')) {
          setResult({ state: 'completed', key_ids: result!.key_ids, groups: [] }); refresh(); return;
        }
      } catch (error) { if (active) setPollError(error); }
      if (active) timer = setTimeout(check, 3000);
    }
    void check();
    return () => { active = false; clearTimeout(timer); };
  }, [api, result, refresh]);
  const submit = () => action.run(async () => {
    const next = await api.request<SubscriptionImportResult>('/subscription-imports', 'POST', { url, ...(groupId ? { group_id: Number(groupId) } : {}) });
    setResult(next); setPollError(undefined); refresh();
  });
  return <><PageHeading title={t.import} back={back} /><section className="panel form-panel">
    {result?.state === 'completed' ? <><div role="status"><h2>{t.importDone}</h2></div><Button onClick={() => navigate('subscriptions')}>{t.subscriptions}</Button></>
      : result?.state === 'pending' ? <><p role="status">{t.importPending}</p><Button disabled={action.busy} onClick={submit}>{t.retry}</Button><Button tone="secondary" onClick={() => navigate('subscriptions')}>{t.subscriptions}</Button></>
      : <><p>{t.importCaption}</p><Form busy={action.busy} submit={t.import} onSubmit={submit}>
        <Field label={t.importUrl}><input type="url" required maxLength={2048} autoComplete="off" value={url} onChange={e => { setUrl(e.target.value); setResult(null); setGroupId(''); }} /></Field>
        {result?.state === 'select_group' && <Field label={t.importGroup}><select required value={groupId} onChange={e => setGroupId(e.target.value)}>
          <option value="" disabled>{t.importGroup}</option>{result.groups.map(group => <option key={group.id} value={group.id}>{group.name}</option>)}
        </select></Field>}
      </Form></>}
    <Failure error={action.error || pollError} />
  </section></>;
}
