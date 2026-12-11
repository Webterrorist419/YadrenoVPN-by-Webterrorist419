import { useState } from 'react';
import { ApiError } from '../api/client';
import type { Profile, Session } from '../api/contracts';
import { Failure, Field, Form, Resource } from '../components/Forms';
import { Button, PageHeading } from '../components/Ui';
import { appText as t } from '../i18n/app';
import { text } from '../i18n/runtime';
import { useAction, useApp, useBack, useResource } from '../runtime/context';

type Recovery = { recovery_code: string };

function RecoveryReceipt({ code, done }: { code: string; done: () => void }) {
  const { environment } = useApp();
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  return <section className="panel form-panel recovery-receipt" aria-labelledby="recovery-title">
    <h2 id="recovery-title">{text('app.recoveryCode')}</h2>
    <p>{text('app.recoverySave')}</p>
    <Field label={text('app.recoveryCode')} hideLabel>
      <input value={code} readOnly dir="ltr" spellCheck={false} autoComplete="off" onFocus={event => event.target.select()} />
    </Field>
    <div className="button-row">
      <Button tone="secondary" onClick={async () => setCopyState(await environment.copy(code) ? 'copied' : 'failed')}>
        {copyState === 'copied' ? t.copied : t.copy}
      </Button>
      <Button onClick={done}>{t.continue}</Button>
    </div>
    {copyState === 'failed' && <p role="alert">{t.copyFailed}</p>}
  </section>;
}

export function Authentication() {
  const { route } = useApp();
  if (route === 'credentials') return <EditCredentials />;
  return <AuthForm />;
}

function EditCredentials() {
  const profile = useResource<Profile>('/me');
  return <Resource state={profile}>{value => <AuthForm profile={value} />}</Resource>;
}

function AuthForm({ profile }: { profile?: Profile }) {
  const { api, authenticated, bootstrap, launch, loginWithTelegram, logout, navigate, param, route, session } = useApp();
  const back = useBack();
  const action = useAction();
  const [login, setLogin] = useState(profile?.credentials.login ?? '');
  const [phone, setPhone] = useState('');
  const [password, setPassword] = useState('');
  const [confirmation, setConfirmation] = useState('');
  const [current, setCurrent] = useState('');
  const [code, setCode] = useState('');
  const [accepted, setAccepted] = useState(false);
  const [terms, setTerms] = useState(false);
  const [receipt, setReceipt] = useState<{ code: string; identity?: Session }>();
  const [notice, setNotice] = useState('');
  const [telegramProof, setTelegramProof] = useState(Boolean(session?.telegram_id && !profile?.credentials.login));
  const newPassword = !['login', 'request-email', 'verify-email'].includes(route);
  const showLogin = ['login', 'register', 'claim-login', 'credentials', 'reset', 'request-email'].includes(route);
  const showCode = ['reset', 'reset-email', 'verify-email'].includes(route);
  const showTerms = ['register', 'claim-login'].includes(route) || route === 'credentials' && !profile?.credentials.login;
  const showCurrent = route === 'claim-login' || route === 'credentials' && profile?.credentials.present && !telegramProof;
  const title = ({
    login: t.login, register: t.register, credentials: t.credentials, 'claim-login': text('app.legacyClaim'),
    reset: t.reset, 'request-email': text('app.recoveryEmail'), 'reset-email': t.reset,
    'verify-email': text('app.verifyEmail'), 'reset-telegram': text('app.recoveryTelegram'),
  })[route] ?? t.login;

  async function submit() {
    await action.run(async () => {
      if (newPassword && password !== confirmation) throw new ApiError('password_mismatch');
      if (route === 'request-email') {
        await api.request('/auth/email/request', 'POST', { login });
        setNotice(text('app.recoveryEmailSent'));
        return;
      }
      if (route === 'verify-email') {
        await api.request('/auth/email/verify', 'POST', { id: param, code });
        setNotice(text('app.emailVerified'));
        return;
      }
      if (route === 'reset' || route === 'reset-email' || route === 'reset-telegram') {
        const result = await api.request<Recovery>(route === 'reset-telegram' ? '/account/recovery/telegram' : '/auth/password/reset',
          'POST', route === 'reset-telegram' ? { password } : { password, code, ...(route === 'reset-email' ? { email_id: param } : { login }) });
        setReceipt({ code: result.recovery_code });
        return;
      }
      const body: Record<string, unknown> = { login, password };
      if (showTerms) body.accept_terms = accepted;
      if (showCurrent) body.current_password = current;
      if (route === 'claim-login') body.phone = phone;
      if (route === 'register') {
        body.confirm_password = confirmation;
        if (launch.ref) body.referral_code = launch.ref;
      }
      if (route === 'credentials') body.with_telegram = telegramProof;
      const path = route === 'credentials' ? '/account/credentials' : route === 'claim-login' ? '/auth/legacy/claim' : '/auth/' + route;
      const { recovery_code: recovery, ...identity } = await api.request<Session>(path, 'POST', body);
      if (recovery) setReceipt({ code: recovery, identity });
      else authenticated(identity);
    });
  }

  if (receipt) return <RecoveryReceipt code={receipt.code} done={() => {
    if (receipt.identity) authenticated(receipt.identity);
    else if (session) void logout().catch(() => navigate('login'));
    else navigate('login');
  }} />;
  if (notice) return <section className="panel form-panel"><p role="status">{notice}</p><Button onClick={() => navigate(session ? 'account' : 'login')}>{t.continue}</Button></section>;
  return <div className="auth-page">
    <PageHeading title={title} back={route === 'login' ? undefined : back} />
    <section className="panel form-panel">
      <Form onSubmit={submit} busy={action.busy} submit={route === 'credentials' ? t.save : title}>
        {route === 'claim-login' && <><p className="muted">{text('app.legacyHint')}</p>
          <Field label={t.phone}><input type="tel" value={phone} onChange={event => setPhone(event.target.value)} required maxLength={64} /></Field></>}
        {showLogin && <Field label={text('app.loginName')}>
          <input autoComplete="username" value={login} onChange={event => setLogin(event.target.value)} required
            pattern="[A-Za-z0-9_\-]{3,32}" minLength={3} maxLength={32} dir="ltr" spellCheck={false} autoCapitalize="none" />
        </Field>}
        {showCurrent && <Field label={t.currentPassword}><input type="password" autoComplete="current-password" required
          maxLength={128} value={current} onChange={event => setCurrent(event.target.value)} /></Field>}
        {showCode && <Field label={text('app.recoveryCode')}><input dir="ltr" value={code} onChange={event => setCode(event.target.value)}
          required maxLength={64} autoComplete="off" spellCheck={false} /></Field>}
        {(route === 'login' || newPassword) && <Field label={newPassword ? t.newPassword : t.password}>
          <input type="password" autoComplete={newPassword ? 'new-password' : 'current-password'} required
            minLength={newPassword ? 12 : undefined} maxLength={128} value={password} onChange={event => setPassword(event.target.value)} />
        </Field>}
        {newPassword && <Field label={text('app.confirmPassword')}><input type="password" autoComplete="new-password" required
          minLength={12} maxLength={128} value={confirmation} onChange={event => setConfirmation(event.target.value)} /></Field>}
        {showTerms && <div className="auth-terms">
          <label><input type="checkbox" required checked={accepted} onChange={event => setAccepted(event.target.checked)} />{text('app.acceptTerms')}</label>
          <Button tone="quiet" onClick={() => setTerms(value => !value)}>{text('app.serviceTerms')}</Button>
          {terms && <p>{text('app.serviceRules')}</p>}
        </div>}
      </Form>
      <Failure error={action.error} />
      {route === 'login' && <div className="button-row auth-actions">
        <Button tone="secondary" onClick={() => navigate('register')}>{t.register}</Button>
        <Button tone="quiet" onClick={() => navigate('reset')}>{t.reset}</Button>
        <Button tone="quiet" onClick={() => navigate('claim-login')}>{text('app.legacyClaim')}</Button>
        {bootstrap.auth.telegram_login_available && <Button tone="secondary" disabled={action.busy}
          onClick={() => action.run(loginWithTelegram)}>{t.telegramLogin}</Button>}
      </div>}
      {route === 'reset' && <div className="auth-actions">
        <p className="muted">{text('app.recoveryOptions')}</p>
        <div className="button-row">
          {bootstrap.auth.email_recovery_available && <Button tone="secondary" onClick={() => navigate('request-email')}>{text('app.recoveryEmail')}</Button>}
          {bootstrap.auth.telegram_login_available && <Button tone="secondary" disabled={action.busy}
            onClick={() => action.run(loginWithTelegram)}>{t.telegramLogin}</Button>}
        </div>
      </div>}
      {route === 'credentials' && !profile?.credentials.login && profile?.credentials.present && session?.telegram_id &&
        <Button tone="quiet" onClick={() => setTelegramProof(value => !value)}>{telegramProof ? t.currentPassword : t.telegramLogin}</Button>}
      {route === 'reset-telegram' && <p className="muted">{text('app.recoveryTelegramHint')}</p>}
    </section>
  </div>;
}

export function RecoverySettings() {
  const { api, bootstrap, navigate, refresh } = useApp();
  const back = useBack();
  const profile = useResource<Profile>('/me');
  const [password, setPassword] = useState('');
  const [email, setEmail] = useState('');
  const [code, setCode] = useState('');
  const [notice, setNotice] = useState('');
  const action = useAction();
  if (code) return <RecoveryReceipt code={code} done={() => { setCode(''); setPassword(''); }} />;
  const perform = (path: string, extra = {}) => action.run(async () => {
    setNotice('');
    const result = await api.request<Partial<Recovery>>('/account/recovery/' + path, 'POST', { password, ...extra });
    setPassword('');
    if (result.recovery_code) setCode(result.recovery_code);
    else { setNotice(path === 'email' ? text('app.emailCheck') : t.saved); refresh(); }
  });
  return <><PageHeading title={text('app.recoverySettings')} back={back} />
    <Resource state={profile}>{value => <section className="panel form-panel">
      {value.credentials.login ? <>
        <Field label={t.currentPassword}><input type="password" autoComplete="current-password" value={password}
          onChange={event => setPassword(event.target.value)} maxLength={128} /></Field>
        <Button tone="secondary" disabled={!password || action.busy} onClick={() => perform('code')}>{text('app.rotateCode')}</Button>
        {bootstrap.auth.email_recovery_available && <Form onSubmit={() => perform('email', { email })} busy={action.busy}
          submitDisabled={!password} submit={text('app.bindEmail')}>
          <Field label={text('app.recoveryEmail')}><input type="email" autoComplete="email" value={email} required maxLength={254}
            onChange={event => setEmail(event.target.value)} /></Field>
        </Form>}
        {value.credentials.recovery_email && <div className="button-row"><bdi>{value.credentials.recovery_email}</bdi>
          <Button tone="quiet" disabled={!password || action.busy} onClick={() => perform('email/remove')}>{text('app.removeEmail')}</Button></div>}
        {value.credentials.telegram_recovery && <Button tone="quiet" onClick={() => navigate('reset-telegram')}>{text('app.recoveryTelegram')}</Button>}
      </> : <Button onClick={() => navigate('credentials')}>{t.credentials}</Button>}
      {notice && <p role="status">{notice}</p>}
      <Failure error={action.error} />
    </section>}</Resource>
  </>;
}
