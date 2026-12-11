import { createTranslator } from './catalog';
import russian from './locales/ru.json';
import application from '../../src/i18n/locales/ru.json';
import registry from '../../src/runtime/view-registry.json';

const translator = createTranslator({ 'ru.json': { ...application, ...russian } }, 'ru');
export const text = translator.text;
export const appText = {
  get page() { return text('app.page'); },
  get scenario() { return text('app.scenario'); },
  get appearance() { return text('app.appearance'); },
  get preview() { return text('app.preview'); },
  light: 'Бело-золотая',
  dark: 'Чёрно-золотая',
};
export function errorText(error: unknown) {
  const code = error && typeof error === 'object' && 'code' in error ? String(error.code) : '';
  const key = 'app.' + code;
  return Object.hasOwn(russian, key) ? text(key) : text('app.requestFailed');
}
export function pageTitle(id: string) {
  const page = registry.pages.find(item => item.id === id);
  return page ? text('app.' + page.title_key) : id;
}
