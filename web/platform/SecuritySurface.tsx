import { Account } from '../src/pages/Account';
import { Authentication, RecoverySettings } from '../src/pages/Security';
import { Shell } from '../src/components/Shell';
import { bindInstallationLanguage, direction } from '../src/i18n/runtime';
import { appText } from '../src/i18n/app';
import { AppContext, useApp } from './runtime/context';
import '../src/styles.css';
import '../src/app.css';

const publicPages = ['login', 'register', 'claim-login', 'reset', 'request-email', 'verify-email', 'reset-email'];

export default function SecuritySurface() {
  const app = useApp();
  const route = app.session || publicPages.includes(app.route) ? app.route : 'login';
  const language = app.settings.language ?? 'en';
  bindInstallationLanguage(language);
  const Page = route === 'account' ? Account : route === 'recovery' ? RecoverySettings : Authentication;
  return <AppContext.Provider value={{ ...app, route }}>
    <div lang={language} dir={direction(language)}>
      <Shell route={route} activeRoute={app.section} navigate={app.navigate} preset={app.preset} theme={app.theme}
        title={app.settings.title || 'WTPN'} accountLabel={appText.account} help={() => app.navigate('help')}
        toggleTheme={() => app.setTheme(app.theme === 'dark' ? 'light' : 'dark')}>
        <Page key={route + '/' + app.param + '/' + (app.session?.account_id ?? 'guest')} />
      </Shell>
    </div>
  </AppContext.Provider>;
}
